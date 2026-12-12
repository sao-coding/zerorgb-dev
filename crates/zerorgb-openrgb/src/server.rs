//! TCP server: accepts SDK clients, answers requests and turns lighting packets into
//! [`Command`]s on the control plane.
//!
//! Protocol behavior follows OpenRGB's `NetworkServer.cpp` (GPL-2.0-or-later, ported to
//! AGPL-3.0-or-later): requests that have no reply in the protocol (invalid device index,
//! malformed lighting packets, unknown ids) are dropped without an answer; there are no ACKs
//! below protocol 6.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use zerorgb_api::{
    Command, ControlPlane, DeviceSnapshot, Event, Origin, Query, Response, Target, ZoneState,
};
use zerorgb_core::device::{DeviceInfo, ZoneKind};
use zerorgb_core::lighting::LightingMode;
use zerorgb_core::DeviceId;

use crate::config::{ClientInfo, ClientsCallback, ProfileProvider};
use crate::mapping::*;
use crate::protocol::*;

const MAX_CLIENTS: usize = 32;

/// Resolves once shutdown was requested (the guard of `wait_for` must not live across awaits).
async fn stopped(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|v| *v).await;
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What makes clients re-read the device list when it changes.
#[derive(Debug, Clone, PartialEq)]
struct Shape {
    name: String,
    vendor: String,
    zones: Vec<(String, String, u32, ZoneKind)>,
}

fn shape_of(info: &DeviceInfo) -> Shape {
    Shape {
        name: info.name.clone(),
        vendor: info.vendor.clone(),
        zones: lighting_zones(info)
            .iter()
            .map(|z| (z.id.clone(), z.name.clone(), z.led_count, z.kind))
            .collect(),
    }
}

struct Dev {
    info: DeviceInfo,
    lighting: HashMap<String, ZoneState>,
    /// Shared per-controller color buffer (what `RGBController::colors` is in OpenRGB).
    colors: Vec<u32>,
    shape: Shape,
}

#[derive(Default)]
struct Registry {
    devices: BTreeMap<DeviceId, Dev>,
    kinds: Vec<ModeKind>,
}

impl Registry {
    /// Returns true when the controller list or a controller's shape changed.
    fn upsert(&mut self, snap: DeviceSnapshot) -> bool {
        if !has_lighting(&snap.info) {
            return self.devices.remove(&snap.info.id).is_some();
        }
        let shape = shape_of(&snap.info);
        match self.devices.get_mut(&snap.info.id) {
            Some(d) => {
                let changed = d.shape != shape;
                if changed {
                    d.colors = initial_colors(&snap.info, &snap.lighting);
                }
                d.info = snap.info;
                d.lighting = snap.lighting;
                d.shape = shape;
                changed
            }
            None => {
                let colors = initial_colors(&snap.info, &snap.lighting);
                self.devices.insert(
                    snap.info.id.clone(),
                    Dev {
                        info: snap.info,
                        lighting: snap.lighting,
                        colors,
                        shape,
                    },
                );
                true
            }
        }
    }

    fn remove(&mut self, id: &DeviceId) -> bool {
        self.devices.remove(id).is_some()
    }

    fn nth(&mut self, idx: u32) -> Option<&mut Dev> {
        self.devices.values_mut().nth(idx as usize)
    }
}

struct Client {
    info: ClientInfo,
    touched: HashSet<(DeviceId, String)>,
}

pub(crate) struct Shared {
    cp: Arc<dyn ControlPlane>,
    profiles: Option<Arc<dyn ProfileProvider>>,
    keep_last: Arc<AtomicBool>,
    registry: Mutex<Registry>,
    clients: Mutex<BTreeMap<u64, Client>>,
    list_tx: broadcast::Sender<()>,
    on_clients: Option<ClientsCallback>,
    next_client: AtomicU64,
}

impl Shared {
    fn publish_clients(&self) {
        if let Some(cb) = &self.on_clients {
            let list = lock(&self.clients)
                .values()
                .map(|c| c.info.clone())
                .collect();
            cb(list);
        }
    }

