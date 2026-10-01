## 1. Foundation & Cancellation Infrastructure

- [x] 1.1 Implement cancellation token infrastructure in `common::actors` or workspace dependencies (`tokio-util` with `rt` feature)
- [x] 1.2 Validate cancellation token creation, child derivation, and cancellation propagation with unit tests

## 2. SQLite Persistence & WAL Checkpoint

- [x] 2.1 Update `DbWriterHandle` in `crates/storage/src/db.rs` to retain `std::thread::JoinHandle<()>` and expose a thread `join(self)` method
- [x] 2.2 Implement `PRAGMA wal_checkpoint(TRUNCATE)` and clean database close on channel EOF in `run_db_writer`
- [x] 2.3 Validate SQLite drain-to-empty, WAL truncation, and thread join in `crates/storage/tests/` integration test

## 3. Storage Actor Buffer Flush & Drain

- [x] 3.1 Update `StorageActor` in `crates/storage/src/actors/storage_actor.rs` to accept cancellation token, flush all buffers on cancellation or EOF, and drop `db_sender`
- [x] 3.2 Validate `StorageActor` flushes all in-memory buffers without message loss upon broadcast channel closure

## 4. Ingress WebSocket Teardown

- [x] 4.1 Update `PublicStreamActor` and `FuturesStreamActor` in `crates/market_data/` to monitor cancellation, send `Message::Close(None)` with 1.5s timeout, and break run loop
- [x] 4.2 Update `UserStreamActor` in `crates/market_data/src/services/user_stream_service.rs` to support cancellation and clean socket teardown
- [x] 4.3 Validate WebSocket close framing and socket termination using mock WebSocket server tests

## 5. Telegram Service Signal Disarming

- [x] 5.1 Refactor `TelegramService` in `crates/executor/src/services/telegram_service.rs` to disable default Teloxide Ctrl+C handling (`enable_ctrlc_handler(false)`) and bind lifecycle to cancellation token
- [x] 5.2 Validate `TelegramService` stops upon cancellation token trigger without intercepting process-level `SIGINT`

## 6. Supervisor Orchestration & Root Signal Handling

- [x] 6.1 Implement root signal listeners for `SIGINT` (Ctrl+C) and `SIGTERM` in `crates/executor/src/actors/supervisor.rs`
- [x] 6.2 Implement phased cascading teardown in `Supervisor` with a global 5.0-second safety timeout
- [x] 6.3 Update `crates/executor/src/main.rs` to coordinate root cancellation, await supervisor shutdown, and call `db_writer.join()`
- [x] 6.4 Validate end-to-end graceful shutdown under simulated market load, confirming zero data loss, clean WAL truncate, and exit code 0
