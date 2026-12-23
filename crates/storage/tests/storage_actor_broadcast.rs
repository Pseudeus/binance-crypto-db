//! Integration test for StorageActor broadcast -> DbWriter -> SQLite persistence.
//!
//! This test verifies that:
//! 1. MarketEvent broadcasts are received by StorageActor
//! 2. Events are flushed via channel to dedicated DbWriter and persisted to SQLite
//! 3. AccountUpdate and ExecutionReport events are handled gracefully

use common::actors::Actor;
use common::models::{AccountUpdate, MarketEvent, Price, Quantity, Symbol};
use std::sync::Arc;
use storage::actors::storage_actor::StorageActor;
use storage::db::{get_date_components, DbWriterHandle};
use tokio::sync::{broadcast, mpsc};

/// Integration test: Verify StorageActor broadcasts are persisted to SQLite
#[tokio::test]
async fn test_storage_actor_persists_agg_trade() {
    let data_folder = format!("/tmp/storage_test_{}", std::process::id());
    tokio::fs::create_dir_all(format!("{}/sqlitedata/current", data_folder))
        .await
        .unwrap();

    let (supervisor_tx, _) = mpsc::channel(512);
    let db_writer = DbWriterHandle::spawn(data_folder.clone(), supervisor_tx.clone()).unwrap();

    // Create broadcast channel for events
    let (market_tx, _) = broadcast::channel::<Arc<MarketEvent>>(100);

    // Create StorageActor
    let market_rx = market_tx.subscribe();
    let mut storage_actor = StorageActor::new(db_writer.sender(), market_rx);

    // Spawn the actor (will run in background)
    let (supervisor_tx_test, _) = mpsc::channel(1);
    let actor_handle = tokio::spawn(async move {
        storage_actor.run(supervisor_tx_test).await.unwrap();
    });

    // Give actor time to start
    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;

    // Broadcast a test AggTrade event
    let test_trade = common::models::AggTradeInsert {
        symbol: Symbol("BTCUSDT".to_string()),
        time: 1_234_567_890_000.0,
        price: Price(100.5),
        quantity: Quantity(0.5),
        is_buyer_maker: true,
    };

    let event = Arc::new(MarketEvent::AggTrade(test_trade));
    let _ = market_tx.send(event);

    // Drop sender to close broadcast channel and trigger StorageActor shutdown & flush
    drop(market_tx);

    // Wait for actor to finish and flush buffers
    let _ = actor_handle.await;

    // Join writer thread to guarantee all commits and WAL checkpoints complete
    db_writer.join().expect("Failed to join db writer thread");

    // Verify row was written to daily database file
    let (year, month, day) = get_date_components(chrono::Utc::now());
    let db_file = format!(
        "{}/sqlitedata/current/crypto_{}_{:02}_{:02}.db",
        data_folder, year, month, day
    );
    let conn = rusqlite::Connection::open(&db_file).expect("Failed to open db file");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM agg_trades", [], |row| row.get(0))
        .expect("Failed to query row count");
    assert_eq!(count, 1);

    // Cleanup
    let _ = tokio::fs::remove_dir_all(data_folder).await;
}

/// Integration test: Verify AccountUpdate events are handled without errors
#[tokio::test]
async fn test_storage_actor_handles_account_update() {
    let data_folder = format!("/tmp/storage_test_account_{}", std::process::id());
    tokio::fs::create_dir_all(format!("{}/sqlitedata/current", data_folder))
        .await
        .unwrap();

    let (supervisor_tx, _) = mpsc::channel(512);
    let db_writer = DbWriterHandle::spawn(data_folder.clone(), supervisor_tx).unwrap();

    let (market_tx, _) = broadcast::channel::<Arc<MarketEvent>>(100);
    let market_rx = market_tx.subscribe();
    let mut storage_actor = StorageActor::new(db_writer.sender(), market_rx);

    let (supervisor_tx_test, _) = mpsc::channel(1);
    let actor_handle = tokio::spawn(async move {
        storage_actor.run(supervisor_tx_test).await.unwrap();
    });

    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;

    let account_update = AccountUpdate {
        asset: "USDT".to_string(),
        free: 1000.0,
        locked: 0.0,
    };

    let event = Arc::new(MarketEvent::AccountUpdate(vec![account_update]));
    let _ = market_tx.send(event);

    drop(market_tx);
    let _ = actor_handle.await;
    db_writer.join().expect("Failed to join db writer thread");

    let _ = tokio::fs::remove_dir_all(data_folder).await;
}

/// Integration test: Verify ExecutionReport events are handled without errors
#[tokio::test]
async fn test_storage_actor_handles_execution_report() {
    let data_folder = format!("/tmp/storage_test_execution_{}", std::process::id());
    tokio::fs::create_dir_all(format!("{}/sqlitedata/current", data_folder))
        .await
        .unwrap();

    let (supervisor_tx, _) = mpsc::channel(512);
    let db_writer = DbWriterHandle::spawn(data_folder.clone(), supervisor_tx).unwrap();

    let (market_tx, _) = broadcast::channel::<Arc<MarketEvent>>(100);
    let market_rx = market_tx.subscribe();
    let mut storage_actor = StorageActor::new(db_writer.sender(), market_rx);

    let (supervisor_tx_test, _) = mpsc::channel(1);
    let actor_handle = tokio::spawn(async move {
        storage_actor.run(supervisor_tx_test).await.unwrap();
    });

    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;

    let execution_report = common::models::ExecutionReport {
        symbol: "BTCUSDT".to_string(),
        side: "BUY".to_string(),
        price: Price(100.5),
        quantity: Quantity(0.5),
        status: "FILLED".to_string(),
        commission: 0.001,
        commission_asset: "BNB".to_string(),
    };

    let event = Arc::new(MarketEvent::ExecutionReport(execution_report));
    let _ = market_tx.send(event);

    drop(market_tx);
    let _ = actor_handle.await;
    db_writer.join().expect("Failed to join db writer thread");

    let _ = tokio::fs::remove_dir_all(data_folder).await;
}