    fn load_all(&self) {
        let effects = match self.cp.query(Query::Effects) {
            Ok(Response::Effects(e)) => e,
            _ => Vec::new(),
        };
        let devices = match self.cp.query(Query::Devices) {
            Ok(Response::Devices(d)) => d,
            _ => Vec::new(),
        };
        let mut reg = lock(&self.registry);
        reg.kinds = mode_kinds(&effects);
        let before: Vec<DeviceId> = reg.devices.keys().cloned().collect();
        let live: HashSet<DeviceId> = devices.iter().map(|d| d.info.id.clone()).collect();
        let mut changed = false;
        for id in before.iter().filter(|id| !live.contains(*id)) {
            changed |= reg.remove(id);
        }
        for d in devices {
            changed |= reg.upsert(d);
        }
        drop(reg);
        if changed {
            let _ = self.list_tx.send(());
        }
    }

    fn execute(&self, cmd: Command) {
        if let Err(e) = self.cp.execute(cmd, Origin::OpenRgb) {
            tracing::debug!("OpenRGB: command rejected: {e}");
        }
    }
}

/// Keeps the registry in sync with the control plane and signals list changes.
async fn registry_task(
    shared: Arc<Shared>,
    mut rx: broadcast::Receiver<Event>,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = stopped(&mut stop) => return,
            ev = rx.recv() => match ev {
                Ok(Event::DeviceAdded(s)) | Ok(Event::StateChanged(s)) => {
                    let changed = lock(&shared.registry).upsert(s);
                    if changed {
                        let _ = shared.list_tx.send(());
                    }
                }
                Ok(Event::DeviceRemoved { id }) => {
                    if lock(&shared.registry).remove(&id) {
                        let _ = shared.list_tx.send(());
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => shared.load_all(),
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}

/// A running listener.
pub struct ServerHandle {
    pub local_addr: SocketAddr,
    stop: watch::Sender<bool>,
    join: JoinHandle<()>,
}

impl ServerHandle {
    /// Stops accepting, disconnects clients (releasing their colors unless configured
    /// otherwise) and waits briefly for that to finish.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let mut join = self.join;
        if tokio::time::timeout(std::time::Duration::from_secs(3), &mut join)
            .await
            .is_err()
        {
            join.abort();
        }
    }
}

/// Start serving on an already bound listener. Must run inside a tokio runtime.
pub fn serve(
    listener: TcpListener,
    cp: Arc<dyn ControlPlane>,
    profiles: Option<Arc<dyn ProfileProvider>>,
    keep_last: Arc<AtomicBool>,
    on_clients: Option<ClientsCallback>,
) -> ServerHandle {
    let local_addr = listener
        .local_addr()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 0)));
    let (list_tx, _) = broadcast::channel(8);
    // Subscribe before the first query so no event between the two is lost.
    let events = cp.subscribe();
    let shared = Arc::new(Shared {
        cp,
        profiles,
        keep_last,
        registry: Mutex::new(Registry::default()),
        clients: Mutex::new(BTreeMap::new()),
        list_tx,
        on_clients,
        next_client: AtomicU64::new(1),
    });
    shared.load_all();
    let (stop_tx, stop_rx) = watch::channel(false);
    let join = tokio::spawn(async move {
        let reg = tokio::spawn(registry_task(shared.clone(), events, stop_rx.clone()));
        let mut clients = JoinSet::new();
        let mut stop = stop_rx.clone();
        loop {
            tokio::select! {
                _ = stopped(&mut stop) => break,
                acc = listener.accept() => match acc {
                    Ok((stream, addr)) => {
                        if lock(&shared.clients).len() >= MAX_CLIENTS {
                            tracing::warn!("OpenRGB: rejecting {addr}: too many clients");
                            continue;
                        }
                        let _ = stream.set_nodelay(true);
                        clients.spawn(handle_client(shared.clone(), stream, addr, stop_rx.clone()));
                    }
                    Err(e) => {
                        tracing::warn!("OpenRGB: accept failed: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                },
                Some(_) = clients.join_next(), if !clients.is_empty() => {}
            }
        }
        drop(listener);
        while clients.join_next().await.is_some() {}
        reg.abort();
    });
    ServerHandle {
        local_addr,
        stop: stop_tx,
        join,
    }
}

struct ClientState {
    id: u64,
    version: u32,
    touched: HashSet<(DeviceId, String)>,
}

async fn handle_client(
    shared: Arc<Shared>,
    stream: TcpStream,
    addr: SocketAddr,
    mut stop: watch::Receiver<bool>,
) {
    let id = shared.next_client.fetch_add(1, Ordering::Relaxed);
    lock(&shared.clients).insert(
        id,
        Client {
            info: ClientInfo {
                id,
                name: String::new(),
                addr: addr.to_string(),
                protocol_version: 0,
            },
            touched: HashSet::new(),
        },
    );
    shared.publish_clients();
    tracing::info!("OpenRGB client connected: {addr}");

    let (mut rd, mut wr) = stream.into_split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer = tokio::spawn(async move {
        while let Some(pkt) = out_rx.recv().await {
            if wr.write_all(&pkt).await.is_err() {
                break;
            }
        }
    });
    let notifier = {
        let mut rx = shared.list_tx.subscribe();
        let tx = out_tx.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        if tx
                            .send(encode_packet(0, id::DEVICE_LIST_UPDATED, &[]))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
        })
    };

    let mut st = ClientState {
        id,
        version: 0,
        touched: HashSet::new(),
    };
    loop {
        let mut head = [0u8; HEADER_LEN];
        let read = async {
            rd.read_exact(&mut head).await?;
            let h = parse_header(&head)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            let mut payload = vec![0u8; h.size as usize];
            rd.read_exact(&mut payload).await?;
            Ok::<_, std::io::Error>((h, payload))
        };
        let (h, payload) = tokio::select! {
            _ = stopped(&mut stop) => break,
            r = read => match r {
                Ok(v) => v,
                Err(e) => {
                    tracing::debug!("OpenRGB client {addr}: {e}");
                    break;
                }
            }
        };
        for reply in handle_packet(&shared, &mut st, h, &payload).await {
            if out_tx.send(reply).is_err() {
                break;
            }
        }
    }

    notifier.abort();
    drop(out_tx);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), writer).await;
    disconnect(&shared, &st);
    tracing::info!("OpenRGB client disconnected: {addr}");
}

