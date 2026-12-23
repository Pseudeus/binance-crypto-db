//! # Database Storage Layer (`crates/storage/src/db.rs`)
//!
//! Provides bare-metal, high-throughput SQLite persistence on a dedicated OS worker thread.
//! Manages connection initialization, WAL journaling, aggressive PRAGMA configurations, and
//! automated 24-hour UTC daily database rotation (`crypto_YYYY_MM_DD.db`).
//!
//! # Complexity Justification
//! This module houses the single-threaded SQLite writer loop (`run_db_writer`), connection
//! initialization with low-latency PRAGMAs, typed batch transaction routing, and UTC date
//! packing/rotation logic. Consolidating the connection lifecycle, batch transaction serialization,
//! and atomic rollover ensures that WAL truncation and connection switches occur without race
//! conditions or lock leaks across thread boundaries.

use chrono::{DateTime, Datelike, Duration, Utc};
use common::actors::ControlMessage;
use common::models::{
    AggTradeInsert, ForceOrderInsert, KlineInsert, MarkPriceInsert, OpenInterestInsert,
    OrderBookInsert,
};
use tokio::sync::mpsc;
use tracing::{error, info};

use crate::actors::backup_actor::BackupOneShotActor;
use crate::repositories::{
    AggTradeRepository, ForceOrderRepository, KlineRepository, MarkPriceRepository,
    OpenInterestRepository, OrderBookRepository, Repository,
};

#[derive(Debug)]
pub enum DbWriteBatch {
    AggTrade(Vec<AggTradeInsert>),
    OrderBook(Vec<OrderBookInsert>),
    Kline(Vec<KlineInsert>),
    MarkPrice(Vec<MarkPriceInsert>),
    OpenInterest(Vec<OpenInterestInsert>),
    ForceOrder(Vec<ForceOrderInsert>),
}

pub struct DbWriterHandle {
    tx: mpsc::Sender<DbWriteBatch>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl DbWriterHandle {
    pub fn spawn(
        data_folder: String,
        supervisor_tx: mpsc::Sender<ControlMessage>,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel(256);
        let join_handle = std::thread::Builder::new()
            .name("db-writer".to_string())
            .spawn(move || {
                run_db_writer(data_folder, supervisor_tx, rx);
            })?;
        Ok(Self {
            tx,
            join_handle: Some(join_handle),
        })
    }

    pub fn sender(&self) -> mpsc::Sender<DbWriteBatch> {
        self.tx.clone()
    }

    /// Closes the writer channel handle and blocks until the dedicated writer thread has flushed
    /// all queued batches, completed WAL truncation, and cleanly terminated.
    pub fn join(mut self) -> Result<(), Box<dyn std::any::Any + Send + 'static>> {
        drop(self.tx);
        if let Some(handle) = self.join_handle.take() {
            handle.join()?;
        }
        Ok(())
    }
}

pub fn run_db_writer(
    data_folder: String,
    supervisor_tx: mpsc::Sender<ControlMessage>,
    mut rx: mpsc::Receiver<DbWriteBatch>,
) {
    info!("Starting dedicated DbWriter worker thread...");
    let (mut conn, mut active_packed) = match open_connection(&data_folder) {
        Ok(c) => c,
        Err(e) => {
            error!("Fatal error initializing SQLite connection: {}", e);
            return;
        }
    };

    while let Some(batch) = rx.blocking_recv() {
        let current_packed = current_packed();
        if current_packed != active_packed {
            info!("Rotating database file to new daily partition (00:00:00 UTC rollover)...");
            if let Err(e) = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);") {
                error!("Failed to checkpoint WAL during daily rotation: {}", e);
            }
            drop(conn);
            match open_connection(&data_folder) {
                Ok((new_conn, new_packed)) => {
                    conn = new_conn;
                    active_packed = new_packed;

                    let backup_actor = Box::new(BackupOneShotActor::new());
                    if let Err(e) = supervisor_tx.try_send(ControlMessage::Spawn(backup_actor)) {
                        error!("Failed to request Backup Actor spawn: {}", e);
                    } else {
                        info!("Requested Backup Actor spawn via Supervisor for previous day archive");
                    }
                }
                Err(e) => {
                    error!("Failed to rotate database connection: {}", e);
                    return;
                }
            }
        }

        if let Err(e) = write_batch(&mut conn, batch) {
            error!("Failed to write batch to SQLite: {}", e);
        }
    }
    info!("DbWriter worker channel closed, flushing WAL checkpoint...");
    if let Err(e) = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);") {
        error!("Failed to execute WAL checkpoint TRUNCATE on shutdown: {}", e);
    } else {
        info!("WAL checkpoint TRUNCATE completed successfully.");
    }
    drop(conn);
    info!("DbWriter worker thread exiting cleanly.");
}

