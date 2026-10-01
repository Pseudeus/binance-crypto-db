# sqlite-storage Specification

## MODIFIED Requirements

### Requirement: Dedicated Single-Thread Writer Isolation
All SQLite write transactions SHALL execute exclusively on a dedicated OS background worker thread owning the SQLite connection. The writer handle SHALL retain ownership of the background thread's `JoinHandle` to guarantee completion upon shutdown. Communication between asynchronous Tokio actors and the writer thread MUST use bounded message channels transferring vector ownership with zero cross-thread database locking or Tokio worker thread starvation.

#### Scenario: Tokio non-blocking dispatch
- **WHEN** market event streams experience high-frequency bursts exceeding 50,000 records per second
- **THEN** the Tokio async tasks append events to local buffers and dispatch batches over channel without spawning tasks per event or stalling the async scheduler

#### Scenario: Transaction serialization
- **WHEN** multiple event types (e.g. trade and order book batches) are ready for persistence simultaneously
- **THEN** the dedicated writer processes each batch sequentially in its own transaction without encountering `SQLITE_BUSY` errors

## ADDED Requirements

### Requirement: SQLite Shutdown WAL Checkpoint & Thread Join
When the message channel to the dedicated writer is closed, the writer thread SHALL process all remaining queued batches, commit final transactions, execute `PRAGMA wal_checkpoint(TRUNCATE)` to flush the WAL to disk, close the SQLite database connection, and exit cleanly. The caller SHALL be able to join the worker thread before terminating the process.

#### Scenario: Drain to channel EOF
- **WHEN** all channel senders to `DbWriterHandle` are dropped
- **THEN** the worker thread receives `None`, flushes pending transactions to disk, executes a WAL checkpoint with TRUNCATE, and terminates cleanly

#### Scenario: Worker thread join
- **WHEN** `DbWriterHandle::join` is called during process shutdown
- **THEN** the calling thread blocks until the worker thread has completely exited, ensuring zero uncommitted writes or lock leaks