/// Forget the client and release the zones nobody else is driving.
fn disconnect(shared: &Shared, st: &ClientState) {
    let others: HashSet<(DeviceId, String)> = {
        let mut clients = lock(&shared.clients);
        clients.remove(&st.id);
        clients
            .values()
            .flat_map(|c| c.touched.iter().cloned())
            .collect()
    };
    shared.publish_clients();
    if shared.keep_last.load(Ordering::Relaxed) {
        return;
    }
    for (device, zone) in st.touched.iter().filter(|k| !others.contains(*k)) {
        shared.execute(Command::ClearOverrides {
            target: Target::Zone {
                device: device.clone(),
                zone: zone.clone(),
            },
        });
    }
}

fn status_reply(dev: u32, pkt: u32, payload: &[u8]) -> Vec<Vec<u8>> {
    vec![encode_packet(dev, pkt, payload)]
}

fn touch(
    shared: &Shared,
    st: &mut ClientState,
    device: &DeviceId,
    zones: impl Iterator<Item = String>,
) {
    let mut grew = false;
    for z in zones {
        grew |= st.touched.insert((device.clone(), z));
    }
    if grew {
        if let Some(c) = lock(&shared.clients).get_mut(&st.id) {
            c.touched = st.touched.clone();
        }
    }
}

/// Everything needed to act on one controller without holding the registry lock.
struct Target1 {
    id: DeviceId,
    info: DeviceInfo,
    colors: Vec<u32>,
    kinds: Vec<ModeKind>,
}

fn direct_commands(t: &Target1, ttl: Option<u64>) -> Vec<Command> {
    zone_ranges(&t.info)
        .into_iter()
        .map(|(zone, start, n)| Command::SetLighting {
            target: Target::Zone {
                device: t.id.clone(),
                zone,
            },
            mode: LightingMode::Direct {
                colors: t.colors[start..start + n]
                    .iter()
                    .map(|c| u32_to_rgb(*c))
                    .collect(),
            },
            ttl_secs: ttl,
        })
        .collect()
}

fn apply_colors(
    shared: &Shared,
    st: &mut ClientState,
    dev_idx: u32,
    f: impl FnOnce(&mut Dev) -> bool,
) {
    let target = {
        let mut reg = lock(&shared.registry);
        let kinds = reg.kinds.clone();
        let Some(d) = reg.nth(dev_idx) else { return };
        if !f(d) {
            return;
        }
        Target1 {
            id: d.info.id.clone(),
            info: d.info.clone(),
            colors: d.colors.clone(),
            kinds,
        }
    };
    touch(
        shared,
        st,
        &target.id,
        zone_ranges(&target.info).into_iter().map(|z| z.0),
    );
    for c in direct_commands(&target, Some(0)) {
        shared.execute(c);
    }
}

