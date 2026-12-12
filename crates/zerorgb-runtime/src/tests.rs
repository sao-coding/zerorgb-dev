//! Runtime tests with an in-test HID backend and driver factory (no plugin host, no hidapi).

use super::*;
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use zerorgb_api::{AlertLevel, DeviceStatus};
use zerorgb_core::device::{FanChannelInfo, ZoneInfo, ZoneKind};
use zerorgb_core::display::{
    DisplayInfo, DisplayMode, DisplayState, EncodedImage, FitMode, ImageFormat,
};
use zerorgb_core::fan::{CurvePoint, FanCurve};
use zerorgb_core::lighting::{EffectDescriptor, EffectParams};
use zerorgb_core::settings::{SettingDescriptor, SettingKind, SettingValue};
use zerorgb_core::transport::{HidDevice, HidDeviceInfo};
use zerorgb_core::{LightingFrame, PlannedEndpoint, Rgb, PRIMARY_ROLE};
use zerorgb_transport::{VirtualUsbBackend, VirtualUsbHandle, VirtualUsbSpec};

const VID: u16 = 0xAAAA;

#[derive(Default)]
struct FakeBackend {
    devices: Mutex<Vec<HidDeviceInfo>>,
}

impl FakeBackend {
    fn plug(&self, name: &str) {
        self.devices.lock().push(HidDeviceInfo {
            path: format!("fake:{name}"),
            vendor_id: VID,
            product_id: 1,
            usage_page: 0xFF00,
            usage: 1,
            interface_number: 0,
            serial_number: Some(name.to_owned()),
            manufacturer: None,
            product: None,
        });
    }
    fn unplug(&self, name: &str) {
        self.devices
            .lock()
            .retain(|d| d.path != format!("fake:{name}"));
    }
}

struct FakeHid(HidDeviceInfo);

impl HidDevice for FakeHid {
    fn info(&self) -> &HidDeviceInfo {
        &self.0
    }
    fn write(&mut self, d: &[u8]) -> zerorgb_core::Result<usize> {
        Ok(d.len())
    }
    fn send_feature_report(&mut self, _: &[u8]) -> zerorgb_core::Result<()> {
        Ok(())
    }
    fn get_feature_report(&mut self, _: &mut [u8]) -> zerorgb_core::Result<usize> {
        Ok(0)
    }
    fn read_timeout(&mut self, _: &mut [u8], _: i32) -> zerorgb_core::Result<usize> {
        Ok(0)
    }
}

impl HidBackend for FakeBackend {
    fn name(&self) -> &str {
        "fake"
    }
    fn enumerate(&self) -> zerorgb_core::Result<Vec<HidDeviceInfo>> {
        Ok(self.devices.lock().clone())
    }
    fn open(&self, info: &HidDeviceInfo) -> zerorgb_core::Result<Box<dyn HidDevice>> {
        Ok(Box::new(FakeHid(info.clone())))
    }
}

/// What the fake drivers observed.
#[derive(Default)]
struct Log {
    /// zone -> last colors received.
    last: HashMap<String, Vec<Rgb>>,
    frames: usize,
    fan_sets: Vec<(String, u8)>,
    shutdowns: usize,
    /// Next render returns `Disconnected`.
    disconnect: bool,
    /// Every `apply_hardware_mode` offer, in order.
    hw_offers: Vec<(String, LightingMode)>,
    /// Which offers the fake device accepts: `hw:` ids always, plus `Off` when set.
    accept_off: bool,
    /// Settings every `create` call received, in order.
    settings_seen: Vec<zerorgb_core::settings::DeviceSettings>,
    /// Frames received by the screen "lcd".
    display_frames: Vec<EncodedImage>,
    brightness: Vec<u8>,
    /// Next `set_display_brightness` fails with a transient plugin error.
    fail_brightness_once: bool,
}

struct FakeDriver {
    info: DeviceInfo,
    log: Arc<Mutex<Log>>,
}

impl DeviceDriver for FakeDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn render(&mut self, frame: &LightingFrame) -> zerorgb_core::Result<()> {
        let mut log = self.log.lock();
        if log.disconnect {
            return Err(Error::Disconnected);
        }
        log.frames += 1;
        for (z, c) in &frame.zones {
            log.last.insert(z.clone(), c.clone());
        }
        Ok(())
    }
    fn apply_hardware_mode(
        &mut self,
        zone: &str,
        mode: &LightingMode,
    ) -> zerorgb_core::Result<bool> {
        let mut log = self.log.lock();
        log.hw_offers.push((zone.to_owned(), mode.clone()));
        Ok(match mode {
            LightingMode::Effect { effect, .. } => effect.starts_with("hw:"),
            LightingMode::Off => log.accept_off,
            _ => false,
        })
    }
    fn set_fan_percent(&mut self, channel: &str, percent: u8) -> zerorgb_core::Result<()> {
        self.log.lock().fan_sets.push((channel.to_owned(), percent));
        Ok(())
    }
    fn read_fan_rpm(&mut self) -> zerorgb_core::Result<HashMap<String, u32>> {
        Ok(HashMap::from([("fan1".to_owned(), 900)]))
    }
    fn display_frame(&mut self, display: &str, image: &EncodedImage) -> zerorgb_core::Result<()> {
        assert_eq!(display, "lcd");
        self.log.lock().display_frames.push(image.clone());
        Ok(())
    }
    fn set_display_brightness(&mut self, _display: &str, percent: u8) -> zerorgb_core::Result<()> {
        let mut log = self.log.lock();
        if log.fail_brightness_once {
            log.fail_brightness_once = false;
            return Err(Error::Plugin {
                plugin: "test.fake".into(),
                message: "transient brightness failure".into(),
            });
        }
        log.brightness.push(percent);
        Ok(())
    }
    fn shutdown(&mut self) {
        self.log.lock().shutdowns += 1;
    }
}

struct FakeFactory {
    log: Arc<Mutex<Log>>,
    creates: AtomicUsize,
    keepalive_ms: Option<u32>,
}

impl DriverFactory for FakeFactory {
    fn id(&self) -> &str {
        "test.fake"
    }
    fn matches(&self, primary: &TransportInfo) -> bool {
        matches!(primary, TransportInfo::Hid(h) if h.vendor_id == VID)
    }
    fn plan(&self, primary: &TransportInfo, _unclaimed: &[TransportInfo]) -> Option<ClaimPlan> {
        Some(single_plan(primary))
    }
    fn device_id(&self, plan: &ClaimPlan) -> DeviceId {
        DeviceId::new(
            self.id(),
            plan.endpoints[0].info.serial_number().unwrap_or("tx"),
        )
    }
    fn create(
        &self,
        endpoints: Vec<OpenedEndpoint>,
        settings: &zerorgb_core::settings::DeviceSettings,
    ) -> zerorgb_core::Result<Box<dyn DeviceDriver>> {
        self.creates.fetch_add(1, Ordering::SeqCst);
        self.log.lock().settings_seen.push(settings.clone());
        let leds = match settings.get("leds") {
            Some(SettingValue::Int(n)) => *n as u32,
            _ => 4,
        };
        let serial = endpoints[0]
            .info
            .serial_number()
            .unwrap_or_default()
            .to_owned();
        Ok(Box::new(FakeDriver {
            info: DeviceInfo {
                id: DeviceId::new("test.fake", &serial),
                name: "Fake".into(),
                vendor: "Test".into(),
                plugin_id: "test.fake".into(),
                zones: vec![ZoneInfo {
                    id: "z1".into(),
                    name: "Zone 1".into(),
                    led_count: leds,
                    kind: ZoneKind::Linear,
                    hardware_effects: vec![EffectDescriptor {
                        id: "hw:rainbow".into(),
                        name: "Rainbow".into(),
                        color_count: 0,
                        uses_speed: true,
                    }],
                    animation_upload: None,
                }],
                fans: vec![FanChannelInfo {
                    id: "fan1".into(),
                    name: "Fan 1".into(),
                    has_rpm: true,
                    is_pump: false,
                    min_percent: 20,
                    allow_zero: false,
                }],
                sensors: vec![],
                displays: vec![DisplayInfo {
                    id: "lcd".into(),
                    name: "LCD".into(),
                    width: 8,
                    height: 8,
                    shape: Default::default(),
                    format: ImageFormat::Rgb888,
                    max_fps: 20,
                    max_bytes: None,
                    has_brightness: true,
                    keepalive_ms: self.keepalive_ms,
                    rotation_offset: 0,
                }],
                settings: vec![SettingDescriptor {
                    key: "leds".into(),
                    name: "LEDs".into(),
                    description: None,
                    kind: SettingKind::Int { min: 1, max: 100 },
                    default: SettingValue::Int(4),
                }],
                max_fps: 60,
            },
            log: Arc::clone(&self.log),
        }))
    }
}

fn single_plan(primary: &TransportInfo) -> ClaimPlan {
    ClaimPlan {
        endpoints: vec![PlannedEndpoint {
            role: PRIMARY_ROLE.into(),
            info: primary.clone(),
            usb_interface: 0,
            i2c_address: 0,
        }],
    }
}

const USB_VID: u16 = 0xBBBB;

/// A TX/RX pair: primary USB device (pid 1) plus a required companion (pid 2, role "rx").
struct PairFactory {
    log: Arc<Mutex<Log>>,
}

struct PairDriver {
    info: DeviceInfo,
    log: Arc<Mutex<Log>>,
    /// Kept alive: dropping the endpoints releases the USB claims.
    endpoints: Vec<OpenedEndpoint>,
}

impl DeviceDriver for PairDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn render(&mut self, frame: &LightingFrame) -> zerorgb_core::Result<()> {
        // Frames go to the primary; the companion proves it is usable by echoing on its endpoint.
        let colors = frame.zones.values().next().cloned().unwrap_or_default();
        let bytes: Vec<u8> = colors.iter().flat_map(|c| [c.r, c.g, c.b]).collect();
        for ep in &mut self.endpoints {
            if let TransportHandle::Usb(d) = &mut ep.handle {
                d.write_endpoint(0x01, &bytes, 100)?;
            }
        }
        self.log.lock().frames += 1;
        Ok(())
    }
    fn shutdown(&mut self) {
        self.log.lock().shutdowns += 1;
    }
}

