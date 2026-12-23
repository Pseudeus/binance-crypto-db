use dotenvy::dotenv;
use mimalloc::MiMalloc;
use std::{env, sync::Arc};
use storage::db::DbWriterHandle;
use tokio::sync::broadcast;
use tracing::{debug, error, info};

use common::actors::ActorType;
use common::logger;
use market_data::services::futures_stream_service::FuturesStreamActor;
use market_data::services::public_stream_service::PublicStreamActor;
use storage::actors::storage_actor::StorageActor;

use crate::actors::supervisor::Supervisor;

mod actors;
mod services;

const SYMBOLS: &[&str; 15] = &[
    // Core (7)
    "btcusdt", "ethusdt", "bnbusdt", "solusdt", "avaxusdt", "nearusdt", "polusdt",
    // Alpha (5)
    "dogeusdt", "shibusdt", "pepeusdt", "wifiusdt", "bonkusdt", // Macro (3)
    "xrpusdt", "adausdt", "dotusdt",
];

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    logger::setup_logger();
    dotenv().ok();
    debug!("System starting up...");

    let mut supervisor = Supervisor::new();
    let supervisor_tx = supervisor.sender();

    let data_folder = env::var("WORKDIR")?;
    let db_writer = DbWriterHandle::spawn(data_folder, supervisor_tx)?;

    let (market_tx, _) = broadcast::channel::<Arc<common::models::MarketEvent>>(10_000);

    // --- Specialized Ingestion Actors ---
    let tx_for_public = market_tx.clone();
    supervisor.register_actor(
        ActorType::PublicStreamActor,
        Box::new(move || Box::new(PublicStreamActor::new(SYMBOLS, tx_for_public.clone()))),
    );

    // let tx_for_user = market_tx.clone();
    // supervisor.register_actor(
    //     ActorType::UserStreamActor,
    //     Box::new(move || Box::new(UserStreamActor::new(tx_for_user.clone()))),
    // );

    let tx_for_futures = market_tx.clone();
    supervisor.register_actor(
        ActorType::FuturesStreamActor,
        Box::new(move || Box::new(FuturesStreamActor::new(SYMBOLS, tx_for_futures.clone()))),
    );

    // --- Centralized Storage Actor ---
    let db_sender = db_writer.sender();
    let rx_for_storage = market_tx.subscribe();
    supervisor.register_actor(
        ActorType::StorageActor,
        Box::new(move || {
            Box::new(StorageActor::new(
                db_sender.clone(),
                rx_for_storage.resubscribe(),
            ))
        }),
    );

    // AI/Strategy & Execution Setup
    // let (exec_tx, _) = broadcast::channel::<common::models::TradeSignal>(100);
    let (notify_tx, _) = broadcast::channel::<String>(100);

    // let model_path = env::var("MODEL_PATH").unwrap_or_else(|_| "models/strategy.onnx".to_string());

    // let exec_rx_for_svc = exec_tx.clone();
    // supervisor.register_actor(
    //     ActorType::ExecutionActor,
    //     Box::new(move || {
    //         Box::new(services::execution_service::ExecutionService::new(
    //             exec_rx_for_svc.subscribe(),
    //         ))
    //     }),
    // );

    // let market_rx_for_strat = market_tx.clone();
    // let exec_tx_for_strat = exec_tx.clone();
    // let notify_tx_for_strat = notify_tx.clone();
    // let model_path_strat = model_path.clone();

    // let commission_provider = Arc::new(
    //     services::commission_provider::BinanceCommissionProvider::new(
    //         market_data::remote::BinanceClient::new(),
    //     ),
    // );
    // supervisor.register_actor(
    //     ActorType::StrategyActor,
    //     Box::new(move || {
    //         Box::new(
    //             strategy::services::strategy_service::StrategyService::try_new(
    //                 SYMBOLS,
    //                 100,
    //                 &model_path_strat,
    //                 market_rx_for_strat.subscribe(),
    //             )
    //             .expect("Failed to initialize StrategyService indicators")
    //             .with_commission_provider(commission_provider.clone())
    //             .with_notifier(notify_tx_for_strat.clone())
    //             .with_executor(exec_tx_for_strat.clone()),
    //         )
    //     }),
    // );

    let telegram_rx = notify_tx.subscribe();
    supervisor.register_actor(
        ActorType::Dynamic,
        Box::new(move || {
            Box::new(services::telegram_service::TelegramService::new(
                telegram_rx.resubscribe(),
            ))
        }),
    );

    supervisor.start().await;
    drop(supervisor);

    info!("Supervisor stopped. Awaiting DbWriter persistence completion and WAL truncation...");
    if let Err(e) = db_writer.join() {
        error!("Error joining DbWriter thread: {:?}", e);
    } else {
        info!("DbWriter thread joined cleanly. Database persistence complete.");
    }
    info!("Graceful shutdown complete. Exiting.");
    Ok(())
}
