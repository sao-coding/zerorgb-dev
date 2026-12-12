//! zerorgb runtime. Owns devices and their worker threads, applies the state layers
//! (safety > override(TTL) > user), persists the user layer, and implements
//! `zerorgb_api::ControlPlane`. Front-ends hold an `Arc<Runtime>`.
//!
//! Threads:
//! - one **manager** thread: device scans (every 3 s / on demand), plugin reload, override
//!   expiry, debounced persistence, and translation of worker notes into events. A scan
//!   enumerates HID and USB endpoints, asks each factory to `plan` a claim (primary endpoint
//!   plus companions) and opens every planned endpoint; the endpoints of one driver are claimed
//!   and released together;
//! - one **worker** thread per device, exclusively owning its `DeviceDriver` (render + fans + handing
//!   display frames to the driver);
//! - one **display** helper thread per device that has screens (`display.rs`): decodes / encodes media
//!   off the worker and publishes ready frames into per-screen "latest frame wins" slots.
//!
//! Per-device settings (`Command::SetDeviceSettings`) are persisted in the user layer; changing them
//! makes the manager recreate the driver in place (`Manager::recreate`).
//!
//! Companion hot-plug (`Manager::replan_companions`): after every scan each running device's factory
//! is asked again for a plan over its own endpoints plus the unclaimed ones. When an optional /
//! `multiple` companion appeared or a non-primary companion disappeared, and the endpoint set has
//! been quiet for [`REPLAN_DEBOUNCE`], the driver is recreated in place with the new plan.
//!
//! `execute` / `query` only take short in-memory locks and send on unbounded channels, so they
//! never block on device IO. Lock order: `devices` -> `state` -> per-device `telemetry`.

mod display;
pub use display::preview_live_jpeg;
pub mod sensors;
mod state;
mod worker;

use crossbeam_channel::{RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use state::{StateStore, Telemetry};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use worker::{WorkerCmd, WorkerCtx, WorkerNote};
use zerorgb_api::{
    AlertLevel, ApiError, Command, ControlPlane, DeviceSnapshot, ErrorCode, Event, Origin,
    PluginSummary, Query, Response, StatusInfo, Target,
};
use zerorgb_core::device::{DeviceId, DeviceInfo, HARDWARE_EFFECT_PREFIX};
use zerorgb_core::fan::FanPolicy;
use zerorgb_core::lighting::LightingMode;
use zerorgb_core::transport::{
    HidBackend, HidDevice, HidDeviceInfo, I2cBackend, I2cBusInfo, I2cDevice, TransportHandle,
    TransportInfo, UsbBackend, UsbDevice, UsbDeviceInfo,
};
use zerorgb_core::{ClaimPlan, DeviceDriver, DriverFactory, Error, OpenedEndpoint};
use zerorgb_transport::SmbusBackend;

const SCAN_INTERVAL: Duration = Duration::from_secs(3);
const MANAGER_TICK: Duration = Duration::from_millis(100);
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(500);
const CREATE_BACKOFF_BASE: Duration = Duration::from_secs(3);
const CREATE_BACKOFF_MAX: Duration = Duration::from_secs(300);
/// A running device is re-planned for added / removed companions only after the set of
/// enumerated endpoints stayed unchanged this long (devices that enumerate in bursts, e.g. a
/// hub of LCD fan screens, end up in one recreate).
const REPLAN_DEBOUNCE: Duration = Duration::from_secs(2);
/// A re-plan whose endpoints could not be opened / created (the device then runs on with its
/// previous endpoints) is retried after this, doubling up to [`CREATE_BACKOFF_MAX`].
const REPLAN_RETRY: Duration = Duration::from_secs(30);
const EVENT_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    /// Searched in order; later dirs override plugins with the same id.
    pub plugin_dirs: Vec<PathBuf>,
    /// Persisted user layer (JSON).
    pub state_path: PathBuf,
    /// Enumerate real HID devices via hidapi.
    pub enable_hidapi: bool,
    /// Enumerate real USB devices via nusb (needed by plugins with the `usb` permission).
    pub enable_usb: bool,
    /// Enumerate GPU I2C buses via NvAPI (needed by plugins with the `i2c` permission).
    pub enable_gpu_i2c: bool,
    /// Enumerate motherboard SMBus via PawnIO for DDR4/DDR5 RAM RGB control (requires admin + PawnIO).
    pub enable_smbus_ram: bool,
    /// Add the virtual demo device (0x1209:0x0001) — for development without hardware.
    pub enable_virtual_demo: bool,
}

impl RuntimeConfig {
    /// `%APPDATA%\zerorgb\{plugins, state.json}`; virtual demo enabled if env `ZERORGB_DEMO=1`.
    ///
    /// Plugin dirs: `<exe dir>/plugins`, `%APPDATA%\zerorgb\plugins`, then each entry of the
    /// `;`-separated env var `ZERORGB_PLUGIN_DIRS` (development).
    pub fn from_env() -> Self {
        let data_dir = directories::BaseDirs::new()
            .map(|b| b.config_dir().join("zerorgb"))
            .unwrap_or_else(|| PathBuf::from("zerorgb-data"));
        let mut plugin_dirs = Vec::new();
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
        {
            plugin_dirs.push(exe_dir.join("plugins"));
        }
        plugin_dirs.push(data_dir.join("plugins"));
        if let Ok(extra) = std::env::var("ZERORGB_PLUGIN_DIRS") {
            plugin_dirs.extend(
                extra
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from),
            );
        }
        Self {
            plugin_dirs,
            state_path: data_dir.join("state.json"),
            enable_hidapi: true,
            enable_usb: true,
            enable_gpu_i2c: std::env::var("ZERORGB_GPU_I2C").map_or(true, |v| v != "0"),
            enable_smbus_ram: std::env::var("ZERORGB_SMBUS_RAM").map_or(true, |v| v != "0"),
            enable_virtual_demo: std::env::var("ZERORGB_DEMO").is_ok_and(|v| v == "1"),
        }
    }
}

/// Messages handled by the manager thread.
pub(crate) enum ManagerMsg {
    Rescan,
    Reload,
    /// Settings of this device changed: restart its driver with the new values.
    Recreate(DeviceId),
    /// System entering sleep: stop all drivers, flush state, and signal completion.
    Suspend(Sender<()>),
    /// System waking from sleep: resume scanning and rebuild drivers.
    Resume,
    /// Flush dirty user state to disk immediately.
    Flush,
    Shutdown,
    Worker(WorkerNote),
    SmbusDriver(u64, Box<dyn DeviceDriver>),
    SmbusPermissionDenied(u64, String),
    AddExternalDriver(Box<dyn DeviceDriver>),
    RemoveExternalDriver(DeviceId),
}

type PluginLoader =
    Box<dyn Fn() -> (Vec<Arc<dyn DriverFactory>>, Vec<PluginSummary>) + Send + Sync>;

/// One claimed endpoint of a device: index into the manager's enumeration sources
/// (HID backends first, then USB, then I2C backends), its backend path, and a shared flag
/// tripped when the opened handle observes `Error::Disconnected` (even if the plugin swallows it).
#[derive(Debug, Clone)]
struct ClaimedEndpoint {
    source: usize,
    path: String,
    dead: Arc<AtomicBool>,
}

fn track_disconnect<T>(dead: &AtomicBool, res: zerorgb_core::Result<T>) -> zerorgb_core::Result<T> {
    if matches!(res, Err(Error::Disconnected)) {
        dead.store(true, Ordering::Relaxed);
    }
    res
}

struct TrackedHid {
    inner: Box<dyn HidDevice>,
    dead: Arc<AtomicBool>,
}

impl HidDevice for TrackedHid {
    fn info(&self) -> &HidDeviceInfo {
        self.inner.info()
    }
    fn write(&mut self, data: &[u8]) -> zerorgb_core::Result<usize> {
        track_disconnect(&self.dead, self.inner.write(data))
    }
    fn send_feature_report(&mut self, data: &[u8]) -> zerorgb_core::Result<()> {
        track_disconnect(&self.dead, self.inner.send_feature_report(data))
    }
    fn get_feature_report(&mut self, buf: &mut [u8]) -> zerorgb_core::Result<usize> {
        track_disconnect(&self.dead, self.inner.get_feature_report(buf))
    }
    fn read_timeout(&mut self, buf: &mut [u8], timeout_ms: i32) -> zerorgb_core::Result<usize> {
        track_disconnect(&self.dead, self.inner.read_timeout(buf, timeout_ms))
    }
}

struct TrackedUsb {
    inner: Box<dyn UsbDevice>,
    dead: Arc<AtomicBool>,
}

impl UsbDevice for TrackedUsb {
    fn info(&self) -> &UsbDeviceInfo {
        self.inner.info()
    }
    fn interface_number(&self) -> u8 {
        self.inner.interface_number()
    }
    fn write_endpoint(
        &mut self,
        endpoint: u8,
        data: &[u8],
        timeout_ms: u32,
    ) -> zerorgb_core::Result<usize> {
        track_disconnect(
            &self.dead,
            self.inner.write_endpoint(endpoint, data, timeout_ms),
        )
    }
    fn read_endpoint(
        &mut self,
        endpoint: u8,
        buf: &mut [u8],
        timeout_ms: u32,
    ) -> zerorgb_core::Result<usize> {
        track_disconnect(
            &self.dead,
            self.inner.read_endpoint(endpoint, buf, timeout_ms),
        )
    }
}

