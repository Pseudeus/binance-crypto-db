use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::{sync::mpsc, task::JoinHandle};
pub use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActorType {
    AggTradeActor,
    KlinesActor,
    OrderBookActor,
    GatewayActor,
    PublicStreamActor,
    UserStreamActor,
    FuturesStreamActor,
    MarkPriceActor,
    ForceOrderActor,
    OpenInterestActor,
    StrategyActor,
    ExecutionActor,
    StorageActor,
    Dynamic,
}

/// Messages sent from Actors to the Supervisor
pub enum ControlMessage {
    Spawn(Box<dyn Actor + Send + Sync>),
    Heartbeat(Uuid),
    Shutdown(Uuid),
    Error(Uuid, String),
}

impl std::fmt::Debug for ControlMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(_) => write!(f, "Spawn(Box<dyn Actor>)"),
            Self::Heartbeat(actor_type) => write!(f, "Heartbeat({:?})", actor_type),
            Self::Shutdown(actor_type) => write!(f, "Shutdown({:?})", actor_type),
            Self::Error(actor_type, err) => write!(f, "Error({:?}, {})", actor_type, err),
        }
    }
}

/// The trait that all restartable services must implement
pub trait Actor: Send + Sync {
    /// The unique name of the actor (e.g., "AggTrade")
    fn name(&self) -> ActorType;

    fn id(&self) -> Uuid;

    /// The main loop of the actor.
    /// It must periodically send `ControlMessage::Heartbeat` to the supervisor.
    fn run(
        &mut self,
        supervisor_tx: mpsc::Sender<ControlMessage>,
    ) -> BoxFuture<'_, anyhow::Result<()>>;

    /// Main loop of the actor with explicit cancellation token support.
    ///
    /// Default implementation delegates to `run` for backward compatibility.
    fn run_with_token(
        &mut self,
        supervisor_tx: mpsc::Sender<ControlMessage>,
        _cancellation_token: CancellationToken,
    ) -> BoxFuture<'_, anyhow::Result<()>> {
        self.run(supervisor_tx)
    }

    fn spawn_heartbeat(&self, supervisor_tx: mpsc::Sender<ControlMessage>) -> JoinHandle<()> {
        let id = self.id();
        tokio::spawn(async move {
            loop {
                if supervisor_tx
                    .send(ControlMessage::Heartbeat(id))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_cancellation_token_hierarchy() {
        let root_token = CancellationToken::new();
        let child_token = root_token.child_token();

        assert!(!child_token.is_cancelled());
        root_token.cancel();
        assert!(child_token.is_cancelled());
    }

    #[tokio::test]
    async fn test_child_cancellation_isolation() {
        let root_token = CancellationToken::new();
        let child_token = root_token.child_token();

        child_token.cancel();
        assert!(child_token.is_cancelled());
        assert!(!root_token.is_cancelled(), "Parent should not be cancelled by child");
    }
}
