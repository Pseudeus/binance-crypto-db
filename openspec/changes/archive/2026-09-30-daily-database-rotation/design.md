# Technical Design: Daily (24-Hour) Database File Rotation

## Context

The trading appliance collects streaming real-time market data (aggTrade, depth20, klines, markPrice, openInterest, forceOrders) across 15+ symbols on Binance Futures and Spot. Previously, data was partitioned into weekly SQLite files named `crypto_YYYY_WW.db`. Due to the high event frequency (often exceeding 50,000 updates per minute during active volatility regimes), weekly database files reached sizes between 18 GB and 35 GB.

Managing multi-gigabyte monolithic files on an edge device (Orange Pi RV2, 8GB LPDDR4, 1TB NVMe) presents critical operational risks:
1. Long-duration `sqlite3 .dump` and `zstd` compression processes at the end of each week, creating sustained CPU and I/O contention.
2. Large training datasets on the lab workstation requiring lengthy decompression cycles before data can be loaded into Pandas/PyTorch.
3. Substantial data exposure in the event of filesystem corruption or ungraceful power loss.

By partitioning time-series storage into daily 24-hour UTC intervals (`crypto_YYYY_MM_DD.db`), each database file remains capped around ~2.5–5.0 GB.

## Goals / Non-Goals

**Goals:**
- Replace ISO weekly rotation (`crypto_YYYY_WW.db`) with 24-hour daily UTC rotation (`crypto_YYYY_MM_DD.db`) anchored at 00:00:00 UTC.
- Maintain zero latency impact on the real-time hot path (WebSocket ingest -> feature engineering -> ONNX inference).
- Ensure thread-safe, atomic database transitions in the dedicated background `db-writer` OS thread.
- Update `BackupOneShotActor` to calculate previous-day dates (`date - Duration::days(1)`) and archive the preceding day's database file.
- Throttle background compression in `utils/dump_db.sh` using `nice`, `ionice`, and thread capping (`zstd -T4`) to preserve CPU resources for trading on the 8-core RISC-V device.
- Keep training ingestion compatible with both legacy weekly `.sql.zst` files and new daily files.

**Non-Goals:**
- Retroactively splitting existing weekly `.db` or `.sql.zst` files from past weeks into daily slices.
- Modifying SQLite PRAGMA tuning (the existing 50,000 autocheckpoint limit, WAL mode, synchronous=OFF, and 64MB cache remain unchanged).
- Altering the database schema or table structures in `migrations/schema.sql`.

## Decisions

### Decision 1: Filename Format and UTC Calendar Partitioning
- **Choice**: Option 1 naming format `crypto_YYYY_MM_DD.db` (e.g., `crypto_2026_10_01.db`).
- **Rationale**:
  - Consistent lexicographical ordering matching ISO-8601 calendar dates (`YYYY-MM-DD`).
  - Native alignment with UTC midnight (00:00:00 UTC), which corresponds to the standard financial settlement and candle rollover boundary.
  - Zero ambiguity compared to weekly numbering across year boundaries.
- **Alternatives Considered**:
  - *Option 2 (`crypto_YYYY-MM-DD.db` with hyphens)*: Standard ISO date string, but breaks consistency with the existing underscore separator naming pattern (`crypto_2026_40.db`).
  - *Hourly rotation*: Creates too many fragmented SQLite files (~720 per month), increasing connection overhead and filesystem inode usage.

### Decision 2: Date Packing Scheme for Rollover Detection
- **Choice**: Integer packing via `(year as u32) * 10_000 + month * 100 + day` (e.g. `20261001`).
- **Rationale**:
  - Direct 1:1 mapping with human-readable dates in logs and debugger traces without bitfield masks.
  - Fits comfortably within `u32` (max value ~20261231 << `u32::MAX`).
  - Monotonic integer comparison: `current_packed != active_packed` detects day rollovers in single-cycle CPU operations.
- **Alternatives Considered**:
  - *Bitfield packing `(year << 9) | (month << 5) | day`*: Saves ~1 arithmetic cycle, but obscures the date value in logs and dumps.
  - *Storing `NaiveDate` directly*: Requires struct comparison and additional allocations or library method calls inside the inner writer loop.

### Decision 3: Rollover Execution Flow in `db-writer`
- **Choice**: Sequential connection switch with synchronous WAL checkpointing:
  1. Detect `current_packed != active_packed` at batch boundary.
  2. Execute `PRAGMA wal_checkpoint(TRUNCATE)` on outgoing connection to ensure all WAL frames are committed to the primary `.db` file.
  3. Drop outgoing `rusqlite::Connection`.
  4. Call `open_connection(&data_folder)` to initialize the new daily `.db` file with standard PRAGMAs and schema.
  5. Update `active_packed`.
  6. Dispatch `ControlMessage::Spawn(Box::new(BackupOneShotActor::new()))` to the supervisor.
