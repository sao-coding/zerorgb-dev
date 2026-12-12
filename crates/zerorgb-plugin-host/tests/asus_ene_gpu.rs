//! `plugins/asus-ene-gpu` against a simulated ENE controller on a virtual I2C bus: the probe gates
//! (spec 3.2), hardware modes (5.2), direct mode (5.3) and the safety rules of spec 6.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zerorgb_core::lighting::{EffectParams, LightingMode};
use zerorgb_core::transport::{I2cBackend, I2cBusInfo, TransportHandle, TransportInfo};
use zerorgb_core::{DeviceDriver, DriverFactory, Error, LightingFrame, OpenedEndpoint, Rgb};
use zerorgb_plugin_host::PluginFactory;
use zerorgb_transport::{I2cSlave, I2cTransfer, VirtualI2cBackend, VirtualI2cHandle};

fn plugin_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/asus-ene-gpu")
}

/// Minimal ENE model: 16-bit register space, select pointer, auto-increment on writes.
struct Ene {
    mem: HashMap<u16, u8>,
    ptr: u16,
    signature_ok: bool,
    /// Every register write as (ENE address, value).
    writes: Vec<(u16, u8)>,
}

impl Ene {
    fn new(version: &str, leds: u8) -> Self {
        let mut mem = HashMap::new();
        for (i, b) in version.bytes().enumerate() {
            mem.insert(0x1000 + i as u16, b);
        }
        mem.insert(0x1C03, leds);
        Self {
            mem,
            ptr: 0,
            signature_ok: true,
            writes: Vec::new(),
        }
    }
    fn store(&mut self, v: u8) {
        self.writes.push((self.ptr, v));
        self.mem.insert(self.ptr, v);
        self.ptr = self.ptr.wrapping_add(1);
    }
}

impl I2cSlave for Ene {
    fn write(&mut self, addr: u8, reg: Option<u8>, data: &[u8]) -> zerorgb_core::Result<()> {
        assert_eq!(addr, 0x67);
        match (reg, data) {
            (Some(0x00), [hi, lo]) => self.ptr = u16::from(*hi) << 8 | u16::from(*lo),
            (Some(0x01), [v]) => self.store(*v),
            (Some(0x03), [n, rest @ ..]) if usize::from(*n) == rest.len() => {
                for v in rest {
                    self.store(*v);
                }
            }
            other => panic!("unexpected write {other:?}"),
        }
        Ok(())
    }
    fn read(&mut self, addr: u8, reg: Option<u8>, buf: &mut [u8]) -> zerorgb_core::Result<()> {
        assert_eq!(addr, 0x67);
        let v = match reg {
            None | Some(0x00) => 0,
            Some(r @ 0xA0..=0xAF) => {
                if self.signature_ok {
                    r - 0xA0
                } else {
                    0xFF
                }
            }
            Some(0x81) => self.mem.get(&self.ptr).copied().unwrap_or(0),
            Some(r) => panic!("unexpected read command 0x{r:02X}"),
        };
        buf.fill(v);
        Ok(())
    }
}

fn bus(subsys_pid: u16) -> I2cBusInfo {
    I2cBusInfo {
        path: "virtual-i2c:gpu0".into(),
        adapter: "virtual".into(),
        port: 1,
        vendor_id: 0x10DE,
        product_id: 0x2C05,
        subsystem_vendor_id: 0x1043,
        subsystem_product_id: subsys_pid,
        product: None,
    }
}

struct Rig {
    backend: VirtualI2cBackend,
    ene: Arc<Mutex<Ene>>,
    log: VirtualI2cHandle,
}

fn rig(ene: Ene) -> Rig {
    let backend = VirtualI2cBackend::new();
    let ene = Arc::new(Mutex::new(ene));
    let log = backend.add_bus(bus(0x8A37), ene.clone());
    Rig { backend, ene, log }
}

