//! The LCD fan screens of the Lian Li wireless plugin (`plugins/lianli-wireless`, `lcd.luau`):
//! display ids and names, which USB device a display drives, and that the TX video mode goes out
//! once, before the first screen command. Runs the real plugin through the plugin host against
//! the virtual TX/RX/screen devices of its golden fixtures (`tests/fixtures/lcd_*.json`); the
//! packet bytes themselves are covered by the golden tests (`tools/run_all.sh`).

use serde_json::Value;
use std::path::{Path, PathBuf};
use zerorgb_core::display::{EncodedImage, ImageFormat};
use zerorgb_core::transport::{TransportHandle, TransportInfo, UsbBackend};
use zerorgb_core::{DeviceDriver, DriverFactory, OpenedEndpoint};
use zerorgb_plugin_host::PluginFactory;
use zerorgb_transport::{VirtualUsbBackend, VirtualUsbHandle, VirtualUsbSpec};

fn plugin_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/lianli-wireless")
}

fn num(v: &Value) -> u16 {
    match v {
        Value::String(s) => u16::from_str_radix(s.trim_start_matches("0x"), 16).unwrap(),
        other => other.as_u64().unwrap() as u16,
    }
}

/// The fixture's USB endpoints as virtual devices (with their response rules), minus the
/// endpoints named in `skip`. Returns the backend and the handles by endpoint name.
fn backend_from_fixture(
    name: &str,
    skip: &[&str],
) -> (VirtualUsbBackend, Vec<(String, VirtualUsbHandle)>) {
    let path = plugin_dir()
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    let fx: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let backend = VirtualUsbBackend::new();
    let mut handles = Vec::new();
    for ep in fx["endpoints"].as_array().unwrap() {
        let ep_name = ep["name"].as_str().unwrap();
        if skip.contains(&ep_name) {
            continue;
        }
        let chain: Vec<u8> = ep["port_chain"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u8)
            .collect();
        let spec = VirtualUsbSpec::new(ep_name, num(&ep["vid"]), num(&ep["pid"]))
            .with_serial(ep["serial"].as_str().unwrap())
            .with_port_chain(&chain);
        let h = backend.add_device(spec);
        for r in ep["responses"].as_array().cloned().unwrap_or_default() {
            let prefix = hex::decode(r["prefix"].as_str().unwrap().replace(' ', "")).unwrap();
            let reply = hex::decode(r["reply"].as_str().unwrap().replace(' ', "")).unwrap();
            h.respond_to(0x01, &prefix, 0x81, reply);
        }
        handles.push((ep_name.to_owned(), h));
    }
    (backend, handles)
}

/// Plan, open and create the plugin's driver on the TX dongle, like the runtime does.
fn create(backend: &VirtualUsbBackend) -> Box<dyn DeviceDriver> {
    create_with(backend, &Default::default())
}

fn create_with(
    backend: &VirtualUsbBackend,
    settings: &zerorgb_core::settings::DeviceSettings,
) -> Box<dyn DeviceDriver> {
    let factory = PluginFactory::from_dir(&plugin_dir()).expect("plugin loads");
    let all: Vec<TransportInfo> = backend
        .enumerate()
        .unwrap()
        .into_iter()
        .map(TransportInfo::Usb)
        .collect();
    let primary = all.iter().find(|i| factory.matches(i)).expect("TX matches");
    let plan = factory.plan(primary, &all).expect("plan");
    let opened = plan
        .endpoints
        .iter()
        .map(|p| {
            let TransportInfo::Usb(info) = &p.info else {
                panic!("usb only")
            };
            OpenedEndpoint {
                role: p.role.clone(),
                info: p.info.clone(),
                handle: TransportHandle::Usb(backend.open(info, p.usb_interface).unwrap()),
            }
        })
        .collect();
    factory
        .create(opened, settings)
        .unwrap_or_else(|e| panic!("create: {e}"))
}

fn displays(d: &dyn DeviceDriver) -> Vec<(String, String)> {
    d.info()
        .displays
        .iter()
        .map(|x| (x.id.clone(), x.name.clone()))
        .collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

fn handle<'a>(handles: &'a [(String, VirtualUsbHandle)], name: &str) -> &'a VirtualUsbHandle {
    &handles.iter().find(|(n, _)| n == name).unwrap().1
}

fn jpeg() -> EncodedImage {
    let data = std::fs::read(plugin_dir().join("tests/data/small64.jpg")).unwrap();
    EncodedImage {
        width: 400,
        height: 400,
        format: ImageFormat::Jpeg,
        data,
    }
}

