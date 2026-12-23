# Proposal: Storage RAM Tuning & NVMe Write Optimization

## Why

The current persistence layer flushes market records to SQLite every 1.0 second or 5,000 records, while SQLite autocheckpoints its Write-Ahead Log (WAL) every 10,000 pages (~40 MB). On the Orange Pi RV2 trading appliance, this causes continuous small I/O operations and aggressive 2x write amplification (appending to `-wal` then rewriting to `.db`), causing excessive flash memory wear on the NVMe SSD while leaving over 6.5 GB of the 8 GB LPDDR4 memory pool completely underutilized. Extending RAM retention dramatically reduces disk write frequency and wear without endangering system responsiveness or trading performance.

## What Changes

1. **Coarse-Grained Application Batching (Option A)**:
   - Increase `StorageActor`'s per-buffer capacity from 5,000 to 50,000 items.
   - Extend the periodic in-memory flush interval from 1.0 second to 30.0 seconds.
2. **SQLite WAL Autocheckpoint Churn Reduction (Option B)**:
   - Increase `PRAGMA wal_autocheckpoint` from 10,000 pages (~40 MB) to 50,000 pages (~200 MB), preventing continuous page rewrites to the main database file during live trading sessions.
   - Rely on existing clean shutdown logic (`PRAGMA wal_checkpoint(TRUNCATE)`) to truncate and commit the WAL upon process termination.
3. **Linux Kernel Dirty Page Coalescing (Option C)**:
   - Provide an embedded Linux tuning script/configuration (`utils/tune_nvme_cache.sh`) targeting the Orange Pi RV2 to tune `vm.dirty_expire_centisecs` (6,000 = 60s) and `vm.dirty_writeback_centisecs` (1,500 = 15s), allowing the kernel page cache to coalesce small page writes into contiguous SSD erase-block writes.

## Capabilities

### New Capabilities
None.

### Modified Capabilities
- `sqlite-storage`: Updates requirements for dual-trigger batch persistence (buffer capacity and timeout interval) and bare-metal performance PRAGMA initialization (`wal_autocheckpoint` threshold).

## Impact

- **Hot Path Isolation**: Zero impact on the hot path (Ingestion -> Feature Engineering -> Inference -> Execution). Storage persistence is completely isolated on a dedicated OS worker thread and asynchronous Tokio actor.
- **Latency Impact**: Retains zero-copy vector ownership transfer over MPSC channels. Reducing flush frequency lowers CPU context switches and SQLite write transactions by over 90%, reducing background jitter for the async runtime.
- **RISC-V CPU/RAM Impact (8GB LPDDR4)**: Total in-memory buffering across all 15 symbols for 30 seconds requires ~15–30 MB of RAM, consuming less than 0.5% of total system memory.
- **ML / ONNX Compatibility**: No changes to feature vector representations, data schemas, or inference inputs.
- **Success Metrics**:
  - Over 90% reduction in SQLite disk write transactions.
  - Elimination of continuous WAL-to-DB page copy amplification during live operation.
  - Zero data loss on graceful shutdown via verified `CancellationToken` buffer draining.