fn create(rig: &Rig) -> zerorgb_core::Result<Box<dyn DeviceDriver>> {
    let factory = PluginFactory::from_dir(&plugin_dir()).expect("plugin loads");
    let all: Vec<TransportInfo> = rig
        .backend
        .enumerate()
        .unwrap()
        .into_iter()
        .map(TransportInfo::I2c)
        .collect();
    let primary = all
        .iter()
        .find(|i| factory.matches(i))
        .expect("bus matches");
    let plan = factory.plan(primary, &all).expect("plan");
    assert_eq!(plan.endpoints[0].i2c_address, 0x67);
    let opened = plan
        .endpoints
        .iter()
        .map(|p| {
            let TransportInfo::I2c(info) = &p.info else {
                panic!("i2c only")
            };
            OpenedEndpoint {
                role: p.role.clone(),
                info: p.info.clone(),
                handle: TransportHandle::I2c(rig.backend.open(info, p.i2c_address).unwrap()),
            }
        })
        .collect();
    factory.create(opened, &Default::default())
}

fn data_writes(log: &VirtualI2cHandle) -> usize {
    // Everything but the ENE address-select (command 0x00) changes device state.
    log.transfers()
        .iter()
        .filter(|t| matches!(t, I2cTransfer::Write { reg, .. } if *reg != Some(0x00)))
        .count()
}

fn assert_safe(ene: &Ene) {
    for &(a, v) in &ene.writes {
        assert!(a != 0x80F8 && a != 0x80F9, "re-address register written");
        assert!(
            !(a == 0x80A0 && v != 0x01),
            "commit 0x{v:02X} (save to flash?)"
        );
        let ok = (0x8020..=0x8023).contains(&a)
            || a == 0x80A0
            || (0x8100..0x811E).contains(&a)
            || (0x8160..0x817E).contains(&a);
        assert!(ok, "write outside the safe set: 0x{a:04X}");
    }
}

#[test]
fn only_the_exact_board_matches() {
    let factory = PluginFactory::from_dir(&plugin_dir()).unwrap();
    assert!(factory.matches(&TransportInfo::I2c(bus(0x8A37))));
    assert!(!factory.matches(&TransportInfo::I2c(bus(0x8A38))));
    let mut wrong_port = bus(0x8A37);
    wrong_port.port = 2;
    assert!(!factory.matches(&TransportInfo::I2c(wrong_port)));
}

#[test]
fn probe_reads_led_count_without_writing() {
    let r = rig(Ene::new("AUMA0-E6K5-1107", 4));
    let drv = create(&r).expect("create");
    let z = &drv.info().zones[0];
    assert_eq!((z.id.as_str(), z.led_count), ("gpu", 4));
    assert!(z.hardware_effects.iter().any(|e| e.id == "hw:rainbow"));
    assert_eq!(data_writes(&r.log), 0, "probe must only select and read");
}

#[test]
fn unknown_version_or_bad_signature_declines_without_writes() {
    let r = rig(Ene::new("AUMA0-E6K5-9999", 4));
    assert!(matches!(create(&r), Err(Error::Unsupported(_))));
    assert_eq!(data_writes(&r.log), 0);

    let mut ene = Ene::new("AUMA0-E6K5-1107", 4);
    ene.signature_ok = false;
    let r = rig(ene);
    assert!(matches!(create(&r), Err(Error::Unsupported(_))));
    assert!(
        r.log
            .transfers()
            .iter()
            .all(|t| matches!(t, I2cTransfer::Read { .. })),
        "no select before the signature passes"
    );

    let r = rig(Ene::new("AUMA0-E6K5-1107", 11));
    assert!(create(&r).is_err(), "more LEDs than the v2 colour area");
}

#[test]
fn static_mode_writes_effect_colours_and_commits() {
    let r = rig(Ene::new("AUMA0-E6K5-1107", 2));
    let mut drv = create(&r).unwrap();
    let handled = drv
        .apply_hardware_mode(
            "gpu",
            &LightingMode::Static {
                color: Rgb::new(0x11, 0x22, 0x33),
            },
        )
        .unwrap();
    assert!(handled);
    let ene = r.ene.lock();
    assert_safe(&ene);
    // R, B, G wire order for both LEDs, then mode 1, speed, direction, commit, direct off, commit.
    let m = &ene.mem;
    assert_eq!([m[&0x8160], m[&0x8161], m[&0x8162]], [0x11, 0x33, 0x22]);
    assert_eq!([m[&0x8163], m[&0x8164], m[&0x8165]], [0x11, 0x33, 0x22]);
    assert_eq!(m[&0x8021], 1);
    assert_eq!(m[&0x8020], 0);
    assert_eq!(ene.writes.last(), Some(&(0x80A0, 0x01)));
}

