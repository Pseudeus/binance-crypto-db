use std::sync::Arc;
use std::time::Duration;

use common::actors::{Actor, ActorType, ControlMessage};
use common::models::MarketEvent;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use tokio::sync::{broadcast, mpsc};
use tokio::time;
use tokio_tungstenite::tungstenite::Message;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::remote::{
    AggTradeCombinedEvent, AggTradeEvent, DepthPayload, KlineDataCombinedEvent,
    OrderBookCombinedEvent, get_ws_base_url,
};
use crate::traits::RemoteResponse;

/// Actor responsible for ingesting public market data from Binance WebSockets.
///
/// Ingests:
/// - aggTrade
/// - depth5
/// - kline_1s
///
/// # Complexity
/// - **Time Complexity**: O(N) where N is the number of streams subscribed to. Parsing is O(1) per message.
/// - **Memory Complexity**: O(M) where M is the size of the symbol list.
pub struct PublicStreamActor {
    id: Uuid,
    symbols: Vec<String>,
    market_tx: broadcast::Sender<Arc<MarketEvent>>,
}

impl PublicStreamActor {
    pub fn new(symbols: &[&str], market_tx: broadcast::Sender<Arc<MarketEvent>>) -> Self {
        Self {
            id: Uuid::new_v4(),
            symbols: symbols.iter().map(|s| s.to_string()).collect(),
            market_tx,
        }
    }

    fn parse_websocket_message(json_input: &str) -> Result<MarketEvent, anyhow::Error> {
        use serde_json::Value;

        let parsed_val: Value = serde_json::from_str(json_input)?;
        let (stream_name, data_val) = if let (Some(stream), Some(data)) = (
            parsed_val.get("stream").and_then(|v| v.as_str()),
            parsed_val.get("data"),
        ) {
            (stream.to_string(), data.clone())
        } else if let Some(e) = parsed_val.get("e").and_then(|v| v.as_str()) {
            let symbol = parsed_val
                .get("s")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            let stream = match e {
                "aggTrade" => format!("{}@aggTrade", symbol),
                "depthUpdate" => format!("{}@depth5", symbol),
                "kline" => format!("{}@kline_1s", symbol),
                _ => anyhow::bail!("Unknown public stream event type: {}", e),
            };
            (stream, parsed_val.clone())
        } else {
            anyhow::bail!("Missing stream or event type in public stream message");
        };

        if stream_name.ends_with("@aggTrade") {
            let specific_data = serde_json::from_value::<AggTradeEvent>(data_val)?;
            return Ok(MarketEvent::AggTrade(
                AggTradeCombinedEvent {
                    data: specific_data,
                }
                .to_insertable()?,
            ));
        } else if stream_name.ends_with("@depth5") || stream_name.contains("@depth") {
            let specific_data = serde_json::from_value::<DepthPayload>(data_val)?;
            return Ok(MarketEvent::OrderBook(
                OrderBookCombinedEvent {
                    stream: stream_name,
                    data: specific_data,
                }
                .to_insertable()?,
            ));
        } else if stream_name.contains("@kline") {
            let specific_data = serde_json::from_value::<KlineDataCombinedEvent>(data_val)?;
            return Ok(MarketEvent::Kline(specific_data.to_insertable()?));
        } else {
            anyhow::bail!("Unknown public stream data: {}", stream_name);
        }
    }
}

impl Actor for PublicStreamActor {
    fn id(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> ActorType {
        ActorType::PublicStreamActor
    }

    fn run(
        &mut self,
        supervisor_tx: mpsc::Sender<ControlMessage>,
    ) -> BoxFuture<'_, anyhow::Result<()>> {
        self.run_with_token(supervisor_tx, common::actors::CancellationToken::new())
    }

    fn run_with_token(
        &mut self,
        supervisor_tx: mpsc::Sender<ControlMessage>,
        cancellation_token: common::actors::CancellationToken,
    ) -> BoxFuture<'_, anyhow::Result<()>> {
        let _heartbeat_handle = self.spawn_heartbeat(supervisor_tx.clone());

        let streams: Vec<String> = self
            .symbols
            .iter()
            .map(|s| {
                format!(
                    "{sl}@aggTrade/{sl}@depth5/{sl}@kline_1s",
                    sl = s.to_lowercase()
                )
            })
            .collect();

        let url = format!("{}{}", get_ws_base_url(), streams.join("/"));

        info!("PublicStreamActor connecting to: {}", url);

