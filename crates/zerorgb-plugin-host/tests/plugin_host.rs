//! End-to-end tests: real plugin files, real Luau VMs, a fake in-memory HID device.

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zerorgb_core::lighting::{EffectParams, LightingMode};
use zerorgb_core::transport::{
    HidDevice, HidDeviceInfo, TransportHandle, TransportInfo, UsbDevice, UsbDeviceInfo,
    UsbEndpointInfo, UsbInterfaceInfo, UsbTransferKind,
};
use zerorgb_core::{
    DeviceDriver, DriverFactory, Error, LightingFrame, OpenedEndpoint, Rgb, PRIMARY_ROLE,
};
use zerorgb_plugin_host::{crc16_ccitt, crc32, des_cbc_encrypt, load_plugins};

// ---------------------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------------------

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "zerorgb-ph-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MANIFEST: &str = r#"
id = "test.plugin"
name = "Test"
version = "0.0.1"
api = "1"
permissions = ["hid"]
[[match]]
vid = 0x1234
pid = 0x5678
"#;

fn write_plugin(root: &Path, dir: &str, manifest: &str, script: Option<&str>) -> PathBuf {
    let d = root.join(dir);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("plugin.toml"), manifest).unwrap();
    if let Some(s) = script {
        std::fs::write(d.join("main.luau"), s).unwrap();
    }
    d
}

fn hid_info() -> HidDeviceInfo {
    HidDeviceInfo {
        path: "fake:0".into(),
        vendor_id: 0x1234,
        product_id: 0x5678,
        usage_page: 0xFF00,
        usage: 1,
        interface_number: 0,
        serial_number: Some("SN1".into()),
        manufacturer: None,
        product: Some("Fake".into()),
    }
}

#[derive(Default)]
struct FakeState {
    writes: Vec<Vec<u8>>,
    features: Vec<Vec<u8>>,
    feature_responses: HashMap<u8, Vec<u8>>,
    inputs: VecDeque<Vec<u8>>,
    disconnected: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<FakeState>>);

struct FakeDev {
    info: HidDeviceInfo,
    state: Fake,
}

impl HidDevice for FakeDev {
    fn info(&self) -> &HidDeviceInfo {
        &self.info
    }
    fn write(&mut self, data: &[u8]) -> zerorgb_core::Result<usize> {
        let mut s = self.state.0.lock();
        if s.disconnected {
            return Err(Error::Disconnected);
        }
        s.writes.push(data.to_vec());
        Ok(data.len())
    }
    fn send_feature_report(&mut self, data: &[u8]) -> zerorgb_core::Result<()> {
        self.state.0.lock().features.push(data.to_vec());
        Ok(())
    }
    fn get_feature_report(&mut self, buf: &mut [u8]) -> zerorgb_core::Result<usize> {
        let s = self.state.0.lock();
        let Some(resp) = s.feature_responses.get(&buf[0]) else {
            return Ok(0);
        };
        let n = resp.len().min(buf.len());
        buf[..n].copy_from_slice(&resp[..n]);
        Ok(n)
    }
    fn read_timeout(&mut self, buf: &mut [u8], _timeout_ms: i32) -> zerorgb_core::Result<usize> {
        let Some(v) = self.state.0.lock().inputs.pop_front() else {
            return Ok(0);
        };
        let n = v.len().min(buf.len());
        buf[..n].copy_from_slice(&v[..n]);
        Ok(n)
    }
}

fn hid_endpoint(role: &str, info: HidDeviceInfo, state: &Fake) -> OpenedEndpoint {
    OpenedEndpoint {
        role: role.into(),
        info: TransportInfo::Hid(info.clone()),
        handle: TransportHandle::Hid(Box::new(FakeDev {
            info,
            state: state.clone(),
        })),
    }
}

/// Load a single plugin made of `script` and create a driver for it.
fn driver_for(script: &str) -> (TempDir, Result<Box<dyn DeviceDriver>, Error>, Fake) {
    let tmp = TempDir::new();
    write_plugin(tmp.path(), "p", MANIFEST, Some(script));
    let loaded = load_plugins(&[tmp.path().to_path_buf()]);
    assert_eq!(loaded.summaries[0].error, None, "plugin must load");
    let fake = Fake::default();
    let res = loaded.factories[0].create(
        vec![hid_endpoint(PRIMARY_ROLE, hid_info(), &fake)],
        &Default::default(),
    );
    (tmp, res, fake)
}

fn ok_driver(script: &str) -> (TempDir, Box<dyn DeviceDriver>, Fake) {
    let (t, r, f) = driver_for(script);
    (t, r.unwrap_or_else(|e| panic!("create failed: {e}")), f)
}

fn plugin_err(e: Error) -> String {
    match e {
        Error::Plugin { message, .. } => message,
        other => panic!("expected Error::Plugin, got {other:?}"),
    }
}

const SIMPLE: &str = r#"
local M = {}
function M.probe(dev)
  return { name = "T", zones = { {id = "z", leds = 4} } }
end
"#;

fn simple_with(body: &str) -> String {
    format!("{SIMPLE}\n{body}\nreturn M")
}

fn frame4() -> LightingFrame {
    let mut f = LightingFrame::default();
    f.zones.insert("z".into(), vec![Rgb::new(1, 2, 3); 4]);
    f
}

// ---------------------------------------------------------------------------------------
// Demo plugin end-to-end
// ---------------------------------------------------------------------------------------

fn demo_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins")
}

#[test]
fn demo_plugin_end_to_end() {
    let loaded = load_plugins(&[demo_dir()]);
    let s = loaded
        .summaries
        .iter()
        .find(|s| s.id == "example.virtual-strip")
        .expect("demo plugin found");
    assert_eq!(s.error, None);
    assert_eq!(s.permissions, vec!["hid".to_string()]);
    let factory = loaded
        .factories
        .iter()
        .find(|f| f.id() == "example.virtual-strip")
        .unwrap();

    let mut hid = hid_info();
    hid.vendor_id = 0x1209;
    hid.product_id = 0x0001;
    assert!(factory.matches(&TransportInfo::Hid(hid.clone())));
    hid.usage_page = 0x0001;
    assert!(
        !factory.matches(&TransportInfo::Hid(hid.clone())),
        "usage_page rule must constrain"
    );
    hid.usage_page = 0xFF00;

    let fake = Fake::default();
    fake.0
        .lock()
        .feature_responses
        .insert(3, vec![3, 0x04, 0xB0]);
    let mut drv = factory
        .create(
            vec![hid_endpoint(PRIMARY_ROLE, hid, &fake)],
            &Default::default(),
        )
        .expect("create");

    let info = drv.info().clone();
    assert_eq!(info.id.as_str(), "example.virtual-strip/SN1");
    assert_eq!(info.plugin_id, "example.virtual-strip");
    assert_eq!(info.max_fps, 30);
    assert_eq!(info.zones.len(), 1);
    assert_eq!(info.zones[0].led_count, 60);
    assert_eq!(info.fans.len(), 1);
    assert!(info.fans[0].has_rpm);
    assert_eq!(info.fans[0].min_percent, 20);

    // 60 LEDs, LED i = (i, 2i, 255 - i)
    let colors: Vec<Rgb> = (0..60u8).map(|i| Rgb::new(i, i * 2, 255 - i)).collect();
    let mut frame = LightingFrame::default();
    frame.zones.insert("strip".into(), colors.clone());
    drv.render(&frame).expect("render");
    // rendering twice reuses buffers and yields the same reports again
    drv.render(&frame).expect("render 2");

    let writes = fake.0.lock().writes.clone();
    assert_eq!(writes.len(), 6, "3 reports per frame");
    for (i, w) in writes[..3].iter().enumerate() {
        assert_eq!(w.len(), 64);
        let offset = i * 20;
        assert_eq!(&w[..4], &[0x01, offset as u8, 0, 20]);
        for k in 0..20 {
            let c = colors[offset + k];
            assert_eq!(&w[4 + k * 3..7 + k * 3], &[c.r, c.g, c.b]);
        }
    }
    assert_eq!(writes[..3], writes[3..]);

    drv.set_fan_percent("fan1", 50).unwrap();
    assert_eq!(
        fake.0.lock().features.last().unwrap(),
        &vec![0x02, 0x00, 50]
    );
    assert!(matches!(
        drv.set_fan_percent("nope", 50),
        Err(Error::NotFound(_))
    ));

    let rpm = drv.read_fan_rpm().unwrap();
    assert_eq!(rpm.get("fan1"), Some(&1200));
    assert!(drv.read_sensors().unwrap().is_empty());
    drv.shutdown();
}

// ---------------------------------------------------------------------------------------
// Manifest validation
// ---------------------------------------------------------------------------------------

