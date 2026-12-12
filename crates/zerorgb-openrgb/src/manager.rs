//! Lifecycle of the listening server: start, restart on config change, status reporting.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use zerorgb_api::ControlPlane;

use crate::config::{
    ClientInfo, ClientsCallback, OpenRgbConfig, OpenRgbStatus, ProfileProvider, StatusCallback,
};
use crate::server::{serve, ServerHandle};

enum Msg {
    Update(OpenRgbConfig),
    Shutdown,
}

/// Handle the app keeps; cheap to clone.
#[derive(Clone)]
pub struct OpenRgbServerHandle {
    tx: mpsc::UnboundedSender<Msg>,
    status: Arc<Mutex<OpenRgbStatus>>,
    clients: Arc<Mutex<Vec<ClientInfo>>>,
}

impl OpenRgbServerHandle {
    /// Must be called inside a tokio runtime.
    pub fn start(
        config: OpenRgbConfig,
        cp: Arc<dyn ControlPlane>,
        profiles: Option<Arc<dyn ProfileProvider>>,
        on_status: Option<StatusCallback>,
        on_clients: Option<ClientsCallback>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let status = Arc::new(Mutex::new(OpenRgbStatus::Disabled));
        let clients = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn(run_manager(
            config,
            rx,
            cp,
            profiles,
            status.clone(),
            clients.clone(),
            on_status,
            on_clients,
        ));
        Self {
            tx,
            status,
            clients,
        }
    }

    /// Apply new settings. The listener only restarts when enabled / port / LAN access changed
    /// (or when the last attempt failed); `keep_last_colors` applies live.
    pub fn update_config(&self, config: OpenRgbConfig) {
        let _ = self.tx.send(Msg::Update(config));
    }

    pub fn status(&self) -> OpenRgbStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn clients(&self) -> Vec<ClientInfo> {
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_manager(
    initial: OpenRgbConfig,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    cp: Arc<dyn ControlPlane>,
    profiles: Option<Arc<dyn ProfileProvider>>,
    status: Arc<Mutex<OpenRgbStatus>>,
    clients: Arc<Mutex<Vec<ClientInfo>>>,
    on_status: Option<StatusCallback>,
    on_clients: Option<ClientsCallback>,
) {
    let set_status = |st: OpenRgbStatus| {
        *status.lock().unwrap_or_else(|e| e.into_inner()) = st.clone();
        if let Some(cb) = &on_status {
            cb(st);
        }
    };
    let clients_cb: ClientsCallback = {
        let clients = clients.clone();
        Arc::new(move |list: Vec<ClientInfo>| {
            *clients.lock().unwrap_or_else(|e| e.into_inner()) = list.clone();
            if let Some(cb) = &on_clients {
                cb(list);
            }
        })
    };
    let keep_last = Arc::new(AtomicBool::new(initial.keep_last_colors));
    let mut running: Option<(OpenRgbConfig, ServerHandle)> = None;
    let mut next = Some(initial);
    loop {
        if let Some(cfg) = next.take() {
            keep_last.store(cfg.keep_last_colors, Ordering::Relaxed);
            let unchanged = running
                .as_ref()
                .is_some_and(|(c, _)| !c.needs_restart(&cfg));
            if unchanged {
                if let Some((c, _)) = running.as_mut() {
                    *c = cfg;
                }
            } else {
                if let Some((_, h)) = running.take() {
                    h.stop().await;
                    clients_cb(Vec::new());
                }
                if !cfg.enabled {
                    set_status(OpenRgbStatus::Disabled);
                } else {
                    let addr = SocketAddr::new(cfg.bind_ip(), cfg.port);
                    match tokio::net::TcpListener::bind(addr).await {
                        Ok(listener) => {
                            let h = serve(
                                listener,
                                cp.clone(),
                                profiles.clone(),
                                keep_last.clone(),
                                Some(clients_cb.clone()),
                            );
                            tracing::info!("OpenRGB SDK server listening on {}", h.local_addr);
                            set_status(OpenRgbStatus::Listening {
                                addr: h.local_addr.to_string(),
                            });
                            running = Some((cfg, h));
                        }
                        Err(e) => {
                            let message = if e.kind() == std::io::ErrorKind::AddrInUse {
                                format!("port {} is already in use (is OpenRGB running?)", cfg.port)
                            } else {
                                format!("cannot listen on {addr}: {e}")
                            };
                            tracing::warn!("OpenRGB SDK server: {message}");
                            set_status(OpenRgbStatus::Error { message });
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
    if let Some((_, h)) = running.take() {
        h.stop().await;
    }
    clients_cb(Vec::new());
    set_status(OpenRgbStatus::Disabled);
}