fn apply_mode(
    shared: &Shared,
    st: &mut ClientState,
    dev_idx: u32,
    mode_idx: usize,
    mode: Option<Mode>,
    persist: bool,
) {
    let target = {
        let mut reg = lock(&shared.registry);
        let kinds = reg.kinds.clone();
        let Some(d) = reg.nth(dev_idx) else { return };
        Target1 {
            id: d.info.id.clone(),
            info: d.info.clone(),
            colors: d.colors.clone(),
            kinds,
        }
    };
    let Some(kind) = target.kinds.get(mode_idx) else {
        return;
    };
    let ttl = if persist { None } else { Some(0) };
    let zones: Vec<String> = zone_ranges(&target.info).into_iter().map(|z| z.0).collect();
    if !persist {
        touch(shared, st, &target.id, zones.iter().cloned());
    }
    match kind {
        ModeKind::Direct => {
            for c in direct_commands(&target, ttl) {
                shared.execute(c);
            }
        }
        _ => {
            let mode = mode.unwrap_or_else(|| default_mode(kind, mode_idx as u32));
            if let Some(lm) = mode_to_lighting(kind, &mode, st.version) {
                for zone in &zones {
                    shared.execute(Command::SetLighting {
                        target: Target::Zone {
                            device: target.id.clone(),
                            zone: zone.clone(),
                        },
                        mode: lm.clone(),
                        ttl_secs: ttl,
                    });
                }
            }
        }
    }
    if persist {
        // The saved user layer must show: drop whatever temporary state covers it.
        for zone in zones {
            shared.execute(Command::ClearOverrides {
                target: Target::Zone {
                    device: target.id.clone(),
                    zone,
                },
            });
        }
    }
}