struct TrackedI2c {
    inner: Box<dyn I2cDevice>,
    dead: Arc<AtomicBool>,
}

impl I2cDevice for TrackedI2c {
    fn info(&self) -> &I2cBusInfo {
        self.inner.info()
    }
    fn address(&self) -> u8 {
        self.inner.address()
    }
    fn write(&mut self, reg: Option<u8>, data: &[u8]) -> zerorgb_core::Result<()> {
        track_disconnect(&self.dead, self.inner.write(reg, data))
    }
    fn read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> zerorgb_core::Result<()> {
        track_disconnect(&self.dead, self.inner.read(reg, buf))
    }
}

type OpenedPlan = Vec<(OpenedEndpoint, Arc<AtomicBool>)>;

struct RecreatedDriver {
    driver: Box<dyn DeviceDriver>,
    info: DeviceInfo,
    endpoints: Vec<ClaimedEndpoint>,
}

/// Handles of a freshly spawned device worker.
struct SpawnedWorker {
    tx: Sender<WorkerCmd>,
    telemetry: Arc<Mutex<Telemetry>>,
    join: JoinHandle<()>,
    generation: u64,
}

struct DeviceEntry {
    info: DeviceInfo,
    /// What was claimed; reused to reopen the endpoints when the driver is recreated.
    plan: ClaimPlan,
    /// Every endpoint the driver owns (primary first). Claimed and released together.
    endpoints: Vec<ClaimedEndpoint>,
    tx: Sender<WorkerCmd>,
    telemetry: Arc<Mutex<Telemetry>>,
    join: Option<JoinHandle<()>>,
    generation: u64,
    external: bool,
}

struct Inner {
    config: RuntimeConfig,
    hid_backends: Vec<Arc<dyn HidBackend>>,
    usb_backends: Vec<Arc<dyn UsbBackend>>,
    i2c_backends: Vec<Arc<dyn I2cBackend>>,
    smbus_backends: Vec<Arc<dyn SmbusBackend>>,
    factories: RwLock<Vec<Arc<dyn DriverFactory>>>,
    plugins: RwLock<Vec<PluginSummary>>,
    loader: Option<PluginLoader>,
    devices: RwLock<BTreeMap<DeviceId, DeviceEntry>>,
    state: Mutex<StateStore>,
    events: broadcast::Sender<Event>,
    mgr_tx: Sender<ManagerMsg>,
    started: Instant,
    sensors: Arc<sensors::SensorHub>,
}

pub struct Runtime {
    inner: Arc<Inner>,
    manager: Mutex<Option<JoinHandle<()>>>,
    stopped: AtomicBool,
}

impl Runtime {
    /// Load plugins, enumerate devices, start worker threads. Returns immediately.
    pub fn start(config: RuntimeConfig) -> anyhow::Result<Arc<Runtime>> {
        let mut backends: Vec<Arc<dyn HidBackend>> = Vec::new();
        if config.enable_hidapi {
            match zerorgb_transport::HidApiBackend::new() {
                Ok(b) => backends.push(Arc::new(b)),
                Err(e) => tracing::error!("hidapi backend unavailable: {e}"),
            }
        }
        if config.enable_virtual_demo {
            let (backend, _handle) = zerorgb_transport::VirtualBackend::with_demo_device();
            backends.push(Arc::new(backend));
        }
        let backends: Vec<Arc<dyn HidBackend>> = match backends.len() {
            0 | 1 => backends,
            _ => vec![Arc::new(zerorgb_transport::CompositeBackend::new(backends))],
        };
        let mut usb_backends: Vec<Arc<dyn UsbBackend>> = Vec::new();
        if config.enable_usb {
            match zerorgb_transport::NusbBackend::new() {
                Ok(b) => usb_backends.push(Arc::new(b)),
                Err(e) => tracing::error!("USB backend unavailable: {e}"),
            }
        }
        let dirs = config.plugin_dirs.clone();
        let loader: PluginLoader = Box::new(move || {
            let loaded = zerorgb_plugin_host::load_plugins(&dirs);
            (loaded.factories, loaded.summaries)
        });
        let (factories, summaries) = loader();
        let mut i2c_backends: Vec<Arc<dyn I2cBackend>> = Vec::new();
        if config.enable_gpu_i2c {
            i2c_backends.push(Arc::new(zerorgb_transport::NvapiI2cBackend::new()));
        }
        let mut smbus_backends: Vec<Arc<dyn SmbusBackend>> = Vec::new();
        if config.enable_smbus_ram {
            smbus_backends.push(Arc::new(zerorgb_transport::PawnioSmbusBackend::new()));
        }
        Self::start_inner(
            config,
            backends,
            usb_backends,
            i2c_backends,
            smbus_backends,
            factories,
            summaries,
            Some(loader),
            sensors::default_sources(),
        )
    }

    /// Start with explicit backends and driver factories (embedding and tests).
    /// `Command::ReloadPlugins` only rescans in this mode.
    pub fn start_with(
        config: RuntimeConfig,
        backends: Vec<Arc<dyn HidBackend>>,
        usb_backends: Vec<Arc<dyn UsbBackend>>,
        factories: Vec<Arc<dyn DriverFactory>>,
        plugin_summaries: Vec<PluginSummary>,
    ) -> anyhow::Result<Arc<Runtime>> {
        Self::start_inner(
            config,
            backends,
            usb_backends,
            Vec::new(),
            Vec::new(),
            factories,
            plugin_summaries,
            None,
            Vec::new(),
        )
    }

    /// [`Runtime::start_with`] plus custom system sensor sources (none by default, so tests
    /// never touch real hardware sensors).
    pub fn start_with_sensors(
        config: RuntimeConfig,
        backends: Vec<Arc<dyn HidBackend>>,
        usb_backends: Vec<Arc<dyn UsbBackend>>,
        factories: Vec<Arc<dyn DriverFactory>>,
        plugin_summaries: Vec<PluginSummary>,
        sensor_sources: Vec<Box<dyn zerorgb_core::sensor::SensorSource>>,
    ) -> anyhow::Result<Arc<Runtime>> {
        Self::start_inner(
            config,
            backends,
            usb_backends,
            Vec::new(),
            Vec::new(),
            factories,
            plugin_summaries,
            None,
            sensor_sources,
        )
    }

    /// [`Runtime::start_with`] plus I2C backends.
    pub fn start_with_i2c(
        config: RuntimeConfig,
        backends: Vec<Arc<dyn HidBackend>>,
        usb_backends: Vec<Arc<dyn UsbBackend>>,
        i2c_backends: Vec<Arc<dyn I2cBackend>>,
        factories: Vec<Arc<dyn DriverFactory>>,
        plugin_summaries: Vec<PluginSummary>,
    ) -> anyhow::Result<Arc<Runtime>> {
        Self::start_inner(
            config,
            backends,
            usb_backends,
            i2c_backends,
            Vec::new(),
            factories,
            plugin_summaries,
            None,
            Vec::new(),
        )
    }

    /// [`Runtime::start_with`] plus SMBus backends (for RAM RGB tests).
    pub fn start_with_smbus(
        config: RuntimeConfig,
        smbus_backends: Vec<Arc<dyn SmbusBackend>>,
    ) -> anyhow::Result<Arc<Runtime>> {
        Self::start_inner(
            config,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            smbus_backends,
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn start_inner(
        config: RuntimeConfig,
        hid_backends: Vec<Arc<dyn HidBackend>>,
        usb_backends: Vec<Arc<dyn UsbBackend>>,
        i2c_backends: Vec<Arc<dyn I2cBackend>>,
        smbus_backends: Vec<Arc<dyn SmbusBackend>>,
        factories: Vec<Arc<dyn DriverFactory>>,
        plugin_summaries: Vec<PluginSummary>,
        loader: Option<PluginLoader>,
        sensor_sources: Vec<Box<dyn zerorgb_core::sensor::SensorSource>>,
    ) -> anyhow::Result<Arc<Runtime>> {
        let user = state::load(&config.state_path);
        let (mgr_tx, mgr_rx) = crossbeam_channel::unbounded();
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let inner = Arc::new(Inner {
            config,
            hid_backends,
            usb_backends,
            i2c_backends,
            smbus_backends,
            factories: RwLock::new(factories),
            plugins: RwLock::new(plugin_summaries),
            loader,
            devices: RwLock::new(BTreeMap::new()),
            state: Mutex::new(StateStore {
                user,
                ..StateStore::default()
            }),
            events,
            mgr_tx,
            started: Instant::now(),
            sensors: Arc::new(sensors::SensorHub::start(
                sensor_sources,
                sensors::DEFAULT_POLL_INTERVAL,
            )),
        });
        let mgr_inner = Arc::clone(&inner);
        let handle = std::thread::Builder::new()
            .name("zerorgb-manager".into())
            .spawn(move || Manager::new(mgr_inner).run(mgr_rx))?;
        Ok(Arc::new(Runtime {
            inner,
            manager: Mutex::new(Some(handle)),
            stopped: AtomicBool::new(false),
        }))
    }

    /// Stop all running drivers (releasing USB/HID handles) and flush state before system sleep.
    /// Waits up to 2 seconds for drivers to finish shutting down.
    pub fn suspend(&self) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        if self.inner.mgr_tx.send(ManagerMsg::Suspend(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(2));
        }
    }

    /// Resume device scanning and recreate drivers after system wake. Idempotent.
    pub fn resume(&self) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.inner.mgr_tx.send(ManagerMsg::Resume);
    }