#[test]
fn hardware_effect_maps_speed_and_direction() {
    let r = rig(Ene::new("AUMA0-E6K5-1107", 3));
    let mut drv = create(&r).unwrap();
    let mode = LightingMode::Effect {
        effect: "hw:rainbow".into(),
        params: EffectParams {
            speed: 100,
            reverse: true,
            ..Default::default()
        },
    };
    assert!(drv.apply_hardware_mode("gpu", &mode).unwrap());
    let ene = r.ene.lock();
    assert_safe(&ene);
    assert_eq!(
        (ene.mem[&0x8021], ene.mem[&0x8022], ene.mem[&0x8023]),
        (5, 0, 1)
    );
}

#[test]
fn software_effect_streams_direct_colours_and_shutdown_leaves_direct() {
    let r = rig(Ene::new("AUMA0-E6K5-1107", 2));
    let mut drv = create(&r).unwrap();
    let sw = LightingMode::Effect {
        effect: "rainbow_wave".into(),
        params: Default::default(),
    };
    assert!(!drv.apply_hardware_mode("gpu", &sw).unwrap());

    let mut frame = LightingFrame::default();
    frame
        .zones
        .insert("gpu".into(), vec![Rgb::new(1, 2, 3), Rgb::new(4, 5, 6)]);
    drv.render(&frame).unwrap();
    {
        let ene = r.ene.lock();
        assert_eq!(ene.mem[&0x8020], 1, "direct mode on");
        assert_eq!(
            [ene.mem[&0x8100], ene.mem[&0x8101], ene.mem[&0x8102]],
            [1, 3, 2]
        );
        assert_eq!(
            [ene.mem[&0x8103], ene.mem[&0x8104], ene.mem[&0x8105]],
            [4, 6, 5]
        );
    }
    // An unchanged frame costs no bus traffic; one changed LED costs one block.
    r.log.clear();
    drv.render(&frame).unwrap();
    assert!(r.log.transfers().is_empty());
    frame
        .zones
        .insert("gpu".into(), vec![Rgb::new(1, 2, 3), Rgb::new(9, 9, 9)]);
    drv.render(&frame).unwrap();
    assert_eq!(data_writes(&r.log), 1);

    drv.shutdown();
    let ene = r.ene.lock();
    assert_eq!(ene.mem[&0x8020], 0, "direct mode left on shutdown");
    assert_safe(&ene);
}

#[test]
fn manifest_rejects_i2c_rules_without_board_or_address() {
    use zerorgb_plugin_host::manifest::Manifest;
    let base = "id = \"t\"\nname = \"t\"\nversion = \"0\"\napi = \"1\"\npermissions = [\"i2c\"]\n[[match]]\ntransport = \"i2c\"\nvid = 0x10DE\npid = 1\n";
    let parse = |extra: &str| Manifest::parse(&format!("{base}{extra}")).and_then(|m| m.validate());
    assert!(parse("subsys_vid = 1\nsubsys_pid = 2\naddress = 0x67\n").is_ok());
    assert!(
        parse("subsys_vid = 1\naddress = 0x67\n").is_err(),
        "subsystem pid required"
    );
    assert!(
        parse("subsys_vid = 1\nsubsys_pid = 2\n").is_err(),
        "address required"
    );
    assert!(parse("subsys_vid = 1\nsubsys_pid = 2\naddress = 0x50\nusage_page = 1\n").is_err());
    assert!(
        parse("subsys_vid = 1\nsubsys_pid = 2\naddress = 0x7F\n").is_err(),
        "reserved address"
    );
    let hid = "id = \"t\"\nname = \"t\"\nversion = \"0\"\napi = \"1\"\npermissions = [\"hid\"]\n[[match]]\nvid = 1\npid = 2\naddress = 0x67\n";
    assert!(
        Manifest::parse(hid).and_then(|m| m.validate()).is_err(),
        "i2c keys on a hid rule"
    );
}
