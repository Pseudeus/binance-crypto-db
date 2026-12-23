# sqlite-storage Specification

## REMOVED Requirements

### Requirement: ISO Weekly Database File Rotation
**Reason**: Weekly database files accumulated 18–35 GB raw data, causing excessive compression time, high I/O overhead on the Orange Pi RV2, and memory pressure during training.
**Migration**: Replaced by 24-hour daily database file rotation with files named `crypto_YYYY_MM_DD.db`.

## ADDED Requirements

### Requirement: 24-Hour Daily Database File Rotation
The persistence layer SHALL partition time-series data into daily 24-hour SQLite files named `crypto_<YEAR>_<MONTH:02>_<DAY:02>.db` based on the UTC year, month, and day. When UTC time crosses 00:00:00 midnight, the dedicated writer thread MUST commit pending writes, execute a WAL checkpoint, close the outgoing database connection, initialize the new daily database file with the standard schema and bare-metal PRAGMAs, and dispatch a backup spawn message to the supervisor.

#### Scenario: UTC midnight boundary transition
- **WHEN** UTC time crosses 00:00:00 into a new calendar day during continuous operation
- **THEN** pending writes for the outgoing day are committed, `PRAGMA wal_checkpoint(TRUNCATE)` is executed on the outgoing connection, the database connection is transitioned to `crypto_<YEAR>_<NEW_MONTH:02>_<NEW_DAY:02>.db`, and a backup actor spawn message is dispatched to the supervisor

#### Scenario: Previous day backup trigger
- **WHEN** the backup actor is spawned following midnight rotation
- **THEN** the actor targets the previous day's database file calculated as `date - Duration::days(1)` and invokes `dump_db.sh` with CPU and I/O priority throttling

## MODIFIED Requirements

### Requirement: Bare-Metal Performance PRAGMA Initialization
Every SQLite database connection opened by the persistence layer SHALL be initialized with performance-optimized PRAGMAs: `journal_mode = WAL`, `synchronous = OFF`, `cache_size = -64000` (64MB RAM), `mmap_size = 1073741824` (1GB memory mapping), `temp_store = MEMORY`, `locking_mode = EXCLUSIVE`, and `wal_autocheckpoint = 50000` (200MB threshold).

#### Scenario: Connection startup pragma application
- **WHEN** a new daily SQLite database file is created or connected
- **THEN** all specified PRAGMAs including the 50,000-page autocheckpoint limit are executed and verified before accepting write transactions

#### Scenario: Extended WAL growth without mid-session checkpointing
- **WHEN** high-frequency market event transactions write up to 200MB of data to the WAL
- **THEN** SQLite appends to the `-wal` file without triggering intermediate WAL-to-DB page copy checkpoints during active trading