#[test]
fn five_screens_on_two_hubs_are_named_after_their_groups() {
    let (backend, handles) = backend_from_fixture("lcd_five_screens", &[]);
    let mut d = create(&backend);
    // Hub 14.3 has 3 screens = group 1 (b8c85d6232e1, 3 fans); hub 14.5 has 2 = group 2. Hub ports run
    // opposite to the RF fan index (hardware-verified), so the lowest port is the last fan.
    assert_eq!(
        displays(d.as_ref()),
        pairs(&[
            ("lcd-07617ad27b1712a6", "群組 1 風扇 3 螢幕"),
            ("lcd-3c4d5e6f708192a3", "群組 1 風扇 2 螢幕"),
            ("lcd-4d5e6f708192a3b4", "群組 1 風扇 1 螢幕"),
            ("lcd-1f2e3d4c5b6a7980", "群組 2 風扇 2 螢幕"),
            ("lcd-2a3b4c5d6e7f8091", "群組 2 風扇 1 螢幕"),
        ])
    );
    let info = &d.info().displays[0];
    assert_eq!(
        (
            info.width,
            info.height,
            info.max_fps,
            info.max_bytes,
            info.has_brightness
        ),
        (400, 400, 15, Some(101_888), true)
    );
    // The zones of the same fans are "群組 1 風扇 n" / "群組 2 風扇 n".
    assert!(d
        .info()
        .zones
        .iter()
        .any(|z| z.id == "b8c85d6232e1-f3" && z.name == "群組 1 風扇 3"));

    // Nothing was sent to a screen or the video mode yet.
    let tx = handle(&handles, "tx");
    let video_start = |w: &Vec<u8>| {
        w.len() == 64 && w[0] == 0x11 && w[1] == 0x01 && w[2..].iter().all(|&b| b == 0)
    };
    assert!(!tx.writes(0x01).iter().any(video_start));
    assert!(handles
        .iter()
        .filter(|(n, _)| n.starts_with("lcd"))
        .all(|(_, h)| h.writes(0x01).is_empty()));

    // A frame for "群組 2 風扇 2 螢幕" reaches lcd4 only, after the TX video start.
    d.display_frame("lcd-1f2e3d4c5b6a7980", &jpeg()).unwrap();
    assert_eq!(tx.writes(0x01).iter().filter(|w| video_start(w)).count(), 1);
    for (name, h) in handles.iter().filter(|(n, _)| n.starts_with("lcd")) {
        let n = h.writes(0x01).len();
        assert_eq!(
            n,
            if name == "lcd4" { 4 } else { 0 },
            "{name}: init (3) + frame"
        );
    }
    // Video mode is sent once per driver.
    d.set_display_brightness("lcd-07617ad27b1712a6", 40)
        .unwrap();
    assert_eq!(tx.writes(0x01).iter().filter(|w| video_start(w)).count(), 1);
    assert_eq!(
        handle(&handles, "lcd1").writes(0x01).len(),
        4,
        "init (3) + brightness"
    );
}

#[test]
fn screens_that_do_not_fit_a_group_get_plain_names() {
    // Only two screens of group 1's hub are present: that hub (2 screens) and group 2's hub
    // (2 screens) both fit group 2 (2 fans), so no hub is named after a group.
    let (backend, _handles) = backend_from_fixture("lcd_five_screens", &["lcd3"]);
    let d = create(&backend);
    assert_eq!(
        displays(d.as_ref()),
        pairs(&[
            ("lcd-07617ad27b1712a6", "螢幕 1"),
            ("lcd-3c4d5e6f708192a3", "螢幕 2"),
            ("lcd-1f2e3d4c5b6a7980", "螢幕 3"),
            ("lcd-2a3b4c5d6e7f8091", "螢幕 4"),
        ])
    );
}

#[test]
fn no_screens_means_no_displays_and_unplugged_screen_is_not_a_device_loss() {
    let (backend, _h) = backend_from_fixture(
        "lcd_five_screens",
        &["lcd1", "lcd2", "lcd3", "lcd4", "lcd5"],
    );
    let d = create(&backend);
    assert!(d.info().displays.is_empty());
    assert_eq!(d.info().fans.len(), 2);

    // A screen that vanished under a running driver fails as a plain plugin error, so the host
    // keeps the TX/RX device (fans, lighting) running instead of treating it as disconnected.
    let (backend, handles) = backend_from_fixture("lcd_image_frames", &[]);
    let mut d = create(&backend);
    handle(&handles, "lcd1").unplug();
    let err = d
        .display_frame("lcd-07617ad27b1712a6", &jpeg())
        .unwrap_err();
    assert!(matches!(err, zerorgb_core::Error::Plugin { .. }), "{err:?}");
    assert!(
        err.to_string()
            .contains("lcd-07617ad27b1712a6 frame failed"),
        "{err}"
    );
}

#[test]
fn upside_down_group_rotates_its_screens() {
    let (backend, _handles) = backend_from_fixture("lcd_five_screens", &[]);
    let d = create(&backend);
    let keys: Vec<_> = d.info().settings.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["flip_b8c85d6232e1", "flip_ef10dc6232e1"]);
    assert!(d.info().displays.iter().all(|x| x.rotation_offset == 0));

    let (backend, _handles) = backend_from_fixture("lcd_five_screens", &[]);
    let mut settings = zerorgb_core::settings::DeviceSettings::new();
    settings.insert(
        "flip_b8c85d6232e1".into(),
        zerorgb_core::settings::SettingValue::Bool(true),
    );
    let d = create_with(&backend, &settings);
    let rot: Vec<_> = d
        .info()
        .displays
        .iter()
        .map(|x| (x.name.as_str(), x.rotation_offset))
        .collect();
    for (name, r) in rot {
        assert_eq!(
            r,
            if name.starts_with("群組 1 ") {
                180
            } else {
                0
            },
            "{name}"
        );
    }
}
