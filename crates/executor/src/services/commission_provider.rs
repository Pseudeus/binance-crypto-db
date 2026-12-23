use futures_util::future::BoxFuture;
use market_data::remote::BinanceClient;
use strategy::services::balance_store::{CommissionProvider, CommissionRates};

/// Adapter bridging `market_data::remote::BinanceClient` to `strategy`'s
/// `CommissionProvider` trait so `strategy` stays decoupled from exchange HTTP code.
pub struct BinanceCommissionProvider {
    client: BinanceClient,
}

impl BinanceCommissionProvider {
    pub fn new(client: BinanceClient) -> Self {
        Self { client }
    }
}

impl CommissionProvider for BinanceCommissionProvider {
    fn fetch_commissions(&self) -> BoxFuture<'_, anyhow::Result<CommissionRates>> {
        Box::pin(async move {
            let info = self
                .client
                .get_account()
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))?;
            Ok(CommissionRates {
                maker_bps: info.maker_commission,
                taker_bps: info.taker_commission,
            })
        })
    }
}
