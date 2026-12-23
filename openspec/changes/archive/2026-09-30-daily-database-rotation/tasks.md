# Implementation Tasks: Daily (24-Hour) Database File Rotation

## 1. Storage Layer Date Partitioning Refactor

- [x] 1.1 Implement daily date packing and UTC component helpers in `crates/storage/src/db.rs`
- [x] 1.2 Add unit tests validating date packing, midnight transitions, and month/year boundaries
- [x] 1.3 Update database connection initialization to use `crypto_YYYY_MM_DD.db` in `crates/storage/src/db.rs`
- [x] 1.4 Add unit tests verifying daily database filename creation and PRAGMA configuration
- [x] 1.5 Update worker rotation loop in `run_db_writer` to perform WAL truncate and rotate daily
- [x] 1.6 Add unit and integration tests verifying daily rollover trigger and clean connection reset

## 2. Backup Actor and Script Throttling

- [x] 2.1 Update `BackupOneShotActor` to target previous-day database filenames in `crates/storage/src/actors/backup_actor.rs`
- [x] 2.2 Add unit tests for `BackupOneShotActor` previous-day date generation logic
- [x] 2.3 Update `utils/dump_db.sh` with priority throttling (`nice -n 19`, `ionice -c 3`, `zstd -T4`)
- [x] 2.4 Validate `dump_db.sh` execution with a synthetic daily SQLite database

## 3. End-to-End Verification & Pipeline Alignment

- [x] 3.1 Update `training/train_real_data.py` documentation and daily archive ingestion paths
- [x] 3.2 Validate Python daily archive loader with synthetic `.sql.zst` data
- [x] 3.3 Execute full workspace tests (`cargo test --workspace`) and release build verification
- [x] 3.4 Validate zero compiler warnings, zero unwrap/panic in hot paths, and doc compliance
