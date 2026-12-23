## Why

Terminating the application via `Ctrl+C` (`SIGINT`) currently only stops the Telegram client task because Teloxide intercepts process signals, leaving the WebSocket ingestion streams, actor supervisor, and storage subsystems running indefinitely. Abruptly killing the process results in uncommitted market event buffers (up to 5,000 items per stream) being discarded and risks SQLite database/WAL corruption during high-throughput writes.

A centralized, phased graceful shutdown mechanism is required to intercept termination signals (`SIGINT`, `SIGTERM`), coordinate cascading teardown across all actors, flush in-memory storage buffers, cleanly close remote WebSockets, and join the dedicated SQLite disk writer thread.

## What Changes

- **Centralized Signal Handling**: Move signal handling (`SIGINT`, `SIGTERM`) to the top-level supervisor/orchestrator using Tokio signal streams and a unified cancellation mechanism (`CancellationToken` or watch channel).
- **Teloxide Signal Disarming**: Configure Telegram REPL/dispatcher to disable default `Ctrl+C` signal hijacking (`enable_ctrlc_handler(false)`), subordinating its lifecycle to the application's root shutdown signal.
- **WebSocket Ingress Teardown**: Update `PublicStreamActor`, `FuturesStreamActor`, and `UserStreamActor` to monitor the cancellation token, transmit clean WebSocket `Close` frames to Binance, and terminate read loops with a safety timeout.
- **Storage Buffer Flush & Drain**: Ensure `StorageActor` flushes all pending in-memory buffers (`StorageWriteBuffer`) to `DbWriter` upon ingress channel closure or cancellation trigger.
- **DbWriter Thread Joining & SQLite Checkpointing**: Retain the `JoinHandle` of the dedicated `db-writer` OS thread, drain remaining `DbWriteBatch` queues, execute a clean WAL checkpoint (`PRAGMA wal_checkpoint(TRUNCATE)`), and join the worker thread before process exit.
- **Shutdown Timeout Safeguard**: Implement a global shutdown deadline (e.g. 5 seconds) to forcefully terminate unresponsive background tasks if network sockets stall.

## Capabilities

### New Capabilities
- `graceful-shutdown`: Cascading teardown orchestration, top-level signal interception (`SIGINT`/`SIGTERM`), actor cancellation propagation, clean WebSocket connection termination, and bounded shutdown execution.

### Modified Capabilities
- `sqlite-storage`: Guarantees complete buffer flushing on shutdown, drain-to-empty persistence for `DbWriteBatch`, clean SQLite connection close, and WAL checkpointing before process termination.
- `telegram-service`: Relinquishes process-level signal interception to allow unified supervisory shutdown management.

## Impact

- **Affected Crates**:
  - `crates/executor`: `main.rs`, `Supervisor`, `TelegramService`.
  - `crates/market_data`: `PublicStreamActor`, `FuturesStreamActor`, `UserStreamActor`.
  - `crates/storage`: `StorageActor`, `DbWriterHandle`, `db.rs`.
- **Dependencies**: Tokio signal features (`tokio::signal`), `tokio-util` (optional for `CancellationToken` or use Tokio's built-in `watch`).
- **Hot Path Impact**: Zero impact on the hot ingestion and inference loop (`Ingestion -> Features -> Inference`). Cancellation checks utilize Tokio `select!` branches that only wake upon signal or channel EOF.
- **Latency Impact**: Zero additional cloning or memory allocation on event transit. Zero-copy `Arc<MarketEvent>` architecture remains intact.
- **RISC-V CPU / RAM Impact (8GB LPDDR4)**: Negligible. Avoids memory leaks and ensures memory-mapped SQLite regions (`PRAGMA mmap_size`) and in-memory temporary tables are cleanly deallocated.
- **MLOps / Training Data**: Does not modify the ONNX input vector or model architecture. Directly improves training data pipeline integrity by preventing corrupted or truncated weekly SQLite archives (`.sql.zst`).
- **Success Metrics**:
  - Zero dropped events upon shutdown (`StorageWriteBuffer` count flushed equals DB committed count).
  - Clean exit code `0` within 3 seconds of `SIGINT`/`SIGTERM`.
  - Zero lock leaks (`SQLITE_BUSY` or `.db-wal` locks) on subsequent restarts or DB inspection tools.