- **Rationale**:
  - Truncating the WAL before closing prevents leaving behind uncommitted `-wal` and `-shm` sidecar files before `dump_db.sh` moves the database to `.backup/`.
  - Dispatches non-blocking channel messages to Tokio supervisor without blocking the writer thread.
- **Alternatives Considered**:
  - *Background asynchronous checkpointing during rotation*: Risks race condition where `dump_db.sh` runs `.dump` while the database connection is still active or WAL checkpoint is incomplete.

### Decision 4: Previous-Day Date Calculation for Backup
- **Choice**: Dedicated helper function `get_previous_date_components(date: DateTime<Utc>) -> (i32, u32, u32)` that subtracts 24 hours (`date - Duration::days(1)`).
- **Rationale**:
  - Correctly handles month transitions, leap years, and year-end boundaries via `chrono::Duration::days(1)`.
  - `BackupOneShotActor` can cleanly invoke `get_previous_date_components(Utc::now())` at ~00:00:01 UTC to derive the target filename `crypto_{prev_year}_{prev_month:02}_{prev_day:02}.db`.
- **Alternatives Considered**:
  - *Passing target filename through `ControlMessage`*: Would require changing the generic `ControlMessage::Spawn(Box<dyn Actor>)` interface across all crates. Keeping `BackupOneShotActor` self-contained avoids intrusive cross-crate refactoring.

### Decision 5: Background Compression Throttling in `dump_db.sh`
- **Choice**: Restrict `zstd` to 4 threads (`-T4`) and execute with low CPU/IO priority:
  ```bash
  nice -n 19 ionice -c 3 zstd -f --rm -T4 -12 -o "$FINAL_ARCHIVE" "$OUTPUT_SQL"
  ```
- **Rationale**:
  - On the 8-core RISC-V Orange Pi RV2, `zstd -T0` occupied 100% of all 8 cores during compression, risking scheduling latency for Tokio worker threads running the trading engine.
  - Throttling to 4 threads at lowest nice level (`19`) and idle I/O class (`3`) guarantees that market ingest and ONNX model inference receive 100% CPU priority.
- **Alternatives Considered**:
  - *Single-threaded compression (`-T1`)*: Safe for CPU, but dump compression on 5 GB files would take > 15 minutes. `-T4` provides the optimal trade-off (~2–3 minutes runtime while sparing 4 cores).

## Risks / Trade-offs

- **[Risk] High market volatility at 00:00:00 UTC fills the writer channel during rotation**
  → *Mitigation*: Closing the connection, truncating WAL, and opening the new database file takes < 25 ms on NVMe. With batch flushes occurring every 30 seconds or 50,000 records, the 256-slot batch channel provides minutes of buffer headroom.

- **[Risk] NTP clock step or leap second causes momentary date oscillation**
  → *Mitigation*: Rotation is guarded by comparing `current_packed != active_packed`. If an NTP step causes time to jump backwards into the same day, no action occurs. If time steps forward across midnight, rotation triggers safely.

- **[Risk] Multiple daily files accumulation consuming NVMe disk space**
  → *Mitigation*: `dump_db.sh` dumps the SQLite database to SQL, compresses it with `zstd --rm`, moves the raw `.db` to `$WORKING_DIR/.backup/`, and uploads the `.sql.zst` archive to Google Drive via `rclone`.

## Migration Plan

1. **Compilation & Unit Testing**:
   - Run `cargo test -p storage` to verify date packing, rollover math, and filename formatting across month/year boundaries.
2. **Local Integration Verification**:
   - Verify that `open_connection` creates `crypto_YYYY_MM_DD.db` in `sqlitedata/current/`.
   - Test `utils/dump_db.sh` against a mock daily database file to ensure `nice -n 19 ionice -c 3 zstd -T4` executes cleanly.
3. **Deployment**:
   - Deploy binary update to Orange Pi RV2.
   - On the next UTC midnight, verify logs for:
     - `Rotating database file to new daily partition: crypto_...`
     - Clean `PRAGMA wal_checkpoint(TRUNCATE)`
     - Successful spawn and completion of `BackupOneShotActor`.

## Open Questions

- None. The design adheres strictly to the existing actor model, PRAGMA configuration, and Option 1 filename format selected by the user.
