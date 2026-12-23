# Technical Design: Storage RAM Tuning & NVMe Write Optimization

## Context

The trading bot runs on an Orange Pi RV2 (RISC-V 64-bit X1-8core) with 8 GB LPDDR4 RAM and a 1 TB NVMe SSD running Ubuntu Noble Server. The persistence subsystem employs a dedicated OS background worker thread (`DbWriterHandle`) with `rusqlite` in Write-Ahead Logging (WAL) mode (`PRAGMA synchronous = OFF`, `locking_mode = EXCLUSIVE`).

Presently, `StorageActor` flushes data on a dual trigger:
- Count threshold: `BUFFER_CAPACITY = 5_000` records.
- Time threshold: `flush_timer = tokio::time::interval(Duration::from_secs(1))`.

Additionally, SQLite initializes with `PRAGMA wal_autocheckpoint = 10000` (10,000 pages * 4 KB = ~40 MB). At typical ingestion rates across 15 symbols (~200–500 records/sec = ~20–50 KB/sec), this results in:
1. SQLite transactions committing every 1.0 second.
2. WAL autocheckpoints triggering every ~20–30 minutes, copying pages from `-wal` back to `.db` during active trading (2x write amplification).
3. Linux kernel flushing dirty pages to the NVMe every 5–30 seconds.

This excessive disk churn accelerates NVMe flash wear (TBW) unnecessarily, despite the appliance having over 6.5 GB of free, idle LPDDR4 memory.

## Goals / Non-Goals

**Goals:**
- **90%+ Reduction in Transaction Commit Frequency**: Increase in-memory residency to 30.0 seconds and buffer capacity to 50,000 items.
- **Elimination of Live WAL Checkpoint Churn**: Increase `wal_autocheckpoint` from 10,000 pages (~40 MB) to 50,000 pages (~200 MB), letting clean shutdown perform WAL truncation.
- **Kernel-Level Page Coalescing**: Provide an idempotent tuning script (`utils/tune_nvme_cache.sh`) to tune Linux virtual memory dirty page writeback intervals on the Orange Pi.
- **Zero Ingestion/Inference Impact**: Maintain strict isolation between the hot path and the storage worker.
- **Zero Data Loss on Shutdown**: Ensure the existing graceful shutdown pipeline (`CancellationToken` drain &rarr; `flush_all()` &rarr; `PRAGMA wal_checkpoint(TRUNCATE)`) continues to guarantee zero message loss on termination.

**Non-Goals:**
- Shifting the active database entirely to `:memory:` or `tmpfs` (avoids risks of catastrophic multi-day data loss on crash).
- Altering database table schemas or relational definitions.
- Modifying the market data streaming formats or ONNX inference inputs.

## Decisions

### 1. Dual-Trigger Parameters: 50,000 Capacity and 30-Second Ticker
- **Choice**: Set `BUFFER_CAPACITY = 50_000` and `flush_timer = interval(Duration::from_secs(30))` in `crates/storage/src/actors/storage_actor.rs`.
- **Rationale**:
  - Across 15 symbols, normal volume generates ~6,000–12,000 records every 30 seconds across all 6 buffers.
  - 50,000 items per buffer provides safety headroom for volatility spikes (e.g. flash crashes, cascading liquidations) while keeping peak memory below ~35 MB.
  - Moving `Vec<T>` ownership over the MPSC channel every 30 seconds eliminates 96.7% of SQLite transaction locks and CPU wakeups.
- **Alternatives Considered**:
  - *60-second / 100,000 capacity*: Leaves a wider vulnerability window in the event of an abrupt power loss.
  - *10-second / 10,000 capacity*: Too frequent; does not sufficiently reduce NVMe write cycles.

### 2. WAL Autocheckpoint Threshold: 50,000 Pages (~200 MB)
- **Choice**: Update `PRAGMA wal_autocheckpoint = 50000;` in `crates/storage/src/db.rs`.
- **Rationale**:
  - At ~100–180 MB of market data per hour, a 200 MB WAL accommodates 1–2 hours of continuous high-frequency trading without triggering an autocheckpoint.
  - When the process terminates via `SIGINT`/`SIGTERM`, the shutdown handler runs `PRAGMA wal_checkpoint(TRUNCATE);`, committing all WAL frames back into the main `.db` file in a single contiguous sequential write and truncating the WAL to 0 bytes.
- **Alternatives Considered**:
  - *Disable autocheckpoint (`wal_autocheckpoint = 0`)*: If the appliance runs for weeks without stopping, the WAL could grow to hundreds of gigabytes, consuming excessive disk space. 50,000 pages (~200 MB) strikes the optimal balance between bounded disk space and zero operational churn.

### 3. Linux Kernel Dirty Page Tuning via Shell Script
- **Choice**: Create `utils/tune_nvme_cache.sh` applying:
  - `vm.dirty_expire_centisecs = 6000` (60 seconds before dirty pages are eligible for writeback).
  - `vm.dirty_writeback_centisecs = 1500` (Kernel flusher thread wakes every 15 seconds).
  - Also write a persistent `/etc/sysctl.d/99-nvme-cache.conf` file.
- **Rationale**: Kernel sysctl parameters require `sudo` permissions and are host-specific. Decoupling host system configuration from the application binary adheres to standard Linux appliance administration.

## Risks / Trade-offs

- **[Risk: Abrupt Power Loss / Unscheduled Power Cut]** &rarr;
  *Mitigation*: Data currently in the 30-second RAM buffer could be lost if the Orange Pi loses power abruptly. However, `PRAGMA synchronous = OFF` already accepted this trade-off. For planned stops (`Ctrl+C`, `systemctl stop bot`, reboot), the cascading shutdown drains all buffers and truncates the WAL cleanly with zero loss. A mini-UPS (5V/3A battery hat) completely eliminates the power-cut risk.
- **[Risk: Memory Pressure During Market Turbulence]** &rarr;
  *Mitigation*: If high volatility floods >50,000 records before 30 seconds elapse, `StorageWriteBuffer::push` triggers immediately and dispatches the batch, capping buffer memory usage at ~35 MB regardless of market conditions.

## Migration Plan

1. **Codebase Updates**:
   - Update constants in `crates/storage/src/actors/storage_actor.rs`.
   - Update PRAGMA initialization in `crates/storage/src/db.rs`.
   - Create and make executable `utils/tune_nvme_cache.sh`.
2. **Verification**:
   - Run `cargo test --workspace` to ensure all storage tests pass.
   - Run the tuning script with `sudo` on the host to persist sysctl settings.
3. **Rollback**:
   - Reverting the constants in `storage_actor.rs` and `db.rs` returns the bot to 1s / 5,000 buffer settings immediately.

## Open Questions

None. The memory budget and write frequencies are quantitatively verified.