impl DriverFactory for PairFactory {
    fn id(&self) -> &str {
        "test.pair"
    }
    fn matches(&self, primary: &TransportInfo) -> bool {
        matches!(primary, TransportInfo::Usb(u) if u.vendor_id == USB_VID && u.product_id == 1)
    }
    fn plan(&self, primary: &TransportInfo, unclaimed: &[TransportInfo]) -> Option<ClaimPlan> {
        let rx = unclaimed
            .iter()
            .find(|u| u.vendor_id() == USB_VID && u.product_id() == 2)?;
        let mut plan = single_plan(primary);
        plan.endpoints.push(PlannedEndpoint {
            role: "rx".into(),
            info: rx.clone(),
            usb_interface: 0,
            i2c_address: 0,
        });
        Some(plan)
    }
    fn device_id(&self, plan: &ClaimPlan) -> DeviceId {
        DeviceId::new(
            self.id(),
            plan.endpoints[0].info.serial_number().unwrap_or("tx"),
        )
    }
    fn create(
        &self,
        endpoints: Vec<OpenedEndpoint>,
        _settings: &zerorgb_core::settings::DeviceSettings,
    ) -> zerorgb_core::Result<Box<dyn DeviceDriver>> {
        assert_eq!(endpoints.len(), 2);
        assert_eq!(
            (endpoints[0].role.as_str(), endpoints[1].role.as_str()),
            ("main", "rx")
        );
        let info = DeviceInfo {
            id: DeviceId::new(
                "test.pair",
                endpoints[0].info.serial_number().unwrap_or("tx"),
            ),
            name: "Pair".into(),
            vendor: "Test".into(),
            plugin_id: "test.pair".into(),
            zones: vec![ZoneInfo {
                id: "z1".into(),
                name: "Zone 1".into(),
                led_count: 2,
                kind: ZoneKind::Linear,
                hardware_effects: vec![],
                animation_upload: None,
            }],
            fans: vec![],
            sensors: vec![],
            displays: vec![],
            settings: vec![],
            max_fps: 60,
        };
        Ok(Box::new(PairDriver {
            info,
            log: Arc::clone(&self.log),
            endpoints,
        }))
    }
}

struct UsbHarness {
    rt: Arc<Runtime>,
    backend: Arc<VirtualUsbBackend>,
    tx: VirtualUsbHandle,
    rx: Option<VirtualUsbHandle>,
    log: Arc<Mutex<Log>>,
}

fn start_usb(tag: &str, with_rx: bool) -> UsbHarness {
    let backend = Arc::new(VirtualUsbBackend::new());
    let tx = backend.add_device(
        VirtualUsbSpec::new("tx", USB_VID, 1)
            .with_serial("TX1")
            .with_port_chain(&[1, 2]),
    );
    let rx = with_rx.then(|| {
        backend.add_device(VirtualUsbSpec::new("rx", USB_VID, 2).with_port_chain(&[1, 3]))
    });
    let log = Arc::new(Mutex::new(Log::default()));
    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: temp_state_path(tag),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let rt = Runtime::start_with(
        config,
        vec![],
        vec![backend.clone() as Arc<dyn UsbBackend>],
        vec![Arc::new(PairFactory {
            log: Arc::clone(&log),
        })],
        vec![],
    )
    .unwrap();
    UsbHarness {
        rt,
        backend,
        tx,
        rx,
        log,
    }
}

struct Harness {
    rt: Arc<Runtime>,
    backend: Arc<FakeBackend>,
    factory: Arc<FakeFactory>,
    log: Arc<Mutex<Log>>,
    state_path: PathBuf,
}

fn temp_state_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!(
            "zerorgb-rt-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
        .join("state.json")
}

fn start(state_path: PathBuf, plugged: &[&str]) -> Harness {
    start_with_keepalive(state_path, plugged, None)
}

fn start_with_keepalive(
    state_path: PathBuf,
    plugged: &[&str],
    keepalive_ms: Option<u32>,
) -> Harness {
    let backend = Arc::new(FakeBackend::default());
    for p in plugged {
        backend.plug(p);
    }
    let log = Arc::new(Mutex::new(Log::default()));
    let factory = Arc::new(FakeFactory {
        log: Arc::clone(&log),
        creates: AtomicUsize::new(0),
        keepalive_ms,
    });
    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: state_path.clone(),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let rt = Runtime::start_with(
        config,
        vec![backend.clone() as Arc<dyn HidBackend>],
        vec![],
        vec![factory.clone() as Arc<dyn DriverFactory>],
        vec![],
    )
    .unwrap();
    Harness {
        rt,
        backend,
        factory,
        log,
        state_path,
    }
}

fn wait_until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

fn devices(rt: &Runtime) -> Vec<DeviceSnapshot> {
    match rt.query(Query::Devices).unwrap() {
        Response::Devices(d) => d,
        other => panic!("unexpected {other:?}"),
    }
}

fn dev_id(name: &str) -> DeviceId {
    DeviceId::new("test.fake", name)
}

fn zone_target(name: &str) -> Target {
    Target::Zone {
        device: dev_id(name),
        zone: "z1".into(),
    }
}

fn static_color(c: Rgb) -> LightingMode {
    LightingMode::Static { color: c }
}

/// Wait for the next event matching `pred`, discarding others.
fn wait_event(
    rx: &mut broadcast::Receiver<Event>,
    timeout: Duration,
    pred: impl Fn(&Event) -> bool,
) -> Event {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        match rx.try_recv() {
            Ok(ev) if pred(&ev) => return ev,
            Ok(_) => {}
            Err(broadcast::error::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("event channel: {e}"),
        }
    }
    panic!("timed out waiting for event");
}

const RED: Rgb = Rgb::new(255, 0, 0);
const BLUE: Rgb = Rgb::new(0, 0, 255);

#[test]
fn device_appears_and_lighting_reaches_driver() {
    let h = start(temp_state_path("light"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let snap = &devices(&h.rt)[0];
    assert_eq!(snap.info.id, dev_id("a"));
    assert_eq!(snap.status, DeviceStatus::Online);
    assert_eq!(snap.lighting["z1"].mode, LightingMode::default());

    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: static_color(RED),
            ttl_secs: None,
        },
        Origin::Cli,
    )
    .unwrap();
    wait_until("red frame", Duration::from_secs(3), || {
        h.log.lock().last.get("z1") == Some(&vec![RED; 4])
    });

    // Static output is not re-sent.
    std::thread::sleep(Duration::from_millis(100));
    let frames = h.log.lock().frames;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.log.lock().frames, frames);

    h.rt.shutdown();
    h.rt.shutdown();
    assert_eq!(h.log.lock().shutdowns, 1);
}

