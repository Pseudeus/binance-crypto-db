## Context

The trading appliance operates as a high-throughput, multi-stream pipeline running on an Orange Pi RV2 (RISC-V 64-bit). Ingestion actors stream real-time market data across multiple WebSockets into an `Arc<MarketEvent>` broadcast bus. The `StorageActor` aggregates events into memory buffers up to 5,000 items and flushes batches to a dedicated OS thread running SQLite.

Currently, pressing `Ctrl+C` triggers an internal signal handler inside Teloxide's command REPL. Teloxide stops only its own task, while the `Supervisor` (running an infinite loop without signal listeners), WebSockets, and `StorageActor` remain running. If killed forcefully, unflushed memory buffers are discarded and SQLite write transactions are abruptly severed.

```text
       +-------------------------------------------------------+
       |                  CURRENT ARCHITECTURE                 |
       +-------------------------------------------------------+
       Ctrl+C --> [Teloxide REPL] --> Stops only Telegram task
                        |
                        x (Signal not propagated)
                        v
       [Supervisor] (Infinite loop, unaware of Ctrl+C)
       [PublicStreamActor] (Infinite reconnect loop, streaming)
       [FuturesStreamActor] (Infinite reconnect loop, streaming)
       [StorageActor] (Buffers up to 5,000 items in memory)
       [DbWriter Thread] (Dedicated OS thread, handle discarded)
```

## Goals / Non-Goals

**Goals:**
- Intercept OS termination signals (`SIGINT` / `Ctrl+C` and `SIGTERM`) at the root supervisory level.
- Disarm Teloxide's automatic `Ctrl+C` hijacking so process signals belong strictly to the global runtime.
- Implement a 4-phase cascading drain pipeline:
  1. Ingress shutdown (WebSockets + Telegram).
  2. Broadcast bus exhaustion (drop senders so consumers detect EOF).
  3. Storage buffer flush (flush all in-memory buffers to the DB queue).
  4. Disk persistence drain & SQLite WAL checkpoint (`PRAGMA wal_checkpoint(TRUNCATE)`), followed by thread join.
- Bounded shutdown duration with a hard timeout (5 seconds) to prevent hanging if remote connections stall.
- Zero data loss for events already ingested before shutdown was signaled.