    /// Stop loops, call `shutdown()` on every driver, flush state. Idempotent.
    pub fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.inner.mgr_tx.send(ManagerMsg::Shutdown);
        if let Some(h) = self.manager.lock().take() {
            if h.join().is_err() {
                tracing::error!("manager thread panicked");
            }
        }
        // Also done by the manager on exit; repeated here in case it panicked.
        self.inner.stop_all_devices();
        for b in &self.inner.smbus_backends {
            b.release();
        }
        self.inner.sensors.shutdown();
        self.inner.flush_state(true);
    }

    /// Shared system sensor hub (fan curves, API, future widgets).
    pub fn sensors(&self) -> &Arc<sensors::SensorHub> {
        &self.inner.sensors
    }

    /// Plugin dirs and state path in use.
    pub fn config(&self) -> &RuntimeConfig {
        &self.inner.config
    }

    /// Register an externally driven device (e.g. an MQTT-controlled light).
    /// Non-blocking; ignored if the runtime is already shut down.
    pub fn add_driver(&self, driver: Box<dyn DeviceDriver>) {
        if !self.stopped.load(Ordering::SeqCst) {
            let _ = self
                .inner
                .mgr_tx
                .send(ManagerMsg::AddExternalDriver(driver));
        }
    }

    /// Remove an externally driven device by id. Non-blocking.
    pub fn remove_driver(&self, id: &DeviceId) {
        if !self.stopped.load(Ordering::SeqCst) {
            let _ = self
                .inner
                .mgr_tx
                .send(ManagerMsg::RemoveExternalDriver(id.clone()));
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn not_found(what: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::NotFound, what)
}

fn invalid(what: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidArgument, what)
}

impl Inner {
    fn emit(&self, ev: Event) {
        // No receivers is fine.
        let _ = self.events.send(ev);
    }

    /// Lighting zones addressed by `target`, validated against present devices.
    fn resolve_zones(
        devices: &BTreeMap<DeviceId, DeviceEntry>,
        target: &Target,
    ) -> Result<Vec<(DeviceId, String)>, ApiError> {
        let zones_of = |e: &DeviceEntry| {
            e.info
                .zones
                .iter()
                .map(|z| (e.info.id.clone(), z.id.clone()))
                .collect::<Vec<_>>()
        };
        match target {
            Target::All => Ok(devices.values().flat_map(zones_of).collect()),
            Target::Device { device } => devices
                .get(device)
                .map(zones_of)
                .ok_or_else(|| not_found(format!("no such device: {device}"))),
            Target::Zone { device, zone } => {
                let e = devices
                    .get(device)
                    .ok_or_else(|| not_found(format!("no such device: {device}")))?;
                if e.info.zones.iter().any(|z| &z.id == zone) {
                    Ok(vec![(device.clone(), zone.clone())])
                } else {
                    Err(not_found(format!("no such zone: {device}#{zone}")))
                }
            }
        }
    }

    /// Push the effective state to the given devices' workers and emit `StateChanged`.
    fn push_and_emit(
        &self,
        devices: &BTreeMap<DeviceId, DeviceEntry>,
        state: &StateStore,
        ids: &[DeviceId],
    ) {
        for id in ids {
            if let Some(e) = devices.get(id) {
                let _ = e.tx.send(WorkerCmd::Apply(state.desired(&e.info)));
                let snap = state.snapshot(&e.info, &e.telemetry.lock());
                self.emit(Event::StateChanged(snap));
            }
        }
    }

    fn snapshot_of(&self, id: &DeviceId) -> Option<DeviceSnapshot> {
        let devices = self.devices.read();
        let e = devices.get(id)?;
        let state = self.state.lock();
        let snap = state.snapshot(&e.info, &e.telemetry.lock());
        Some(snap)
    }

    fn stop_device(&self, id: &DeviceId) {
        let entry = self.devices.write().remove(id);
        if let Some(mut e) = entry {
            let _ = e.tx.send(WorkerCmd::Stop);
            if let Some(h) = e.join.take() {
                if h.join().is_err() {
                    tracing::error!("{id}: worker thread panicked");
                }
            }
            tracing::info!("{id}: removed");
            self.emit(Event::DeviceRemoved { id: id.clone() });
        }
    }

    fn stop_all_devices(&self) {
        let ids: Vec<DeviceId> = self.devices.read().keys().cloned().collect();
        // Signal all first so drivers shut down in parallel, then join.
        for e in self.devices.read().values() {
            let _ = e.tx.send(WorkerCmd::Stop);
        }
        for id in ids {
            self.stop_device(&id);
        }
    }

    fn stop_plugin_devices(&self) {
        let ids: Vec<DeviceId> = self
            .devices
            .read()
            .iter()
            .filter(|(_, e)| !e.external)
            .map(|(id, _)| id.clone())
            .collect();
        {
            let devices = self.devices.read();
            for id in &ids {
                if let Some(e) = devices.get(id) {
                    let _ = e.tx.send(WorkerCmd::Stop);
                }
            }
        }
        for id in ids {
            self.stop_device(&id);
        }
    }

    /// Write the user layer if it is dirty (and debounced, unless `force` or `dirty_immediate`).
    fn flush_state(&self, force: bool) {
        let snapshot = {
            let mut st = self.state.lock();
            match st.dirty_since {
                Some(t) if force || st.dirty_immediate || t.elapsed() >= PERSIST_DEBOUNCE => {
                    st.dirty_since = None;
                    st.dirty_immediate = false;
                    st.user.clone()
                }
                _ => return,
            }
        };
        if let Err(e) = state::save(&self.config.state_path, &snapshot) {
            tracing::error!("failed to save {}: {e}", self.config.state_path.display());
            // Retry on a later tick.
            let mut st = self.state.lock();
            st.dirty_since.get_or_insert(Instant::now());
        }
    }
}

/// Reject modes the addressed zones cannot show: software effects must exist in the engine, and
/// `hw:` effects must be offered by every addressed zone.
fn validate_mode(
    mode: &LightingMode,
    devices: &BTreeMap<DeviceId, DeviceEntry>,
    zones: &[(DeviceId, String)],
) -> Result<(), ApiError> {
    if let LightingMode::Effect { effect, .. } = mode {
        if effect.starts_with(HARDWARE_EFFECT_PREFIX) {
            for (device, zone) in zones {
                let offered = devices
                    .get(device)
                    .and_then(|e| e.info.zones.iter().find(|z| &z.id == zone))
                    .is_some_and(|z| z.hardware_effects.iter().any(|fx| &fx.id == effect));
                if !offered {
                    return Err(invalid(format!(
                        "unknown hardware effect {effect:?} for {device}#{zone}"
                    )));
                }
            }
            return Ok(());
        }
    }
    match catch_unwind(|| zerorgb_engine::effects::create_renderer(mode).map(|_| ())) {
        Ok(Err(id)) => Err(invalid(format!("unknown effect: {id}"))),
        _ => Ok(()),
    }
}

fn validate_policy(policy: &FanPolicy) -> Result<(), ApiError> {
    match policy {
        FanPolicy::Fixed { percent } if *percent > 100 => Err(invalid("percent must be 0..=100")),
        FanPolicy::Curve(c) if c.points.is_empty() => {
            Err(invalid("fan curve needs at least one point"))
        }
        FanPolicy::Curve(c)
            if c.points
                .iter()
                .any(|p| p.percent > 100 || !p.temp_c.is_finite()) =>
        {
            Err(invalid(
                "curve points need finite temperatures and percent 0..=100",
            ))
        }
        _ => Ok(()),
    }
}

