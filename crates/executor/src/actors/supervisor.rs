use std::{collections::HashMap, time::Duration};
use tracing::{error, info, warn};

use common::actors::CancellationToken;
use tokio::{
    sync::mpsc,
    task::JoinHandle,
    time::{self, Instant},
};
use uuid::Uuid;

#[cfg(unix)]
use tokio::signal::unix::{signal, SignalKind};

use crate::actors::{Actor, ActorType, ControlMessage};

pub struct Supervisor {
    actor_factories: HashMap<ActorType, Box<dyn Fn() -> Box<dyn Actor> + Send + Sync>>,
    pulses: HashMap<Uuid, Instant>,
    handles: HashMap<Uuid, JoinHandle<()>>,
    actor_types: HashMap<Uuid, ActorType>,
    tx: mpsc::Sender<ControlMessage>,
    rx: Option<mpsc::Receiver<ControlMessage>>,
    cancellation_token: CancellationToken,
}

impl Supervisor {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel(512);
        Self {
            actor_factories: HashMap::new(),
            pulses: HashMap::new(),
            handles: HashMap::new(),
            actor_types: HashMap::new(),
            tx,
            rx: Some(rx),
            cancellation_token: CancellationToken::new(),
        }
    }

    pub fn sender(&self) -> mpsc::Sender<ControlMessage> {
        self.tx.clone()
    }

    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancellation_token.clone()
    }

    pub fn register_actor(
        &mut self,
        actor_type: ActorType,
        factory: Box<dyn Fn() -> Box<dyn Actor> + Send + Sync>,
    ) {
        self.actor_factories.insert(actor_type, factory);
    }

    fn initialize_actors(&mut self, supervisor_tx: mpsc::Sender<ControlMessage>) {
        let actors: Vec<(ActorType, Box<dyn Actor>)> = self
            .actor_factories
            .iter()
            .map(|f| (f.0.clone(), f.1()))
            .collect();

        actors.into_iter().for_each(|(actor, factory)| {
            self.spawn_actor(factory, actor, supervisor_tx.clone());
        });
    }

    pub async fn start(&mut self) {
        let mut check_interval = time::interval(Duration::from_secs(1));
        let timeout_duration = Duration::from_secs(3);

        let supervisor_tx = self.tx.clone();
        let mut supervisor_rx = self.rx.take().expect("Supervisor started twice");
        self.initialize_actors(supervisor_tx.clone());

        #[cfg(unix)]
        let mut sigterm_stream = match signal(SignalKind::terminate()) {
            Ok(s) => Some(s),
            Err(e) => {
                error!("Failed to register SIGTERM listener: {}", e);
                None
            }
        };

        loop {
            tokio::select! {
                // OS Termination signals
                _ = tokio::signal::ctrl_c() => {
                    info!("SIGINT (Ctrl+C) received. Initiating graceful shutdown...");
                    break;
                }
                _ = async {
                    #[cfg(unix)]
                    if let Some(ref mut stream) = sigterm_stream {
                        stream.recv().await;
                    } else {
                        futures_util::future::pending::<()>().await;
                    }
                    #[cfg(not(unix))]
                    futures_util::future::pending::<()>().await;
                } => {
                    info!("SIGTERM received. Initiating graceful shutdown...");
                    break;
                }
                _ = self.cancellation_token.cancelled() => {
                    info!("Root cancellation token triggered. Initiating graceful shutdown...");
                    break;
                }

                Some(msg) = supervisor_rx.recv() => {
                    match msg {
                        ControlMessage::Spawn(actor) => {
                            info!("Spawning dynamic actor: {:?}", actor.id());
                            let tx = supervisor_tx.clone();
                            self.spawn_actor(actor, ActorType::Dynamic, tx);
                        },
                        ControlMessage::Heartbeat(actor_id) => {
                            self.pulses.insert(actor_id, Instant::now());
                        }
                        ControlMessage::Shutdown(actor_id) => {
                            warn!("{:?} is shutting down gracefully.", actor_id);
                            self.pulses.remove(&actor_id);
                            self.actor_types.remove(&actor_id);
                            if let Some(handle) = self.handles.remove(&actor_id) {
                                handle.abort();
                            }
                        },
                        ControlMessage::Error(actor_id, error_msg) => {
                            error!("Actor {:?} reported error: {}", actor_id, error_msg);
                            self.pulses.insert(actor_id, Instant::now());
                        },
                    }
                }

                _ = check_interval.tick() => {
                    let dead_timeout = Instant::now() - timeout_duration;

                    let mut dead_actors = Vec::new();

                    for (key, &value) in self.pulses.iter() {
                        if value < dead_timeout {
                            warn!("{:?} is unresponsive!", key);
                            dead_actors.push(key.clone());
                            if let Some(handle) = self.handles.get(key) {
                                handle.abort();
                            }
                        }
                    }

                    dead_actors.into_iter().for_each(|invalid_id| {
                        let actor_t = self.actor_types[&invalid_id];
                        if self.actor_factories.contains_key(&actor_t) {
                            info!("Restarting actor type {:?} (old id: {:?}", actor_t, invalid_id);
                            let new_actor = self.actor_factories[&actor_t]();
                            self.spawn_actor(new_actor, actor_t, supervisor_tx.clone());
                        } else {
                            warn!("Dynamic actor {:?} died and will not be restarted.", invalid_id);
                        }
                        self.pulses.remove(&invalid_id);
                        self.handles.remove(&invalid_id);
                        self.actor_types.remove(&invalid_id);
                    });
                }
            }
        }

        // Phased cascading teardown
        self.shutdown(Duration::from_secs(5)).await;
    }

    pub async fn shutdown(&mut self, timeout: Duration) {
        info!("Executing phased supervisor shutdown (timeout: {:?})...", timeout);
        self.cancellation_token.cancel();

        // Release factory closures and monitoring state so captured channels are dropped immediately
        self.actor_factories.clear();
        self.pulses.clear();
        self.actor_types.clear();

        let handles: Vec<_> = self.handles.drain().map(|(_, h)| h).collect();
        let join_all = async {
            for handle in handles {
                let _ = handle.await;
            }
        };

        match tokio::time::timeout(timeout, join_all).await {
            Ok(_) => {
                info!("All supervised actor tasks joined cleanly.");
            }
            Err(_) => {
                warn!("Supervisor shutdown timed out after {:?}. Aborting lingering tasks.", timeout);
            }
        }
    }

    fn spawn_actor(
        &mut self,
        mut actor: Box<dyn Actor>,
        actor_type: ActorType,
        tx: mpsc::Sender<ControlMessage>,
    ) {
        let actor_id = actor.id();
        let token = self.cancellation_token.child_token();
        let new_actor_handle = tokio::spawn(async move {
            if let Err(e) = actor.run_with_token(tx, token).await {
                error!("Actor {:?} crashed: {}", &actor_type, e);
            }
        });
        self.actor_types.insert(actor_id, actor_type);
        self.handles.insert(actor_id, new_actor_handle);
        self.pulses.insert(actor_id, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::BoxFuture;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct MockGracefulActor {
        id: Uuid,
        exited_cleanly: Arc<AtomicBool>,
    }

    impl Actor for MockGracefulActor {
        fn name(&self) -> ActorType {
            ActorType::Dynamic
        }

        fn id(&self) -> Uuid {
            self.id
        }

        fn run(
            &mut self,
            _supervisor_tx: mpsc::Sender<ControlMessage>,
        ) -> BoxFuture<'_, anyhow::Result<()>> {
            Box::pin(async move { Ok(()) })
        }

        fn run_with_token(
            &mut self,
            _supervisor_tx: mpsc::Sender<ControlMessage>,
            token: CancellationToken,
        ) -> BoxFuture<'_, anyhow::Result<()>> {
            let flag = self.exited_cleanly.clone();
            Box::pin(async move {
                token.cancelled().await;
                flag.store(true, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn test_supervisor_phased_shutdown_joins_actors() {
        let mut supervisor = Supervisor::new();
        let supervisor_tx = supervisor.sender();

        let exited = Arc::new(AtomicBool::new(false));
        let actor = Box::new(MockGracefulActor {
            id: Uuid::new_v4(),
            exited_cleanly: exited.clone(),
        });

        supervisor.spawn_actor(actor, ActorType::Dynamic, supervisor_tx);

        assert!(!exited.load(Ordering::SeqCst));

        // Trigger shutdown with 1s timeout
        supervisor.shutdown(Duration::from_secs(1)).await;

        assert!(
            exited.load(Ordering::SeqCst),
            "Actor should have received cancellation and exited cleanly"
        );
    }

    #[tokio::test]
    async fn test_supervisor_shutdown_clears_factories_and_drops_captured_senders() {
        let mut supervisor = Supervisor::new();
        let (leak_tx, mut leak_rx) = mpsc::channel::<()>(1);

        // Register actor with factory closure holding a sender clone
        supervisor.register_actor(
            ActorType::Dynamic,
            Box::new(move || {
                let _captured = leak_tx.clone();
                Box::new(MockGracefulActor {
                    id: Uuid::new_v4(),
                    exited_cleanly: Arc::new(AtomicBool::new(false)),
                })
            }),
        );

        // Trigger shutdown - this must clear factories and drop captured channels
        supervisor.shutdown(Duration::from_secs(1)).await;

        // Since the factory was cleared and its closure dropped, the channel must be closed
        assert!(
            leak_rx.recv().await.is_none(),
            "All captured senders in actor_factories should be dropped on shutdown"
        );
    }
}