**Non-Goals:**
- Graceful shutdown for remote order execution cancellation (in-flight orders on Binance are handled by the execution layer's risk rules, not storage drain).
- Distributed cluster coordination (the system is strictly a single-device appliance).

## Decisions

### Decision 1: Root Cancellation Mechanism (`tokio_util::sync::CancellationToken`)
- **Choice**: Use `tokio_util::sync::CancellationToken` originating in `main.rs` and passed to `Supervisor` and child actors.
- **Rationale**: `CancellationToken` provides hierarchical, thread-safe, non-allocating cancellation trees. Calling `.cancel()` is idempotent and all child tasks awaiting `.cancelled()` wake immediately.
- **Alternatives Considered**:
  - `tokio::sync::watch`: Works well for state updates, but requires manual receiver cloning and lacks child-token hierarchy.
  - `std::sync::atomic::AtomicBool`: Requires polling, which wastes CPU cycles on RISC-V and cannot be awaited inside `tokio::select!`.

### Decision 2: Cascading Teardown Sequence

```text
  [SIGINT / SIGTERM]
          |
          v
  +-----------------------------------------------------------------+
  | Phase 1: Ingress Teardown (CancellationToken triggered)         |
  | - Teloxide REPL shuts down via cancellation future.             |
  | - PublicStreamActor & FuturesStreamActor break read loops.      |
  | - Send WebSocket Close frames to Binance (bounded 1.5s timeout).|
  | - Ingress actors drop their Arc<MarketEvent> broadcast senders. |
  +-----------------------------------------------------------------+
          |
          v (All broadcast sender handles dropped except storage receiver)
  +-----------------------------------------------------------------+
  | Phase 2: Event Bus Drain                                        |
  | - Broadcast channel enters closed state.                        |
  | - StorageActor market_rx.recv() returns RecvError::Closed.      |
  +-----------------------------------------------------------------+
          |
          v
  +-----------------------------------------------------------------+
  | Phase 3: In-Memory Storage Buffer Flush                         |
  | - StorageActor calls flush_all().                               |
  | - All 6 typed buffers push remaining items to db_sender channel.|
  | - StorageActor exits and drops its db_sender handle.            |
  +-----------------------------------------------------------------+
          |
          v (All mpsc::Sender<DbWriteBatch> references dropped)
  +-----------------------------------------------------------------+
  | Phase 4: SQLite Persistence, Checkpoint & Thread Join           |
  | - DbWriter rx.blocking_recv() returns None after queue drains.  |
  | - Writes final transaction commits to SQLite.                   |
  | - Executes PRAGMA wal_checkpoint(TRUNCATE).                     |
  | - Drops sqlite connection cleanly.                              |
  | - Dedicated OS thread terminates; main joins thread handle.     |
  +-----------------------------------------------------------------+
          |
          v
  [Clean Process Exit (Code 0)]
```

- **Rationale**: Flushes must follow strict causal order. If `DbWriter` terminates before `StorageActor` flushes, data is lost. If `StorageActor` terminates before ingress WebSockets close, incoming events during teardown trigger panic or channel errors.

### Decision 3: Disarm Teloxide Signal Interception
- **Choice**: Replace `Command::repl(...)` with `teloxide::dispatching::Dispatcher` configured with `.enable_ctrlc_handler(false)` and linked to the root `CancellationToken`.
- **Rationale**: `Command::repl` internally calls `tokio::signal::ctrl_c()`. Disabling this allows `main` or `Supervisor` to retain exclusive ownership over OS signals.
- **Alternatives Considered**:
  - Running Teloxide in a detached thread: Still catches process-wide signals on Unix.
  - Ignoring Telegram shutdown: Keeps chat bot alive while system is dying.

### Decision 4: WebSocket Clean Close Frames with Timeout
- **Choice**: When cancellation fires, WebSockets send `Message::Close(None)` into the sink and await a close response or 1.5-second timeout, then break the loop.
- **Rationale**: Binance API tracks abnormal connection drops. Sending standard RFC 6455 close frames prevents connection penalty flags and avoids socket lingering in `TIME_WAIT`.

### Decision 5: `DbWriterHandle` Thread Join Retention
- **Choice**: Store `Option<std::thread::JoinHandle<()>>` inside `DbWriterHandle`. Provide a blocking `join(self)` (or async wrapper `tokio::task::spawn_blocking`) that drops all lingering sender clones and awaits thread completion.
- **Rationale**: The SQLite writer runs on a dedicated OS thread. Without `join()`, `main` could exit while the background thread is halfway through committing a transaction.

### Decision 6: WAL Checkpoint on Exit (`TRUNCATE`)
- **Choice**: Upon channel EOF, `run_db_writer` executes `PRAGMA wal_checkpoint(TRUNCATE);` before dropping the SQLite connection.
- **Rationale**: Resets the WAL file to 0 bytes and commits all transactions into the primary `.db` file. This eliminates lingering locks and makes the database file immediately openable by external tools like DB Browser for SQLite without locking errors.

## Risks / Trade-offs

- **[Risk] Slow or unresponsive remote WebSocket hangs the shutdown**:
  - *Mitigation*: All remote close frame handshakes are wrapped in `tokio::time::timeout(Duration::from_millis(1500), ...)`. If Binance does not respond, the socket is dropped forcefully.
- **[Risk] Main process exits before SQLite finishes batch writes**:
  - *Mitigation*: `DbWriterHandle::join` explicitly blocks on `std::thread::JoinHandle::join()`, guaranteeing disk sync before `main` returns.
- **[Risk] Global deadlock if an actor never drops its channel sender**:
  - *Mitigation*: The root supervisor applies a global 5-second `tokio::time::timeout`. If shutdown exceeds 5 seconds, an emergency log is written and `std::process::exit(1)` is called.
- **[Risk] CPU spikes during shutdown on RISC-V**:
  - *Mitigation*: Flushes are executed in sequential batches reusing pre-allocated vectors, with zero new thread spawning during the shutdown phase.

## Migration Plan

1. Add `tokio-util` with feature `rt` or implement token pattern using `tokio::sync::watch`.
2. Update `crates/storage/src/db.rs` to retain `JoinHandle` in `DbWriterHandle` and implement `join()`.
3. Update `crates/storage/src/actors/storage_actor.rs` to flush on cancellation/EOF.
4. Update `crates/market_data` ingestion actors to listen for cancellation and send WS close frames.
5. Update `crates/executor/src/services/telegram_service.rs` to disable the default Ctrl+C handler and respect the cancellation token.
6. Update `Supervisor` and `main.rs` to coordinate signal trapping (`SIGINT`, `SIGTERM`), phase transitions, and thread joins.
