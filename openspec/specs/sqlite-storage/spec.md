# sqlite-storage Specification

## Purpose

High-throughput, append-only SQLite persistence layer providing asynchronous batching, dedicated single-threaded writer execution, and 24-hour UTC daily database rotation for market time-series data.

## Requirements

### Requirement: Asynchronous Dual-Trigger Batch Persistence
The persistence layer SHALL buffer incoming market events in memory and commit them to SQLite in bulk transactions. A flush MUST occur whenever a buffer reaches its configured capacity threshold (50,000 records) OR when a 30.0-second interval has elapsed since the earliest buffered record, whichever occurs first.

#### Scenario: Capacity threshold reached
- **WHEN** the number of buffered events of a specific event type reaches the configured capacity limit of 50,000 records
- **THEN** the persistence layer flushes the entire batch to SQLite within a single transaction without blocking subsequent incoming events

#### Scenario: Interval timeout flush
- **WHEN** the buffer has uncommitted records and the 30.0-second timer elapses before the capacity limit is reached
- **THEN** the persistence layer flushes all currently buffered records to SQLite within a single transaction

#### Scenario: Clean shutdown flush
- **WHEN** the storage service receives a termination signal or broadcast channel closure
- **THEN** all remaining buffered events across all market data types are committed to SQLite before the service exits

### Requirement: Dedicated Single-Thread Writer Isolation
All SQLite write transactions SHALL execute exclusively on a dedicated OS background worker thread owning the SQLite connection. The writer handle SHALL retain ownership of the background thread's `JoinHandle` to guarantee completion upon shutdown. Communication between asynchronous Tokio actors and the writer thread MUST use bounded message channels transferring vector ownership with zero cross-thread database locking or Tokio worker thread starvation.

#### Scenario: Tokio non-blocking dispatch
- **WHEN** market event streams experience high-frequency bursts exceeding 50,000 records per second
- **THEN** the Tokio async tasks append events to local buffers and dispatch batches over channel without spawning tasks per event or stalling the async scheduler

#### Scenario: Transaction serialization
- **WHEN** multiple event types (e.g. trade and order book batches) are ready for persistence simultaneously
- **THEN** the dedicated writer processes each batch sequentially in its own transaction without encountering `SQLITE_BUSY` errors

### Requirement: SQLite Shutdown WAL Checkpoint & Thread Join
When the message channel to the dedicated writer is closed, the writer thread SHALL process all remaining queued batches, commit final transactions, execute `PRAGMA wal_checkpoint(TRUNCATE)` to flush the WAL to disk, close the SQLite database connection, and exit cleanly. The caller SHALL be able to join the worker thread before terminating the process.

#### Scenario: Drain to channel EOF
- **WHEN** all channel senders to `DbWriterHandle` are dropped
- **THEN** the worker thread receives `None`, flushes pending transactions to disk, executes a WAL checkpoint with TRUNCATE, and terminates cleanly

#### Scenario: Worker thread join
- **WHEN** `DbWriterHandle::join` is called during process shutdown
- **THEN** the calling thread blocks until the worker thread has completely exited, ensuring zero uncommitted writes or lock leaks

### Requirement: Bare-Metal Performance PRAGMA Initialization
Every SQLite database connection opened by the persistence layer SHALL be initialized with performance-optimized PRAGMAs: `journal_mode = WAL`, `synchronous = OFF`, `cache_size = -64000` (64MB RAM), `mmap_size = 1073741824` (1GB memory mapping), `temp_store = MEMORY`, `locking_mode = EXCLUSIVE`, and `wal_autocheckpoint = 50000` (200MB threshold).

#### Scenario: Connection startup pragma application
- **WHEN** a new daily SQLite database file is created or connected
- **THEN** all specified PRAGMAs including the 50,000-page autocheckpoint limit are executed and verified before accepting write transactions

#### Scenario: Extended WAL growth without mid-session checkpointing
- **WHEN** high-frequency market event transactions write up to 200MB of data to the WAL
- **THEN** SQLite appends to the `-wal` file without triggering intermediate WAL-to-DB page copy checkpoints during active trading

### Requirement: 24-Hour Daily Database File Rotation
The persistence layer SHALL partition time-series data into daily 24-hour SQLite files named `crypto_<YEAR>_<MONTH:02>_<DAY:02>.db` based on the UTC year, month, and day. When UTC time crosses 00:00:00 midnight, the dedicated writer thread MUST commit pending writes, execute a WAL checkpoint, close the outgoing database connection, initialize the new daily database file with the standard schema and bare-metal PRAGMAs, and dispatch a backup spawn message to the supervisor.

#### Scenario: UTC midnight boundary transition
- **WHEN** UTC time crosses 00:00:00 into a new calendar day during continuous operation
- **THEN** pending writes for the outgoing day are committed, `PRAGMA wal_checkpoint(TRUNCATE)` is executed on the outgoing connection, the database connection is transitioned to `crypto_<YEAR>_<NEW_MONTH:02>_<NEW_DAY:02>.db`, and a backup actor spawn message is dispatched to the supervisor

#### Scenario: Previous day backup trigger
- **WHEN** the backup actor is spawned following midnight rotation
- **THEN** the actor targets the previous day's database file calculated as `date - Duration::days(1)` and invokes `dump_db.sh` with CPU and I/O priority throttling