#[test]
fn manifest_validation_errors() {
    let tmp = TempDir::new();
    let r = tmp.path();
    let with = |extra_head: &str, perms: &str, matches: &str| {
        format!("{extra_head}\nname=\"n\"\nversion=\"1\"\n{perms}\n{matches}")
    };
    let good_match = "[[match]]\nvid=1\npid=2\n";
    let script = Some("return {}");

    write_plugin(
        r,
        "bad_api",
        &with("id=\"a\"\napi=\"2\"", "permissions=[\"hid\"]", good_match),
        script,
    );
    write_plugin(
        r,
        "no_hid",
        &with("id=\"b\"\napi=\"1\"", "permissions=[]", good_match),
        script,
    );
    write_plugin(
        r,
        "unk_perm",
        &with(
            "id=\"c\"\napi=\"1\"",
            "permissions=[\"hid\",\"smbus\"]",
            good_match,
        ),
        script,
    );
    write_plugin(
        r,
        "no_match",
        &with("id=\"d\"\napi=\"1\"", "permissions=[\"hid\"]", ""),
        script,
    );
    write_plugin(
        r,
        "no_entry",
        &with("id=\"e\"\napi=\"1\"", "permissions=[\"hid\"]", good_match),
        None,
    );
    write_plugin(
        r,
        "syntax",
        &with("id=\"f\"\napi=\"1\"", "permissions=[\"hid\"]", good_match),
        Some("local = = 1"),
    );
    write_plugin(r, "bad_toml", "this is = = not toml", None);
    write_plugin(
        r,
        "traversal",
        &with(
            "id=\"g\"\napi=\"1\"\nentry=\"../x.luau\"",
            "permissions=[\"hid\"]",
            good_match,
        ),
        script,
    );
    write_plugin(
        r,
        "bad_id",
        &with("id=\"a/b\"\napi=\"1\"", "permissions=[\"hid\"]", good_match),
        script,
    );
    write_plugin(
        r,
        "ok",
        &with("id=\"ok\"\napi=\"1\"", "permissions=[\"hid\"]", good_match),
        script,
    );
    // A plain directory without plugin.toml is ignored.
    std::fs::create_dir_all(r.join("not_a_plugin")).unwrap();

    let loaded = load_plugins(&[r.to_path_buf(), r.join("missing-dir")]);
    assert_eq!(loaded.summaries.len(), 10);
    assert_eq!(loaded.factories.len(), 1);
    assert_eq!(loaded.factories[0].id(), "ok");

    let err_of = |dir: &str| {
        loaded
            .summaries
            .iter()
            .find(|s| s.path.ends_with(dir))
            .unwrap_or_else(|| panic!("summary for {dir}"))
            .error
            .clone()
            .unwrap_or_else(|| panic!("{dir} should have failed"))
    };
    assert!(
        err_of("bad_api").contains("API version"),
        "{}",
        err_of("bad_api")
    );
    assert!(err_of("no_hid").contains("\"hid\""));
    assert!(err_of("unk_perm").contains("smbus"));
    assert!(err_of("no_match").contains("[[match]]"));
    assert!(err_of("no_entry").contains("not readable"));
    assert!(err_of("syntax").contains("compile"));
    assert!(err_of("bad_toml").contains("plugin.toml"));
    assert!(err_of("traversal").contains("entry path"));
    assert!(err_of("bad_id").contains("plugin id"));
    assert!(loaded
        .summaries
        .iter()
        .find(|s| s.path.ends_with("ok"))
        .unwrap()
        .error
        .is_none());
}

#[test]
fn later_dir_replaces_same_id() {
    let tmp = TempDir::new();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    write_plugin(&a, "p", MANIFEST, Some("return {}"));
    write_plugin(&b, "p", MANIFEST, Some("return {}"));
    let loaded = load_plugins(&[a, b.clone()]);
    assert_eq!(loaded.factories.len(), 1);
    assert_eq!(loaded.summaries.len(), 1);
    assert!(loaded.summaries[0]
        .path
        .starts_with(&b.display().to_string()));
}

#[test]
fn match_rules() {
    let tmp = TempDir::new();
    let manifest = r#"
id = "m"
name = "m"
version = "1"
api = "1"
permissions = ["hid"]
[[match]]
vid = 1
pid = 2
interface = 1
[[match]]
vid = 3
pid = 4
"#;
    write_plugin(tmp.path(), "p", manifest, Some("return {}"));
    let loaded = load_plugins(&[tmp.path().to_path_buf()]);
    let f = &loaded.factories[0];
    let mut h = hid_info();
    h.vendor_id = 1;
    h.product_id = 2;
    h.interface_number = 0;
    let m = |h: &HidDeviceInfo| f.matches(&TransportInfo::Hid(h.clone()));
    assert!(!m(&h));
    h.interface_number = 1;
    assert!(m(&h));
    h.vendor_id = 3;
    h.product_id = 4;
    h.interface_number = 7;
    assert!(m(&h));
    h.product_id = 5;
    assert!(!m(&h));
}

// ---------------------------------------------------------------------------------------
// Crypto / checksum vectors
// ---------------------------------------------------------------------------------------

#[test]
fn crc_and_des_vectors() {
    assert_eq!(crc16_ccitt(b"123456789"), 0x31C3);
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);

    // Classic DES single-block vector (key 133457799BBCDFF1, pt 0123456789ABCDEF).
    let key = [0x13, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1];
    let pt = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
    let ct = des_cbc_encrypt(&key, &[0; 8], &pt).unwrap();
    assert_eq!(ct.len(), 16, "PKCS7 adds a full padding block");
    assert_eq!(ct[..8], [0x85, 0xE8, 0x13, 0x54, 0x0F, 0x0A, 0xB4, 0x05]);
    assert!(des_cbc_encrypt(&key[..7], &[0; 8], &pt).is_err());
    // 5 byte message -> a single padded block
    assert_eq!(des_cbc_encrypt(&key, &[0; 8], b"hello").unwrap().len(), 8);
}

#[test]
fn zrgb_library_from_lua() {
    let script = r#"
local M = {}
function M.probe(dev)
  local crc = zrgb.crc16_ccitt("123456789")
  local crc2 = zrgb.crc16_ccitt({0x31,0x32,0x33,0x34,0x35,0x36,0x37,0x38,0x39})
  local c32 = zrgb.crc32("123456789")
  local enc = zrgb.des_cbc_encrypt("\19\52\87\121\155\188\223\241", "\0\0\0\0\0\0\0\0",
      buffer.fromstring("\1\35\69\103\137\171\205\239"))
  local t0 = zrgb.clock()
  zrgb.sleep(5)
  local t1 = zrgb.clock()
  zrgb.log("hello from lua")
  assert(crc == 0x31C3 and crc2 == 0x31C3, "crc16")
  assert(c32 == 0xCBF43926, "crc32")
  assert(buffer.len(enc) == 16 and buffer.readu8(enc, 0) == 0x85, "des")
  assert(t1 - t0 >= 4, "sleep/clock")
  assert(dev.vid == 0x1234 and dev.pid == 0x5678 and dev.serial == "SN1" and dev.path == "fake:0"
      and dev.product == "Fake", "dev fields")
  return { name = "ok" }
end
return M
"#;
    let (_t, drv, _f) = ok_driver(script);
    assert_eq!(drv.info().name, "ok");
}

// ---------------------------------------------------------------------------------------
// Sandbox & limits
// ---------------------------------------------------------------------------------------

#[test]
fn forbidden_globals_absent() {
    let script = r#"
local M = {}
function M.probe(dev)
  -- `require` exists but only serves modules declared in plugin.toml (none here).
  local names = { loadstring, load, dofile, getfenv, setfenv, io, os, debug, package, newproxy }
  local present = 0
  for i = 1, 10 do if names[i] ~= nil then present += 1 end end
  if pcall(require, "string") then present += 1 end
  local ro = pcall(function() zrgb.sleep = nil end)
  local ro2 = pcall(function() string.rep = nil end)
  return { name = tostring(present) .. tostring(ro) .. tostring(ro2) }
end
return M
"#;
    let (_t, drv, _f) = ok_driver(script);
    assert_eq!(drv.info().name, "0falsefalse");
}

#[test]
fn infinite_loop_is_interrupted() {
    let (_t, mut drv, _f) = ok_driver(&simple_with(
        "function M.render(dev, frame) while true do end end",
    ));
    let start = Instant::now();
    let msg = plugin_err(drv.render(&frame4()).unwrap_err());
    assert!(msg.contains("time budget exceeded"), "{msg}");
    assert!(start.elapsed() < Duration::from_secs(3));
    // The VM stays usable afterwards (error, not poison).
    assert!(drv.render(&frame4()).is_err());
}