async fn handle_packet(
    shared: &Arc<Shared>,
    st: &mut ClientState,
    h: Header,
    p: &[u8],
) -> Vec<Vec<u8>> {
    let mut r = Reader::new(p);
    match h.pkt_id {
        id::REQUEST_CONTROLLER_COUNT => {
            let n = lock(&shared.registry).devices.len() as u32;
            status_reply(0, id::REQUEST_CONTROLLER_COUNT, &n.to_le_bytes())
        }
        id::REQUEST_CONTROLLER_DATA => {
            // Before protocol 6 the request carries the client's protocol version.
            let version = if p.len() == 4 {
                r.u32().unwrap_or(0)
            } else {
                0
            }
            .min(MAX_PROTOCOL_VERSION);
            let ctrl = {
                let mut reg = lock(&shared.registry);
                let kinds = reg.kinds.clone();
                reg.nth(h.dev_idx)
                    .map(|d| build_controller(&d.info, &d.lighting, &kinds, &d.colors))
            };
            match ctrl {
                Some(c) => status_reply(
                    h.dev_idx,
                    id::REQUEST_CONTROLLER_DATA,
                    &serialize_controller(&c, version),
                ),
                None => {
                    tracing::debug!("OpenRGB: controller data for unknown index {}", h.dev_idx);
                    vec![]
                }
            }
        }
        id::REQUEST_PROTOCOL_VERSION => {
            let client = if p.len() == 4 {
                r.u32().unwrap_or(0)
            } else {
                0
            };
            st.version = client.min(MAX_PROTOCOL_VERSION);
            if let Some(c) = lock(&shared.clients).get_mut(&st.id) {
                c.info.protocol_version = st.version;
            }
            shared.publish_clients();
            status_reply(
                0,
                id::REQUEST_PROTOCOL_VERSION,
                &MAX_PROTOCOL_VERSION.to_le_bytes(),
            )
        }
        id::SET_CLIENT_NAME => {
            let name = trim_nul(p);
            if let Some(c) = lock(&shared.clients).get_mut(&st.id) {
                c.info.name = name;
            }
            shared.publish_clients();
            vec![]
        }
        id::RGBCONTROLLER_UPDATELEDS => {
            let _size = r.u32();
            let Ok(n) = r.u16() else { return vec![] };
            let Ok(colors) = (0..n).map(|_| r.u32()).collect::<Result<Vec<_>, _>>() else {
                return vec![];
            };
            apply_colors(shared, st, h.dev_idx, |d| {
                let k = colors.len().min(d.colors.len());
                d.colors[..k].copy_from_slice(&colors[..k]);
                true
            });
            vec![]
        }
        id::RGBCONTROLLER_UPDATEZONELEDS => {
            let _size = r.u32();
            let (Ok(zone), Ok(n)) = (r.u32(), r.u16()) else {
                return vec![];
            };
            let Ok(colors) = (0..n).map(|_| r.u32()).collect::<Result<Vec<_>, _>>() else {
                return vec![];
            };
            apply_colors(shared, st, h.dev_idx, |d| {
                let ranges = zone_ranges(&d.info);
                let Some((_, start, count)) = ranges.get(zone as usize) else {
                    return false;
                };
                if colors.len() > *count {
                    return false;
                }
                d.colors[*start..*start + colors.len()].copy_from_slice(&colors);
                true
            });
            vec![]
        }
        id::RGBCONTROLLER_UPDATESINGLELED => {
            if p.len() != 8 {
                return vec![];
            }
            let (Ok(led), Ok(color)) = (r.u32(), r.u32()) else {
                return vec![];
            };
            apply_colors(shared, st, h.dev_idx, |d| {
                match d.colors.get_mut(led as usize) {
                    Some(c) => {
                        *c = color;
                        true
                    }
                    None => false,
                }
            });
            vec![]
        }
        id::RGBCONTROLLER_SETCUSTOMMODE => {
            apply_mode(shared, st, h.dev_idx, 0, None, false);
            vec![]
        }
        id::RGBCONTROLLER_UPDATEMODE | id::RGBCONTROLLER_SAVEMODE => {
            let _size = r.u32();
            let Ok(idx) = r.i32() else { return vec![] };
            let Ok(mode) = read_mode(&mut r, st.version) else {
                return vec![];
            };
            if idx < 0 {
                return vec![];
            }
            apply_mode(
                shared,
                st,
                h.dev_idx,
                idx as usize,
                Some(mode),
                h.pkt_id == id::RGBCONTROLLER_SAVEMODE,
            );
            vec![]
        }
        id::RGBCONTROLLER_RESIZEZONE => {
            // zerorgb zones have a fixed LED count; the request is ignored like on devices
            // that cannot be resized in OpenRGB.
            tracing::debug!("OpenRGB: ResizeZone ignored");
            vec![]
        }
        id::PROFILEMANAGER_GET_PROFILE_LIST if st.version >= 2 => {
            let names: Vec<String> = shared
                .profiles
                .as_ref()
                .map(|p| p.list().into_iter().map(|e| e.name).collect())
                .unwrap_or_default();
            let mut w = Writer::default();
            w.u32(0);
            w.u16(names.len().min(u16::MAX as usize) as u16);
            for n in names.iter().take(u16::MAX as usize) {
                w.string(n);
            }
            let total = w.0.len() as u32;
            w.0[0..4].copy_from_slice(&total.to_le_bytes());
            status_reply(0, id::PROFILEMANAGER_GET_PROFILE_LIST, &w.0)
        }
        id::PROFILEMANAGER_LOAD_PROFILE if st.version >= 2 => {
            let name = trim_nul(p);
            if let Some(provider) = shared.profiles.clone() {
                let _ = tokio::task::spawn_blocking(move || {
                    match provider.list().into_iter().find(|e| e.name == name) {
                        Some(e) => {
                            if let Err(err) = provider.apply(&e.id) {
                                tracing::warn!("OpenRGB: loading profile {name:?} failed: {err}");
                            }
                        }
                        None => tracing::debug!("OpenRGB: no such profile {name:?}"),
                    }
                })
                .await;
            }
            vec![]
        }
        // Saving / deleting profiles over the network is not offered.
        id::PROFILEMANAGER_SAVE_PROFILE | id::PROFILEMANAGER_DELETE_PROFILE => vec![],
        id::PLUGINMANAGER_GET_PLUGIN_LIST => {
            // `u32 size` (including itself) + `u16 plugins` = 6, no plugins.
            let mut w = Writer::default();
            w.u32(6);
            w.u16(0);
            status_reply(0, id::PLUGINMANAGER_GET_PLUGIN_LIST, &w.0)
        }
        id::PLUGINMANAGER_PLUGIN_SPECIFIC => {
            status_reply(h.dev_idx, id::PLUGINMANAGER_PLUGIN_SPECIFIC, &[])
        }
        other => {
            tracing::debug!("OpenRGB: ignoring packet id {other}");
            vec![]
        }
    }
}