/// Opens (or creates) the daily SQLite database file `crypto_YYYY_MM_DD.db` in `sqlitedata/current/`
/// and initializes high-performance PRAGMAs and database schema.
///
/// # Complexity Analysis
/// - Time Complexity: O(1) path formatting, filesystem stat/open, and schema migration execution.
/// - Space Complexity: O(1) in-memory connection handle and configured page cache.
pub fn open_connection(data_folder: &str) -> anyhow::Result<(rusqlite::Connection, u32)> {
    let current_db_path = format!("{}/sqlitedata/current", data_folder);
    std::fs::create_dir_all(&current_db_path)?;

    let (year, month, day) = get_date_components(Utc::now());
    let db_filename = format!("{}/crypto_{}_{:02}_{:02}.db", current_db_path, year, month, day);

    let conn = rusqlite::Connection::open(&db_filename)?;

    // Bare-metal PRAGMA optimizations for high-throughput write performance
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = OFF;
        PRAGMA cache_size = -64000;
        PRAGMA mmap_size = 1073741824;
        PRAGMA temp_store = MEMORY;
        PRAGMA locking_mode = EXCLUSIVE;
        PRAGMA wal_autocheckpoint = 50000;
        "#,
    )?;

    let schema = include_str!("../migrations/schema.sql");
    conn.execute_batch(schema)?;

    let packed = pack_date(year, month, day);
    Ok((conn, packed))
}

