# Implementation Tasks: Storage RAM Tuning & NVMe Write Optimization

## 1. Storage Actor In-Memory Batching (Option A)

- [x] 1.1 Update `BUFFER_CAPACITY` from 5,000 to 50,000 and `flush_timer` from 1.0s to 30.0s in `crates/storage/src/actors/storage_actor.rs` with comprehensive doc comments and time/space complexity notes.
- [x] 1.2 Validate in-memory batching and dual-trigger flushing behavior by updating unit/integration tests and running `cargo test -p storage`.

## 2. SQLite WAL Autocheckpoint Threshold (Option B)

- [x] 2.1 Update `PRAGMA wal_autocheckpoint = 50000;` (~200 MB threshold) in `crates/storage/src/db.rs` within `open_connection`.
- [x] 2.2 Validate SQLite PRAGMA initialization and schema application by running `cargo test -p storage db::tests::test_open_connection_pragmas_and_schema`.

## 3. Host Linux NVMe Kernel Cache Tuning (Option C)

- [x] 3.1 Create `utils/tune_nvme_cache.sh` with idempotent sysctl application (`vm.dirty_expire_centisecs=6000`, `vm.dirty_writeback_centisecs=1500`) and persistent drop-in configuration for `/etc/sysctl.d/99-nvme-cache.conf`.
- [x] 3.2 Validate shell script syntax and executable permissions via `bash -n utils/tune_nvme_cache.sh` and `chmod +x utils/tune_nvme_cache.sh`.

## 4. Full Workspace Integration & Release Verification

- [x] 4.1 Run full workspace tests across all crates with `cargo test --workspace` to ensure zero regressions and verify no `unwrap()` in ingest paths.
- [x] 4.2 Verify production release build compilation with `cargo build --release`.
