# sqlite-storage Specification

## MODIFIED Requirements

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

### Requirement: Bare-Metal Performance PRAGMA Initialization
Every SQLite database connection opened by the persistence layer SHALL be initialized with performance-optimized PRAGMAs: `journal_mode = WAL`, `synchronous = OFF`, `cache_size = -64000` (64MB RAM), `mmap_size = 1073741824` (1GB memory mapping), `temp_store = MEMORY`, `locking_mode = EXCLUSIVE`, and `wal_autocheckpoint = 50000` (200MB threshold).

#### Scenario: Connection startup pragma application
- **WHEN** a new weekly SQLite database file is created or connected
- **THEN** all specified PRAGMAs including the 50,000-page autocheckpoint limit are executed and verified before accepting write transactions

#### Scenario: Extended WAL growth without mid-session checkpointing
- **WHEN** high-frequency market event transactions write up to 200MB of data to the WAL
- **THEN** SQLite appends to the `-wal` file without triggering intermediate WAL-to-DB page copy checkpoints during active trading