fn write_batch(conn: &mut rusqlite::Connection, batch: DbWriteBatch) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    match batch {
        DbWriteBatch::AggTrade(trades) => {
            AggTradeRepository::insert_batch(&tx, &trades)?;
        }
        DbWriteBatch::OrderBook(books) => {
            OrderBookRepository::insert_batch(&tx, &books)?;
        }
        DbWriteBatch::Kline(klines) => {
            KlineRepository::insert_batch(&tx, &klines)?;
        }
        DbWriteBatch::MarkPrice(prices) => {
            MarkPriceRepository::insert_batch(&tx, &prices)?;
        }
        DbWriteBatch::OpenInterest(interests) => {
            OpenInterestRepository::insert_batch(&tx, &interests)?;
        }
        DbWriteBatch::ForceOrder(orders) => {
            ForceOrderRepository::insert_batch(&tx, &orders)?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Packs year, month, and day into a single monotonic integer `YYYYMMDD`.
///
/// # Complexity Analysis
/// - Time Complexity: O(1) arithmetic operations.
/// - Space Complexity: O(1).
#[inline]
pub fn pack_date(year: i32, month: u32, day: u32) -> u32 {
    (year as u32) * 10_000 + month * 100 + day
}

/// Returns the current packed UTC date representation `YYYYMMDD`.
///
/// # Complexity Analysis
/// - Time Complexity: O(1).
/// - Space Complexity: O(1).
#[inline]
pub fn current_packed() -> u32 {
    let (year, month, day) = get_date_components(Utc::now());
    pack_date(year, month, day)
}

/// Decomposes a UTC timestamp into its `(year, month, day)` calendar components.
///
/// # Complexity Analysis
/// - Time Complexity: O(1).
/// - Space Complexity: O(1).
#[inline]
pub fn get_date_components(date: DateTime<Utc>) -> (i32, u32, u32) {
    (date.year(), date.month(), date.day())
}

/// Returns the `(year, month, day)` calendar components for the preceding day (24 hours prior).
///
/// # Complexity Analysis
/// - Time Complexity: O(1) date subtraction via `chrono::Duration::days(1)`.
/// - Space Complexity: O(1).
#[inline]
pub fn get_previous_date_components(date: DateTime<Utc>) -> (i32, u32, u32) {
    let prev = date - Duration::days(1);
    get_date_components(prev)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn test_date_packing_and_components() {
        let dt = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap();
        let (year, month, day) = get_date_components(dt);
        assert_eq!(year, 2026);
        assert_eq!(month, 10);
        assert_eq!(day, 1);

        let packed = pack_date(year, month, day);
        assert_eq!(packed, 20261001);
    }

    #[test]
    fn test_daily_rollover_trigger_condition() {
        let yesterday = Utc.with_ymd_and_hms(2026, 9, 30, 23, 59, 59).unwrap();
        let (y1, m1, d1) = get_date_components(yesterday);
        let active_packed = pack_date(y1, m1, d1);

        let midnight = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap();
        let (y2, m2, d2) = get_date_components(midnight);
        let current_packed = pack_date(y2, m2, d2);

        assert_ne!(
            active_packed, current_packed,
            "Midnight rollover MUST produce differing packed values to trigger rotation"
        );
        assert_eq!(active_packed, 20260930);
        assert_eq!(current_packed, 20261001);
    }

    #[test]
    fn test_previous_day_calculation_across_boundaries() {
        // Month boundary: March 1, 2025 -> Feb 28 (non-leap year)
        let dt_mar1 = Utc.with_ymd_and_hms(2025, 3, 1, 0, 0, 0).unwrap();
        let (y, m, d) = get_previous_date_components(dt_mar1);
        assert_eq!((y, m, d), (2025, 2, 28));

        // Leap year: March 1, 2024 -> Feb 29 (leap year)
        let dt_leap = Utc.with_ymd_and_hms(2024, 3, 1, 0, 0, 0).unwrap();
        let (y, m, d) = get_previous_date_components(dt_leap);
        assert_eq!((y, m, d), (2024, 2, 29));

        // Year boundary: Jan 1, 2026 -> Dec 31, 2025
        let dt_jan1 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let (y, m, d) = get_previous_date_components(dt_jan1);
        assert_eq!((y, m, d), (2025, 12, 31));
    }

    #[test]
    fn test_open_connection_daily_naming_pragmas_and_schema() {
        let temp_dir =
            std::env::temp_dir().join(format!("rusqlite_daily_test_{}", std::process::id()));
        let temp_path = temp_dir.to_str().unwrap();

        let (conn, packed) = open_connection(temp_path).expect("Failed to open connection");
        assert!(packed >= 20240101);

        // Verify daily filename pattern exists in sqlitedata/current/
        let current_dir = temp_dir.join("sqlitedata/current");
        let entries: Vec<_> = std::fs::read_dir(&current_dir)
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();

        assert!(
            entries
                .iter()
                .any(|name| name.starts_with("crypto_") && name.ends_with(".db")),
            "Expected daily database file in current directory, found: {:?}",
            entries
        );

        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .expect("Failed to query journal_mode");
        assert_eq!(journal_mode.to_lowercase(), "wal");

        let sync_mode: i32 = conn
            .query_row("PRAGMA synchronous;", [], |row| row.get(0))
            .expect("Failed to query synchronous");
        assert_eq!(sync_mode, 0); // 0 = OFF

        let wal_autocheckpoint: i32 = conn
            .query_row("PRAGMA wal_autocheckpoint;", [], |row| row.get(0))
            .expect("Failed to query wal_autocheckpoint");
        assert_eq!(wal_autocheckpoint, 50000);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