#[test]
fn unknown_targets_and_bad_args() {
    let h = start(temp_state_path("errors"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let err =
        h.rt.execute(
            Command::SetLighting {
                target: Target::Device {
                    device: DeviceId("nope/x".into()),
                },
                mode: LightingMode::Off,
                ttl_secs: None,
            },
            Origin::Cli,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let err =
        h.rt.execute(
            Command::SetLighting {
                target: Target::Zone {
                    device: dev_id("a"),
                    zone: "zz".into(),
                },
                mode: LightingMode::Off,
                ttl_secs: None,
            },
            Origin::Cli,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let err =
        h.rt.execute(
            Command::SetFanPolicy {
                device: dev_id("a"),
                channel: "nofan".into(),
                policy: FanPolicy::Hardware,
                ttl_secs: None,
            },
            Origin::Cli,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let err =
        h.rt.execute(
            Command::SetLighting {
                target: Target::All,
                mode: LightingMode::Effect {
                    effect: "no_such_effect".into(),
                    params: Default::default(),
                },
                ttl_secs: None,
            },
            Origin::Cli,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert!(matches!(h.rt.query(Query::Effects).unwrap(), Response::Effects(e) if !e.is_empty()));
    assert!(
        matches!(h.rt.query(Query::Status).unwrap(), Response::Status(s) if s.device_count == 1)
    );
}

#[test]
fn override_ttl_expires_and_reverts() {
    let h = start(temp_state_path("ttl"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    h.rt.execute(
        Command::SetLighting {
            target: Target::All,
            mode: static_color(BLUE),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: static_color(RED),
            ttl_secs: Some(1),
        },
        Origin::Api,
    )
    .unwrap();
    let z = &devices(&h.rt)[0].lighting["z1"];
    assert!(z.overridden);
    assert_eq!(z.mode, static_color(RED));
    wait_until("red frame", Duration::from_secs(3), || {
        h.log.lock().last.get("z1") == Some(&vec![RED; 4])
    });

    wait_until("revert", Duration::from_secs(4), || {
        !devices(&h.rt)[0].lighting["z1"].overridden
    });
    wait_until("blue frame", Duration::from_secs(3), || {
        h.log.lock().last.get("z1") == Some(&vec![BLUE; 4])
    });

    // ttl 0 = until cleared.
    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: static_color(RED),
            ttl_secs: Some(0),
        },
        Origin::Api,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(devices(&h.rt)[0].lighting["z1"].overridden);
    h.rt.execute(
        Command::ClearOverrides {
            target: Target::Device {
                device: dev_id("a"),
            },
        },
        Origin::Cli,
    )
    .unwrap();
    assert!(!devices(&h.rt)[0].lighting["z1"].overridden);
}

#[test]
fn expiry_emits_state_changed() {
    let h = start(temp_state_path("ttl-event"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: static_color(RED),
            ttl_secs: Some(1),
        },
        Origin::Api,
    )
    .unwrap();
    let mut rx = h.rt.subscribe();
    wait_event(
        &mut rx,
        Duration::from_secs(4),
        |e| matches!(e, Event::StateChanged(s) if !s.lighting["z1"].overridden),
    );
}

#[test]
fn persistence_round_trip_keeps_absent_devices() {
    let path = temp_state_path("persist");
    {
        let h = start(path.clone(), &["a"]);
        wait_until("device", Duration::from_secs(5), || {
            devices(&h.rt).len() == 1
        });
        h.rt.execute(
            Command::SetLighting {
                target: zone_target("a"),
                mode: static_color(BLUE),
                ttl_secs: None,
            },
            Origin::Ui,
        )
        .unwrap();
        h.rt.execute(
            Command::SetFanPolicy {
                device: dev_id("a"),
                channel: "fan1".into(),
                policy: FanPolicy::Fixed { percent: 55 },
                ttl_secs: None,
            },
            Origin::Ui,
        )
        .unwrap();
        // Overrides are not persisted.
        h.rt.execute(
            Command::SetLighting {
                target: zone_target("a"),
                mode: static_color(RED),
                ttl_secs: Some(0),
            },
            Origin::Api,
        )
        .unwrap();
        // Debounced write happens on its own.
        wait_until("state file", Duration::from_secs(3), || {
            h.state_path.exists()
        });
        h.rt.shutdown();
    }
    {
        // Device absent: settings must survive a run without it.
        let h = start(path.clone(), &[]);
        std::thread::sleep(Duration::from_millis(200));
        h.rt.shutdown();
    }
    let h = start(path.clone(), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let snap = &devices(&h.rt)[0];
    assert_eq!(snap.lighting["z1"].mode, static_color(BLUE));
    assert!(!snap.lighting["z1"].overridden);
    assert_eq!(snap.fans["fan1"].policy, FanPolicy::Fixed { percent: 55 });
    wait_until("fan duty", Duration::from_secs(3), || {
        h.log.lock().fan_sets.contains(&("fan1".into(), 55))
    });
    wait_until("telemetry", Duration::from_secs(3), || {
        let s = &devices(&h.rt)[0].fans["fan1"];
        s.percent == Some(55) && s.rpm == Some(900)
    });
    h.rt.shutdown();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn unplug_removes_device() {
    let h = start(temp_state_path("unplug"), &["a", "b"]);
    wait_until("devices", Duration::from_secs(5), || {
        devices(&h.rt).len() == 2
    });
    let mut rx = h.rt.subscribe();
    h.backend.unplug("a");
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    let ev = wait_event(&mut rx, Duration::from_secs(5), |e| {
        matches!(e, Event::DeviceRemoved { .. })
    });
    assert_eq!(ev, Event::DeviceRemoved { id: dev_id("a") });
    assert_eq!(devices(&h.rt).len(), 1);

    // IO-level disconnect: driver reports Disconnected while the path is still listed;
    // the worker stops and the device is re-created on a later scan.
    h.log.lock().disconnect = true;
    h.rt.execute(
        Command::SetLighting {
            target: Target::All,
            mode: static_color(RED),
            ttl_secs: None,
        },
        Origin::Cli,
    )
    .unwrap();
    let ev = wait_event(&mut rx, Duration::from_secs(5), |e| {
        matches!(e, Event::DeviceRemoved { .. })
    });
    assert_eq!(ev, Event::DeviceRemoved { id: dev_id("b") });
    h.log.lock().disconnect = false;
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    wait_event(
        &mut rx,
        Duration::from_secs(5),
        |e| matches!(e, Event::DeviceAdded(s) if s.info.id == dev_id("b")),
    );
}

#[test]
fn fan_fallback_alerts_once() {
    let h = start(temp_state_path("fan"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let mut rx = h.rt.subscribe();
    let curve = FanCurve {
        sensor: "device:test.fake/a:missing".into(),
        points: vec![
            CurvePoint {
                temp_c: 30.0,
                percent: 30,
            },
            CurvePoint {
                temp_c: 60.0,
                percent: 90,
            },
        ],
        fallback_percent: 85,
        hysteresis_c: 2.0,
    };
    h.rt.execute(
        Command::SetFanPolicy {
            device: dev_id("a"),
            channel: "fan1".into(),
            policy: FanPolicy::Curve(curve),
            ttl_secs: Some(0),
        },
        Origin::Cli,
    )
    .unwrap();
    let ev = wait_event(&mut rx, Duration::from_secs(3), |e| {
        matches!(e, Event::Alert { .. })
    });
    assert!(matches!(
        ev,
        Event::Alert {
            level: AlertLevel::Warning,
            ..
        }
    ));
    wait_until("fallback duty", Duration::from_secs(3), || {
        h.log.lock().fan_sets.contains(&("fan1".into(), 85))
    });

    // No repeated alerts while staying in fallback (telemetry keeps flowing).
    let end = Instant::now() + Duration::from_millis(2500);
    let mut telemetry = 0;
    while Instant::now() < end {
        match rx.try_recv() {
            Ok(Event::Alert { .. }) => panic!("alert repeated"),
            Ok(Event::FanTelemetry { channels, .. }) => {
                telemetry += 1;
                assert!(channels["fan1"]
                    .reason
                    .as_deref()
                    .unwrap()
                    .starts_with("fallback:"));
                assert!(channels["fan1"].overridden);
            }
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    assert!(telemetry >= 1);
}

#[test]
fn hardware_effect_takes_over_zone_and_returns_to_software() {
    let h = start(temp_state_path("hw"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    // The zone's hardware effects are part of the snapshot.
    let fx = &devices(&h.rt)[0].info.zones[0].hardware_effects;
    assert_eq!(fx.len(), 1);
    assert_eq!(fx[0].id, "hw:rainbow");

    // Initial default mode (software effect) was offered first and declined.
    wait_until("initial offer", Duration::from_secs(3), || {
        !h.log.lock().hw_offers.is_empty()
    });
    assert!(
        matches!(&h.log.lock().hw_offers[0].1, LightingMode::Effect { effect, .. } if effect == "rainbow_wave")
    );

    let hw = LightingMode::Effect {
        effect: "hw:rainbow".into(),
        params: EffectParams {
            speed: 80,
            ..Default::default()
        },
    };
    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: hw.clone(),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_until("hw offer", Duration::from_secs(3), || {
        h.log.lock().hw_offers.iter().any(|(_, m)| *m == hw)
    });
    // Software streaming stops for the zone.
    std::thread::sleep(Duration::from_millis(150));
    let frames = h.log.lock().frames;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        h.log.lock().frames,
        frames,
        "no frames while the device runs the effect"
    );
    assert_eq!(devices(&h.rt)[0].lighting["z1"].mode, hw);

    // Back to software: frames flow again.
    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: static_color(RED),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_until("red frame", Duration::from_secs(3), || {
        h.log.lock().last.get("z1") == Some(&vec![RED; 4])
    });

    // Offers happen on every effective change, including expiring overrides: Off is accepted
    // by the device when configured, and then needs no frames either.
    h.log.lock().accept_off = true;
    let frames = h.log.lock().frames;
    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: LightingMode::Off,
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_until("off offer", Duration::from_secs(3), || {
        h.log
            .lock()
            .hw_offers
            .iter()
            .any(|(_, m)| *m == LightingMode::Off)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.log.lock().frames, frames);
}

#[test]
fn unknown_hardware_effect_is_invalid_argument() {
    let h = start(temp_state_path("hw-bad"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let eff = |id: &str| LightingMode::Effect {
        effect: id.into(),
        params: EffectParams::default(),
    };
    for target in [
        zone_target("a"),
        Target::Device {
            device: dev_id("a"),
        },
        Target::All,
    ] {
        let err =
            h.rt.execute(
                Command::SetLighting {
                    target,
                    mode: eff("hw:nope"),
                    ttl_secs: None,
                },
                Origin::Cli,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{err}");
    }
    // The known one is accepted for every addressing form.
    h.rt.execute(
        Command::SetLighting {
            target: Target::All,
            mode: eff("hw:rainbow"),
            ttl_secs: None,
        },
        Origin::Cli,
    )
    .unwrap();
}

#[test]
fn usb_pair_is_claimed_and_released_together() {
    let h = start_usb("pair", true);
    let id = DeviceId::new("test.pair", "TX1");
    wait_until("pair device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    assert_eq!(devices(&h.rt)[0].info.id, id);
    // Both endpoints are claimed exclusively while the driver lives.
    let rx_info = h
        .backend
        .enumerate()
        .unwrap()
        .into_iter()
        .find(|i| i.path.ends_with(":rx"))
        .unwrap();
    assert!(matches!(
        h.backend.open(&rx_info, 0),
        Err(Error::PermissionDenied(_))
    ));

    h.rt.execute(
        Command::SetLighting {
            target: Target::All,
            mode: static_color(RED),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    let rx = h.rx.clone().unwrap();
    let red = vec![255, 0, 0, 255, 0, 0];
    wait_until(
        "red frames on both endpoints",
        Duration::from_secs(3),
        || h.tx.writes(0x01).contains(&red) && rx.writes(0x01).contains(&red),
    );

    // Losing the companion removes the device and releases the primary too.
    let mut ev = h.rt.subscribe();
    rx.unplug();
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    wait_event(
        &mut ev,
        Duration::from_secs(5),
        |e| matches!(e, Event::DeviceRemoved { id: i } if *i == id),
    );
    assert!(devices(&h.rt).is_empty());
    let tx_info = h.backend.enumerate().unwrap().remove(0);
    assert!(
        h.backend.open(&tx_info, 0).is_ok(),
        "primary released with the driver"
    );
    assert!(h.log.lock().shutdowns >= 1);
}

#[test]
fn missing_required_companion_creates_nothing() {
    let h = start_usb("pair-missing", false);
    std::thread::sleep(Duration::from_millis(500));
    assert!(devices(&h.rt).is_empty());
    // Not claimed either: the primary stays free for other programs.
    let tx_info = h.backend.enumerate().unwrap().remove(0);
    assert!(h.backend.open(&tx_info, 0).is_ok());
    // Plugging the companion later completes the pair on the next scan.
    h.backend.add_device(VirtualUsbSpec::new("rx", USB_VID, 2));
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    wait_until("pair device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
}

#[test]
fn permission_denied_alerts_once_and_retries() {
    let h = start_usb("denied", true);
    // Vendor software holds the interface before our first scan could claim it.
    h.tx.set_busy(true);
    let mut ev = h.rt.subscribe();
    let first = wait_event(&mut ev, Duration::from_secs(5), |e| {
        matches!(e, Event::Alert { .. })
    });
    assert!(
        matches!(&first, Event::Alert { level: AlertLevel::Warning, message } if message.contains("another program")),
        "{first:?}"
    );
    assert!(devices(&h.rt).is_empty());

    // The retry after the backoff fails again silently: still exactly one alert.
    let end = Instant::now() + Duration::from_millis(3600);
    while Instant::now() < end {
        if let Ok(Event::Alert { .. }) = ev.try_recv() {
            panic!("PermissionDenied alert repeated");
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Once the program lets go, the next backoff retry claims the pair.
    h.tx.set_busy(false);
    wait_until("device after release", Duration::from_secs(12), || {
        devices(&h.rt).len() == 1
    });
    assert!(h.log.lock().frames == 0 || devices(&h.rt)[0].status == DeviceStatus::Online);
}

// ---------------------------------------------------------------------------------------
// Per-device settings
// ---------------------------------------------------------------------------------------

fn leds(n: i64) -> zerorgb_core::settings::DeviceSettings {
    [("leds".to_owned(), SettingValue::Int(n))].into()
}

fn set_settings(
    h: &Harness,
    values: zerorgb_core::settings::DeviceSettings,
    reset: &[&str],
) -> Result<(), ApiError> {
    h.rt.execute(
        Command::SetDeviceSettings {
            device: dev_id("a"),
            values,
            reset: reset.iter().map(|s| (*s).to_owned()).collect(),
        },
        Origin::Ui,
    )
}

#[test]
fn settings_change_recreates_driver_keeps_state_and_persists() {
    let path = temp_state_path("settings");
    let h = start(path.clone(), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let snap = &devices(&h.rt)[0];
    assert_eq!(snap.info.settings.len(), 1);
    assert!(snap.settings.is_empty(), "nothing chosen yet");
    assert_eq!(snap.info.zones[0].led_count, 4);

    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: static_color(RED),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_until("red frame", Duration::from_secs(3), || {
        h.log.lock().last.get("z1") == Some(&vec![RED; 4])
    });

    // Invalid requests change nothing and do not recreate.
    for (values, reset) in [
        (leds(0), vec![]),
        (leds(101), vec![]),
        ([("nope".to_owned(), SettingValue::Int(1))].into(), vec![]),
        (
            [("leds".to_owned(), SettingValue::Bool(true))].into(),
            vec![],
        ),
        (leds(5), vec!["leds"]),
        (Default::default(), vec!["nope"]),
    ] {
        let err = set_settings(&h, values, &reset).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{err}");
    }
    assert_eq!(h.log.lock().settings_seen.len(), 1);

    let mut rx = h.rt.subscribe();
    set_settings(&h, leds(6), &[]).unwrap();
    let ev = wait_event(
        &mut rx,
        Duration::from_secs(5),
        |e| matches!(e, Event::StateChanged(s) if s.info.zones[0].led_count == 6),
    );
    let Event::StateChanged(s) = ev else {
        unreachable!()
    };
    assert_eq!(s.settings, leds(6));
    assert_eq!(
        h.log.lock().settings_seen,
        vec![Default::default(), leds(6)]
    );
    assert_eq!(h.log.lock().shutdowns, 1, "the old driver was shut down");
    // The user's lighting is applied to the new driver.
    wait_until("red frame on 6 leds", Duration::from_secs(3), || {
        h.log.lock().last.get("z1") == Some(&vec![RED; 6])
    });
    assert_eq!(devices(&h.rt).len(), 1);

    // Same values again: nothing to do.
    set_settings(&h, leds(6), &[]).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.log.lock().settings_seen.len(), 2);

    // Persisted: the next run creates the driver with the saved value straight away.
    wait_until("state file", Duration::from_secs(3), || {
        std::fs::read_to_string(&path).is_ok_and(|t| t.contains("\"leds\": 6"))
    });
    h.rt.shutdown();
    let h2 = start(path.clone(), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h2.rt).len() == 1
    });
    assert_eq!(h2.log.lock().settings_seen, vec![leds(6)]);
    assert_eq!(devices(&h2.rt)[0].info.zones[0].led_count, 6);

    // Reset goes back to the default (and recreates again).
    set_settings(&h2, Default::default(), &["leds"]).unwrap();
    wait_until("default leds", Duration::from_secs(5), || {
        devices(&h2.rt)[0].info.zones[0].led_count == 4
    });
    assert!(devices(&h2.rt)[0].settings.is_empty());
    h2.rt.shutdown();
}

// ---------------------------------------------------------------------------------------
// Displays
// ---------------------------------------------------------------------------------------

fn set_display(h: &Harness, state: DisplayState, ttl: Option<u64>) -> Result<(), ApiError> {
    h.rt.execute(
        Command::SetDisplay {
            device: dev_id("a"),
            display: "lcd".into(),
            state,
            ttl_secs: ttl,
        },
        Origin::Ui,
    )
}

fn color_state(c: Rgb, brightness: u8) -> DisplayState {
    DisplayState {
        mode: DisplayMode::Color { color: c },
        brightness,
        rotation: 0,
    }
}

fn solid(img: &EncodedImage) -> Option<[u8; 3]> {
    let first = [img.data[0], img.data[1], img.data[2]];
    img.data.chunks(3).all(|p| p == first).then_some(first)
}

fn temp_file(tag: &str, name: &str) -> PathBuf {
    let dir = temp_state_path(tag).parent().unwrap().to_owned();
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn display_color_off_and_brightness_reach_the_driver() {
    let h = start(temp_state_path("disp-color"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    // A screen nobody configured is left alone.
    std::thread::sleep(Duration::from_millis(200));
    assert!(h.log.lock().display_frames.is_empty() && h.log.lock().brightness.is_empty());
    assert_eq!(
        devices(&h.rt)[0].displays["lcd"].state,
        DisplayState::default()
    );

    set_display(&h, color_state(RED, 50), None).unwrap();
    wait_until("red frame", Duration::from_secs(3), || {
        h.log
            .lock()
            .display_frames
            .last()
            .is_some_and(|f| solid(f) == Some([255, 0, 0]))
    });
    let f = h.log.lock().display_frames.last().cloned().unwrap();
    assert_eq!(
        (f.width, f.height, f.format, f.data.len()),
        (8, 8, ImageFormat::Rgb888, 192)
    );
    assert_eq!(h.log.lock().brightness, vec![50]);

    // Brightness only: no new frame.
    let frames = h.log.lock().display_frames.len();
    set_display(&h, color_state(RED, 70), None).unwrap();
    wait_until("brightness 70", Duration::from_secs(3), || {
        h.log.lock().brightness == vec![50, 70]
    });
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(h.log.lock().display_frames.len(), frames);

    // Off = black frame + brightness 0.
    set_display(
        &h,
        DisplayState {
            mode: DisplayMode::Off,
            brightness: 70,
            rotation: 0,
        },
        None,
    )
    .unwrap();
    wait_until("black frame", Duration::from_secs(3), || {
        h.log
            .lock()
            .display_frames
            .last()
            .is_some_and(|f| solid(f) == Some([0, 0, 0]))
    });
    wait_until("brightness 0", Duration::from_secs(3), || {
        h.log.lock().brightness.last() == Some(&0)
    });

    // Override with TTL wins, then reverts to the persisted user state.
    set_display(&h, color_state(BLUE, 70), Some(1)).unwrap();
    assert!(devices(&h.rt)[0].displays["lcd"].overridden);
    wait_until("blue frame", Duration::from_secs(3), || {
        h.log
            .lock()
            .display_frames
            .last()
            .is_some_and(|f| solid(f) == Some([0, 0, 255]))
    });
    wait_until("revert to off", Duration::from_secs(4), || {
        !devices(&h.rt)[0].displays["lcd"].overridden
            && h.log
                .lock()
                .display_frames
                .last()
                .is_some_and(|f| solid(f) == Some([0, 0, 0]))
    });
    h.rt.shutdown();
}

#[test]
fn display_commands_are_validated() {
    let h = start(temp_state_path("disp-bad"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let bad_rotation = DisplayState {
        rotation: 45,
        ..DisplayState::default()
    };
    let bad_brightness = DisplayState {
        brightness: 101,
        ..DisplayState::default()
    };
    let empty_path = DisplayState {
        mode: DisplayMode::Media {
            path: " ".into(),
            fit: FitMode::Cover,
        },
        ..DisplayState::default()
    };
    for s in [bad_rotation, bad_brightness, empty_path] {
        assert_eq!(
            set_display(&h, s, None).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
    }
    let err =
        h.rt.execute(
            Command::SetDisplay {
                device: dev_id("a"),
                display: "nope".into(),
                state: DisplayState::default(),
                ttl_secs: None,
            },
            Origin::Ui,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    h.rt.shutdown();
}

#[test]
fn display_media_still_gif_and_errors() {
    let h = start(temp_state_path("disp-media"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let mut rx = h.rt.subscribe();

    // Still image: rendered and sent exactly once (no keepalive declared).
    let png = temp_file("disp-media", "green.png");
    image::RgbImage::from_pixel(32, 16, image::Rgb([0, 200, 0]))
        .save(&png)
        .unwrap();
    let media = |p: &PathBuf| DisplayState {
        mode: DisplayMode::Media {
            path: p.display().to_string(),
            fit: FitMode::Cover,
        },
        brightness: 80,
        rotation: 90,
    };
    set_display(&h, media(&png), None).unwrap();
    wait_until("green frame", Duration::from_secs(3), || {
        h.log
            .lock()
            .display_frames
            .last()
            .is_some_and(|f| solid(f) == Some([0, 200, 0]))
    });
    let n = h.log.lock().display_frames.len();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        h.log.lock().display_frames.len(),
        n,
        "static image is sent once"
    );

    // Animated GIF: frames loop on their own.
    let gif = temp_file("disp-media", "anim.gif");
    {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut enc = GifEncoder::new(std::fs::File::create(&gif).unwrap());
        enc.set_repeat(Repeat::Infinite).unwrap();
        for c in [[250u8, 0, 0], [0, 250, 0], [0, 0, 250]] {
            let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([c[0], c[1], c[2], 255]));
            enc.encode_frame(image::Frame::from_parts(
                img,
                0,
                0,
                image::Delay::from_numer_denom_ms(100, 1),
            ))
            .unwrap();
        }
    }
    set_display(&h, media(&gif), None).unwrap();
    wait_until(
        "red, green, blue, red again",
        Duration::from_secs(4),
        || {
            let colors: Vec<_> = h
                .log
                .lock()
                .display_frames
                .iter()
                .skip(n)
                .filter_map(solid)
                .collect();
            colors
                .windows(4)
                .any(|w| w[0] == w[3] && w[0] != w[1] && w[1] != w[2] && w[0] != w[2])
        },
    );

    // A file that cannot be decoded raises an alert and keeps the previous playback.
    let junk = temp_file("disp-media", "junk.png");
    std::fs::write(&junk, b"nope").unwrap();
    set_display(&h, media(&junk), None).unwrap();
    wait_event(
        &mut rx,
        Duration::from_secs(3),
        |e| matches!(e, Event::Alert { message, .. } if message.contains("display lcd")),
    );
    h.rt.shutdown();
}

#[test]
fn display_keepalive_resends_static_frame_and_state_survives_restart() {
    let path = temp_state_path("disp-keepalive");
    {
        let h = start_with_keepalive(path.clone(), &["a"], Some(100));
        wait_until("device", Duration::from_secs(5), || {
            devices(&h.rt).len() == 1
        });
        set_display(&h, color_state(BLUE, 60), None).unwrap();
        wait_until("several blue frames", Duration::from_secs(3), || {
            h.log.lock().display_frames.len() >= 3
        });
        wait_until("state file", Duration::from_secs(3), || {
            h.state_path.exists()
        });
        h.rt.shutdown();
    }
    // The persisted screen state is sent again as soon as the device comes up.
    let h = start(path, &["a"]);
    wait_until("blue frame after restart", Duration::from_secs(5), || {
        h.log
            .lock()
            .display_frames
            .last()
            .is_some_and(|f| solid(f) == Some([0, 0, 255]))
    });
    assert_eq!(h.log.lock().brightness, vec![60]);
    h.rt.shutdown();
}

#[test]
fn display_media_gif_persists_and_restores_across_restart() {
    let state_path = temp_state_path("disp-media-restart");
    let gif = temp_file("disp-media-restart", "anim.gif");
    {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut enc = GifEncoder::new(std::fs::File::create(&gif).unwrap());
        enc.set_repeat(Repeat::Infinite).unwrap();
        for c in [[250u8, 0, 0], [0, 250, 0], [0, 0, 250]] {
            let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([c[0], c[1], c[2], 255]));
            enc.encode_frame(image::Frame::from_parts(
                img,
                0,
                0,
                image::Delay::from_numer_denom_ms(80, 1),
            ))
            .unwrap();
        }
    }
    let want = DisplayState {
        mode: DisplayMode::Media {
            path: gif.display().to_string(),
            fit: FitMode::Contain,
        },
        brightness: 65,
        rotation: 90,
    };

    // Session 1: configure animated GIF; persisted right away and streamed to the driver.
    {
        let h = start(state_path.clone(), &["a"]);
        wait_until("device", Duration::from_secs(5), || {
            devices(&h.rt).len() == 1
        });
        set_display(&h, want.clone(), None).unwrap();
        wait_until(
            "state file flushed immediately",
            Duration::from_secs(1),
            || h.state_path.exists(),
        );
        wait_until("gif frames in session 1", Duration::from_secs(4), || {
            let colors: Vec<_> = h
                .log
                .lock()
                .display_frames
                .iter()
                .filter_map(solid)
                .collect();
            colors
                .windows(4)
                .any(|w| w[0] == w[3] && w[0] != w[1] && w[1] != w[2])
        });
        assert_eq!(devices(&h.rt)[0].displays["lcd"].state, want);
        h.rt.shutdown();
    }

    // Session 2: restart on the same state_path; snapshot & driver both restore the GIF.
    {
        let h = start(state_path.clone(), &["a"]);
        wait_until("device after restart", Duration::from_secs(5), || {
            devices(&h.rt).len() == 1
        });
        assert_eq!(devices(&h.rt)[0].displays["lcd"].state, want);
        wait_until(
            "gif frames restored after restart",
            Duration::from_secs(4),
            || {
                let colors: Vec<_> = h
                    .log
                    .lock()
                    .display_frames
                    .iter()
                    .filter_map(solid)
                    .collect();
                colors
                    .windows(4)
                    .any(|w| w[0] == w[3] && w[0] != w[1] && w[1] != w[2])
            },
        );
        assert_eq!(h.log.lock().brightness, vec![65]);
        h.rt.shutdown();
    }

    // Session 3: if the GIF was deleted, runtime stays online, alerts, and preserves snapshot state for UI notice.
    std::fs::remove_file(&gif).unwrap();
    {
        let h = start(state_path, &["a"]);
        let mut rx = h.rt.subscribe();
        wait_until("device with missing media", Duration::from_secs(5), || {
            devices(&h.rt).len() == 1
        });
        assert_eq!(devices(&h.rt)[0].displays["lcd"].state, want);
        wait_event(
            &mut rx,
            Duration::from_secs(3),
            |e| matches!(e, Event::Alert { message, .. } if message.contains("display lcd")),
        );
        assert!(h.log.lock().display_frames.is_empty());
        assert_eq!(h.log.lock().brightness, vec![65]);
        h.rt.shutdown();
    }
}

/// Real plugin host + the bundled demo strip plugin + the virtual HID device: settings resize the
/// strip, screens receive pipeline output.
#[test]
fn demo_plugin_settings_and_displays_end_to_end() {
    let (backend, handle) = zerorgb_transport::VirtualBackend::with_demo_device();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins");
    let loaded = zerorgb_plugin_host::load_plugins(&[dir]);
    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: temp_state_path("demo-e2e"),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let rt = Runtime::start_with(
        config,
        vec![Arc::new(backend)],
        vec![],
        loaded.factories,
        loaded.summaries,
    )
    .unwrap();
    wait_until("demo device", Duration::from_secs(5), || {
        devices(&rt).len() == 1
    });
    let snap = devices(&rt).remove(0);
    let id = snap.info.id.clone();
    assert_eq!(snap.info.zones[0].led_count, 60);
    assert_eq!(snap.info.displays.len(), 2);
    assert_eq!(snap.info.settings[0].key, "leds");

    // A screen: 160x160 JPEG; the demo plugin writes `04 <screen> <len u32> <crc32 u32>`.
    rt.execute(
        Command::SetDisplay {
            device: id.clone(),
            display: "lcd".into(),
            state: DisplayState {
                mode: DisplayMode::Color { color: RED },
                brightness: 40,
                rotation: 0,
            },
            ttl_secs: None,
        },
        Origin::Cli,
    )
    .unwrap();
    wait_until("screen report", Duration::from_secs(3), || {
        handle.writes().iter().any(|w| w[0] == 0x04 && w[1] == 0)
    });
    let w = handle
        .writes()
        .into_iter()
        .find(|w| w[0] == 0x04 && w[1] == 0)
        .unwrap();
    let len = u32::from_be_bytes([w[2], w[3], w[4], w[5]]);
    assert!(len > 100 && len <= 30_000, "JPEG within max_bytes: {len}");
    assert!(
        handle.writes().iter().any(|w| w[..3] == [0x05, 0, 40]),
        "brightness report"
    );

    // The raw RGB565 side panel: exactly width*height*2 bytes.
    rt.execute(
        Command::SetDisplay {
            device: id.clone(),
            display: "side".into(),
            state: DisplayState {
                mode: DisplayMode::Off,
                ..Default::default()
            },
            ttl_secs: None,
        },
        Origin::Cli,
    )
    .unwrap();
    wait_until("side report", Duration::from_secs(3), || {
        handle.writes().iter().any(|w| w[0] == 0x04 && w[1] == 1)
    });
    let w = handle
        .writes()
        .into_iter()
        .find(|w| w[0] == 0x04 && w[1] == 1)
        .unwrap();
    assert_eq!(u32::from_be_bytes([w[2], w[3], w[4], w[5]]), 64 * 192 * 2);

    // Settings: the strip grows to 90 LEDs (4.5 -> 5 reports per frame).
    rt.execute(
        Command::SetDeviceSettings {
            device: id.clone(),
            values: leds(90),
            reset: vec![],
        },
        Origin::Ui,
    )
    .unwrap();
    wait_until("90 leds", Duration::from_secs(5), || {
        devices(&rt)
            .first()
            .is_some_and(|d| d.info.zones[0].led_count == 90)
    });
    assert_eq!(devices(&rt)[0].settings, leds(90));
    assert!(rt
        .execute(
            Command::SetDeviceSettings {
                device: id,
                values: leds(1000),
                reset: vec![]
            },
            Origin::Ui
        )
        .is_err());
    rt.shutdown();
}

// ---------------------------------------------------------------------------------------
// Companion hot-plug (optional `multiple` companions, e.g. LCD fan screens of a radio dongle)
// ---------------------------------------------------------------------------------------

/// Primary USB device (pid 1) plus every unclaimed pid 3 endpoint as optional role "lcd" (in path
/// order), like a plugin companion with `required = false, multiple = true`.
struct ScreensFactory {
    creates: Arc<AtomicUsize>,
    shutdowns: Arc<AtomicUsize>,
}

struct ScreensDriver {
    info: DeviceInfo,
    shutdowns: Arc<AtomicUsize>,
    /// Kept alive: dropping the endpoints releases the USB claims.
    endpoints: Vec<OpenedEndpoint>,
}

impl ScreensDriver {
    /// Write `payload` to the USB companion matching `display`, swallowing transport errors into
    /// `Error::Plugin` the same way Luau plugins (`pcall` in `lcd.luau`) isolate companion faults.
    fn write_screen(
        &mut self,
        display: &str,
        op: &str,
        payload: &[u8],
    ) -> zerorgb_core::Result<()> {
        let ep = self
            .endpoints
            .iter_mut()
            .skip(1)
            .find(|e| format!("lcd-{}", e.info.serial_number().unwrap_or_default()) == display)
            .ok_or_else(|| Error::Plugin {
                plugin: "test.screens".into(),
                message: format!("unknown screen {display}"),
            })?;
        if let TransportHandle::Usb(usb) = &mut ep.handle {
            usb.write_endpoint(0x01, payload, 100)
                .map_err(|e| Error::Plugin {
                    plugin: "test.screens".into(),
                    message: format!("{display} {op} failed: {e}"),
                })?;
        }
        Ok(())
    }
}

impl DeviceDriver for ScreensDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn render(&mut self, _frame: &LightingFrame) -> zerorgb_core::Result<()> {
        Ok(())
    }
    fn display_frame(&mut self, display: &str, image: &EncodedImage) -> zerorgb_core::Result<()> {
        self.write_screen(display, "frame", &image.data)
    }
    fn set_display_brightness(&mut self, display: &str, percent: u8) -> zerorgb_core::Result<()> {
        self.write_screen(display, "brightness", &[0xBB, percent])
    }
    fn shutdown(&mut self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
    }
}

impl DriverFactory for ScreensFactory {
    fn id(&self) -> &str {
        "test.screens"
    }
    fn matches(&self, primary: &TransportInfo) -> bool {
        matches!(primary, TransportInfo::Usb(u) if u.vendor_id == USB_VID && u.product_id == 1)
    }
    fn plan(&self, primary: &TransportInfo, unclaimed: &[TransportInfo]) -> Option<ClaimPlan> {
        let mut screens: Vec<&TransportInfo> = unclaimed
            .iter()
            .filter(|u| u.vendor_id() == USB_VID && u.product_id() == 3)
            .collect();
        screens.sort_by_key(|i| i.path().to_owned());
        let mut plan = single_plan(primary);
        for s in screens {
            plan.endpoints.push(PlannedEndpoint {
                role: "lcd".into(),
                info: s.clone(),
                usb_interface: 0,
                i2c_address: 0,
            });
        }
        Some(plan)
    }
    fn device_id(&self, plan: &ClaimPlan) -> DeviceId {
        DeviceId::new(
            self.id(),
            plan.endpoints[0].info.serial_number().unwrap_or("tx"),
        )
    }
    fn create(
        &self,
        endpoints: Vec<OpenedEndpoint>,
        _settings: &zerorgb_core::settings::DeviceSettings,
    ) -> zerorgb_core::Result<Box<dyn DeviceDriver>> {
        self.creates.fetch_add(1, Ordering::SeqCst);
        let displays = endpoints[1..]
            .iter()
            .map(|e| DisplayInfo {
                id: format!("lcd-{}", e.info.serial_number().unwrap_or_default()),
                name: "LCD".into(),
                width: 4,
                height: 4,
                shape: Default::default(),
                format: ImageFormat::Rgb888,
                max_fps: 10,
                max_bytes: None,
                has_brightness: true,
                keepalive_ms: None,
                rotation_offset: 0,
            })
            .collect();
        let info = DeviceInfo {
            id: DeviceId::new(
                "test.screens",
                endpoints[0].info.serial_number().unwrap_or("tx"),
            ),
            name: "Screens".into(),
            vendor: "Test".into(),
            plugin_id: "test.screens".into(),
            zones: vec![],
            fans: vec![],
            sensors: vec![],
            displays,
            settings: vec![],
            max_fps: 30,
        };
        Ok(Box::new(ScreensDriver {
            info,
            shutdowns: Arc::clone(&self.shutdowns),
            endpoints,
        }))
    }
}

struct ScreensHarness {
    rt: Arc<Runtime>,
    backend: Arc<VirtualUsbBackend>,
    creates: Arc<AtomicUsize>,
    shutdowns: Arc<AtomicUsize>,
}

fn start_screens(tag: &str, screens: &[&str]) -> ScreensHarness {
    let backend = Arc::new(VirtualUsbBackend::new());
    backend.add_device(
        VirtualUsbSpec::new("tx", USB_VID, 1)
            .with_serial("TX1")
            .with_port_chain(&[1, 2]),
    );
    for s in screens {
        plug_screen(&backend, s);
    }
    let creates = Arc::new(AtomicUsize::new(0));
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: temp_state_path(tag),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let factory = ScreensFactory {
        creates: Arc::clone(&creates),
        shutdowns: Arc::clone(&shutdowns),
    };
    let rt = Runtime::start_with(
        config,
        vec![],
        vec![backend.clone() as Arc<dyn UsbBackend>],
        vec![Arc::new(factory)],
        vec![],
    )
    .unwrap();
    ScreensHarness {
        rt,
        backend,
        creates,
        shutdowns,
    }
}

fn plug_screen(backend: &VirtualUsbBackend, name: &str) -> VirtualUsbHandle {
    backend.add_device(
        VirtualUsbSpec::new(name, USB_VID, 3)
            .with_serial(&format!("S-{name}"))
            .with_port_chain(&[1, 5, 1]),
    )
}

fn display_ids(rt: &Runtime) -> Vec<String> {
    devices(rt)
        .first()
        .map(|d| d.info.displays.iter().map(|x| x.id.clone()).collect())
        .unwrap_or_default()
}

#[test]
fn plan_with_repeated_companion_role_is_sane() {
    let info = |name: &str, pid: u16| {
        TransportInfo::Usb(zerorgb_core::transport::UsbDeviceInfo {
            path: format!("virtual-usb:{name}"),
            vendor_id: USB_VID,
            product_id: pid,
            serial_number: None,
            manufacturer: None,
            product: None,
            port_chain: vec![1],
            driver: None,
            interfaces: vec![],
        })
    };
    let (tx, a, b) = (info("tx", 1), info("a", 3), info("b", 3));
    let unclaimed = vec![tx.clone(), a.clone(), b.clone()];
    let ep = |role: &str, i: &TransportInfo| PlannedEndpoint {
        role: role.into(),
        info: i.clone(),
        usb_interface: 0,
        i2c_address: 0,
    };
    let plan = |eps: Vec<PlannedEndpoint>| ClaimPlan { endpoints: eps };
    // A `multiple` role repeats.
    assert!(plan_is_sane(
        &plan(vec![ep("main", &tx), ep("lcd", &a), ep("lcd", &b)]),
        &tx,
        &unclaimed
    ));
    // Still rejected: a second primary, the same endpoint twice, a claimed endpoint, a wrong primary.
    assert!(!plan_is_sane(
        &plan(vec![ep("main", &tx), ep("main", &a)]),
        &tx,
        &unclaimed
    ));
    assert!(!plan_is_sane(
        &plan(vec![ep("main", &tx), ep("lcd", &a), ep("lcd", &a)]),
        &tx,
        &unclaimed
    ));
    assert!(!plan_is_sane(
        &plan(vec![ep("main", &tx), ep("lcd", &b)]),
        &tx,
        &[tx.clone(), a.clone()]
    ));
    assert!(!plan_is_sane(&plan(vec![ep("main", &a)]), &tx, &unclaimed));
}

#[test]
fn companion_hot_plug_recreates_device_in_place() {
    let h = start_screens("screens-hotplug", &["a"]);
    let id = DeviceId::new("test.screens", "TX1");
    wait_until("device with one screen", Duration::from_secs(5), || {
        display_ids(&h.rt) == ["lcd-S-a"]
    });
    assert_eq!(h.creates.load(Ordering::SeqCst), 1);
    let mut ev = h.rt.subscribe();

    // Two screens appear 300 ms apart: one recreate with both, after the debounce.
    let t0 = Instant::now();
    let b = plug_screen(&h.backend, "b");
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    plug_screen(&h.backend, "c");
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    wait_until("three screens", Duration::from_secs(8), || {
        display_ids(&h.rt) == ["lcd-S-a", "lcd-S-b", "lcd-S-c"]
    });
    assert!(
        t0.elapsed() >= REPLAN_DEBOUNCE,
        "recreated only after the debounce"
    );
    assert_eq!(
        h.creates.load(Ordering::SeqCst),
        2,
        "one recreate for both screens"
    );
    assert_eq!(
        h.shutdowns.load(Ordering::SeqCst),
        1,
        "the old driver was shut down"
    );
    wait_event(
        &mut ev,
        Duration::from_secs(1),
        |e| matches!(e, Event::StateChanged(s) if s.info.displays.len() == 3),
    );
    // The new screens are claimed by the device.
    let b_info = h
        .backend
        .enumerate()
        .unwrap()
        .into_iter()
        .find(|i| i.path.ends_with(":b"))
        .unwrap();
    assert!(matches!(
        h.backend.open(&b_info, 0),
        Err(Error::PermissionDenied(_))
    ));

    // A screen disappears: recreated without it, never removed.
    let mut ev = h.rt.subscribe();
    b.unplug();
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    wait_until("screen b gone", Duration::from_secs(8), || {
        display_ids(&h.rt) == ["lcd-S-a", "lcd-S-c"]
    });
    assert_eq!(h.creates.load(Ordering::SeqCst), 3);
    while let Ok(e) = ev.try_recv() {
        assert!(
            !matches!(e, Event::DeviceRemoved { .. }),
            "a companion loss must not remove the device"
        );
    }
    assert_eq!(devices(&h.rt)[0].info.id, id);

    // Nothing changes: no further recreate on later scans.
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(h.creates.load(Ordering::SeqCst), 3);
    h.rt.shutdown();
}

#[test]
fn companion_that_cannot_be_opened_keeps_the_device_running() {
    let h = start_screens("screens-busy", &["a"]);
    wait_until("device with one screen", Duration::from_secs(5), || {
        display_ids(&h.rt) == ["lcd-S-a"]
    });
    let mut ev = h.rt.subscribe();
    // Another program holds the new screen: the re-plan fails to open it and the device comes
    // back with its previous endpoints; the same re-plan is not retried right away.
    let busy = plug_screen(&h.backend, "b");
    busy.set_busy(true);
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    wait_until("fallback recreate", Duration::from_secs(8), || {
        h.creates.load(Ordering::SeqCst) == 2
    });
    assert_eq!(display_ids(&h.rt), ["lcd-S-a"]);
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(
        h.creates.load(Ordering::SeqCst),
        2,
        "failed re-plan backs off"
    );
    assert_eq!(devices(&h.rt).len(), 1);
    while let Ok(e) = ev.try_recv() {
        assert!(
            !matches!(e, Event::DeviceRemoved { .. }),
            "the device must survive a busy companion"
        );
    }
    h.rt.shutdown();
}

#[test]
fn same_port_dead_companion_handle_self_heals_when_plugin_swallows_disconnect() {
    let h = start_screens("screens-dead-aba", &["a"]);
    let id = DeviceId::new("test.screens", "TX1");
    wait_until("device with one screen", Duration::from_secs(5), || {
        display_ids(&h.rt) == ["lcd-S-a"]
    });
    assert_eq!(h.creates.load(Ordering::SeqCst), 1);

    h.rt.execute(
        Command::SetDisplay {
            device: id.clone(),
            display: "lcd-S-a".into(),
            state: color_state(RED, 60),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();

    // Simulate a sleep/wake or hub glitch where the companion LCD disconnects and re-enumerates
    // on the exact same USB port: old handles return Error::Disconnected, while enumerate() still
    // lists `virtual-usb:a` and opening a new handle succeeds.
    let reborn = plug_screen(&h.backend, "a");
    let mut ev = h.rt.subscribe();

    // Trigger brightness IO on the dead handle; the driver swallows Disconnected into Error::Plugin.
    h.rt.execute(
        Command::SetDisplay {
            device: id.clone(),
            display: "lcd-S-a".into(),
            state: color_state(RED, 85),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_event(
        &mut ev,
        Duration::from_secs(3),
        |e| matches!(e, Event::Alert { message, .. } if message.contains("brightness failed")),
    );
    assert!(
        reborn.writes(0x01).is_empty(),
        "new USB instance not opened yet"
    );

    // Rescan observes ClaimedEndpoint.dead == true on the still-listed path and recreates in place
    // after REPLAN_DEBOUNCE, delivering both brightness and the static red frame to the new handle.
    let t0 = Instant::now();
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    let expected_frame = [255, 0, 0].repeat(4 * 4);
    wait_until(
        "recreated driver writes brightness and frame to reborn handle",
        Duration::from_secs(8),
        || {
            let writes = reborn.writes(0x01);
            h.creates.load(Ordering::SeqCst) == 2
                && writes.contains(&vec![0xBB, 85])
                && writes.contains(&expected_frame)
        },
    );
    assert!(
        t0.elapsed() >= REPLAN_DEBOUNCE,
        "waited for REPLAN_DEBOUNCE before recreating"
    );
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 1);
    while let Ok(e) = ev.try_recv() {
        assert!(
            !matches!(e, Event::DeviceRemoved { .. }),
            "in-place self-heal must not remove TX device"
        );
    }
    h.rt.shutdown();
}

#[test]
fn dead_optional_companion_that_cannot_reopen_keeps_primary_running_and_backs_off() {
    let h = start_screens("screens-dead-busy", &["a"]);
    let id = DeviceId::new("test.screens", "TX1");
    wait_until("device with one screen", Duration::from_secs(5), || {
        display_ids(&h.rt) == ["lcd-S-a"]
    });

    let reborn = plug_screen(&h.backend, "a");
    reborn.set_busy(true);
    let mut ev = h.rt.subscribe();

    h.rt.execute(
        Command::SetDisplay {
            device: id,
            display: "lcd-S-a".into(),
            state: color_state(RED, 50),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_event(&mut ev, Duration::from_secs(3), |e| {
        matches!(e, Event::Alert { .. })
    });

    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    wait_until(
        "fallback recreate without busy dead screen",
        Duration::from_secs(8),
        || h.creates.load(Ordering::SeqCst) == 2,
    );
    assert_eq!(devices(&h.rt).len(), 1, "primary TX device stays online");
    assert!(
        display_ids(&h.rt).is_empty(),
        "busy screen dropped from fallback plan"
    );

    // Failed re-plan backs off instead of tight-looping recreate on subsequent scans.
    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(h.creates.load(Ordering::SeqCst), 2);
    while let Ok(e) = ev.try_recv() {
        assert!(
            !matches!(e, Event::DeviceRemoved { .. }),
            "primary device must not be removed"
        );
    }
    h.rt.shutdown();
}

#[test]
fn suspend_and_resume_is_idempotent_and_restores_static_display_and_lighting() {
    let h = start(temp_state_path("suspend-resume"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    assert_eq!(h.factory.creates.load(Ordering::SeqCst), 1);

    // Also verify transient brightness failure is not cached prematurely and retries on next Apply.
    h.log.lock().fail_brightness_once = true;
    set_display(&h, color_state(BLUE, 75), None).unwrap();
    wait_until(
        "blue frame despite brightness failure",
        Duration::from_secs(3),
        || {
            h.log
                .lock()
                .display_frames
                .last()
                .is_some_and(|f| solid(f) == Some([0, 0, 255]))
        },
    );
    assert!(
        h.log.lock().brightness.is_empty(),
        "failed brightness was not recorded"
    );

    // Static PNG media with the SAME brightness (75): brightness must be retried and succeed.
    let png = temp_file("suspend-resume", "static.png");
    image::RgbImage::from_pixel(8, 8, image::Rgb([0, 200, 0]))
        .save(&png)
        .unwrap();
    let static_media = DisplayState {
        mode: DisplayMode::Media {
            path: png.display().to_string(),
            fit: FitMode::Cover,
        },
        brightness: 75,
        rotation: 0,
    };
    set_display(&h, static_media, None).unwrap();
    h.rt.execute(
        Command::SetLighting {
            target: zone_target("a"),
            mode: static_color(RED),
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    h.rt.execute(
        Command::SetFanPolicy {
            device: dev_id("a"),
            channel: "fan1".into(),
            policy: FanPolicy::Fixed { percent: 60 },
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_until("pre-suspend state applied", Duration::from_secs(3), || {
        let log = h.log.lock();
        log.last.get("z1") == Some(&vec![RED; 4])
            && log
                .display_frames
                .last()
                .is_some_and(|f| solid(f) == Some([0, 200, 0]))
            && log.brightness == vec![75]
            && log.fan_sets.contains(&("fan1".into(), 60))
    });

    // Clear observed driver output before sleeping.
    {
        let mut log = h.log.lock();
        log.last.clear();
        log.frames = 0;
        log.display_frames.clear();
        log.brightness.clear();
        log.fan_sets.clear();
    }

    // Suspend shuts down all drivers, flushes state, and suppresses scanning while asleep.
    h.rt.suspend();
    assert!(devices(&h.rt).is_empty(), "all devices stopped on suspend");
    assert_eq!(h.log.lock().shutdowns, 1);
    assert!(h.state_path.exists(), "state flushed before sleep");

    h.rt.execute(Command::Rescan, Origin::Cli).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        devices(&h.rt).is_empty(),
        "Rescan must not reopen devices while suspended"
    );
    assert_eq!(h.factory.creates.load(Ordering::SeqCst), 1);

    // Consecutive resume() calls (e.g. PBT_APMRESUMEAUTOMATIC + duplicate) rebuild only once
    // and automatically re-push static media (even without keepalive_ms), brightness, lighting, and fans.
    h.rt.resume();
    h.rt.resume();
    wait_until(
        "device and static outputs restored after resume",
        Duration::from_secs(5),
        || {
            let log = h.log.lock();
            devices(&h.rt).len() == 1
                && log.last.get("z1") == Some(&vec![RED; 4])
                && log
                    .display_frames
                    .last()
                    .is_some_and(|f| solid(f) == Some([0, 200, 0]))
                && log.brightness == vec![75]
                && log.fan_sets.contains(&("fan1".into(), 60))
        },
    );
    h.rt.resume();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        h.factory.creates.load(Ordering::SeqCst),
        2,
        "recreated exactly once on resume"
    );
    assert_eq!(
        h.log.lock().shutdowns,
        1,
        "already-resumed driver was not restarted"
    );

    h.rt.shutdown();
}

#[test]
fn smbus_ram_driver_lifecycle_and_suspend_resume() {
    use std::collections::HashMap;
    use zerorgb_transport::{
        SmbusBackend, SmbusBus, SmbusBusInfo, SmbusSlave, VirtualSmbusBackend, VirtualSmbusBus,
    };

    struct FakeEne {
        cur_reg: u16,
        regs: HashMap<u16, u8>,
    }
    impl FakeEne {
        fn new() -> Self {
            let mut regs = HashMap::new();
            for (i, b) in b"AUDA0-E6K5-0101\0".iter().enumerate() {
                regs.insert(0x1000 + i as u16, *b);
            }
            regs.insert(0x1C02, 8);
            regs.insert(0x1C13, 0x8A);
            Self { cur_reg: 0, regs }
        }
    }
    impl SmbusSlave for FakeEne {
        fn read_byte(&mut self, addr: u8) -> zerorgb_core::Result<u8> {
            if addr == 0x71 {
                Ok(0)
            } else {
                Err(Error::Transport("nak".into()))
            }
        }
        fn read_byte_data(&mut self, addr: u8, cmd: u8) -> zerorgb_core::Result<u8> {
            if addr != 0x71 {
                return Err(Error::Transport("nak".into()));
            }
            if (0xA0..=0xAF).contains(&cmd) {
                return Ok(cmd - 0xA0);
            }
            if cmd == 0x81 {
                return Ok(self.regs.get(&self.cur_reg).copied().unwrap_or(0));
            }
            Ok(0)
        }
        fn write_word_data(&mut self, addr: u8, cmd: u8, val: u16) -> zerorgb_core::Result<()> {
            if addr == 0x71 && cmd == 0x00 {
                self.cur_reg = val.swap_bytes();
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }
        fn write_byte_data(&mut self, addr: u8, cmd: u8, val: u8) -> zerorgb_core::Result<()> {
            if addr == 0x71 && cmd == 0x01 {
                self.regs.insert(self.cur_reg, val);
                self.cur_reg = self.cur_reg.wrapping_add(1);
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }
        fn write_block_data(&mut self, addr: u8, cmd: u8, data: &[u8]) -> zerorgb_core::Result<()> {
            if addr == 0x71 && cmd == 0x03 {
                for &b in data {
                    self.regs.insert(self.cur_reg, b);
                    self.cur_reg = self.cur_reg.wrapping_add(1);
                }
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }
    }

    let info = SmbusBusInfo {
        path: "virtual:piix4_0".into(),
        adapter: "virtual".into(),
        controller: "PIIX4".into(),
        port: 0,
        io_base: 0x0B00,
        vendor_id: 0x1022,
        product_id: 0x790B,
        subsystem_vendor_id: 0x1043,
        subsystem_product_id: 0x8877,
        name: "Virtual PIIX4".into(),
    };
    let vbus = VirtualSmbusBus::new(info, Box::new(FakeEne::new()));
    let backend = Arc::new(VirtualSmbusBackend::new());
    backend.add_bus(vbus.clone() as Arc<dyn SmbusBus>);

    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: temp_state_path("ram-smbus"),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let rt = Runtime::start_with_smbus(config, vec![backend as Arc<dyn SmbusBackend>]).unwrap();
    wait_until("ram device", Duration::from_secs(5), || {
        devices(&rt).len() == 1
    });
    let snap = &devices(&rt)[0];
    assert_eq!(snap.info.plugin_id, "ram.ene");
    assert_eq!(snap.info.zones[0].led_count, 8);

    rt.execute(
        Command::SetLighting {
            target: Target::Device {
                device: snap.info.id.clone(),
            },
            mode: static_color(RED),
            ttl_secs: None,
        },
        Origin::Cli,
    )
    .unwrap();
    wait_until("ene static write", Duration::from_secs(3), || {
        vbus.transfers().iter().any(|t| {
            matches!(t, zerorgb_transport::SmbusTransfer::WriteBlockData { addr: 0x71, cmd: 0x03, data } if data == &[255, 0, 0])
        })
    });

    rt.suspend();
    assert!(devices(&rt).is_empty());
    rt.shutdown();
}

#[test]
fn color_correction_maps_driver_output_and_persists_without_altering_snapshot() {
    use zerorgb_core::color_correction::ColorCorrection;

    let state_path = temp_state_path("color-corr");
    let dev = dev_id("a");
    let gray = Rgb::new(200, 200, 200);
    let corr = ColorCorrection {
        temperature_k: 6500,
        gain_r: 100,
        gain_g: 50,
        gain_b: 0,
    };
    let expected = Rgb::new(200, 100, 0);

    {
        let h = start(state_path.clone(), &["a"]);
        wait_until("device online", Duration::from_secs(2), || {
            !devices(&h.rt).is_empty()
        });

        h.rt.execute(
            Command::SetLighting {
                target: zone_target("a"),
                mode: static_color(gray),
                ttl_secs: None,
            },
            Origin::Ui,
        )
        .unwrap();
        wait_until("initial uncorrected frame", Duration::from_secs(2), || {
            h.log.lock().last.get("z1") == Some(&vec![gray; 4])
        });

        h.rt.execute(
            Command::SetColorCorrection {
                device: dev.clone(),
                correction: corr,
            },
            Origin::Ui,
        )
        .unwrap();

        wait_until(
            "corrected frame reaches driver",
            Duration::from_secs(2),
            || h.log.lock().last.get("z1") == Some(&vec![expected; 4]),
        );

        let snap = devices(&h.rt).into_iter().next().unwrap();
        assert_eq!(snap.color_correction, corr);
        assert_eq!(
            snap.lighting["z1"].mode,
            static_color(gray),
            "snapshot lighting must stay uncorrected"
        );

        h.rt.shutdown();
    }

    // Restart with the same state.json and confirm color_correction persists and reapplies.
    let h2 = start(state_path, &["a"]);
    wait_until(
        "persisted correction applied on restart",
        Duration::from_secs(2),
        || h2.log.lock().last.get("z1") == Some(&vec![expected; 4]),
    );
    let snap2 = devices(&h2.rt).into_iter().next().unwrap();
    assert_eq!(snap2.color_correction, corr);
    assert_eq!(snap2.lighting["z1"].mode, static_color(gray));
    h2.rt.shutdown();
}

// ---------------------------------------------------------------------------------------------
// System sensors (SensorHub) driving fan curves
// ---------------------------------------------------------------------------------------------

struct FakeSensor(Arc<Mutex<Option<f32>>>);

impl zerorgb_core::sensor::SensorSource for FakeSensor {
    fn id(&self) -> &str {
        "fake"
    }
    fn poll(&mut self, out: &mut zerorgb_core::sensor::SensorSnapshot) {
        if let Some(v) = *self.0.lock() {
            out.readings.insert(
                "system:cpu.temp".into(),
                zerorgb_core::sensor::SensorReading {
                    value: v,
                    unit: zerorgb_core::sensor::SensorUnit::Celsius,
                    at: Instant::now(),
                },
            );
        }
    }
}

#[test]
fn fan_curve_bound_to_system_sensor_and_stale_fallback() {
    let backend = Arc::new(FakeBackend::default());
    backend.plug("a");
    let log = Arc::new(Mutex::new(Log::default()));
    let factory = Arc::new(FakeFactory {
        log: Arc::clone(&log),
        creates: AtomicUsize::new(0),
        keepalive_ms: None,
    });
    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: temp_state_path("sensor-fan"),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let temp = Arc::new(Mutex::new(Some(75.0f32)));
    let rt = Runtime::start_with_sensors(
        config,
        vec![backend as Arc<dyn HidBackend>],
        vec![],
        vec![factory],
        vec![],
        vec![Box::new(FakeSensor(Arc::clone(&temp)))],
    )
    .unwrap();
    wait_until("device", Duration::from_secs(5), || devices(&rt).len() == 1);

    // The hub lists the sensor for API clients.
    wait_until(
        "sensor listed",
        Duration::from_secs(5),
        || matches!(rt.query(Query::Sensors), Ok(Response::Sensors(l)) if l.len() == 1),
    );
    let Ok(Response::Sensors(list)) = rt.query(Query::Sensors) else {
        panic!()
    };
    assert_eq!(
        (list[0].key.as_str(), list[0].source.as_str(), list[0].value),
        ("system:cpu.temp", "fake", 75.0)
    );

    let curve = FanCurve {
        sensor: "system:cpu.temp".into(),
        points: vec![
            CurvePoint {
                temp_c: 30.0,
                percent: 30,
            },
            CurvePoint {
                temp_c: 90.0,
                percent: 90,
            },
        ],
        fallback_percent: 85,
        hysteresis_c: 2.0,
    };
    rt.execute(
        Command::SetFanPolicy {
            device: dev_id("a"),
            channel: "fan1".into(),
            policy: FanPolicy::Curve(curve),
            ttl_secs: Some(0),
        },
        Origin::Cli,
    )
    .unwrap();
    // 75 °C on a 30->30% .. 90->90% curve is 75%.
    wait_until("curve duty", Duration::from_secs(5), || {
        log.lock().fan_sets.contains(&("fan1".into(), 75))
    });

    // Sensor disappears: readings vanish from the next hub cycle -> fail-safe fallback.
    *temp.lock() = None;
    wait_until("fallback duty", Duration::from_secs(10), || {
        log.lock().fan_sets.contains(&("fan1".into(), 85))
    });
    rt.shutdown();
}

// ---------------------------------------------------------------------------------------------
// Sensor gauge screens
// ---------------------------------------------------------------------------------------------

fn gauge_state(sensor: &str) -> DisplayState {
    DisplayState {
        mode: DisplayMode::Gauge {
            style: "ring".into(),
            sensor: sensor.into(),
            label: None,
            min: 0.0,
            max: 100.0,
            accent: Rgb::new(0, 229, 255),
            background_color: Rgb::new(11, 13, 18),
            background: None,
            accent_end: None,
            text_color: Rgb::WHITE,
            sublabel: None,
        },
        brightness: 80,
        rotation: 0,
    }
}

#[test]
fn gauge_display_sends_frames_only_when_the_integer_changes() {
    let backend = Arc::new(FakeBackend::default());
    backend.plug("a");
    let log = Arc::new(Mutex::new(Log::default()));
    let factory = Arc::new(FakeFactory {
        log: Arc::clone(&log),
        creates: AtomicUsize::new(0),
        keepalive_ms: None,
    });
    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: temp_state_path("sensor-gauge"),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let temp = Arc::new(Mutex::new(Some(45.0f32)));
    let rt = Runtime::start_with_sensors(
        config,
        vec![backend as Arc<dyn HidBackend>],
        vec![],
        vec![factory],
        vec![],
        vec![Box::new(FakeSensor(Arc::clone(&temp)))],
    )
    .unwrap();
    wait_until("device", Duration::from_secs(5), || devices(&rt).len() == 1);
    let frames = || log.lock().display_frames.len();

    assert_eq!(
        rt.execute(
            Command::SetDisplay {
                device: dev_id("a"),
                display: "lcd".into(),
                state: gauge_state(" "),
                ttl_secs: None
            },
            Origin::Cli
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidArgument
    );

    rt.execute(
        Command::SetDisplay {
            device: dev_id("a"),
            display: "lcd".into(),
            state: gauge_state("system:cpu.temp"),
            ttl_secs: None,
        },
        Origin::Cli,
    )
    .unwrap();
    wait_until("first gauge frame", Duration::from_secs(6), || {
        frames() >= 1
    });
    let first = log.lock().display_frames[0].clone();
    assert_eq!((first.width, first.height), (8, 8));

    // 45.0 -> 45.2: same integer, nothing is sent (give the hub and the gauge several cycles).
    *temp.lock() = Some(45.2);
    std::thread::sleep(Duration::from_millis(3500));
    assert_eq!(frames(), 1, "same rounded value must not be re-sent");

    // 72 degrees: a new frame follows within a couple of seconds.
    *temp.lock() = Some(72.0);
    wait_until("updated gauge frame", Duration::from_secs(8), || {
        frames() >= 2
    });
    assert_ne!(log.lock().display_frames[1].data, first.data);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(frames(), 2, "stable value is not re-sent");

    // Sensor gone: the gauge switches to its "--" frame.
    *temp.lock() = None;
    wait_until("no-reading frame", Duration::from_secs(12), || {
        frames() >= 3
    });
    rt.shutdown();
}

#[test]
fn gauge_validation_rejects_bad_settings() {
    let h = start(temp_state_path("gauge-validation"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    let mk = |f: fn(&mut DisplayMode)| {
        let mut s = gauge_state("gpu0:temp");
        f(&mut s.mode);
        s
    };
    let cases = [
        mk(|m| {
            if let DisplayMode::Gauge { sensor, .. } = m {
                *sensor = "  ".into()
            }
        }),
        mk(|m| {
            if let DisplayMode::Gauge { min, max, .. } = m {
                (*min, *max) = (10.0, 10.0)
            }
        }),
        mk(|m| {
            if let DisplayMode::Gauge { max, .. } = m {
                *max = f32::NAN
            }
        }),
        mk(|m| {
            if let DisplayMode::Gauge { style, .. } = m {
                *style = "bogus".into()
            }
        }),
    ];
    for s in cases {
        assert_eq!(
            set_display(&h, s, None).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
    }
    set_display(&h, gauge_state("gpu0:temp"), None).unwrap();
    h.rt.shutdown();
}

// ---------------------------------------------------------------------------------------------
// Widget panel screens
// ---------------------------------------------------------------------------------------------

/// Two readings at once: `system:cpu.temp` and `system:cpu.load`.
struct FakeSensors(Arc<Mutex<(f32, f32)>>);

impl zerorgb_core::sensor::SensorSource for FakeSensors {
    fn id(&self) -> &str {
        "fake-multi"
    }
    fn poll(&mut self, out: &mut zerorgb_core::sensor::SensorSnapshot) {
        use zerorgb_core::sensor::{SensorReading, SensorUnit};
        let (temp, load) = *self.0.lock();
        let at = Instant::now();
        out.readings.insert(
            "system:cpu.temp".into(),
            SensorReading {
                value: temp,
                unit: SensorUnit::Celsius,
                at,
            },
        );
        out.readings.insert(
            "system:cpu.load".into(),
            SensorReading {
                value: load,
                unit: SensorUnit::Percent,
                at,
            },
        );
    }
}

fn panel_state(layout: &str, sensors: &[&str]) -> DisplayState {
    DisplayState {
        mode: DisplayMode::Panel {
            layout: layout.into(),
            sensors: sensors.iter().map(|s| (*s).to_owned()).collect(),
            accent: Rgb::new(0, 229, 255),
            background_color: Rgb::new(11, 13, 18),
            background: None,
            widgets: Vec::new(),
        },
        brightness: 80,
        rotation: 0,
    }
}

#[test]
fn panel_display_reads_several_sensors_and_resends_only_on_change() {
    let backend = Arc::new(FakeBackend::default());
    backend.plug("a");
    let log = Arc::new(Mutex::new(Log::default()));
    let factory = Arc::new(FakeFactory {
        log: Arc::clone(&log),
        creates: AtomicUsize::new(0),
        keepalive_ms: None,
    });
    let config = RuntimeConfig {
        plugin_dirs: vec![],
        state_path: temp_state_path("sensor-panel"),
        enable_hidapi: false,
        enable_usb: false,
        enable_gpu_i2c: false,
        enable_smbus_ram: false,
        enable_virtual_demo: false,
    };
    let values = Arc::new(Mutex::new((45.0f32, 20.0f32)));
    let rt = Runtime::start_with_sensors(
        config,
        vec![backend as Arc<dyn HidBackend>],
        vec![],
        vec![factory],
        vec![],
        vec![Box::new(FakeSensors(Arc::clone(&values)))],
    )
    .unwrap();
    wait_until("device", Duration::from_secs(5), || devices(&rt).len() == 1);
    let frames = || log.lock().display_frames.len();

    for layout in ["dashboard", "minimal_bar"] {
        rt.execute(
            Command::SetDisplay {
                device: dev_id("a"),
                display: "lcd".into(),
                state: panel_state(
                    layout,
                    &["system:cpu.temp", "system:cpu.load", "system:ram.load"],
                ),
                ttl_secs: None,
            },
            Origin::Cli,
        )
        .unwrap();
        let before = frames();
        wait_until("first panel frame", Duration::from_secs(6), || {
            frames() > before
        });
    }
    let first = log.lock().display_frames.last().unwrap().clone();
    assert_eq!((first.width, first.height), (8, 8));

    // Unchanged integers: nothing is re-sent. (Allow one extra frame in case the clock minute
    // rolled over during the wait.)
    let settled = frames();
    *values.lock() = (45.2, 20.3);
    std::thread::sleep(Duration::from_millis(3500));
    assert!(
        frames() <= settled + 1,
        "same rounded values must not be re-sent"
    );

    // Another sensor's value moves: a new frame follows.
    let settled = frames();
    *values.lock() = (45.0, 83.0);
    wait_until("updated panel frame", Duration::from_secs(8), || {
        frames() > settled
    });
    assert_ne!(log.lock().display_frames.last().unwrap().data, first.data);
    rt.shutdown();
}

#[test]
fn panel_validation_rejects_bad_settings() {
    let h = start(temp_state_path("panel-validation"), &["a"]);
    wait_until("device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });
    assert_eq!(
        set_display(&h, panel_state("bogus", &[]), None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let many = ["a:1", "a:2", "a:3", "a:4", "a:5"];
    assert_eq!(
        set_display(&h, panel_state("dashboard", &many), None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    set_display(&h, panel_state("minimal_bar", &[]), None).unwrap();
    h.rt.shutdown();
}

#[test]
fn external_driver_lifecycle_and_reload_preservation() {
    let h = start(temp_state_path("ext-driver"), &["a"]);
    wait_until("initial plugin device", Duration::from_secs(5), || {
        devices(&h.rt).len() == 1
    });

    let ext_id = DeviceId::new("mqtt_light", "desk");
    let ext_info = DeviceInfo {
        id: ext_id.clone(),
        name: "Desk Lamp".into(),
        vendor: "MQTT".into(),
        plugin_id: "mqtt_light".into(),
        zones: vec![ZoneInfo {
            id: "main".into(),
            name: "Desk Lamp".into(),
            led_count: 1,
            kind: ZoneKind::Single,
            hardware_effects: vec![],
            animation_upload: None,
        }],
        fans: vec![],
        sensors: vec![],
        displays: vec![],
        settings: vec![],
        max_fps: 10,
    };
    let ext_log = Arc::new(Mutex::new(Log::default()));
    h.rt.add_driver(Box::new(FakeDriver {
        info: ext_info,
        log: Arc::clone(&ext_log),
    }));
    wait_until("external driver registered", Duration::from_secs(3), || {
        devices(&h.rt).iter().any(|d| d.info.id == ext_id)
    });

    // Target::All drives the external driver alongside hardware devices.
    h.rt.execute(
        Command::SetLighting {
            target: Target::All,
            mode: LightingMode::Static {
                color: Rgb::new(12, 34, 56),
            },
            ttl_secs: None,
        },
        Origin::Ui,
    )
    .unwrap();
    wait_until(
        "external driver received color",
        Duration::from_secs(3),
        || ext_log.lock().last.get("main") == Some(&vec![Rgb::new(12, 34, 56)]),
    );

    // Suspend keeps external driver running; remove_driver removes it cleanly.
    h.rt.suspend();
    assert!(devices(&h.rt).iter().any(|d| d.info.id == ext_id));
    h.rt.resume();

    h.rt.remove_driver(&ext_id);
    wait_until("external driver removed", Duration::from_secs(3), || {
        !devices(&h.rt).iter().any(|d| d.info.id == ext_id)
    });
    h.rt.shutdown();
}