        Box::pin(async move {
            use futures_util::SinkExt;

            loop {
                if cancellation_token.is_cancelled() {
                    info!("PublicStreamActor exiting: cancellation requested");
                    break;
                }

                tokio::select! {
                    _ = cancellation_token.cancelled() => {
                        info!("PublicStreamActor cancelled while connecting.");
                        break;
                    }
                    connect_res = tokio_tungstenite::connect_async(&url) => {
                        match connect_res {
                            Ok((ws_stream, _)) => {
                                let (mut write, mut read) = ws_stream.split();

                                loop {
                                    tokio::select! {
                                        _ = cancellation_token.cancelled() => {
                                            info!("PublicStreamActor shutting down: sending WebSocket Close frame...");
                                            let _ = tokio::time::timeout(
                                                Duration::from_millis(1500),
                                                write.send(Message::Close(None)),
                                            ).await;
                                            return Ok(());
                                        }
                                        msg = read.next() => {
                                            match msg {
                                                Some(Ok(Message::Text(ref text))) => {
                                                    match Self::parse_websocket_message(text) {
                                                        Ok(event) => {
                                                            let _ = self.market_tx.send(Arc::new(event));
                                                        }
                                                        Err(e) => {
                                                            warn!("Parse error in PublicStreamActor: {}", e);
                                                            continue;
                                                        }
                                                    }
                                                }
                                                Some(Ok(Message::Ping(_))) => {}
                                                Some(Ok(Message::Close(_))) => break,
                                                Some(Err(e)) => {
                                                    error!("WebSocket error in PublicStreamActor: {}", e);
                                                    break;
                                                }
                                                None => break,
                                                _ => continue,
                                            }
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                error!(
                                    "PublicStreamActor connection failed: {}. Retrying in 5s...",
                                    e
                                );
                                tokio::select! {
                                    _ = cancellation_token.cancelled() => {
                                        info!("PublicStreamActor cancelled during reconnect delay.");
                                        break;
                                    }
                                    _ = time::sleep(Duration::from_secs(5)) => {}
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mock stream messages for testing PublicStreamActor parsing
    const MOCK_AGG_TRADE: &str = r#"{
        "e": "aggTrade",
        "E": 1234567890000,
        "s": "BTCUSDT",
        "t": 123456789012,
        "p": "100.00",
        "q": "0.5",
        "m": true,
        "M": true
    }"#;

    const MOCK_ORDER_BOOK: &str = r#"{
        "stream": "btcusdt@depth5",
        "data": {
            "lastUpdateId": 123456,
            "bids": [
                ["100.02", "20.0"],
                ["100.03", "15.5"]
            ],
            "asks": [
                ["100.00", "10.5"],
                ["100.01", "5.2"]
            ]
        }
    }"#;

    const MOCK_KLINE: &str = r#"{
        "e": "kline",
        "E": 1234567890000,
        "k": {
            "t": 1234567800000,
            "T": 1234567859999,
            "s": "BTCUSDT",
            "i": "1m",
            "o": "100.10",
            "c": "100.50",
            "h": "100.60",
            "l": "100.00",
            "v": "1000.0",
            "n": 100,
            "x": true,
            "q": "100500.0",
            "V": "1000.0",
            "Q": "100500.0",
            "FO": "0",
            "r": "0.10"
        }
    }"#;

    #[test]
    fn test_parse_agg_trade_websocket_message() {
        // Test parsing of aggTrade message
        let _event = PublicStreamActor::parse_websocket_message(MOCK_AGG_TRADE).unwrap();
        // If we reach here, parsing succeeded
    }

    #[test]
    fn test_parse_order_book_websocket_message() {
        // Test parsing of order book depth20@100ms message
        let _event = PublicStreamActor::parse_websocket_message(MOCK_ORDER_BOOK).unwrap();
        // If we reach here, parsing succeeded
    }

    #[test]
    fn test_parse_kline_websocket_message() {
        // Test parsing of kline message
        let _event = PublicStreamActor::parse_websocket_message(MOCK_KLINE).unwrap();
        // If we reach here, parsing succeeded
    }

    #[test]
    fn test_parse_unknown_stream_fails() {
        // Test that unknown stream types fail gracefully
        let unknown = r#"{
            "e": "unknownEvent",
            "data": "some data"
        }"#;

        let result = PublicStreamActor::parse_websocket_message(unknown);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_public_stream_actor_exits_on_cancellation() {
        use common::actors::CancellationToken;

        let (market_tx, _) = tokio::sync::broadcast::channel(10);
        let mut actor = PublicStreamActor::new(&["btcusdt"], market_tx);
        let cancel = CancellationToken::new();
        cancel.cancel(); // Pre-cancel

        let (supervisor_tx, _) = tokio::sync::mpsc::channel(1);
        let res = actor.run_with_token(supervisor_tx, cancel).await;
        assert!(res.is_ok(), "Actor should exit Ok(()) on cancellation");
    }
}
