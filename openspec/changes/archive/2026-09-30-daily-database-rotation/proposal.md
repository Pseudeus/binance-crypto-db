# Proposal: Daily (24-Hour) Database File Rotation

## Why

High-throughput multi-symbol ingestion across 15+ spot and futures instruments generates massive weekly SQLite files (18–35 GB raw), leading to excessive memory pressure during training ingestion, prolonged compression lockups on the Orange Pi RV2, and high risk of multi-gigabyte data corruption. Transitioning to 24-hour UTC daily partitioning (`crypto_YYYY_MM_DD.db`) caps database files to manageable ~2.5–5.0 GB footprints, accelerating background backups, smoothing NVMe I/O wear, and streamlining training dataset imports.

## What Changes

- **Daily Filename Convention**: Adopt the standardized format `crypto_YYYY_MM_DD.db` (Option 1, e.g., `crypto_2026_10_01.db`) replacing the ISO weekly naming format `crypto_YYYY_WW.db`.
- **Date Packing and Rollover Logic**: Replace `pack_year_week` / `current_packed` with a date-based packing scheme (`pack_date(year, month, day)`) that detects 00:00:00 UTC midnight rollover in the dedicated writer loop.
- **Previous-Day Date Calculation**: Replace ISO week subtraction with previous-day date calculation (`date - Duration::days(1)`) to target the preceding day's `.db` file for backup.
- **Backup Actor Integration**: Update `BackupOneShotActor` to target `crypto_{prev_year}_{prev_month:02}_{prev_day:02}.db` when invoked by the supervisor following a midnight rotation event.
- **Background Dump Throttling**: Enhance `utils/dump_db.sh` invocation/execution to throttle compression (`nice -n 19`, `ionice -c 3`, and capped thread pool `zstd -T4`) so daily midnight compression does not starve the 8-core RISC-V CPU during live trading.
- **MLOps Training Pipeline Support**: Update `training/train_real_data.py` documentation and file-matching patterns to decompress and process daily `.sql.zst` files incrementally.

## Capabilities

### New Capabilities
- None

### Modified Capabilities
- `sqlite-storage`: Replace ISO weekly database file rotation (`crypto_<YEAR>_<WEEK>.db`) with 24-hour daily UTC database file rotation (`crypto_<YEAR>_<MONTH:02>_<DAY:02>.db`), triggered at 00:00:00 UTC rollover, and update previous-period backup trigger dispatching.

## Impact

### Hot Path Impact
- **Zero Hot Path Interference**: Market data ingestion (`AggTradeService`, `OrderBookService`), indicator calculation, and ONNX model inference operate strictly on asynchronous Tokio tasks and zero-copy broadcast channels (`Arc<AggTrade>`, `Arc<OrderBookUpdate>`).
- Database writes occur entirely on a dedicated OS worker thread (`db-writer`). The midnight database rotation, connection transition, schema verification, and backup actor dispatch occur solely on this dedicated background thread and Tokio supervisor, causing zero latency jitter or stalls in the hot trading loop.

### Latency Impact (Zero-Copy vs. Cloning)
- In-memory event transfer continues using zero-copy / ownership-transfer mechanics: incoming market events are collected in memory buffers (`Vec<AggTradeInsert>`, etc.) and moved into the dedicated writer channel as batches (`DbWriteBatch`).
- At 00:00:00 UTC, the dedicated writer thread finishes writing the active transaction, runs `PRAGMA wal_checkpoint(TRUNCATE)`, closes the outgoing SQLite connection, and opens the new daily database file within ~5–15 ms, during which incoming batches queue non-blockingly in the 256-slot writer channel buffer.

### RISC-V CPU & RAM Analysis (8GB LPDDR4 Limit)
- **RAM Footprint**: Under weekly rotation, SQLite pages and in-memory caches could swell over days. Under daily rotation, cache state is refreshed daily, maintaining stable base memory usage well within the 64 MB SQLite page cache (`cache_size = -64000`) and 1 GB memory mapping (`mmap_size = 1073741824`).
- **CPU Resource Contention**: Background `zstd` compression of 2.5–5 GB daily dumps executes under `nice -n 19 ionice -c 3` and is restricted to 4 worker threads (`-T4`), leaving 4 dedicated cores on the 8-core RISC-V CPU entirely free for real-time networking, feature calculations, and ONNX inference.
- **Storage Wear & I/O Spikes**: Daily checkpointing and dumping eliminates massive weekend 35 GB write bursts, distributing NVMe write cycles evenly in predictable ~3–5 GB daily intervals.

### MLOps & Training Data Pipeline
- **ONNX Input Vectors**: Unchanged. The 4-feature input vector `[RSI(14), OBI, TFI, Volatility(20)]` remains identical; no retraining or architecture modifications are required for the trading bot runtime.
- **Dataset Management**: Eliminates monolithic 18–35 GB weekly `.sql.zst` files. The lab workstation (Fedora x86_64) can train, validate, or backtest on discrete daily partitions, allowing targeted date-range filtering, parallel decompression, and faster epoch streaming in PyTorch.

### Success Metrics
1. **Database Partitioning**: Daily databases created cleanly at 00:00:00 UTC matching `crypto_YYYY_MM_DD.db`.
2. **Zero Ingestion Drop**: 0 dropped frames or buffer overruns in the 256-slot batch queue during midnight database rotation.
3. **Backup Duration**: Automated daily `dump_db.sh` completes in < 5 minutes for a 24-hour dataset (down from > 30 minutes on weekly dumps).
4. **Unit Test Verification**: 100% test pass rate across `crates/storage` for date packing, midnight rollover detection, and previous-day calculation.
