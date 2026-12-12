//! Lifecycle of the listening server: start, restart on config change, status reporting.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use zerorgb_api::ControlPlane;

use crate::api::build_router;
use crate::config::{HttpConfig, HttpStatus, ProfileProvider, ServerInfo, SharedToken};

pub type StatusCallback = Arc<dyn Fn(HttpStatus) + Send + Sync>;

enum Msg {
    Update(HttpConfig),
    Shutdown,
}

/// Handle the app keeps; cheap to clone.
#[derive(Clone)]
pub struct HttpServerHandle {
    tx: mpsc::UnboundedSender<Msg>,
    status: Arc<Mutex<HttpStatus>>,
    token: SharedToken,
}

struct Running {
    cfg: HttpConfig,
    _mdns: Option<crate::mdns::Advertiser>,
    stop: watch::Sender<bool>,
    join: JoinHandle<()>,
}

impl HttpServerHandle {
    /// Must be called inside a tokio runtime.
    pub fn start(
        config: HttpConfig,
        token: String,
        cp: Arc<dyn ControlPlane>,
        profiles: Option<Arc<dyn ProfileProvider>>,
        info: ServerInfo,
        on_status: Option<StatusCallback>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let status = Arc::new(Mutex::new(HttpStatus::Disabled));
        let token = SharedToken::new(token);
        tokio::spawn(run_manager(
            config,
            rx,
            cp,
            profiles,
            token.clone(),
            info,
            status.clone(),
            on_status,
        ));
        Self { tx, status, token }
    }

    /// Apply new settings; the server only restarts when something relevant changed
    /// (or when the last attempt failed).
    pub fn update_config(&self, config: HttpConfig) {
        let _ = self.tx.send(Msg::Update(config));
    }

    /// Replace the bearer token; takes effect immediately.
    pub fn set_token(&self, token: impl Into<String>) {
        self.token.set(token);
    }

    pub fn status(&self) -> HttpStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

async fn stop(running: Running) {
    let _ = running.stop.send(true);
    let mut join = running.join;
    if tokio::time::timeout(Duration::from_secs(3), &mut join)
        .await
        .is_err()
    {
        join.abort();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_manager(
    initial: HttpConfig,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    cp: Arc<dyn ControlPlane>,
    profiles: Option<Arc<dyn ProfileProvider>>,
    token: SharedToken,
    info: ServerInfo,
    status: Arc<Mutex<HttpStatus>>,
    on_status: Option<StatusCallback>,
) {
    let set_status = |st: HttpStatus| {
        *status.lock().unwrap_or_else(|e| e.into_inner()) = st.clone();
        if let Some(cb) = &on_status {
            cb(st);
        }
    };
    let mut running: Option<Running> = None;
    let mut next = Some(initial);
    loop {
        if let Some(cfg) = next.take() {
            if running.as_ref().is_some_and(|r| r.cfg == cfg) {
                // nothing changed
            } else {
                if let Some(r) = running.take() {
                    stop(r).await;
                }
                if !cfg.enabled {
                    set_status(HttpStatus::Disabled);
                } else {
                    let addr = SocketAddr::new(cfg.bind_ip(), cfg.port);
                    match tokio::net::TcpListener::bind(addr).await {
                        Ok(listener) => {
                            let local = listener.local_addr().unwrap_or(addr);
                            let (stop_tx, stop_rx) = watch::channel(false);
                            let router = build_router(
                                cp.clone(),
                                profiles.clone(),
                                token.clone(),
                                info.clone(),
                                cfg.allowed_origins.clone(),
                                stop_rx.clone(),
                            );
                            let mut wait = stop_rx;
                            let join = tokio::spawn(async move {
                                let res = axum::serve(listener, router)
                                    .with_graceful_shutdown(async move {
                                        let _ = wait.wait_for(|v| *v).await;
                                    })
                                    .await;
                                if let Err(e) = res {
                                    tracing::error!("HTTP API server stopped: {e}");
                                }
                            });
                            tracing::info!("HTTP API listening on {local}");
                            set_status(HttpStatus::Listening {
                                addr: local.to_string(),
                            });
                            let _mdns = if cfg.allow_lan {
                                crate::mdns::Advertiser::start(&info, local.port())
                            } else {
                                None
                            };
                            running = Some(Running {
                                cfg,
                                _mdns,
                                stop: stop_tx,
                                join,
                            });
                        }
                        Err(e) => {
                            let message = if e.kind() == std::io::ErrorKind::AddrInUse {
                                format!("port {} is already in use", cfg.port)
                            } else {
                                format!("cannot listen on {addr}: {e}")
                            };
                            tracing::warn!("HTTP API: {message}");
                            set_status(HttpStatus::Error { message });
                        }
                    }
                }
            }
        }
        match rx.recv().await {
            Some(Msg::Update(cfg)) => next = Some(cfg),
            Some(Msg::Shutdown) | None => break,
        }
    }
    if let Some(r) = running.take() {
        stop(r).await;
    }
    set_status(HttpStatus::Disabled);
}