fn validate_display_state(state: &zerorgb_core::display::DisplayState) -> Result<(), ApiError> {
    if state.brightness > 100 {
        return Err(invalid("brightness must be 0..=100"));
    }
    if !zerorgb_display::valid_rotation(state.rotation) {
        return Err(invalid("rotation must be 0, 90, 180 or 270"));
    }
    match &state.mode {
        zerorgb_core::display::DisplayMode::Media { path, .. } if path.trim().is_empty() => {
            Err(invalid("media path is empty"))
        }
        zerorgb_core::display::DisplayMode::Gauge {
            style,
            sensor,
            min,
            max,
            ..
        } => {
            if sensor.trim().is_empty() {
                return Err(invalid("gauge sensor is empty"));
            }
            if !(min.is_finite() && max.is_finite() && max > min) {
                return Err(invalid("gauge needs finite min < max"));
            }
            if !zerorgb_core::display::GAUGE_STYLES.contains(&style.as_str()) {
                return Err(invalid(format!(
                    "unknown gauge style {style:?} (supported: {})",
                    zerorgb_core::display::GAUGE_STYLES.join(", ")
                )));
            }
            Ok(())
        }
        zerorgb_core::display::DisplayMode::Panel {
            layout,
            sensors,
            widgets,
            ..
        } => {
            if !zerorgb_core::display::PANEL_LAYOUTS.contains(&layout.as_str()) {
                return Err(invalid(format!(
                    "unknown panel layout {layout:?} (supported: {})",
                    zerorgb_core::display::PANEL_LAYOUTS.join(", ")
                )));
            }
            if sensors.len() > zerorgb_core::display::PANEL_MAX_SLOTS {
                return Err(invalid(format!(
                    "a panel shows at most {} sensors",
                    zerorgb_core::display::PANEL_MAX_SLOTS
                )));
            }
            if widgets.len() > zerorgb_core::display::PANEL_MAX_WIDGETS {
                return Err(invalid(format!(
                    "a panel shows at most {} widgets",
                    zerorgb_core::display::PANEL_MAX_WIDGETS
                )));
            }
            for w in widgets {
                if w.kind != zerorgb_core::display::PanelWidgetKind::Clock {
                    if w.sensor.trim().is_empty() {
                        return Err(invalid("panel widget sensor is empty"));
                    }
                    if !(w.min.is_finite() && w.max.is_finite() && w.max > w.min) {
                        return Err(invalid("panel widget needs finite min < max"));
                    }
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

impl ControlPlane for Runtime {
    fn execute(&self, cmd: Command, origin: Origin) -> Result<(), ApiError> {
        tracing::debug!(?origin, ?cmd, "execute");
        let inner = &self.inner;
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ApiError::new(ErrorCode::Internal, "runtime is shut down"));
        }
        let now = Instant::now();
        match cmd {
            Command::SetLighting {
                target,
                mode,
                ttl_secs,
            } => {
                let devices = inner.devices.read();
                let zones = Inner::resolve_zones(&devices, &target)?;
                validate_mode(&mode, &devices, &zones)?;
                let mut state = inner.state.lock();
                let mut ids = Vec::new();
                for (dev, zone) in zones {
                    state.set_zone(&dev, &zone, mode.clone(), ttl_secs, now);
                    if ids.last() != Some(&dev) {
                        ids.push(dev);
                    }
                }
                inner.push_and_emit(&devices, &state, &ids);
            }
            Command::SetFanPolicy {
                device,
                channel,
                policy,
                ttl_secs,
            } => {
                validate_policy(&policy)?;
                let devices = inner.devices.read();
                let e = devices
                    .get(&device)
                    .ok_or_else(|| not_found(format!("no such device: {device}")))?;
                if !e.info.fans.iter().any(|c| c.id == channel) {
                    return Err(not_found(format!(
                        "no such fan channel: {device}#{channel}"
                    )));
                }
                let mut state = inner.state.lock();
                state.set_fan(&device, &channel, policy, ttl_secs, now);
                inner.push_and_emit(&devices, &state, &[device]);
            }
            Command::SetDisplay {
                device,
                display,
                state: display_state,
                ttl_secs,
            } => {
                validate_display_state(&display_state)?;
                let devices = inner.devices.read();
                let e = devices
                    .get(&device)
                    .ok_or_else(|| not_found(format!("no such device: {device}")))?;
                if !e.info.displays.iter().any(|d| d.id == display) {
                    return Err(not_found(format!("no such display: {device}#{display}")));
                }
                let mut state = inner.state.lock();
                state.set_display(&device, &display, display_state, ttl_secs, now);
                let flush_now = state.dirty_immediate;
                inner.push_and_emit(&devices, &state, &[device]);
                if flush_now {
                    let _ = inner.mgr_tx.send(ManagerMsg::Flush);
                }
            }
            Command::SetDeviceSettings {
                device,
                values,
                reset,
            } => {
                {
                    let devices = inner.devices.read();
                    let e = devices
                        .get(&device)
                        .ok_or_else(|| not_found(format!("no such device: {device}")))?;
                    let descriptor = |key: &str| {
                        e.info
                            .settings
                            .iter()
                            .find(|d| d.key == key)
                            .ok_or_else(|| invalid(format!("unknown setting {key:?}")))
                    };
                    for (key, value) in &values {
                        descriptor(key)?.validate(value).map_err(invalid)?;
                    }
                    for key in &reset {
                        descriptor(key)?;
                        if values.contains_key(key) {
                            return Err(invalid(format!("setting {key:?} is both set and reset")));
                        }
                    }
                    let mut state = inner.state.lock();
                    let current = state.settings_of(&device);
                    let mut merged = current.clone();
                    merged.extend(values);
                    for key in &reset {
                        merged.remove(key);
                    }
                    if merged == current {
                        return Ok(());
                    }
                    state.set_settings(&device, merged, now);
                }
                let _ = inner.mgr_tx.send(ManagerMsg::Recreate(device));
            }
            Command::SetColorCorrection { device, correction } => {
                correction.validate().map_err(|e| invalid(e.to_string()))?;
                let devices = inner.devices.read();
                if !devices.contains_key(&device) {
                    return Err(not_found(format!("no such device: {device}")));
                }
                let mut state = inner.state.lock();
                state.set_color_correction(&device, correction, now);
                inner.push_and_emit(&devices, &state, &[device]);
            }
            Command::ClearOverrides { target } => {
                let devices = inner.devices.read();
                Inner::resolve_zones(&devices, &target)?;
                let mut state = inner.state.lock();
                let ids = state.clear_overrides(|d, z| match &target {
                    Target::All => true,
                    Target::Device { device } => d == device,
                    Target::Zone { device, zone } => d == device && z == zone,
                });
                inner.push_and_emit(&devices, &state, &ids);
            }
            Command::Rescan => {
                let _ = inner.mgr_tx.send(ManagerMsg::Rescan);
            }
            Command::ReloadPlugins => {
                let _ = inner.mgr_tx.send(ManagerMsg::Reload);
            }
        }
        Ok(())
    }

    fn query(&self, q: Query) -> Result<Response, ApiError> {
        let inner = &self.inner;
        Ok(match q {
            Query::Devices => {
                let devices = inner.devices.read();
                let state = inner.state.lock();
                Response::Devices(
                    devices
                        .values()
                        .map(|e| state.snapshot(&e.info, &e.telemetry.lock()))
                        .collect(),
                )
            }
            Query::Effects => Response::Effects(
                catch_unwind(zerorgb_engine::effects::builtin_effects).map_err(|_| {
                    ApiError::new(ErrorCode::Internal, "effect registry unavailable")
                })?,
            ),
            Query::Sensors => Response::Sensors(inner.sensors.list()),
            Query::Plugins => Response::Plugins(inner.plugins.read().clone()),
            Query::Status => Response::Status(StatusInfo {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                uptime_secs: inner.started.elapsed().as_secs(),
                device_count: inner.devices.read().len(),
                plugin_count: inner
                    .plugins
                    .read()
                    .iter()
                    .filter(|p| p.error.is_none())
                    .count(),
                plugin_dirs: inner
                    .config
                    .plugin_dirs
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect(),
            }),
        })
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }
}

/// Exponential backoff for interfaces whose driver creation failed.
struct Backoff {
    attempts: u32,
    next: Instant,
}

struct Manager {
    inner: Arc<Inner>,
    /// Keyed by the primary endpoint's path.
    backoff: HashMap<String, Backoff>,
    /// Paths whose open failed with `PermissionDenied` and were already reported (log + alert).
    /// Cleared when the endpoint opens or disappears.
    denied: HashSet<String>,
    /// Per enumeration source (HID backends, then USB, then I2C backends).
    enumerate_failing: Vec<bool>,
    next_generation: std::sync::atomic::AtomicU64,
    /// Paths listed by the last scan; a difference is a USB change (re-plan debounce).
    last_paths: HashSet<String>,
    /// When the set of listed endpoints last changed.
    last_change: Instant,
    /// When the next pending companion re-plan becomes due (pulls the next scan forward).
    replan_due: Option<Instant>,
    /// Re-plans that failed to open or create: device -> (plan, failures, not retried before).
    replan_failed: HashMap<DeviceId, (Vec<PlanKey>, u32, Instant)>,
    /// First scan timestamp at which a running device was observed holding a dead endpoint handle
    /// whose path is still enumerated (same-port ABA re-enumeration debounce).
    dead_since: HashMap<DeviceId, Instant>,
    /// True between `Suspend` and `Resume`: suppresses scans so handles stay released during sleep.
    suspended: bool,
    /// SMBus RAM scan has run in the current session (reset on reload/resume).
    smbus_scanned: bool,
    /// Optional delay after wake before touching SMBus (DDR5 / SMBus settle window).
    smbus_ready_at: Option<Instant>,
    /// PermissionDenied already alerted for SMBus.
    smbus_denied: bool,
    /// Monotonic generation to discard stale background SMBus scan results across suspend/reload.
    smbus_epoch: Arc<std::sync::atomic::AtomicU64>,
}

/// Identity of one planned endpoint: (role, path, USB interface, I2C address).
type PlanKey = (String, String, u8, u8);

fn plan_key(plan: &ClaimPlan) -> Vec<PlanKey> {
    plan.endpoints
        .iter()
        .map(|e| {
            (
                e.role.clone(),
                e.info.path().to_owned(),
                e.usb_interface,
                e.i2c_address,
            )
        })
        .collect()
}

fn guarded<T>(f: impl FnOnce() -> zerorgb_core::Result<T>) -> zerorgb_core::Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(Error::Other("panicked".into())))
}

impl Manager {
    fn new(inner: Arc<Inner>) -> Self {
        let n = inner.hid_backends.len() + inner.usb_backends.len() + inner.i2c_backends.len();
        Self {
            inner,
            backoff: HashMap::new(),
            denied: HashSet::new(),
            enumerate_failing: vec![false; n],
            next_generation: std::sync::atomic::AtomicU64::new(1),
            last_paths: HashSet::new(),
            last_change: Instant::now(),
            replan_due: None,
            replan_failed: HashMap::new(),
            dead_since: HashMap::new(),
            suspended: false,
            smbus_scanned: false,
            smbus_ready_at: None,
            smbus_denied: false,
            smbus_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn run(mut self, rx: crossbeam_channel::Receiver<ManagerMsg>) {
        // Start SMBus RAM detection on its own thread immediately so it runs concurrently
        // with the initial USB/HID scan on this manager thread.
        self.scan_smbus_ram();
        let mut next_scan = Instant::now();
        loop {
            let now = Instant::now();
            let wait = if self.suspended {
                MANAGER_TICK
            } else {
                let mut w = next_scan.saturating_duration_since(now).min(MANAGER_TICK);
                if let Some(ready_at) = self.smbus_ready_at {
                    w = w.min(ready_at.saturating_duration_since(now));
                }
                w
            };
            match rx.recv_timeout(wait) {
                Ok(ManagerMsg::Rescan) => next_scan = Instant::now(),
                Ok(ManagerMsg::Reload) => {
                    self.reload();
                    next_scan = Instant::now();
                }
                Ok(ManagerMsg::Recreate(id)) => {
                    if !self.suspended {
                        self.recreate(&id, None);
                    }
                }
                Ok(ManagerMsg::Suspend(ack)) => {
                    if !self.suspended {
                        self.suspended = true;
                        self.smbus_epoch.fetch_add(1, Ordering::Relaxed);
                        self.inner.stop_plugin_devices();
                        for b in &self.inner.smbus_backends {
                            b.release();
                        }
                        self.smbus_scanned = false;
                        self.smbus_ready_at = None;
                        self.replan_due = None;
                        self.dead_since.clear();
                    }
                    self.inner.flush_state(true);
                    let _ = ack.send(());
                }
                Ok(ManagerMsg::Resume) => {
                    self.backoff.clear();
                    self.denied.clear();
                    self.replan_failed.clear();
                    self.smbus_denied = false;
                    if self.suspended {
                        self.suspended = false;
                        self.dead_since.clear();
                        self.last_paths.clear();
                        self.last_change = Instant::now();
                        self.smbus_scanned = false;
                        self.smbus_ready_at = Some(Instant::now() + Duration::from_secs(3));
                    }
                    next_scan = Instant::now();
                }
                Ok(ManagerMsg::Flush) => {}
                Ok(ManagerMsg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(ManagerMsg::SmbusDriver(epoch, drv)) => {
                    if !self.suspended && epoch == self.smbus_epoch.load(Ordering::Relaxed) {
                        self.smbus_denied = false;
                        let _ = self.add_device_with_kind(
                            ClaimPlan {
                                endpoints: Vec::new(),
                            },
                            Vec::new(),
                            drv,
                            false,
                        );
                    }
                }
                Ok(ManagerMsg::AddExternalDriver(drv)) => {
                    if !self.suspended {
                        let _ = self.add_device_with_kind(
                            ClaimPlan {
                                endpoints: Vec::new(),
                            },
                            Vec::new(),
                            drv,
                            true,
                        );
                    }
                }
                Ok(ManagerMsg::RemoveExternalDriver(id)) => {
                    if self
                        .inner
                        .devices
                        .read()
                        .get(&id)
                        .is_some_and(|e| e.external)
                    {
                        self.inner.stop_device(&id);
                    }
                }
                Ok(ManagerMsg::SmbusPermissionDenied(epoch, msg)) => {
                    if !self.suspended
                        && epoch == self.smbus_epoch.load(Ordering::Relaxed)
                        && !self.smbus_denied
                    {
                        self.smbus_denied = true;
                        tracing::warn!(
                            "SMBus RAM detection requires administrator privileges: {msg}"
                        );
                        self.inner.emit(Event::Alert {
                            level: AlertLevel::Warning,
                            message: "RAM RGB control via PawnIO requires administrator privileges"
                                .into(),
                        });
                    }
                }
                Ok(ManagerMsg::Worker(WorkerNote::StatusChanged(id))) => {
                    if let Some(snap) = self.inner.snapshot_of(&id) {
                        self.inner.emit(Event::StateChanged(snap));
                    }
                }
                Ok(ManagerMsg::Worker(WorkerNote::Gone(id, generation))) => {
                    let current = self
                        .inner
                        .devices
                        .read()
                        .get(&id)
                        .is_some_and(|e| e.generation == generation);
                    if current {
                        self.inner.stop_device(&id);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }

            let now = Instant::now();
            if !self.suspended && self.smbus_ready_at.is_some_and(|t| now >= t) {
                self.scan_smbus_ram();
            }
            if !self.suspended && now >= next_scan {
                if catch_unwind(AssertUnwindSafe(|| self.scan())).is_err() {
                    tracing::error!("device scan panicked");
                }
                next_scan = Instant::now() + SCAN_INTERVAL;
                if let Some(due) = self.replan_due {
                    next_scan = next_scan.min(due);
                }
            }
            self.expire_overrides(now);
            self.inner.flush_state(false);
        }
        self.inner.stop_all_devices();
        self.smbus_epoch.fetch_add(1, Ordering::Relaxed);
        for b in &self.inner.smbus_backends {
            b.release();
        }
        self.inner.flush_state(true);
    }

    fn expire_overrides(&self, now: Instant) {
        let devices = self.inner.devices.read();
        let mut state = self.inner.state.lock();
        let ids = state.expire(now);
        if !ids.is_empty() {
            tracing::debug!("overrides expired for {ids:?}");
            self.inner.push_and_emit(&devices, &state, &ids);
        }
    }

    fn reload(&mut self) {
        let Some(loader) = &self.inner.loader else {
            self.backoff.clear();
            return;
        };
        // Drivers belong to the old plugin instances: stop them first (keep external drivers).
        self.inner.stop_plugin_devices();
        self.smbus_epoch.fetch_add(1, Ordering::Relaxed);
        for b in &self.inner.smbus_backends {
            b.release();
        }
        self.smbus_scanned = false;
        self.smbus_denied = false;
        let (factories, summaries) = loader();
        tracing::info!("reloaded {} plugin(s)", summaries.len());
        *self.inner.factories.write() = factories;
        *self.inner.plugins.write() = summaries;
        self.backoff.clear();
    }

    /// Enumerate every source: HID backends first (indices `0..H`), then USB, then I2C backends.
    fn enumerate_all(&mut self) -> Vec<Option<Vec<TransportInfo>>> {
        let inner = Arc::clone(&self.inner);
        let hid_count = inner.hid_backends.len();
        let mut present = Vec::with_capacity(self.enumerate_failing.len());
        for i in 0..self.enumerate_failing.len() {
            let (name, result) = if i < hid_count {
                let b = &inner.hid_backends[i];
                (
                    b.name(),
                    guarded(|| b.enumerate())
                        .map(|l| l.into_iter().map(TransportInfo::Hid).collect::<Vec<_>>()),
                )
            } else if i < hid_count + inner.usb_backends.len() {
                let b = &inner.usb_backends[i - hid_count];
                (
                    b.name(),
                    guarded(|| b.enumerate())
                        .map(|l| l.into_iter().map(TransportInfo::Usb).collect::<Vec<_>>()),
                )
            } else {
                let b = &inner.i2c_backends[i - hid_count - inner.usb_backends.len()];
                (
                    b.name(),
                    guarded(|| b.enumerate())
                        .map(|l| l.into_iter().map(TransportInfo::I2c).collect::<Vec<_>>()),
                )
            };
            match result {
                Ok(list) => {
                    self.enumerate_failing[i] = false;
                    present.push(Some(list));
                }
                Err(e) => {
                    if !self.enumerate_failing[i] {
                        tracing::warn!("backend {name} enumerate failed: {e}");
                        self.enumerate_failing[i] = true;
                    }
                    present.push(None);
                }
            }
        }
        present
    }

    fn scan(&mut self) {
        let inner = Arc::clone(&self.inner);
        // A failing backend keeps its devices untouched.
        let present = self.enumerate_all();

        // Removals: a device goes when its primary vanished from a healthy source. A vanished
        // companion is handled by `replan_companions` below (recreate without it, or remove the
        // device when the plan cannot do without it).
        let vanished: Vec<DeviceId> = inner
            .devices
            .read()
            .values()
            .filter(|e| {
                e.endpoints.first().is_some_and(|ep| {
                    present[ep.source]
                        .as_ref()
                        .is_some_and(|l| !l.iter().any(|i| i.path() == ep.path))
                })
            })
            .map(|e| e.info.id.clone())
            .collect();
        for id in vanished {
            inner.stop_device(&id);
        }

        let all: Vec<(usize, TransportInfo)> = present
            .iter()
            .enumerate()
            .flat_map(|(si, l)| l.iter().flatten().map(move |i| (si, i.clone())))
            .collect();
        let all_paths: HashSet<&str> = all.iter().map(|(_, i)| i.path()).collect();
        if all_paths.len() != self.last_paths.len()
            || all_paths.iter().any(|p| !self.last_paths.contains(*p))
        {
            self.last_paths = all_paths.iter().map(|p| (*p).to_owned()).collect();
            self.last_change = Instant::now();
        }
        self.backoff.retain(|p, _| all_paths.contains(p.as_str()));
        self.denied.retain(|p| all_paths.contains(p.as_str()));

        // Additions.
        let mut claimed: HashSet<String> = inner
            .devices
            .read()
            .values()
            .flat_map(|e| e.endpoints.iter().map(|ep| ep.path.clone()))
            .collect();
        let factories = inner.factories.read().clone();
        let now = Instant::now();
        for (_, primary) in &all {
            let path = primary.path();
            if claimed.contains(path) || self.backoff.get(path).is_some_and(|b| b.next > now) {
                continue;
            }
            let Some(factory) = factories
                .iter()
                .find(|f| catch_unwind(AssertUnwindSafe(|| f.matches(primary))).unwrap_or(false))
            else {
                continue;
            };
            let unclaimed: Vec<TransportInfo> = all
                .iter()
                .filter(|(_, i)| !claimed.contains(i.path()))
                .map(|(_, i)| i.clone())
                .collect();
            let plan = match catch_unwind(AssertUnwindSafe(|| factory.plan(primary, &unclaimed))) {
                Ok(Some(plan)) if plan_is_sane(&plan, primary, &unclaimed) => plan,
                Ok(Some(_)) => {
                    tracing::warn!("{}: invalid claim plan for {path}, ignoring", factory.id());
                    continue;
                }
                Ok(None) => {
                    tracing::debug!(
                        "{}: {path} matches but its companions are missing",
                        factory.id()
                    );
                    continue;
                }
                Err(_) => {
                    tracing::error!("{}: plan() panicked for {path}", factory.id());
                    continue;
                }
            };
            let opened_with_dead = match self.open_plan(&plan, &all) {
                Ok(o) => o,
                Err((failing, e)) => {
                    self.fail(path, factory.id(), &failing, &e);
                    continue;
                }
            };
            let (opened, sources): (Vec<OpenedEndpoint>, Vec<ClaimedEndpoint>) = opened_with_dead
                .into_iter()
                .map(|(o, dead)| {
                    let ep_path = o.info.path().to_owned();
                    let ep = ClaimedEndpoint {
                        source: source_of(&all, &ep_path),
                        path: ep_path,
                        dead,
                    };
                    (o, ep)
                })
                .unzip();
            let settings = catch_unwind(AssertUnwindSafe(|| factory.device_id(&plan)))
                .map(|id| inner.state.lock().settings_of(&id))
                .unwrap_or_default();
            match guarded(|| factory.create(opened, &settings)) {
                Ok(driver) => {
                    if self.add_device(plan.clone(), sources.clone(), driver) {
                        self.backoff.remove(path);
                        claimed.extend(sources.into_iter().map(|e| e.path));
                    } else {
                        self.fail(
                            path,
                            factory.id(),
                            path,
                            &Error::Other("duplicate device id".into()),
                        );
                    }
                }
                Err(e) => self.fail(path, factory.id(), path, &e),
            }
        }

        self.replan_companions(&present, &all);
        self.scan_smbus_ram();
    }

    fn scan_smbus_ram(&mut self) {
        if self.smbus_scanned || self.inner.smbus_backends.is_empty() {
            return;
        }
        if let Some(ready_at) = self.smbus_ready_at {
            if Instant::now() < ready_at {
                return;
            }
            self.smbus_ready_at = None;
        }
        self.smbus_scanned = true;
        let epoch = self.smbus_epoch.fetch_add(1, Ordering::Relaxed) + 1;
        let epoch_ref = Arc::clone(&self.smbus_epoch);
        let backends = self.inner.smbus_backends.clone();
        let manager_tx = self.inner.mgr_tx.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("zerorgb-smbus-detect".into())
            .spawn(move || {
                for b in backends {
                    if epoch_ref.load(Ordering::Relaxed) != epoch {
                        return;
                    }
                    match guarded(|| b.enumerate()) {
                        Ok(buses) => {
                            zerorgb_ram::detect_ram_drivers_streaming(&buses, &mut |drv| {
                                if epoch_ref.load(Ordering::Relaxed) == epoch {
                                    let _ = manager_tx.send(ManagerMsg::SmbusDriver(epoch, drv));
                                }
                            });
                        }
                        Err(Error::PermissionDenied(msg)) => {
                            if epoch_ref.load(Ordering::Relaxed) == epoch {
                                let _ =
                                    manager_tx.send(ManagerMsg::SmbusPermissionDenied(epoch, msg));
                            }
                        }
                        Err(Error::NotFound(msg)) => {
                            tracing::info!("SMBus backend {} unavailable: {msg}", b.name());
                        }
                        Err(e) => {
                            tracing::warn!("SMBus backend {} failed: {e}", b.name());
                        }
                    }
                }
            })
        {
            tracing::warn!("failed to spawn SMBus RAM detection thread: {e}");
        }
    }

    /// Companion hot-plug. For every running device, ask its factory for a plan over the
    /// device's primary and every listed endpoint that no *other* device owns (its own endpoints
    /// included). Then:
    /// * same plan: nothing to do;
    /// * no plan (a required companion is gone) or an invalid one: if one of the device's
    ///   endpoints vanished, the device is removed (the pre-hot-plug behaviour), else left alone;
    /// * a plan that keeps every still-listed endpoint of the running plan (so it only adds
    ///   unclaimed endpoints and / or drops vanished ones): once the endpoint set has been quiet
    ///   for [`REPLAN_DEBOUNCE`], the driver is recreated in place with it ([`Self::recreate`]);
    /// * a plan that would swap endpoints the device still holds: ignored (no churn), or the
    ///   device is removed if something vanished, as above.
    ///
    /// Additions run first, so a new primary claims its companions before running devices grow.
    fn replan_companions(
        &mut self,
        present: &[Option<Vec<TransportInfo>>],
        all: &[(usize, TransportInfo)],
    ) {
        let inner = Arc::clone(&self.inner);
        let factories = inner.factories.read().clone();
        let running: Vec<(DeviceId, ClaimPlan, Vec<ClaimedEndpoint>, String)> = inner
            .devices
            .read()
            .values()
            .filter(|e| !e.external)
            .map(|e| {
                (
                    e.info.id.clone(),
                    e.plan.clone(),
                    e.endpoints.clone(),
                    e.info.plugin_id.clone(),
                )
            })
            .collect();
        self.replan_failed
            .retain(|id, _| running.iter().any(|(r, ..)| r == id));
        self.dead_since
            .retain(|id, _| running.iter().any(|(r, ..)| r == id));
        self.replan_due = None;
        let listed = |path: &str| all.iter().any(|(_, i)| i.path() == path);
        let now = Instant::now();
        for (id, plan, endpoints, plugin_id) in running {
            // An endpoint of a failing source is neither present nor gone: try again later.
            if endpoints
                .iter()
                .any(|ep| present.get(ep.source).is_none_or(Option::is_none))
            {
                continue;
            }
            let Some(primary) = endpoints
                .first()
                .and_then(|ep| all.iter().find(|(_, i)| i.path() == ep.path))
            else {
                continue; // primary gone: removed above
            };
            let primary = &primary.1;
            let vanished = endpoints.iter().any(|ep| !listed(&ep.path));
            let has_dead = endpoints
                .iter()
                .any(|ep| ep.dead.load(Ordering::Relaxed) && listed(&ep.path));
            let dead_at = if has_dead {
                Some(*self.dead_since.entry(id.clone()).or_insert(now))
            } else {
                self.dead_since.remove(&id);
                None
            };
            let Some(factory) = factories.iter().find(|f| f.id() == plugin_id) else {
                continue;
            };
            let others: HashSet<String> = inner
                .devices
                .read()
                .values()
                .filter(|e| e.info.id != id)
                .flat_map(|e| e.endpoints.iter().map(|ep| ep.path.clone()))
                .collect();
            let pool: Vec<TransportInfo> = all
                .iter()
                .filter(|(_, i)| !others.contains(i.path()))
                .map(|(_, i)| i.clone())
                .collect();
            let new_plan = match catch_unwind(AssertUnwindSafe(|| factory.plan(primary, &pool))) {
                Ok(Some(p)) if plan_is_sane(&p, primary, &pool) => Some(p),
                Ok(Some(_)) => {
                    tracing::warn!(
                        "{id}: invalid claim plan while re-planning companions, ignoring"
                    );
                    None
                }
                Ok(None) => None,
                Err(_) => {
                    tracing::error!("{id}: plan() panicked while re-planning companions");
                    None
                }
            };
            let Some(new_plan) = new_plan else {
                if vanished {
                    tracing::info!("{id}: a required endpoint is gone");
                    inner.stop_device(&id);
                }
                continue;
            };
            let key = plan_key(&new_plan);
            let old_key = plan_key(&plan);
            if key == old_key && !has_dead {
                self.replan_failed.remove(&id);
                continue;
            }
            let keeps_held = plan.endpoints.iter().all(|old| {
                !listed(old.info.path())
                    || new_plan
                        .endpoints
                        .iter()
                        .any(|n| n.role == old.role && n.info.path() == old.info.path())
            });
            if !keeps_held {
                if vanished {
                    inner.stop_device(&id);
                }
                continue;
            }
            if self
                .replan_failed
                .get(&id)
                .is_some_and(|(k, _, until)| *k == key && now < *until)
            {
                continue;
            }
            let change_at = dead_at.map_or(self.last_change, |t| self.last_change.max(t));
            let due = change_at + REPLAN_DEBOUNCE;
            if now < due {
                self.replan_due = Some(self.replan_due.map_or(due, |d| d.min(due)));
                continue;
            }
            let sources: Vec<usize> = new_plan
                .endpoints
                .iter()
                .map(|e| source_of(all, e.info.path()))
                .collect();
            if has_dead && key == old_key {
                tracing::info!(
                    "{id}: endpoint disconnected in place ({} endpoints), recreating the driver",
                    new_plan.endpoints.len()
                );
            } else {
                tracing::info!(
                    "{id}: companions changed ({} -> {} endpoints), recreating the driver",
                    plan.endpoints.len(),
                    new_plan.endpoints.len()
                );
            }
            if self.recreate(&id, Some((new_plan, sources))) {
                self.replan_failed.remove(&id);
            } else {
                let failures = match self.replan_failed.get(&id) {
                    Some((k, n, _)) if *k == key => n + 1,
                    _ => 1,
                };
                let wait = REPLAN_RETRY
                    .saturating_mul(1 << (failures - 1).min(4))
                    .min(CREATE_BACKOFF_MAX);
                self.replan_failed
                    .insert(id, (key, failures, Instant::now() + wait));
            }
        }
    }

    /// Open every endpoint of `plan`. All-or-nothing: on failure the already opened ones are
    /// dropped (released) and the failing path is returned with the error.
    fn open_plan(
        &mut self,
        plan: &ClaimPlan,
        all: &[(usize, TransportInfo)],
    ) -> Result<OpenedPlan, (String, Error)> {
        let inner = Arc::clone(&self.inner);
        let hid_count = inner.hid_backends.len();
        let usb_end = hid_count + inner.usb_backends.len();
        let mut opened = Vec::with_capacity(plan.endpoints.len());
        for planned in &plan.endpoints {
            let path = planned.info.path().to_owned();
            let Some(&(si, _)) = all.iter().find(|(_, i)| i.path() == path) else {
                return Err((path.clone(), Error::NotFound(path)));
            };
            let dead = Arc::new(AtomicBool::new(false));
            let handle = match &planned.info {
                TransportInfo::Hid(info) if si < hid_count => {
                    let b = &inner.hid_backends[si];
                    let dead = Arc::clone(&dead);
                    guarded(|| b.open(info))
                        .map(|d| TransportHandle::Hid(Box::new(TrackedHid { inner: d, dead })))
                }
                TransportInfo::Usb(info) if (hid_count..usb_end).contains(&si) => {
                    let b = &inner.usb_backends[si - hid_count];
                    let dead = Arc::clone(&dead);
                    guarded(|| b.open(info, planned.usb_interface))
                        .map(|d| TransportHandle::Usb(Box::new(TrackedUsb { inner: d, dead })))
                }
                TransportInfo::I2c(info) if si >= usb_end => {
                    let b = &inner.i2c_backends[si - usb_end];
                    let dead = Arc::clone(&dead);
                    guarded(|| b.open(info, planned.i2c_address))
                        .map(|d| TransportHandle::I2c(Box::new(TrackedI2c { inner: d, dead })))
                }
                _ => Err(Error::Other(
                    "endpoint kind does not match its backend".into(),
                )),
            };
            match handle {
                Ok(handle) => {
                    self.denied.remove(&path);
                    opened.push((
                        OpenedEndpoint {
                            role: planned.role.clone(),
                            info: planned.info.clone(),
                            handle,
                        },
                        dead,
                    ));
                }
                Err(e) => return Err((path, e)),
            }
        }
        Ok(opened)
    }

    /// Schedule a retry for `primary` with exponential backoff. `failing` is the endpoint that
    /// could not be opened (the primary itself or a companion). `PermissionDenied` (another
    /// program holds the device) is logged and alerted once per path, not on every retry.
    fn fail(&mut self, primary: &str, plugin: &str, failing: &str, err: &Error) {
        let b = self.backoff.entry(primary.to_owned()).or_insert(Backoff {
            attempts: 0,
            next: Instant::now(),
        });
        let delay = CREATE_BACKOFF_BASE
            .saturating_mul(1u32 << b.attempts.min(10))
            .min(CREATE_BACKOFF_MAX);
        b.attempts += 1;
        b.next = Instant::now() + delay;
        let (attempts, secs) = (b.attempts, delay.as_secs());
        if matches!(err, Error::PermissionDenied(_)) {
            if self.denied.insert(failing.to_owned()) {
                tracing::warn!("{plugin}: cannot open {failing} ({err}); retrying every so often");
                self.inner.emit(Event::Alert {
                    level: AlertLevel::Warning,
                    message: format!("{plugin}: {failing} is in use by another program ({err})"),
                });
            } else {
                tracing::debug!(
                    "{plugin}: {failing} still unavailable ({err}); retry #{attempts} in {secs}s"
                );
            }
            return;
        }
        tracing::warn!(
            "{plugin}: cannot initialize {primary} ({err}); retry #{attempts} in {secs}s"
        );
    }

    /// Spawn the worker thread of `driver`. The caller holds the `devices` write lock and the
    /// `state` lock, so the worker starts from a state no command can have missed.
    fn spawn_worker(
        &self,
        info: &DeviceInfo,
        driver: Box<dyn DeviceDriver>,
        state: &StateStore,
    ) -> Option<SpawnedWorker> {
        let inner = &self.inner;
        let telemetry = Arc::new(Mutex::new(Telemetry::default()));
        let (tx, rx) = crossbeam_channel::unbounded();
        let ctx = WorkerCtx {
            driver,
            info: info.clone(),
            rx,
            self_tx: tx.clone(),
            notes: inner.mgr_tx.clone(),
            events: inner.events.clone(),
            telemetry: Arc::clone(&telemetry),
            desired: state.desired(info),
            generation: self.next_generation.fetch_add(1, Ordering::Relaxed),
            sensors: Arc::clone(&inner.sensors),
        };
        let generation = ctx.generation;
        let id = &info.id;
        match std::thread::Builder::new()
            .name(format!("zerorgb-dev-{id}"))
            .spawn(move || worker::run(ctx))
        {
            Ok(join) => Some(SpawnedWorker {
                tx,
                telemetry,
                join,
                generation,
            }),
            Err(e) => {
                tracing::error!("{id}: cannot spawn worker: {e}");
                None
            }
        }
    }

    /// Spawn a worker for a freshly created driver. Returns false on duplicate ids.
    fn add_device(
        &self,
        plan: ClaimPlan,
        endpoints: Vec<ClaimedEndpoint>,
        driver: Box<dyn DeviceDriver>,
    ) -> bool {
        self.add_device_with_kind(plan, endpoints, driver, false)
    }

    fn add_device_with_kind(
        &self,
        plan: ClaimPlan,
        endpoints: Vec<ClaimedEndpoint>,
        mut driver: Box<dyn DeviceDriver>,
        external: bool,
    ) -> bool {
        let inner = &self.inner;
        let info = match catch_unwind(AssertUnwindSafe(|| driver.info().clone())) {
            Ok(i) => i,
            Err(_) => return false,
        };
        let id = info.id.clone();
        let mut devices = inner.devices.write();
        if devices.contains_key(&id) {
            drop(devices);
            let _ = guarded(|| {
                driver.shutdown();
                Ok(())
            });
            return false;
        }
        let state = inner.state.lock();
        let Some(SpawnedWorker {
            tx,
            telemetry,
            join,
            generation,
        }) = self.spawn_worker(&info, driver, &state)
        else {
            return false;
        };
        let snap = state.snapshot(&info, &telemetry.lock());
        devices.insert(
            id.clone(),
            DeviceEntry {
                info,
                plan,
                endpoints: endpoints.clone(),
                tx,
                telemetry,
                join: Some(join),
                generation,
                external,
            },
        );
        let paths: Vec<&str> = endpoints.iter().map(|e| e.path.as_str()).collect();
        tracing::info!("{id}: added ({})", paths.join(", "));
        inner.emit(Event::DeviceAdded(snap));
        true
    }

    /// Restart the driver of `id` in place: shut the old one down (releasing its endpoints), open
    /// the endpoints again, create a new driver with the persisted settings and swap it in. User
    /// state (lighting, fans, displays) lives in the state store and is applied to the new worker.
    /// Subscribers see one `StateChanged` carrying the new `DeviceInfo`.
    ///
    /// `replacement` = `None`: same plan (settings changed). `Some`: a new plan from
    /// [`Self::replan_companions`]; if it cannot be opened or created, the previous plan is tried
    /// again before giving up. If the device cannot be brought back at all it is removed and the
    /// regular scan retries with backoff. Returns false when `replacement` (or, for `None`, the
    /// same plan) could not be used.
    fn recreate(&mut self, id: &DeviceId, replacement: Option<(ClaimPlan, Vec<usize>)>) -> bool {
        self.dead_since.remove(id);
        let inner = Arc::clone(&self.inner);
        let taken = {
            let mut devices = inner.devices.write();
            devices.get_mut(id).map(|e| {
                (
                    e.plan.clone(),
                    e.endpoints.clone(),
                    e.info.plugin_id.clone(),
                    e.tx.clone(),
                    e.join.take(),
                )
            })
        };
        let Some((old_plan, old_endpoints, plugin_id, tx, join)) = taken else {
            return false;
        };
        let _ = tx.send(WorkerCmd::Stop);
        if let Some(h) = join {
            if h.join().is_err() {
                tracing::error!("{id}: worker thread panicked");
            }
        }
        let old_sources: Vec<usize> = old_endpoints.iter().map(|c| c.source).collect();
        let hot_plug = replacement.is_some();
        let factory = inner
            .factories
            .read()
            .iter()
            .find(|f| f.id() == plugin_id)
            .cloned();
        let mut attempts = Vec::new();
        let same_plan = match &replacement {
            Some((new_plan, _)) => plan_key(new_plan) == plan_key(&old_plan),
            None => false,
        };
        if let Some(r) = replacement {
            attempts.push(r);
        }
        if !same_plan {
            attempts.push((old_plan, old_sources));
        }
        let mut first_ok = true;
        let mut last_err = None;
        let mut idx = 0;
        while idx < attempts.len() {
            let (plan, sources) = attempts[idx].clone();
            let i = idx;
            idx += 1;
            let mut failing_companion: Option<String> = None;
            let result = (|| -> Result<RecreatedDriver, Error> {
                let factory = factory
                    .clone()
                    .ok_or_else(|| Error::NotFound(format!("plugin {plugin_id}")))?;
                let all: Vec<(usize, TransportInfo)> = plan
                    .endpoints
                    .iter()
                    .zip(&sources)
                    .map(|(p, &si)| (si, p.info.clone()))
                    .collect();
                let opened_with_dead = self.open_plan(&plan, &all).map_err(|(failing, e)| {
                    if plan
                        .endpoints
                        .first()
                        .is_some_and(|primary| primary.info.path() != failing)
                    {
                        failing_companion = Some(failing);
                    }
                    e
                })?;
                let (opened, endpoints): (Vec<OpenedEndpoint>, Vec<ClaimedEndpoint>) =
                    opened_with_dead
                        .into_iter()
                        .zip(&sources)
                        .map(|((o, dead), &source)| {
                            let path = o.info.path().to_owned();
                            (o, ClaimedEndpoint { source, path, dead })
                        })
                        .unzip();
                let settings = inner.state.lock().settings_of(id);
                let driver = guarded(|| factory.create(opened, &settings))?;
                let info = catch_unwind(AssertUnwindSafe(|| driver.info().clone()))
                    .map_err(|_| Error::Other("driver panicked".into()))?;
                if &info.id != id {
                    return Err(Error::Other(format!(
                        "device id changed from {id} to {}",
                        info.id
                    )));
                }
                Ok(RecreatedDriver {
                    driver,
                    info,
                    endpoints,
                })
            })();
            match result {
                Ok(RecreatedDriver {
                    driver,
                    info,
                    endpoints,
                }) => {
                    let mut devices = inner.devices.write();
                    let state = inner.state.lock();
                    let Some(SpawnedWorker {
                        tx,
                        telemetry,
                        join,
                        generation,
                    }) = self.spawn_worker(&info, driver, &state)
                    else {
                        drop(state);
                        drop(devices);
                        inner.stop_device(id);
                        return false;
                    };
                    let snap = state.snapshot(&info, &telemetry.lock());
                    let count = plan.endpoints.len();
                    devices.insert(
                        id.clone(),
                        DeviceEntry {
                            info,
                            plan,
                            endpoints,
                            tx,
                            telemetry,
                            join: Some(join),
                            generation,
                            external: false,
                        },
                    );
                    drop(state);
                    drop(devices);
                    match (hot_plug, i) {
                        (false, _) => tracing::info!("{id}: reinitialized with new settings"),
                        (true, 0) => tracing::info!("{id}: reinitialized with {count} endpoint(s)"),
                        (true, _) => {
                            tracing::info!("{id}: reinitialized with its previous endpoints")
                        }
                    }
                    inner.emit(Event::StateChanged(snap));
                    return first_ok;
                }
                Err(e) => {
                    // When an in-place dead-handle recovery fails because an optional companion
                    // cannot be reopened right away, fall back to a plan without that companion
                    // so primary TX/RX control stays running while re-planning backs off.
                    if hot_plug && idx == attempts.len() {
                        if let (Some(bad_path), Some(factory), Some(primary)) =
                            (&failing_companion, &factory, plan.endpoints.first())
                        {
                            let pool: Vec<TransportInfo> = plan
                                .endpoints
                                .iter()
                                .filter(|ep| ep.info.path() != bad_path)
                                .map(|ep| ep.info.clone())
                                .collect();
                            if let Ok(Some(fb_plan)) = catch_unwind(AssertUnwindSafe(|| {
                                factory.plan(&primary.info, &pool)
                            })) {
                                if plan_is_sane(&fb_plan, &primary.info, &pool)
                                    && attempts
                                        .iter()
                                        .all(|(p, _)| plan_key(p) != plan_key(&fb_plan))
                                {
                                    let fb_sources: Vec<usize> = fb_plan
                                        .endpoints
                                        .iter()
                                        .map(|ep| {
                                            plan.endpoints
                                                .iter()
                                                .zip(&sources)
                                                .find(|(p, _)| p.info.path() == ep.info.path())
                                                .map_or(0, |(_, &s)| s)
                                        })
                                        .collect();
                                    attempts.push((fb_plan, fb_sources));
                                }
                            }
                        }
                    }
                    if hot_plug && i == 0 && idx < attempts.len() {
                        tracing::warn!("{id}: cannot use the changed companions: {e}; trying the previous endpoints");
                        inner.emit(Event::Alert {
                            level: AlertLevel::Warning,
                            message: format!("{id}: a newly connected part could not be opened ({e}); keeping the previous setup"),
                        });
                    }
                    first_ok = false;
                    last_err = Some(e);
                }
            }
        }
        let e = last_err.unwrap_or_else(|| Error::Other("nothing to recreate".into()));
        let what = if hot_plug {
            "after a companion change"
        } else {
            "after a settings change"
        };
        tracing::warn!("{id}: cannot reinitialize {what}: {e}");
        inner.emit(Event::Alert {
            level: AlertLevel::Warning,
            message: format!("{id}: reinitializing {what} failed: {e}"),
        });
        // The worker is already stopped; drop the entry and let the scan bring it back.
        inner.stop_device(id);
        false
    }
}

/// Index of the enumeration source that listed `path`.
fn source_of(all: &[(usize, TransportInfo)], path: &str) -> usize {
    all.iter()
        .find(|(_, i)| i.path() == path)
        .map_or(0, |(si, _)| *si)
}

/// A factory's plan must start with the primary (the only endpoint with the primary role) and use
/// distinct unclaimed endpoints; anything else is a plugin bug and is ignored. A companion role
/// may repeat (`multiple = true` roles take every matching endpoint); whether a role may repeat is
/// the factory's business (the plugin host rejects repeats of single roles in `create`).
fn plan_is_sane(plan: &ClaimPlan, primary: &TransportInfo, unclaimed: &[TransportInfo]) -> bool {
    let mut paths = HashSet::new();
    plan.endpoints
        .first()
        .is_some_and(|e| e.info.path() == primary.path() && e.role == zerorgb_core::PRIMARY_ROLE)
        && plan.endpoints.iter().enumerate().all(|(i, e)| {
            (i == 0) == (e.role == zerorgb_core::PRIMARY_ROLE)
                && paths.insert(e.info.path())
                && unclaimed.iter().any(|u| u.path() == e.info.path())
        })
}

#[cfg(test)]
mod tests;