#[test]
fn loop_inside_pcall_cannot_swallow_timeout() {
    let body = "function M.render(dev, frame) while true do pcall(function() while true do end end) end end";
    let (_t, mut drv, _f) = ok_driver(&simple_with(body));
    let start = Instant::now();
    assert!(drv.render(&frame4()).is_err());
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn sleep_counts_towards_budget() {
    let body = "function M.render(dev, frame) for i = 1, 100 do zrgb.sleep(50) end end";
    let (_t, mut drv, _f) = ok_driver(&simple_with(body));
    let start = Instant::now();
    let msg = plugin_err(drv.render(&frame4()).unwrap_err());
    assert!(msg.contains("time budget exceeded"), "{msg}");
    assert!(start.elapsed() < Duration::from_secs(2));

    let body = "function M.render(dev, frame) zrgb.sleep(1001) end";
    let (_t, mut drv, _f) = ok_driver(&simple_with(body));
    let msg = plugin_err(drv.render(&frame4()).unwrap_err());
    assert!(msg.contains("zrgb.sleep"), "{msg}");
}

#[test]
fn slow_probe_is_interrupted() {
    let script = "local M = {}\nfunction M.probe(dev) while true do end end\nreturn M";
    let start = Instant::now();
    let (_t, res, _f) = driver_for(script);
    let msg = plugin_err(res.err().unwrap());
    assert!(msg.contains("time budget exceeded"), "{msg}");
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn memory_bomb_fails() {
    let body = r#"function M.render(dev, frame)
  local t = {}
  while true do t[#t + 1] = string.rep("x", 8000000) end
end"#;
    let (_t, mut drv, _f) = ok_driver(&simple_with(body));
    let msg = plugin_err(drv.render(&frame4()).unwrap_err());
    assert!(msg.to_lowercase().contains("memory"), "{msg}");

    let body = "function M.render(dev, frame) local b = buffer.create(500000000) end";
    let (_t, mut drv, _f) = ok_driver(&simple_with(body));
    let msg = plugin_err(drv.render(&frame4()).unwrap_err());
    assert!(msg.to_lowercase().contains("memory"), "{msg}");
}

// ---------------------------------------------------------------------------------------
// Errors & driver behaviour
// ---------------------------------------------------------------------------------------

#[test]
fn script_error_has_location() {
    let body = "function M.render(dev, frame)\n  local x = nil\n  error(\"boom\")\nend";
    let (_t, mut drv, _f) = ok_driver(&simple_with(body));
    let msg = plugin_err(drv.render(&frame4()).unwrap_err());
    assert!(msg.contains("boom"), "{msg}");
    assert!(msg.contains("main.luau:"), "expected chunk:line in {msg}");
}

#[test]
fn probe_nil_declines() {
    let (_t, res, _f) = driver_for("local M = {}\nfunction M.probe(dev) return nil end\nreturn M");
    assert!(matches!(res.err().unwrap(), Error::Unsupported(_)));
}

#[test]
fn bad_modules_are_rejected() {
    for (script, needle) in [
        ("return 5", "module table"),
        ("return {}", "probe"),
        ("local M = {} function M.probe() return { zones = {{id=\"z\", leds=0}} } end return M", "leds"),
        ("local M = {} function M.probe() return { zones = {{id=\"z\", leds=3, kind=\"ring\"}} } end return M", "kind"),
        ("local M = {} function M.probe() return { zones = {{id=\"z\", leds=3},{id=\"z\", leds=3}} } end return M", "duplicate"),
        ("local M = {} function M.probe() return { zones = {{id=\"z\", leds=3}} } end return M", "render"),
        ("local M = {} function M.probe() return {} end function M.init() error('no') end return M", "no"),
    ] {
        let (_t, res, _f) = driver_for(script);
        let msg = plugin_err(res.err().unwrap_or_else(|| panic!("{script} should fail")));
        assert!(msg.contains(needle), "{script}: {msg}");
    }
}

#[test]
fn init_and_shutdown_are_called() {
    let script = r#"
local M = {}
function M.probe(dev) return { name = "x" } end
function M.init(dev) dev:send_feature({0xA0, 1}) end
function M.shutdown(dev) dev:send_feature({0xA1, 2}) end
return M
"#;
    let (_t, mut drv, fake) = ok_driver(script);
    assert_eq!(drv.info().name, "x");
    assert!(drv.info().zones.is_empty());
    drv.render(&LightingFrame::default()).unwrap();
    drv.shutdown();
    drv.shutdown(); // idempotent
    assert_eq!(fake.0.lock().features, vec![vec![0xA0, 1], vec![0xA1, 2]]);
}

#[test]
fn render_validates_frames_and_passes_only_present_zones() {
    let body = "function M.render(dev, frame) dev:write(buffer.create(1)) ; dev:write({frame.z and 1 or 0}) ; if frame.z then dev:write(frame.z) end end";
    let (_t, mut drv, fake) = ok_driver(&simple_with(body));

    let mut bad = LightingFrame::default();
    bad.zones.insert("z".into(), vec![Rgb::BLACK; 3]);
    assert!(matches!(drv.render(&bad), Err(Error::InvalidArgument(_))));
    let mut unknown = LightingFrame::default();
    unknown.zones.insert("q".into(), vec![]);
    assert!(matches!(
        drv.render(&unknown),
        Err(Error::InvalidArgument(_))
    ));

    drv.render(&frame4()).unwrap();
    drv.render(&LightingFrame::default()).unwrap();
    let w = fake.0.lock().writes.clone();
    assert_eq!(w[2], vec![1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3]);
    assert_eq!(w[1], vec![1]);
    assert_eq!(w[4], vec![0], "absent zone is nil in the frame table");
    assert_eq!(w.len(), 5);
}

#[test]
fn hid_errors_propagate() {
    let body = "function M.render(dev, frame) dev:write({1,2,3}) end";
    let (_t, mut drv, fake) = ok_driver(&simple_with(body));
    drv.render(&frame4()).unwrap();
    fake.0.lock().disconnected = true;
    assert!(matches!(drv.render(&frame4()), Err(Error::Disconnected)));
}

#[test]
fn read_and_sensors() {
    let script = r#"
local M = {}
function M.probe(dev)
  return { sensors = { {id = "coolant", unit = "celsius"} },
           fans = { {id = "f", rpm = true} } }
end
function M.read_sensors(dev)
  local r = dev:read(8, 10)
  if r == nil then return {} end
  return { coolant = buffer.readu8(r, 1) / 2, bogus = 1 }
end
function M.read_fans(dev) return { f = 999.6, other = 5 } end
return M
"#;
    let (_t, mut drv, fake) = ok_driver(script);
    assert!(drv.read_sensors().unwrap().is_empty());
    fake.0.lock().inputs.push_back(vec![9, 63]);
    let s = drv.read_sensors().unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s["coolant"], 31.5);
    let f = drv.read_fan_rpm().unwrap();
    assert_eq!(f.len(), 1);
    assert_eq!(f["f"], 1000);
    assert!(matches!(
        drv.set_fan_percent("f", 10),
        Err(Error::Unsupported(_))
    ));
}

// ---------------------------------------------------------------------------------------
// USB transport, companions, hardware modes, budgets
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct UsbState {
    writes: Vec<(u8, Vec<u8>)>,
    timeouts: Vec<u32>,
    inputs: VecDeque<Vec<u8>>,
}

#[derive(Clone, Default)]
struct FakeUsbHandle(Arc<Mutex<UsbState>>);

struct FakeUsb {
    info: UsbDeviceInfo,
    interface: u8,
    state: FakeUsbHandle,
}

impl UsbDevice for FakeUsb {
    fn info(&self) -> &UsbDeviceInfo {
        &self.info
    }
    fn interface_number(&self) -> u8 {
        self.interface
    }
    fn write_endpoint(
        &mut self,
        endpoint: u8,
        data: &[u8],
        timeout_ms: u32,
    ) -> zerorgb_core::Result<usize> {
        let mut s = self.state.0.lock();
        s.timeouts.push(timeout_ms);
        s.writes.push((endpoint, data.to_vec()));
        Ok(data.len())
    }
    fn read_endpoint(
        &mut self,
        _endpoint: u8,
        buf: &mut [u8],
        timeout_ms: u32,
    ) -> zerorgb_core::Result<usize> {
        let mut s = self.state.0.lock();
        s.timeouts.push(timeout_ms);
        let Some(v) = s.inputs.pop_front() else {
            return Ok(0);
        };
        let n = v.len().min(buf.len());
        buf[..n].copy_from_slice(&v[..n]);
        Ok(n)
    }
}

fn usb_info(name: &str, vid: u16, pid: u16, chain: &[u8]) -> UsbDeviceInfo {
    UsbDeviceInfo {
        path: format!("usb:test-{name}"),
        vendor_id: vid,
        product_id: pid,
        serial_number: Some(format!("SER-{name}")),
        manufacturer: None,
        product: Some(format!("Dongle {name}")),
        port_chain: chain.to_vec(),
        driver: Some("WINUSB".into()),
        interfaces: vec![UsbInterfaceInfo {
            number: 0,
            class: 0xFF,
            subclass: 0,
            protocol: 0,
            endpoints: vec![UsbEndpointInfo {
                address: 0x01,
                kind: UsbTransferKind::Bulk,
                max_packet_size: 64,
            }],
        }],
    }
}

fn usb_endpoint(role: &str, info: UsbDeviceInfo, state: &FakeUsbHandle) -> OpenedEndpoint {
    OpenedEndpoint {
        role: role.into(),
        info: TransportInfo::Usb(info.clone()),
        handle: TransportHandle::Usb(Box::new(FakeUsb {
            info,
            interface: 0,
            state: state.clone(),
        })),
    }
}

const USB_MANIFEST: &str = r#"
id = "test.usb"
name = "Test USB"
version = "0.0.1"
api = "1"
permissions = ["usb"]
[[match]]
transport = "usb"
vid = 0x0416
pid = 0x8040
[[companion]]
role = "rx"
transport = "usb"
vid = 0x0416
pid = 0x8041
[[companion]]
role = "rx"
transport = "usb"
vid = 0x0416
pid = 0x8042
"#;

fn load_one(manifest: &str, script: &str) -> (TempDir, Arc<dyn DriverFactory>) {
    let tmp = TempDir::new();
    write_plugin(tmp.path(), "p", manifest, Some(script));
    let loaded = load_plugins(&[tmp.path().to_path_buf()]);
    assert_eq!(loaded.summaries[0].error, None, "plugin must load");
    let f = loaded.factories[0].clone();
    (tmp, f)
}

#[test]
fn plan_picks_required_companions_and_prefers_same_hub() {
    let (_t, f) = load_one(USB_MANIFEST, "return {}");
    let primary = TransportInfo::Usb(usb_info("tx", 0x0416, 0x8040, &[1, 2, 3]));
    assert!(f.matches(&primary));
    assert!(!f.matches(&TransportInfo::Usb(usb_info("x", 0x0416, 0x8041, &[1]))));
    // A HID endpoint with the same ids never matches a usb rule.
    let mut h = hid_info();
    h.vendor_id = 0x0416;
    h.product_id = 0x8040;
    assert!(!f.matches(&TransportInfo::Hid(h)));

    // Missing required companion -> no plan.
    assert!(f.plan(&primary, std::slice::from_ref(&primary)).is_none());

    let far = TransportInfo::Usb(usb_info("rx-far", 0x0416, 0x8041, &[1, 4, 3]));
    let near_v2 = TransportInfo::Usb(usb_info("rx-near", 0x0416, 0x8042, &[1, 2, 5]));
    let unclaimed = vec![primary.clone(), far.clone(), near_v2.clone()];
    let plan = f.plan(&primary, &unclaimed).expect("plan");
    assert_eq!(plan.endpoints.len(), 2);
    assert_eq!(plan.endpoints[0].role, "main");
    assert_eq!(plan.endpoints[0].info, primary);
    assert_eq!(plan.endpoints[0].usb_interface, 0);
    assert_eq!(plan.endpoints[1].role, "rx");
    assert_eq!(
        plan.endpoints[1].info, near_v2,
        "same parent hub wins over earlier candidates"
    );

    // Without a same-hub candidate the first match is used.
    let plan = f.plan(&primary, &[primary.clone(), far.clone()]).unwrap();
    assert_eq!(plan.endpoints[1].info, far);
}

#[test]
fn optional_companion_is_omitted() {
    let manifest = USB_MANIFEST
        .replace("pid = 0x8041\n", "pid = 0x8041\nrequired = false\n")
        .replace("pid = 0x8042\n", "pid = 0x8042\nrequired = false\n");
    let (_t, f) = load_one(&manifest, "return {}");
    let primary = TransportInfo::Usb(usb_info("tx", 0x0416, 0x8040, &[1, 2, 3]));
    let plan = f
        .plan(&primary, std::slice::from_ref(&primary))
        .expect("plan without optional role");
    assert_eq!(plan.endpoints.len(), 1);
}

#[test]
fn usb_driver_roundtrip_with_companions() {
    let script = r#"
local M = {}
local rx
function M.probe(dev, companions)
  assert(dev.transport == "usb" and dev.vid == 0x0416 and dev.pid == 0x8040, "dev fields")
  assert(dev.serial == "SER-tx" and dev.product == "Dongle tx" and dev.interface == 0, "usb fields")
  assert(#dev.port_chain == 3 and dev.port_chain[3] == 3, "port_chain")
  assert(companions.rx ~= nil and companions.rx.pid == 0x8041, "companion")
  assert(companions.other == nil)
  return { name = "usb dev", zones = { {id = "z", leds = 2} } }
end
function M.init(dev, companions)
  rx = companions.rx
  assert(rx:write_ep(0x01, {1, 2, 3}) == 3)
  dev:write_ep(0x01, "\9\9", 250)
end
function M.render(dev, frame)
  dev:write_ep(0x01, frame.z)
  local got = rx:read_ep(0x81, 16, 10)
  assert(type(got) == "string")
  if #got > 0 then dev:write_ep(0x01, got) end
end
function M.read_fans(dev) return {} end
return M
"#;
    let (_t, f) = load_one(USB_MANIFEST, script);
    let tx_state = FakeUsbHandle::default();
    let rx_state = FakeUsbHandle::default();
    let tx = usb_endpoint(
        "main",
        usb_info("tx", 0x0416, 0x8040, &[1, 2, 3]),
        &tx_state,
    );
    let rx = usb_endpoint("rx", usb_info("rx", 0x0416, 0x8041, &[1, 2, 4]), &rx_state);
    let mut drv = f
        .create(vec![tx, rx], &Default::default())
        .unwrap_or_else(|e| panic!("create: {e}"));
    assert_eq!(drv.info().id.as_str(), "test.usb/SER-tx");
    assert_eq!(rx_state.0.lock().writes, vec![(0x01, vec![1, 2, 3])]);
    assert_eq!(tx_state.0.lock().writes, vec![(0x01, vec![9, 9])]);
    assert_eq!(tx_state.0.lock().timeouts, vec![250]);

    rx_state.0.lock().inputs.push_back(vec![0xAA, 0xBB]);
    let mut frame = LightingFrame::default();
    frame
        .zones
        .insert("z".into(), vec![Rgb::new(1, 2, 3), Rgb::new(4, 5, 6)]);
    drv.render(&frame).unwrap();
    let w = tx_state.0.lock().writes.clone();
    assert_eq!(w[1], (0x01, vec![1, 2, 3, 4, 5, 6]));
    assert_eq!(w[2], (0x01, vec![0xAA, 0xBB]));
    // Empty read -> "" and no second write.
    drv.render(&frame).unwrap();
    assert_eq!(tx_state.0.lock().writes.len(), 4);
    // Default read timeout was 10 on rx; default write timeout is 1000 ms but clamped to the
    // call budget (100 ms floor at 30 fps -> 100 ms).
    let last = *tx_state.0.lock().timeouts.last().unwrap();
    assert!(
        (90..=100).contains(&last),
        "timeout {last} must be clamped to the 100 ms budget"
    );
}

#[test]
fn usb_timeout_defaults_and_cap() {
    let script = r#"
local M = {}
function M.probe(dev) return { name = "t" } end
function M.init(dev)
  dev:write_ep(0x01, {1})
  dev:write_ep(0x01, {1}, 99999)
  dev:read_ep(0x81, 8)
  dev:read_ep(0x81, 8, 0)
end
return M
"#;
    let (_t, f) = load_one(USB_MANIFEST, script);
    let st = FakeUsbHandle::default();
    f.create(
        vec![
            usb_endpoint("main", usb_info("tx", 0x0416, 0x8040, &[1]), &st),
            usb_endpoint(
                "rx",
                usb_info("rx", 0x0416, 0x8041, &[1]),
                &FakeUsbHandle::default(),
            ),
        ],
        &Default::default(),
    )
    .unwrap();
    // The cap is 5000 ms; it is also clamped to what is left of the 5 s init budget.
    let t = st.0.lock().timeouts.clone();
    assert_eq!((t[0], t[2], t[3]), (1000, 1000, 0));
    assert!((4900..=5000).contains(&t[1]), "{t:?}");
}

#[test]
fn wrong_transport_methods_are_clear_errors() {
    let usb_script = "local M = {}\nfunction M.probe(dev) dev:write({1}) return {} end\nreturn M";
    let (_t, f) = load_one(USB_MANIFEST, usb_script);
    let st = FakeUsbHandle::default();
    let err = f
        .create(
            vec![
                usb_endpoint("main", usb_info("tx", 0x0416, 0x8040, &[1]), &st),
                usb_endpoint("rx", usb_info("rx", 0x0416, 0x8041, &[1]), &st),
            ],
            &Default::default(),
        )
        .err()
        .unwrap();
    let msg = plugin_err(err);
    assert!(
        msg.contains("HID method") && msg.contains("write_ep"),
        "{msg}"
    );

    let hid_script = "local M = {}\nfunction M.probe(dev) assert(dev.transport == 'hid' and dev.port_chain == nil and dev.interface == nil) dev:write_ep(1, {1}) return {} end\nreturn M";
    let (_t, res, _f) = driver_for(hid_script);
    let msg = plugin_err(res.err().unwrap());
    assert!(
        msg.contains("USB method") && msg.contains("hid device"),
        "{msg}"
    );
}

#[test]
fn create_rejects_bad_endpoint_lists() {
    let (_t, f) = load_one(USB_MANIFEST, "return {}");
    assert!(matches!(
        f.create(vec![], &Default::default()),
        Err(Error::Unsupported(_))
    ));
    let st = FakeUsbHandle::default();
    let wrong_role = usb_endpoint("rx", usb_info("tx", 0x0416, 0x8040, &[1]), &st);
    assert!(f.create(vec![wrong_role], &Default::default()).is_err());
}

const HW_SCRIPT: &str = r#"
local M = {}
local log = {}
function M.probe(dev)
  return { name = "hw", zones = {
    { id = "z", leds = 2, hardware_effects = {
        { id = "hw:rainbow", name = "Rainbow", colors = 0, speed = true },
        { id = "hw:pulse", colors = 2 },
    } },
    { id = "plain", leds = 1 },
  } }
end
function M.render(dev, frame) end
function M.apply_mode(dev, zone, mode)
  local p = mode.params
  local c = mode.color
  dev:write({ 0, #zone, string.byte(mode.mode, 1),
    c and c.r or 0, c and c.g or 0, c and c.b or 0,
    p and p.speed or 0, p and p.brightness or 0, p and (p.reverse and 1 or 0) or 0,
    p and #p.colors or 0, p and p.colors[1] and p.colors[1].g or 0 })
  if mode.mode == "effect" and mode.effect == "hw:refuse" then return false end
  if mode.mode == "effect" and string.sub(mode.effect, 1, 3) ~= "hw:" and mode.effect == "rainbow_wave" then
    return false
  end
  return mode.mode ~= "static" or c.r ~= 1
end
return M
"#;

#[test]
fn hardware_effects_and_apply_mode() {
    let (_t, drv, fake) = ok_driver(HW_SCRIPT);
    let mut drv = drv;
    let zones = &drv.info().zones;
    assert_eq!(zones[0].hardware_effects.len(), 2);
    let fx = &zones[0].hardware_effects[0];
    assert_eq!(
        (
            fx.id.as_str(),
            fx.name.as_str(),
            fx.color_count,
            fx.uses_speed
        ),
        ("hw:rainbow", "Rainbow", 0, true)
    );
    let fx = &zones[0].hardware_effects[1];
    assert_eq!(
        (fx.name.as_str(), fx.color_count, fx.uses_speed),
        ("pulse", 2, false)
    );
    assert!(zones[1].hardware_effects.is_empty());

    assert!(drv.apply_hardware_mode("z", &LightingMode::Off).unwrap());
    let w = fake.0.lock().writes.last().unwrap().clone();
    assert_eq!(&w[..3], &[0, 1, b'o']);

    assert!(drv
        .apply_hardware_mode(
            "z",
            &LightingMode::Static {
                color: Rgb::new(9, 8, 7)
            }
        )
        .unwrap());
    let w = fake.0.lock().writes.last().unwrap().clone();
    assert_eq!(&w[2..6], &[b's', 9, 8, 7]);
    // Plugin returns false -> software rendering.
    assert!(!drv
        .apply_hardware_mode(
            "z",
            &LightingMode::Static {
                color: Rgb::new(1, 0, 0)
            }
        )
        .unwrap());

    let params = EffectParams {
        speed: 70,
        brightness: 40,
        colors: vec![Rgb::new(1, 2, 3), Rgb::new(4, 5, 6)],
        reverse: true,
    };
    let eff = |id: &str| LightingMode::Effect {
        effect: id.into(),
        params: params.clone(),
    };
    assert!(drv.apply_hardware_mode("z", &eff("hw:rainbow")).unwrap());
    let w = fake.0.lock().writes.last().unwrap().clone();
    assert_eq!(&w[2..], &[b'e', 0, 0, 0, 70, 40, 1, 2, 2]);
    // A software effect the plugin declines.
    assert!(!drv.apply_hardware_mode("z", &eff("rainbow_wave")).unwrap());

    // Unknown hw id / unknown zone / declined hw id.
    assert!(matches!(
        drv.apply_hardware_mode("z", &eff("hw:nope")),
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        drv.apply_hardware_mode("plain", &eff("hw:rainbow")),
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        drv.apply_hardware_mode("zz", &LightingMode::Off),
        Err(Error::NotFound(_))
    ));

    // Direct is never offered: no call reaches the plugin.
    let before = fake.0.lock().writes.len();
    assert!(!drv
        .apply_hardware_mode(
            "z",
            &LightingMode::Direct {
                colors: vec![Rgb::BLACK; 2]
            }
        )
        .unwrap());
    assert_eq!(fake.0.lock().writes.len(), before);
}

#[test]
fn hardware_effect_without_apply_mode_or_declined() {
    let body = r#"
local M = {}
function M.probe(dev) return { zones = { { id = "z", leds = 1, hardware_effects = { { id = "hw:a" } } } } } end
function M.render(dev, frame) end
return M"#;
    let (_t, mut drv, _f) = ok_driver(body);
    let eff = LightingMode::Effect {
        effect: "hw:a".into(),
        params: EffectParams::default(),
    };
    assert!(matches!(
        drv.apply_hardware_mode("z", &eff),
        Err(Error::Unsupported(_))
    ));
    assert!(
        !drv.apply_hardware_mode("z", &LightingMode::Off).unwrap(),
        "no apply_mode -> Ok(false)"
    );

    let declining = body.replace(
        "return M",
        "function M.apply_mode() return false end\nreturn M",
    );
    let (_t, mut drv, _f) = ok_driver(&declining);
    assert!(matches!(
        drv.apply_hardware_mode("z", &eff),
        Err(Error::Unsupported(_))
    ));
    assert!(!drv.apply_hardware_mode("z", &LightingMode::Off).unwrap());
}

#[test]
fn bad_hardware_effects_are_rejected() {
    for (fx, needle) in [
        ("{ id = \"rainbow\" }", "must start with"),
        ("{ id = \"hw:\" }", "must start with"),
        (
            "{ id = \"hw:a\" }, { id = \"hw:a\" }",
            "duplicate hardware effect",
        ),
    ] {
        let script = format!(
            "local M = {{}}\nfunction M.probe(dev) return {{ zones = {{ {{ id = \"z\", leds = 1, hardware_effects = {{ {fx} }} }} }} }} end\nfunction M.render() end\nreturn M"
        );
        let (_t, res, _f) = driver_for(&script);
        let msg = plugin_err(res.err().unwrap_or_else(|| panic!("{fx} should fail")));
        assert!(msg.contains(needle), "{fx}: {msg}");
    }
}

#[test]
fn call_budget_scales_with_fps_and_manifest() {
    use zerorgb_plugin_host::fast_budget;
    assert_eq!(fast_budget(30, None), Duration::from_millis(100));
    assert_eq!(fast_budget(240, None), Duration::from_millis(100));
    assert_eq!(fast_budget(10, None), Duration::from_millis(200));
    assert_eq!(fast_budget(1, None), Duration::from_millis(2000));
    assert_eq!(fast_budget(30, Some(500)), Duration::from_millis(500));
    assert_eq!(
        fast_budget(1, Some(300)),
        Duration::from_millis(2000),
        "manifest only raises"
    );

    // End to end: a slow 5 fps device gets 400 ms for render.
    let body = "function M.probe2() end\nfunction M.render(dev, frame) zrgb.sleep(250) end";
    let script = format!(
        "{}\n{body}\nreturn M",
        SIMPLE.replace("{ name = \"T\"", "{ name = \"T\", max_fps = 5")
    );
    let (_t, mut drv, _f) = ok_driver(&script);
    drv.render(&frame4())
        .expect("250 ms sleep fits a 400 ms budget");
    // And manifest call_budget_ms is accepted / range-checked.
    let manifest = MANIFEST.replace(
        "permissions = [\"hid\"]",
        "permissions = [\"hid\"]\ncall_budget_ms = 700",
    );
    let (_t, f) = load_one(&manifest, "return {}");
    assert_eq!(f.id(), "test.plugin");
    let tmp = TempDir::new();
    write_plugin(
        tmp.path(),
        "p",
        &MANIFEST.replace(
            "permissions = [\"hid\"]",
            "permissions = [\"hid\"]\ncall_budget_ms = 5000",
        ),
        Some("return {}"),
    );
    let loaded = load_plugins(&[tmp.path().to_path_buf()]);
    assert!(loaded.summaries[0]
        .error
        .as_deref()
        .unwrap()
        .contains("call_budget_ms"));
}

#[test]
fn usb_and_companion_manifest_validation() {
    let tmp = TempDir::new();
    let r = tmp.path();
    let head = "id=\"x\"\nname=\"n\"\nversion=\"1\"\napi=\"1\"\n";
    let cases: Vec<(&str, String, &str)> = vec![
        ("usb_no_perm", format!("{head}permissions=[\"hid\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\n"), "permission \"usb\""),
        ("hid_no_perm", format!("{head}permissions=[\"usb\"]\n[[match]]\nvid=1\npid=2\n"), "permission \"hid\""),
        ("usb_usage", format!("{head}permissions=[\"usb\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\nusage_page=1\n"), "usage_page"),
        ("usb_iface", format!("{head}permissions=[\"usb\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\ninterface=300\n"), "interface"),
        ("role_main", format!("{head}permissions=[\"usb\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\n[[companion]]\nrole=\"main\"\ntransport=\"usb\"\nvid=1\npid=3\n"), "reserved"),
        ("role_bad", format!("{head}permissions=[\"usb\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\n[[companion]]\nrole=\"RX-1\"\ntransport=\"usb\"\nvid=1\npid=3\n"), "[a-z0-9_]+"),
        ("comp_no_perm", format!("{head}permissions=[\"usb\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\n[[companion]]\nrole=\"rx\"\nvid=1\npid=3\n"), "permission \"hid\""),
        ("required_mismatch", format!("{head}permissions=[\"usb\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\n[[companion]]\nrole=\"rx\"\ntransport=\"usb\"\nvid=1\npid=3\n[[companion]]\nrole=\"rx\"\ntransport=\"usb\"\nvid=1\npid=4\nrequired=false\n"), "required"),
        ("bad_transport", format!("{head}permissions=[\"usb\"]\n[[match]]\ntransport=\"smbus\"\nvid=1\npid=2\n"), "plugin.toml"),
        ("both_ok", format!("{head}permissions=[\"hid\",\"usb\"]\n[[match]]\nvid=1\npid=2\n[[companion]]\nrole=\"rx_2\"\ntransport=\"usb\"\nvid=1\npid=3\ninterface=1\n"), ""),
    ];
    for (dir, manifest, _) in &cases {
        write_plugin(r, dir, manifest, Some("return {}"));
    }
    let loaded = load_plugins(&[r.to_path_buf()]);
    for (dir, _, needle) in &cases {
        let s = loaded
            .summaries
            .iter()
            .find(|s| s.path.ends_with(dir))
            .unwrap_or_else(|| panic!("{dir}"));
        if needle.is_empty() {
            assert_eq!(s.error, None, "{dir}");
            assert_eq!(s.permissions, vec!["hid".to_string(), "usb".to_string()]);
        } else {
            let e = s
                .error
                .as_deref()
                .unwrap_or_else(|| panic!("{dir} should fail"));
            assert!(e.contains(needle), "{dir}: {e}");
        }
    }
}

#[test]
fn usb_interface_selects_claim_and_constrains_match() {
    let manifest = "id=\"x\"\nname=\"n\"\nversion=\"1\"\napi=\"1\"\npermissions=[\"usb\"]\n[[match]]\ntransport=\"usb\"\nvid=1\npid=2\ninterface=2\n";
    let (_t, f) = load_one(manifest, "return {}");
    let mut info = usb_info("a", 1, 2, &[1]);
    // Device reports interface 0 only -> the rule (interface 2) cannot be claimed.
    assert!(!f.matches(&TransportInfo::Usb(info.clone())));
    info.interfaces.push(UsbInterfaceInfo {
        number: 2,
        class: 0xFF,
        subclass: 0,
        protocol: 0,
        endpoints: vec![],
    });
    let primary = TransportInfo::Usb(info.clone());
    assert!(f.matches(&primary));
    assert_eq!(
        f.plan(&primary, std::slice::from_ref(&primary))
            .unwrap()
            .endpoints[0]
            .usb_interface,
        2
    );
    // Enumeration without interface data still matches.
    info.interfaces.clear();
    assert!(f.matches(&TransportInfo::Usb(info)));
}

// ---------------------------------------------------------------------------------------
// Settings and displays
// ---------------------------------------------------------------------------------------

use zerorgb_core::display::{DisplayShape, EncodedImage, ImageFormat};
use zerorgb_core::settings::{DeviceSettings, SettingKind, SettingValue};

fn driver_with_settings(
    script: &str,
    settings: &DeviceSettings,
) -> (TempDir, Result<Box<dyn DeviceDriver>, Error>, Fake) {
    let tmp = TempDir::new();
    write_plugin(tmp.path(), "p", MANIFEST, Some(script));
    let loaded = load_plugins(&[tmp.path().to_path_buf()]);
    assert_eq!(loaded.summaries[0].error, None, "plugin must load");
    let fake = Fake::default();
    let res = loaded.factories[0].create(
        vec![hid_endpoint(PRIMARY_ROLE, hid_info(), &fake)],
        settings,
    );
    (tmp, res, fake)
}

const SETTINGS_PLUGIN: &str = r#"
local M = {}
local leds = 10
function M.probe(dev, companions, settings)
  leds = settings.leds or 10
  return {
    name = "S",
    zones = { { id = "z", leds = leds } },
    settings = {
      { key = "leds", name = "LEDs", description = "per strip", type = "int", min = 1, max = 500, default = 10 },
      { key = "flag", name = "Flag", type = "bool", default = true },
      { key = "side", name = "Side", type = "choice", options = { { value = "left", name = "Left" }, { value = "right" } }, default = "left" },
    },
  }
end
function M.init(dev, companions, settings)
  dev:write({ 0x09, settings.flag and 1 or 0, #(settings.side or "") })
end
function M.render() end
return M
"#;

#[test]
fn settings_are_declared_and_passed_to_probe_and_init() {
    let (_t, drv, fake) = ok_driver_with_settings(SETTINGS_PLUGIN, &Default::default());
    let info = drv.info();
    assert_eq!(info.zones[0].led_count, 10);
    assert_eq!(info.settings.len(), 3);
    assert_eq!(info.settings[0].key, "leds");
    assert_eq!(info.settings[0].description.as_deref(), Some("per strip"));
    assert_eq!(info.settings[0].kind, SettingKind::Int { min: 1, max: 500 });
    assert_eq!(info.settings[0].default, SettingValue::Int(10));
    assert_eq!(info.settings[1].kind, SettingKind::Bool);
    let SettingKind::Choice { options } = &info.settings[2].kind else {
        panic!("choice")
    };
    assert_eq!(
        (options[0].name.as_str(), options[1].name.as_str()),
        ("Left", "right"),
        "name defaults to the value"
    );
    // Empty settings: the plugin applies its own defaults (flag is nil -> 0, side nil -> 0).
    assert_eq!(fake.0.lock().writes[0], vec![0x09, 0, 0]);

    let values: DeviceSettings = [
        ("leds".to_owned(), SettingValue::Int(42)),
        ("flag".to_owned(), SettingValue::Bool(true)),
        ("side".to_owned(), SettingValue::Text("right".into())),
    ]
    .into();
    let (_t, drv, fake) = ok_driver_with_settings(SETTINGS_PLUGIN, &values);
    assert_eq!(drv.info().zones[0].led_count, 42);
    assert_eq!(fake.0.lock().writes[0], vec![0x09, 1, 5]);
}

fn ok_driver_with_settings(
    script: &str,
    settings: &DeviceSettings,
) -> (TempDir, Box<dyn DeviceDriver>, Fake) {
    let (t, r, f) = driver_with_settings(script, settings);
    (t, r.unwrap_or_else(|e| panic!("create failed: {e}")), f)
}

#[test]
fn old_two_argument_plugins_still_work_with_settings() {
    let values: DeviceSettings = [("leds".to_owned(), SettingValue::Int(3))].into();
    let (_t, drv, _f) = ok_driver_with_settings(&simple_with("function M.render() end"), &values);
    assert_eq!(drv.info().zones[0].led_count, 4);
    assert!(drv.info().settings.is_empty() && drv.info().displays.is_empty());
}

#[test]
fn bad_setting_descriptors_are_rejected() {
    for (decl, needle) in [
        ("{ key = \"Bad-Key\", type = \"bool\" }", "must match"),
        ("{ key = \"\", type = \"bool\" }", "must match"),
        ("{ key = \"a\", type = \"bool\" }, { key = \"a\", type = \"bool\" }", "duplicate setting key"),
        ("{ key = \"a\", type = \"int\", min = 1, max = 5, default = 9 }", "invalid default"),
        ("{ key = \"a\", type = \"int\", min = 1.5, max = 5, default = 2 }", "invalid descriptor"),
        ("{ key = \"a\", type = \"int\", min = 1, max = 5 }", "needs a default"),
        ("{ key = \"a\", type = \"int\", min = 5, max = 1, default = 2 }", "min > max"),
        ("{ key = \"a\", type = \"int\", min = 1, max = 5, default = 2.5 }", "invalid descriptor"),
        ("{ key = \"a\", type = \"int\", min = 1, max = 5, default = true }", "invalid default"),
        ("{ key = \"a\", type = \"choice\", options = {}, default = \"x\" }", "needs options"),
        ("{ key = \"a\", type = \"choice\", options = { { value = \"x\" } }, default = \"y\" }", "invalid default"),
        ("{ key = \"a\", type = \"choice\", options = { { value = \"x\" }, { value = \"x\" } }, default = \"x\" }", "duplicate option"),
        ("{ key = \"a\", type = \"color\" }", "unknown type"),
    ] {
        let script = format!(
            "local M = {{}}\nfunction M.probe(dev) return {{ settings = {{ {decl} }} }} end\nreturn M"
        );
        let (_t, res, _f) = driver_for(&script);
        let msg = plugin_err(res.err().unwrap_or_else(|| panic!("{decl} should fail")));
        assert!(msg.contains(needle), "{decl}: {msg}");
    }
}

const DISPLAY_PLUGIN: &str = r#"
local M = {}
function M.probe(dev)
  return {
    name = "D",
    displays = {
      { id = "lcd", name = "LCD", width = 400, height = 400, shape = "circle", format = "jpeg", max_fps = 24, max_bytes = 60000, brightness = true, keepalive_ms = 1000 },
      { id = "side", width = 8, height = 16, format = "rgb565le" },
    },
  }
end
function M.display(dev, id, image)
  local out = buffer.create(4 + buffer.len(image))
  buffer.writeu8(out, 0, #id)
  buffer.writeu8(out, 1, buffer.readu8(image, 0))
  buffer.writeu8(out, 2, buffer.len(image) % 256)
  buffer.copy(out, 4, image)
  dev:write(out)
end
function M.set_display_brightness(dev, id, percent)
  dev:write({ 0x0b, percent })
end
return M
"#;

fn encoded(w: u32, h: u32, format: ImageFormat, data: Vec<u8>) -> EncodedImage {
    EncodedImage {
        format,
        width: w,
        height: h,
        data,
    }
}

#[test]
fn displays_are_declared_and_frames_reach_the_plugin() {
    let (_t, mut drv, fake) = ok_driver(DISPLAY_PLUGIN);
    let d = &drv.info().displays;
    assert_eq!(d.len(), 2);
    assert_eq!(
        (d[0].id.as_str(), d[0].width, d[0].height, d[0].shape),
        ("lcd", 400, 400, DisplayShape::Circle)
    );
    assert_eq!(
        (
            d[0].format,
            d[0].max_fps,
            d[0].max_bytes,
            d[0].has_brightness,
            d[0].keepalive_ms
        ),
        (ImageFormat::Jpeg, 24, Some(60000), true, Some(1000))
    );
    assert_eq!(
        (
            d[1].name.as_str(),
            d[1].shape,
            d[1].max_fps,
            d[1].max_bytes,
            d[1].has_brightness
        ),
        ("side", DisplayShape::Rect, 20, None, false)
    );

    let data = vec![0xFF, 0xD8, 1, 2, 3];
    drv.display_frame("lcd", &encoded(400, 400, ImageFormat::Jpeg, data.clone()))
        .unwrap();
    let w = fake.0.lock().writes.clone();
    assert_eq!(w[0][..3], [3, 0xFF, 5]);
    assert_eq!(w[0][4..], data[..]);

    drv.set_display_brightness("lcd", 70).unwrap();
    assert_eq!(fake.0.lock().writes.last().unwrap(), &vec![0x0b, 70]);
    // The second display has no brightness control.
    assert!(matches!(
        drv.set_display_brightness("side", 10),
        Err(Error::Unsupported(_))
    ));

    // Wrong geometry / format / id.
    assert!(matches!(
        drv.display_frame("lcd", &encoded(200, 200, ImageFormat::Jpeg, data.clone())),
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        drv.display_frame("lcd", &encoded(400, 400, ImageFormat::Rgb888, data)),
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        drv.display_frame("x", &encoded(1, 1, ImageFormat::Jpeg, vec![])),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn display_without_functions_is_rejected_or_unsupported() {
    // Declared displays need a `display` function.
    let script = "local M = {}\nfunction M.probe(dev) return { displays = { { id = \"a\", width = 2, height = 2 } } } end\nreturn M";
    let (_t, res, _f) = driver_for(script);
    assert!(plugin_err(res.err().unwrap()).contains("no `display` function"));
    // Brightness needs its function too.
    let script = "local M = {}\nfunction M.probe(dev) return { displays = { { id = \"a\", width = 2, height = 2, brightness = true } } } end\nfunction M.display() end\nreturn M";
    let (_t, res, _f) = driver_for(script);
    assert!(plugin_err(res.err().unwrap()).contains("set_display_brightness"));
    // A plugin without displays reports Unsupported.
    let (_t, mut drv, _f) = ok_driver(&simple_with("function M.render() end"));
    assert!(matches!(
        drv.display_frame("a", &encoded(1, 1, ImageFormat::Jpeg, vec![])),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn bad_display_descriptors_are_rejected() {
    for (decl, needle) in [
        ("{ id = \"a\", width = 0, height = 10 }", "invalid width"),
        (
            "{ id = \"a\", width = 10, height = 5000 }",
            "invalid height",
        ),
        (
            "{ id = \"a\", width = 10, height = 10, max_fps = 0 }",
            "max_fps",
        ),
        (
            "{ id = \"a\", width = 10, height = 10, max_fps = 61 }",
            "max_fps",
        ),
        (
            "{ id = \"a\", width = 10, height = 10, shape = \"oval\" }",
            "unknown shape",
        ),
        (
            "{ id = \"a\", width = 10, height = 10, format = \"png\" }",
            "unknown format",
        ),
        (
            "{ id = \"a\", width = 10, height = 10, max_bytes = 0 }",
            "max_bytes",
        ),
        (
            "{ id = \"a\", width = 10, height = 10, keepalive_ms = 5 }",
            "keepalive_ms",
        ),
        (
            "{ id = \"a\", width = 10, height = 10 }, { id = \"a\", width = 10, height = 10 }",
            "duplicate display id",
        ),
        ("{ id = \"\", width = 10, height = 10 }", "empty display id"),
    ] {
        let script = format!(
            "local M = {{}}\nfunction M.probe(dev) return {{ displays = {{ {decl} }} }} end\nfunction M.display() end\nreturn M"
        );
        let (_t, res, _f) = driver_for(&script);
        let msg = plugin_err(res.err().unwrap_or_else(|| panic!("{decl} should fail")));
        assert!(msg.contains(needle), "{decl}: {msg}");
    }
}

#[test]
fn display_budget_is_at_least_one_second() {
    let script = "local M = {}\nfunction M.probe(dev) return { max_fps = 60, displays = { { id = \"a\", width = 2, height = 2 } } } end\nfunction M.display(dev, id, img) zrgb.sleep(600) end\nreturn M";
    let (_t, mut drv, _f) = ok_driver(script);
    drv.display_frame("a", &encoded(2, 2, ImageFormat::Jpeg, vec![1]))
        .expect("600 ms fits the display budget");
    let script = "local M = {}\nfunction M.probe(dev) return { max_fps = 60, displays = { { id = \"a\", width = 2, height = 2 } } } end\nfunction M.display(dev, id, img) while true do end end\nreturn M";
    let (_t, mut drv, _f) = ok_driver(script);
    let e = drv
        .display_frame("a", &encoded(2, 2, ImageFormat::Jpeg, vec![1]))
        .unwrap_err();
    assert!(plugin_err(e).contains("time budget exceeded (1000 ms)"));
}

// ---------------------------------------------------------------------------------------
// Plugin modules (`modules` + `require`)
// ---------------------------------------------------------------------------------------

const MODULE_MANIFEST: &str = r#"
id = "test.modules"
name = "Modules"
version = "0.0.1"
api = "1"
permissions = ["hid"]
modules = ["util", "loop_a", "loop_b", "broken"]
[[match]]
vid = 0x1234
pid = 0x5678
"#;

/// A plugin with modules; `main` is the entry script.
fn module_driver(main: &str) -> (TempDir, Result<Box<dyn DeviceDriver>, Error>) {
    let tmp = TempDir::new();
    let dir = write_plugin(tmp.path(), "p", MODULE_MANIFEST, Some(main));
    let files = [
        (
            "util.luau",
            "util_loads = (util_loads or 0) + 1\nreturn { value = 42 }",
        ),
        ("loop_a.luau", "return require(\"loop_b\")"),
        ("loop_b.luau", "return require(\"loop_a\")"),
        ("broken.luau", "error(\"broken module\")"),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let loaded = load_plugins(&[tmp.path().to_path_buf()]);
    assert_eq!(loaded.summaries[0].error, None, "plugin must load");
    let res = loaded.factories[0].create(
        vec![hid_endpoint(PRIMARY_ROLE, hid_info(), &Fake::default())],
        &Default::default(),
    );
    (tmp, res)
}

#[test]
fn require_loads_declared_modules_once() {
    let main = r#"
local a = require("util")
local M = {}
function M.probe(dev)
  local b = require("util")
  return { name = string.format("%d:%d:%s", b.value, util_loads, tostring(rawequal(a, b))) }
end
return M"#;
    let (_t, res) = module_driver(main);
    let drv = res.unwrap_or_else(|e| panic!("create failed: {e}"));
    assert_eq!(drv.info().name, "42:1:true");
}

#[test]
fn require_errors() {
    for (main, needle) in [
        ("return require(\"nope\")", "unknown module \"nope\""),
        ("return require(\"main\")", "unknown module \"main\""),
        ("return require(\"loop_a\")", "circular require"),
        ("return require(\"broken\")", "broken.luau:1: broken module"),
        ("return require(5)", "unknown module \"5\""),
    ] {
        let (_t, res) = module_driver(main);
        let msg = plugin_err(res.err().unwrap_or_else(|| panic!("{main} should fail")));
        assert!(msg.contains(needle), "{main}: {msg}");
    }
    // A module that failed is not cached as loaded: the next require runs it again.
    let main = r#"
local ok1, e1 = pcall(require, "broken")
local ok2, e2 = pcall(require, "broken")
local M = {}
function M.probe() return { name = tostring(ok1) .. tostring(ok2) .. tostring(string.find(tostring(e2), "broken module", 1, true) ~= nil) } end
return M"#;
    let (_t, res) = module_driver(main);
    assert_eq!(res.unwrap().info().name, "falsefalsetrue");
}

#[test]
fn require_counts_against_the_call_budget() {
    let tmp = TempDir::new();
    let manifest = MANIFEST.replace("permissions", "modules = [\"spin\"]\npermissions");
    let dir = write_plugin(
        tmp.path(),
        "p",
        &manifest,
        Some("local M = {} function M.probe() require(\"spin\") end return M"),
    );
    std::fs::write(dir.join("spin.luau"), "while true do end").unwrap();
    let loaded = load_plugins(&[tmp.path().to_path_buf()]);
    let t0 = Instant::now();
    let res = loaded.factories[0].create(
        vec![hid_endpoint(PRIMARY_ROLE, hid_info(), &Fake::default())],
        &Default::default(),
    );
    assert!(plugin_err(res.err().unwrap()).contains("time budget exceeded"));
    assert!(t0.elapsed() < Duration::from_secs(10));
}

#[test]
fn module_manifest_validation() {
    let tmp = TempDir::new();
    let r = tmp.path();
    let with_modules = |id: &str, modules: &str| {
        MANIFEST
            .replace("test.plugin", id)
            .replace("permissions", &format!("modules = {modules}\npermissions"))
    };
    let script = Some("return {}");
    let too_many = format!(
        "[{}]",
        (0..17)
            .map(|i| format!("\"m{i}\""))
            .collect::<Vec<_>>()
            .join(",")
    );
    let cases: Vec<(&str, String, &str)> = vec![
        ("upper", r#"["Util"]"#.into(), "invalid module name"),
        ("digit", r#"["1util"]"#.into(), "invalid module name"),
        ("dash", r#"["a-b"]"#.into(), "invalid module name"),
        (
            "long",
            format!("[\"{}\"]", "a".repeat(33)),
            "invalid module name",
        ),
        ("empty", r#"[""]"#.into(), "invalid module name"),
        ("dup", r#"["util", "util"]"#.into(), "listed twice"),
        ("many", too_many, "at most 16"),
        ("entry", r#"["main"]"#.into(), "entry script itself"),
        ("missing", r#"["util"]"#.into(), "not readable"),
        ("syntax", r#"["bad"]"#.into(), "failed to compile"),
    ];
    for (id, modules, _) in &cases {
        let d = write_plugin(r, id, &with_modules(id, modules), script);
        std::fs::write(d.join("bad.luau"), "local = = 1").unwrap();
    }
    let ok = write_plugin(
        r,
        "ok",
        &with_modules("ok", r#"["util", "util_2"]"#),
        script,
    );
    std::fs::write(ok.join("util.luau"), "return 1").unwrap();
    std::fs::write(ok.join("util_2.luau"), "return 2").unwrap();

    let loaded = load_plugins(&[r.to_path_buf()]);
    for (id, _, needle) in &cases {
        let s = loaded
            .summaries
            .iter()
            .find(|s| s.id == *id)
            .unwrap_or_else(|| panic!("summary for {id}"));
        let err = s
            .error
            .clone()
            .unwrap_or_else(|| panic!("{id} should fail"));
        assert!(err.contains(needle), "{id}: {err}");
    }
    assert_eq!(loaded.factories.len(), 1);
    assert_eq!(loaded.factories[0].id(), "ok");
}

const MULTI_MANIFEST: &str = r#"
id = "test.multi"
name = "Test multi"
version = "0.0.1"
api = "1"
permissions = ["usb"]
[[match]]
transport = "usb"
vid = 0x0416
pid = 0x8040
[[companion]]
role = "led"
transport = "usb"
vid = 0x0416
pid = 0x8050
required = false
same_hub = true
[[companion]]
role = "lcd"
transport = "usb"
vid = 0x1cbe
pid = 0x0006
required = false
multiple = true
"#;

#[test]
fn same_hub_rejects_far_companions_and_multiple_takes_all() {
    let (_t, f) = load_one(MULTI_MANIFEST, "return {}");
    let primary = TransportInfo::Usb(usb_info("main", 0x0416, 0x8040, &[1, 2, 3]));
    let led_far = TransportInfo::Usb(usb_info("led-far", 0x0416, 0x8050, &[1, 4, 3]));
    let led_near = TransportInfo::Usb(usb_info("led-near", 0x0416, 0x8050, &[1, 2, 9]));
    let lcd_b = TransportInfo::Usb(usb_info("lcd-b", 0x1cbe, 0x0006, &[1, 7, 1]));
    let lcd_a = TransportInfo::Usb(usb_info("lcd-a", 0x1cbe, 0x0006, &[1, 7, 2]));

    // A far LED is not taken at all (optional role -> plan without it).
    let plan = f
        .plan(&primary, &[primary.clone(), led_far.clone()])
        .unwrap();
    assert_eq!(plan.endpoints.len(), 1);

    let plan = f
        .plan(
            &primary,
            &[
                primary.clone(),
                lcd_b.clone(),
                led_far,
                led_near.clone(),
                lcd_a.clone(),
            ],
        )
        .unwrap();
    let roles: Vec<_> = plan
        .endpoints
        .iter()
        .map(|e| (e.role.as_str(), e.info.path()))
        .collect();
    assert_eq!(
        roles,
        vec![
            ("main", primary.path()),
            ("led", led_near.path()),
            ("lcd", lcd_a.path()),
            ("lcd", lcd_b.path())
        ],
        "multiple role takes every match ordered by path"
    );
}

#[test]
fn multiple_role_is_an_array_for_the_plugin() {
    let script = r#"
local M = {}
function M.probe(dev, companions)
  assert(type(companions.lcd) == "table" and #companions.lcd == 2, "lcd array")
  assert(companions.lcd[1].serial == "SER-lcd-a" and companions.lcd[2].serial == "SER-lcd-b", "order")
  assert(companions.led == nil, "absent optional single role is nil")
  return { name = "multi" }
end
return M
"#;
    let (_t, f) = load_one(MULTI_MANIFEST, script);
    let st = FakeUsbHandle::default();
    let eps = vec![
        usb_endpoint("main", usb_info("main", 0x0416, 0x8040, &[1]), &st),
        usb_endpoint("lcd", usb_info("lcd-a", 0x1cbe, 0x0006, &[2]), &st),
        usb_endpoint("lcd", usb_info("lcd-b", 0x1cbe, 0x0006, &[3]), &st),
    ];
    f.create(eps, &Default::default())
        .unwrap_or_else(|e| panic!("create: {e}"));

    // With no endpoint of the multiple role the plugin still gets an empty array.
    let script = "local M = {}\nfunction M.probe(dev, c) assert(type(c.lcd) == 'table' and #c.lcd == 0) return { name = 'm' } end\nreturn M";
    let (_t2, f) = load_one(MULTI_MANIFEST, script);
    f.create(
        vec![usb_endpoint(
            "main",
            usb_info("main", 0x0416, 0x8040, &[1]),
            &st,
        )],
        &Default::default(),
    )
    .unwrap_or_else(|e| panic!("create: {e}"));
}