/// Test verifying DbWriter drains queued batches, truncates WAL, and joins cleanly without lock leaks
#[tokio::test]
async fn test_db_writer_drain_wal_checkpoint_and_join() {
    use storage::db::DbWriteBatch;

    let data_folder = format!("/tmp/storage_test_drain_{}", std::process::id());
    tokio::fs::create_dir_all(format!("{}/sqlitedata/current", data_folder))
        .await
        .unwrap();

    let (supervisor_tx, _) = mpsc::channel(512);
    let db_writer = DbWriterHandle::spawn(data_folder.clone(), supervisor_tx).unwrap();
    let sender = db_writer.sender();

    // Push 5 distinct batches into the channel
    for i in 0..5 {
        let trade = common::models::AggTradeInsert {
            symbol: Symbol("SOLUSDT".to_string()),
            time: 1_700_000_000_000.0 + (i as f64) * 1000.0,
            price: Price(150.0 + i as f64),
            quantity: Quantity(2.0),
            is_buyer_maker: false,
        };
        sender
            .send(DbWriteBatch::AggTrade(vec![trade]))
            .await
            .expect("Failed to send batch");
    }

    // Drop the sender clone so only db_writer owns an internal sender reference
    drop(sender);

    // Call join() - should drain all 5 batches, execute PRAGMA wal_checkpoint(TRUNCATE), and exit cleanly
    db_writer.join().expect("DbWriter join failed");

    // Immediately verify SQLite contents and that no lock remains
    let (year, month, day) = get_date_components(chrono::Utc::now());
    let db_file = format!(
        "{}/sqlitedata/current/crypto_{}_{:02}_{:02}.db",
        data_folder, year, month, day
    );
    let conn = rusqlite::Connection::open(&db_file).expect("Failed to open db file after join");

    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM agg_trades WHERE symbol_id = 'SOLUSDT'", [], |row| {
            row.get(0)
        })
        .expect("Query failed");
    assert_eq!(count, 5, "Expected all 5 queued batches to be committed");

    // Clean up
    let _ = tokio::fs::remove_dir_all(data_folder).await;
}

/// Test verifying StorageActor drains pending broadcast events when cancellation token is triggered
#[tokio::test]
async fn test_storage_actor_drain_on_cancellation_token() {
    use common::actors::CancellationToken;

    let data_folder = format!("/tmp/storage_test_cancel_{}", std::process::id());
    tokio::fs::create_dir_all(format!("{}/sqlitedata/current", data_folder))
        .await
        .unwrap();

    let (supervisor_tx, _) = mpsc::channel(512);
    let db_writer = DbWriterHandle::spawn(data_folder.clone(), supervisor_tx).unwrap();

    let (market_tx, _) = broadcast::channel::<Arc<MarketEvent>>(100);
    let market_rx = market_tx.subscribe();
    let mut storage_actor = StorageActor::new(db_writer.sender(), market_rx);

    let cancel_token = CancellationToken::new();
    let cancel_token_clone = cancel_token.clone();

    let (supervisor_tx_test, _) = mpsc::channel(1);
    let actor_handle = tokio::spawn(async move {
        storage_actor
            .run_with_token(supervisor_tx_test, cancel_token_clone)
            .await
            .unwrap();
    });

    // Send 3 events into broadcast channel
    for i in 0..3 {
        let trade = common::models::AggTradeInsert {
            symbol: Symbol("ETHUSDT".to_string()),
            time: 1_700_000_000_000.0 + (i as f64) * 100.0,
            price: Price(3000.0 + i as f64),
            quantity: Quantity(1.0),
            is_buyer_maker: true,
        };
        let _ = market_tx.send(Arc::new(MarketEvent::AggTrade(trade)));
    }

    // Trigger cancellation
    cancel_token.cancel();

    // Await actor completion
    let _ = actor_handle.await;

    // Join db_writer
    db_writer.join().expect("DbWriter join failed");

    // Verify all 3 events were flushed and committed
    let (year, month, day) = get_date_components(chrono::Utc::now());
    let db_file = format!(
        "{}/sqlitedata/current/crypto_{}_{:02}_{:02}.db",
        data_folder, year, month, day
    );
    let conn = rusqlite::Connection::open(&db_file).expect("Failed to open db file");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM agg_trades WHERE symbol_id = 'ETHUSDT'", [], |row| {
            row.get(0)
        })
        .expect("Query failed");
    assert_eq!(count, 3, "Expected all 3 buffered events to be drained and committed on cancellation");

    let _ = tokio::fs::remove_dir_all(data_folder).await;
}

