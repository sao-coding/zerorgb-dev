//! `plugin_run`: a test harness for zerorgb plugins. It runs one plugin without the GUI, either
//! against a scripted fixture of virtual endpoints or (`--real`) against real hardware, and prints
//! every IO operation as one line.
//!
//! ```text
//! cargo run -p zerorgb-plugin-host --example plugin_run -- <plugin_dir> --fixture fx.json \
//!     --do static:strip:#ff0000 --do rpm
//! cargo run -p zerorgb-plugin-host --example plugin_run -- <plugin_dir> --real --do sensors
//! ```
//!
//! Settings and screens: `--setting key=value` (repeatable) is passed to `probe` / `init`;
//! `--do image:<display>:<path>[:fit[:rotation]]` runs the runtime's own image pipeline
//! (`zerorgb-display`) and sends the first frame with `display_frame`;
//! `--do brightness:<display>:<percent>` calls `set_display_brightness`.
//!
//! Output: IO lines are `<role> <op> ep=0x01 <hex>` (USB) or `<role> <op> report=0x01 <hex>` /
//! `<role> read <hex>` (HID); several endpoints of one role are `<role>#1`, `<role>#2`, ... in
//! plan order; everything else starts with `# ` (candidates, plan, device info,
//! action results). See `docs/plugin-api.md` ("Testing a plugin") for the fixture format.

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use zerorgb_core::display::{FitMode, ImageFormat};
use zerorgb_core::lighting::{EffectParams, LightingMode};
use zerorgb_core::settings::{DeviceSettings, SettingKind, SettingValue};
use zerorgb_core::transport::{
    HidBackend, HidDevice, HidDeviceInfo, I2cBackend, I2cBusInfo, I2cDevice, TransportHandle,
    TransportInfo, UsbBackend, UsbDevice, UsbDeviceInfo, UsbEndpointInfo, UsbInterfaceInfo,
    UsbTransferKind,
};
use zerorgb_core::{DeviceDriver, DriverFactory, LightingFrame, OpenedEndpoint, Rgb, PRIMARY_ROLE};
use zerorgb_plugin_host::PluginFactory;
use zerorgb_transport::{
    HidApiBackend, NusbBackend, NvapiI2cBackend, VirtualBackend, VirtualUsbBackend,
};

#[derive(Parser)]
#[command(
    name = "plugin_run",
    about = "Run a zerorgb plugin against a fixture or real hardware and print every IO"
)]
struct Args {
    /// Plugin directory (contains plugin.toml).
    plugin_dir: PathBuf,
    /// JSON fixture describing virtual endpoints and their scripted responses.
    #[arg(long, conflicts_with = "real", required_unless_present = "real")]
    fixture: Option<PathBuf>,
    /// Use the real hidapi and nusb backends instead of a fixture.
    #[arg(long)]
    real: bool,
    /// Only consider primary endpoints whose path contains this text.
    #[arg(long)]
    primary: Option<String>,
    /// Per-device setting passed to `probe` / `init` (repeatable): `key=value`. `true` / `false`
    /// are booleans, whole numbers are integers, anything else (or a "quoted" value) is text.
    #[arg(long = "setting", value_name = "KEY=VALUE")]
    settings: Vec<String>,
    /// Action to run after create (repeatable): static:<zone>:#rrggbb, off:<zone>,
    /// effect:<zone>:<id>[:speed], render:<zone>:#rrggbb, fan:<channel>:<percent>, rpm, sensors,
    /// image:<display>:<path>[:cover|contain|stretch[:0|90|180|270]], brightness:<display>:<percent>,
    /// color:<display>:#rrggbb, sleep:<ms>, shutdown.
    #[arg(long = "do", value_name = "ACTION")]
    actions: Vec<String>,
}

// ---------------------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Action {
    Static {
        zone: String,
        color: Rgb,
    },
    Off {
        zone: String,
    },
    Effect {
        zone: String,
        id: String,
        speed: Option<u8>,
    },
    Render {
        zone: String,
        color: Rgb,
    },
    Fan {
        channel: String,
        percent: u8,
    },
    Rpm,
    Sensors,
    Shutdown,
    Anim {
        effect: String,
        speed: u8,
        secs: f64,
    },
    Image {
        display: String,
        path: String,
        fit: FitMode,
        rotation: u16,
    },
    Color {
        display: String,
        color: Rgb,
    },
    Sleep {
        ms: u64,
    },
    Brightness {
        display: String,
        percent: u8,
    },
}

fn parse_fit(s: &str) -> Option<FitMode> {
    match s {
        "cover" => Some(FitMode::Cover),
        "contain" => Some(FitMode::Contain),
        "stretch" => Some(FitMode::Stretch),
        _ => None,
    }
}

/// `<path>[:fit[:rotation]]`. Paths may contain ':' (`C:\pics\a.png`), so the optional parts
/// are peeled off from the right.
fn parse_image_tail(tail: &str) -> (String, FitMode, u16) {
    let mut rest = tail;
    let mut rotation = 0u16;
    let mut fit = FitMode::Cover;
    if let Some((head, last)) = rest.rsplit_once(':') {
        if let (Ok(r), Some((path, f))) = (last.parse::<u16>(), head.rsplit_once(':')) {
            if let Some(f) = parse_fit(f) {
                (rest, fit, rotation) = (path, f, r);
            }
        } else if let Some(f) = parse_fit(last) {
            (rest, fit) = (head, f);
        }
    }
    (rest.to_owned(), fit, rotation)
}

fn parse_setting(raw: &str) -> Result<(String, SettingValue)> {
    let (key, value) = raw
        .split_once('=')
        .ok_or_else(|| anyhow!("{raw:?}: expected key=value"))?;
    let value = if let Some(text) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        SettingValue::Text(text.to_owned())
    } else if let Ok(b) = value.parse::<bool>() {
        SettingValue::Bool(b)
    } else if let Ok(i) = value.parse::<i64>() {
        SettingValue::Int(i)
    } else {
        SettingValue::Text(value.to_owned())
    };
    Ok((key.to_owned(), value))
}

fn format_name(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Rgb888 => "rgb888",
        ImageFormat::Rgb565Le => "rgb565le",
    }
}

fn parse_color(s: &str) -> Result<Rgb> {
    Rgb::from_hex(s).ok_or_else(|| anyhow!("invalid color {s:?} (expected #rrggbb)"))
}

fn parse_action(raw: &str) -> Result<Action> {
    let (kind, rest) = raw.split_once(':').map_or((raw, ""), |(k, r)| (k, r));
    let two = |what: &str| -> Result<(String, String)> {
        rest.split_once(':')
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .ok_or_else(|| anyhow!("{raw:?}: expected {what}"))
    };
    Ok(match kind {
        "static" => {
            let (zone, color) = two("static:<zone>:#rrggbb")?;
            Action::Static {
                zone,
                color: parse_color(&color)?,
            }
        }
        "off" if !rest.is_empty() => Action::Off {
            zone: rest.to_owned(),
        },
        "effect" => {
            let (zone, tail) = two("effect:<zone>:<id>[:speed]")?;
            // Effect ids may contain ':' ("hw:rainbow"), so only a trailing number is a speed.
            let (id, speed) = match tail.rsplit_once(':') {
                Some((id, n)) if id != "hw" && n.parse::<u8>().is_ok() => {
                    (id.to_owned(), n.parse().ok())
                }
                _ => (tail, None),
            };
            Action::Effect { zone, id, speed }
        }
        "render" => {
            let (zone, color) = two("render:<zone>:#rrggbb")?;
            Action::Render {
                zone,
                color: parse_color(&color)?,
            }
        }
        "fan" => {
            let (channel, pct) = two("fan:<channel>:<percent>")?;
            Action::Fan {
                channel,
                percent: pct
                    .parse()
                    .with_context(|| format!("{raw:?}: percent must be 0..=100"))?,
            }
        }
        "rpm" if rest.is_empty() => Action::Rpm,
        "sensors" if rest.is_empty() => Action::Sensors,
        "shutdown" if rest.is_empty() => Action::Shutdown,
        "anim" => {
            let parts: Vec<&str> = rest.split(':').collect();
            let [effect, speed, secs] = parts[..] else {
                bail!("{raw:?}: expected anim:<effect>:<speed>:<seconds>")
            };
            Action::Anim {
                effect: effect.to_owned(),
                speed: speed
                    .parse()
                    .with_context(|| format!("{raw:?}: speed must be 0..=100"))?,
                secs: secs
                    .parse()
                    .with_context(|| format!("{raw:?}: seconds must be a number"))?,
            }
        }
        "image" => {
            let (display, tail) = two("image:<display>:<path>[:fit[:rotation]]")?;
            let (path, fit, rotation) = parse_image_tail(&tail);
            Action::Image {
                display,
                path,
                fit,
                rotation,
            }
        }
        "color" => {
            let (display, color) = two("color:<display>:#rrggbb")?;
            Action::Color {
                display,
                color: parse_color(&color)?,
            }
        }
        "sleep" => Action::Sleep {
            ms: rest
                .parse()
                .with_context(|| format!("{raw:?}: expected sleep:<ms>"))?,
        },
        "brightness" => {
            let (display, pct) = two("brightness:<display>:<percent>")?;
            Action::Brightness {
                display,
                percent: pct
                    .parse()
                    .with_context(|| format!("{raw:?}: percent must be 0..=100"))?,
            }
        }
        _ => bail!("unknown action {raw:?}"),
    })
}

fn run_action(driver: &mut dyn DeviceDriver, action: &Action) -> Result<()> {
    match action {
        Action::Static { zone, color } => {
            apply_mode(driver, zone, LightingMode::Static { color: *color })
        }
        Action::Off { zone } => apply_mode(driver, zone, LightingMode::Off),
        Action::Effect { zone, id, speed } => {
            let params = EffectParams {
                speed: speed.unwrap_or(EffectParams::default().speed),
                ..Default::default()
            };
            apply_mode(
                driver,
                zone,
                LightingMode::Effect {
                    effect: id.clone(),
                    params,
                },
            )
        }
        Action::Render { zone, color } => {
            let leds = led_count(driver, zone)?;
            send_frame(driver, zone, vec![*color; leds])
        }
        Action::Fan { channel, percent } => {
            driver.set_fan_percent(channel, *percent)?;
            println!("# fan {channel} set to {percent}%");
            Ok(())
        }
        Action::Rpm => {
            let mut rpm: Vec<_> = driver.read_fan_rpm()?.into_iter().collect();
            rpm.sort();
            println!(
                "# rpm {}",
                rpm.iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            Ok(())
        }
        Action::Sensors => {
            let mut s: Vec<_> = driver.read_sensors()?.into_iter().collect();
            s.sort_by(|a, b| a.0.cmp(&b.0));
            println!(
                "# sensors {}",
                s.iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            Ok(())
        }
        Action::Shutdown => {
            driver.shutdown();
            println!("# shutdown done");
            Ok(())
        }
        Action::Anim {
            effect,
            speed,
            secs,
        } => animate(driver, effect, *speed, *secs),
        Action::Image {
            display,
            path,
            fit,
            rotation,
        } => {
            let info = driver
                .info()
                .displays
                .iter()
                .find(|d| &d.id == display)
                .cloned()
                .ok_or_else(|| anyhow!("no such display {display:?}"))?;
            let media =
                zerorgb_display::render_media(&info, std::path::Path::new(path), *fit, *rotation)?;
            if let Some(w) = &media.warning {
                println!("# warning: {w}");
            }
            if media.animated {
                println!(
                    "# animation: {} frames, sending the first",
                    media.frames.len()
                );
            }
            let frame = &media.frames[0].image;
            println!(
                "# display {display} {}x{} format={} bytes={}",
                frame.width,
                frame.height,
                format_name(frame.format),
                frame.data.len()
            );
            driver.display_frame(display, frame)?;
            Ok(())
        }
        Action::Color { display, color } => {
            let info = driver
                .info()
                .displays
                .iter()
                .find(|d| &d.id == display)
                .cloned()
                .ok_or_else(|| anyhow!("no such display {display:?}"))?;
            let frame = zerorgb_display::render_solid(&info, *color)?;
            println!("# display {display} solid color bytes={}", frame.data.len());
            driver.display_frame(display, &frame)?;
            Ok(())
        }
        Action::Sleep { ms } => {
            std::thread::sleep(std::time::Duration::from_millis(*ms));
            Ok(())
        }
        Action::Brightness { display, percent } => {
            driver.set_display_brightness(display, *percent)?;
            println!("# display {display} brightness set to {percent}%");
            Ok(())
        }
    }
}

/// Stream a software effect to every zone at the device's max_fps, like the runtime does.
fn animate(driver: &mut dyn DeviceDriver, effect: &str, speed: u8, secs: f64) -> Result<()> {
    let mode = LightingMode::Effect {
        effect: effect.to_owned(),
        params: EffectParams {
            speed,
            ..Default::default()
        },
    };
    let zones: Vec<(String, usize)> = driver
        .info()
        .zones
        .iter()
        .map(|z| (z.id.clone(), z.led_count as usize))
        .collect();
    let mut renderers = Vec::new();
    for (id, leds) in zones {
        let r = zerorgb_engine::effects::create_renderer(&mode)
            .map_err(|id| anyhow!("unknown effect {id:?}"))?;
        renderers.push((id, leds, r));
    }
    let fps = driver.info().max_fps.max(1);
    let period = std::time::Duration::from_secs_f64(1.0 / f64::from(fps));
    let start = std::time::Instant::now();
    let mut frames = 0u32;
    while start.elapsed().as_secs_f64() < secs {
        let t = start.elapsed().as_secs_f64();
        let mut frame = LightingFrame::default();
        for (id, leds, r) in &mut renderers {
            let mut colors = vec![Rgb::BLACK; *leds];
            r.render(t, &mut colors);
            frame.zones.insert(id.clone(), colors);
        }
        driver.render(&frame)?;
        frames += 1;
        if let Some(wait) = (period * frames).checked_sub(start.elapsed()) {
            std::thread::sleep(wait);
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "# anim {effect}: {frames} frames in {elapsed:.1}s ({:.1} fps, target {fps})",
        f64::from(frames) / elapsed
    );
    Ok(())
}

fn led_count(driver: &dyn DeviceDriver, zone: &str) -> Result<usize> {
    driver
        .info()
        .zones
        .iter()
        .find(|z| z.id == zone)
        .map(|z| z.led_count as usize)
        .ok_or_else(|| anyhow!("no such zone {zone:?}"))
}

fn send_frame(driver: &mut dyn DeviceDriver, zone: &str, colors: Vec<Rgb>) -> Result<()> {
    let mut frame = LightingFrame::default();
    frame.zones.insert(zone.to_owned(), colors);
    driver.render(&frame)?;
    println!("# rendered one frame to zone {zone}");
    Ok(())
}

/// Mirrors the runtime: offer the mode to the device first, render in software otherwise.
fn apply_mode(driver: &mut dyn DeviceDriver, zone: &str, mode: LightingMode) -> Result<()> {
    let leds = led_count(driver, zone)?;
    let is_hw = matches!(&mode, LightingMode::Effect { effect, .. } if effect.starts_with("hw:"));
    if is_hw {
        let offered = driver.info().zones.iter().any(|z| {
            z.id == zone && matches!(&mode, LightingMode::Effect { effect, .. } if z.hardware_effects.iter().any(|e| &e.id == effect))
        });
        if !offered {
            bail!("zone {zone:?} does not offer this hardware effect");
        }
    }
    let accepted = driver.apply_hardware_mode(zone, &mode)?;
    driver.flush_lighting()?;
    println!("# apply_hardware_mode zone={zone} -> {accepted}");
    if accepted {
        return Ok(());
    }
    if is_hw {
        bail!("device declined hardware effect");
    }
    let mut renderer = zerorgb_engine::effects::create_renderer(&mode)
        .map_err(|id| anyhow!("unknown effect {id:?}"))?;
    let mut colors = vec![Rgb::BLACK; leds];
    renderer.render(0.0, &mut colors);
    send_frame(driver, zone, colors)
}

// ---------------------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------------------

/// A number given as a JSON number or a string such as `"0x1209"`.
#[derive(Debug, Clone, Copy)]
struct Num(u64);

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Int(u64),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Int(n) => Ok(Num(n)),
            Raw::Text(s) => {
                let t = s.trim();
                let parsed = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    Some(h) => u64::from_str_radix(h, 16),
                    None => t.parse(),
                };
                parsed
                    .map(Num)
                    .map_err(|e| serde::de::Error::custom(format!("bad number {s:?}: {e}")))
            }
        }
    }
}

impl Num {
    fn to<T: TryFrom<u64>>(self, what: &str) -> Result<T> {
        T::try_from(self.0).map_err(|_| anyhow!("{what} {} is out of range", self.0))
    }
}

/// Bytes given as a hex string; spaces, `:` and a leading `0x` are ignored.
#[derive(Debug, Clone)]
struct Hex(Vec<u8>);

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let cleaned: String = s
            .trim()
            .trim_start_matches("0x")
            .chars()
            .filter(|c| !c.is_whitespace() && *c != ':')
            .collect();
        hex::decode(&cleaned)
            .map(Hex)
            .map_err(|e| serde::de::Error::custom(format!("bad hex {s:?}: {e}")))
    }
}

#[derive(Deserialize)]
struct Fixture {
    endpoints: Vec<FixtureEndpoint>,
}

#[derive(Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
enum FixtureEndpoint {
    Hid(FixtureHid),
    Usb(FixtureUsb),
}

#[derive(Deserialize)]
struct FixtureHid {
    name: Option<String>,
    path: Option<String>,
    vid: Num,
    pid: Num,
    #[serde(default)]
    usage_page: Option<Num>,
    #[serde(default)]
    usage: Option<Num>,
    #[serde(default)]
    interface: Option<i64>,
    serial: Option<String>,
    product: Option<String>,
    /// Input reports queued at start.
    #[serde(default)]
    inputs: Vec<Hex>,
    /// Feature report GET answers by report id.
    #[serde(default)]
    feature_responses: HashMap<String, Hex>,
    #[serde(default)]
    responses: Vec<HidRule>,
}

#[derive(Deserialize)]
struct HidRule {
    /// `"write"` (output report) or `"feature"` (feature report SET).
    on: String,
    prefix: Hex,
    reply: Hex,
}

#[derive(Deserialize)]
struct FixtureUsb {
    name: Option<String>,
    path: Option<String>,
    vid: Num,
    pid: Num,
    serial: Option<String>,
    product: Option<String>,
    #[serde(default)]
    port_chain: Vec<u8>,
    #[serde(default = "default_driver")]
    driver: Option<String>,
    /// Defaults to interface 0 with bulk OUT 0x01 and bulk IN 0x81.
    interfaces: Option<Vec<FixtureInterface>>,
    /// IN packets queued at start.
    #[serde(default, rename = "in")]
    queued: Vec<FixtureIn>,
    #[serde(default)]
    responses: Vec<UsbRule>,
}

fn default_driver() -> Option<String> {
    Some("WINUSB".to_owned())
}

#[derive(Deserialize)]
struct FixtureInterface {
    number: u8,
    #[serde(default)]
    class: Option<u8>,
    #[serde(default)]
    endpoints: Vec<FixtureEndpointDesc>,
}

#[derive(Deserialize)]
struct FixtureEndpointDesc {
    address: Num,
    #[serde(default = "default_kind")]
    kind: String,
    #[serde(default)]
    max_packet_size: Option<u16>,
}

fn default_kind() -> String {
    "bulk".to_owned()
}

#[derive(Deserialize)]
struct FixtureIn {
    ep: Num,
    data: Hex,
}

#[derive(Deserialize)]
struct UsbRule {
    /// OUT endpoint to watch.
    ep: Num,
    prefix: Hex,
    reply_ep: Num,
    reply: Hex,
}

struct Backends {
    hid: Vec<Arc<dyn HidBackend>>,
    usb: Vec<Arc<dyn UsbBackend>>,
    i2c: Vec<Arc<dyn I2cBackend>>,
}

fn fixture_backends(f: Fixture) -> Result<Backends> {
    let hid = VirtualBackend::new();
    let usb = VirtualUsbBackend::new();
    for (i, ep) in f.endpoints.into_iter().enumerate() {
        match ep {
            FixtureEndpoint::Hid(h) => {
                let name = h.name.unwrap_or_else(|| format!("hid{i}"));
                let info = HidDeviceInfo {
                    path: h.path.unwrap_or_else(|| format!("virtual:{name}")),
                    vendor_id: h.vid.to("vid")?,
                    product_id: h.pid.to("pid")?,
                    usage_page: h
                        .usage_page
                        .map(|n| n.to("usage_page"))
                        .transpose()?
                        .unwrap_or(0xFF00),
                    usage: h.usage.map(|n| n.to("usage")).transpose()?.unwrap_or(1),
                    interface_number: h.interface.map_or(0, |n| n as i32),
                    serial_number: h.serial,
                    manufacturer: Some("zerorgb".to_owned()),
                    product: h.product.or(Some(name)),
                };
                let handle = hid.add_device_info(info);
                for input in h.inputs {
                    handle.push_input(input.0);
                }
                for (id, data) in h.feature_responses {
                    let id: u8 =
                        serde_json::from_value::<Num>(serde_json::Value::String(id.clone()))
                            .map_err(|e| anyhow!("{e}"))?
                            .to("feature report id")?;
                    handle.set_feature_response(id, data.0);
                }
                for rule in h.responses {
                    match rule.on.as_str() {
                        "write" => handle.respond_to_write(&rule.prefix.0, rule.reply.0),
                        "feature" => handle.respond_to_feature(&rule.prefix.0, rule.reply.0),
                        other => bail!("hid response rule: `on` must be \"write\" or \"feature\", got {other:?}"),
                    }
                }
            }
            FixtureEndpoint::Usb(u) => {
                let name = u.name.unwrap_or_else(|| format!("usb{i}"));
                let interfaces = match u.interfaces {
                    Some(list) => list
                        .into_iter()
                        .map(|fi| -> Result<UsbInterfaceInfo> {
                            let endpoints = fi
                                .endpoints
                                .into_iter()
                                .map(|e| -> Result<UsbEndpointInfo> {
                                    let kind = match e.kind.as_str() {
                                        "bulk" => UsbTransferKind::Bulk,
                                        "interrupt" => UsbTransferKind::Interrupt,
                                        other => bail!("endpoint kind must be \"bulk\" or \"interrupt\", got {other:?}"),
                                    };
                                    Ok(UsbEndpointInfo {
                                        address: e.address.to("endpoint address")?,
                                        kind,
                                        max_packet_size: e.max_packet_size.unwrap_or(64),
                                    })
                                })
                                .collect::<Result<Vec<_>>>()?;
                            Ok(UsbInterfaceInfo { number: fi.number, class: fi.class.unwrap_or(0xFF), subclass: 0, protocol: 0, endpoints })
                        })
                        .collect::<Result<Vec<_>>>()?,
                    None => zerorgb_transport::VirtualUsbSpec::new(&name, 0, 0).interfaces,
                };
                let info = UsbDeviceInfo {
                    path: u.path.unwrap_or_else(|| format!("virtual-usb:{name}")),
                    vendor_id: u.vid.to("vid")?,
                    product_id: u.pid.to("pid")?,
                    serial_number: u.serial,
                    manufacturer: Some("zerorgb".to_owned()),
                    product: u.product.or(Some(name)),
                    port_chain: u.port_chain,
                    driver: u.driver,
                    interfaces,
                };
                let handle = usb.add_device_info(info);
                for q in u.queued {
                    handle.push_in(q.ep.to("ep")?, q.data.0);
                }
                for r in u.responses {
                    handle.respond_to(
                        r.ep.to("ep")?,
                        &r.prefix.0,
                        r.reply_ep.to("reply_ep")?,
                        r.reply.0,
                    );
                }
            }
        }
    }
    Ok(Backends {
        hid: vec![Arc::new(hid)],
        usb: vec![Arc::new(usb)],
        i2c: Vec::new(),
    })
}

fn real_backends() -> Backends {
    let mut b = Backends {
        hid: Vec::new(),
        usb: Vec::new(),
        i2c: vec![Arc::new(NvapiI2cBackend::new())],
    };
    match HidApiBackend::new() {
        Ok(h) => b.hid.push(Arc::new(h)),
        Err(e) => println!("# hidapi unavailable: {e}"),
    }
    match NusbBackend::new() {
        Ok(u) => b.usb.push(Arc::new(u)),
        Err(e) => println!("# nusb unavailable: {e}"),
    }
    b
}

// ---------------------------------------------------------------------------------------
// IO logging wrappers
// ---------------------------------------------------------------------------------------

fn hexline(data: &[u8]) -> String {
    hex::encode(data)
}

struct LogHid {
    inner: Box<dyn HidDevice>,
    role: String,
}

impl HidDevice for LogHid {
    fn info(&self) -> &HidDeviceInfo {
        self.inner.info()
    }
    fn write(&mut self, data: &[u8]) -> zerorgb_core::Result<usize> {
        println!(
            "{} write report=0x{:02x} {}",
            self.role,
            data.first().copied().unwrap_or(0),
            hexline(data)
        );
        self.inner.write(data)
    }
    fn send_feature_report(&mut self, data: &[u8]) -> zerorgb_core::Result<()> {
        println!(
            "{} feature_set report=0x{:02x} {}",
            self.role,
            data.first().copied().unwrap_or(0),
            hexline(data)
        );
        self.inner.send_feature_report(data)
    }
    fn get_feature_report(&mut self, buf: &mut [u8]) -> zerorgb_core::Result<usize> {
        let id = buf.first().copied().unwrap_or(0);
        let n = self.inner.get_feature_report(buf)?;
        println!(
            "{} feature_get report=0x{id:02x} {}",
            self.role,
            hexline(&buf[..n.min(buf.len())])
        );
        Ok(n)
    }
    fn read_timeout(&mut self, buf: &mut [u8], timeout_ms: i32) -> zerorgb_core::Result<usize> {
        let n = self.inner.read_timeout(buf, timeout_ms)?;
        if n == 0 {
            println!("{} read (timeout)", self.role);
        } else {
            println!("{} read {}", self.role, hexline(&buf[..n.min(buf.len())]));
        }
        Ok(n)
    }
}

struct LogUsb {
    inner: Box<dyn UsbDevice>,
    role: String,
}

impl UsbDevice for LogUsb {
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
        println!("{} write ep=0x{endpoint:02x} {}", self.role, hexline(data));
        self.inner.write_endpoint(endpoint, data, timeout_ms)
    }
    fn read_endpoint(
        &mut self,
        endpoint: u8,
        buf: &mut [u8],
        timeout_ms: u32,
    ) -> zerorgb_core::Result<usize> {
        let n = self.inner.read_endpoint(endpoint, buf, timeout_ms)?;
        if n == 0 {
            println!("{} read ep=0x{endpoint:02x} (timeout)", self.role);
        } else {
            println!(
                "{} read ep=0x{endpoint:02x} {}",
                self.role,
                hexline(&buf[..n.min(buf.len())])
            );
        }
        Ok(n)
    }
}

struct LogI2c {
    inner: Box<dyn I2cDevice>,
    role: String,
}

fn reg_text(reg: Option<u8>) -> String {
    reg.map_or_else(|| "reg=-".to_owned(), |r| format!("reg=0x{r:02x}"))
}

impl I2cDevice for LogI2c {
    fn info(&self) -> &I2cBusInfo {
        self.inner.info()
    }
    fn address(&self) -> u8 {
        self.inner.address()
    }
    fn write(&mut self, reg: Option<u8>, data: &[u8]) -> zerorgb_core::Result<()> {
        println!(
            "{} i2c-write {} {}",
            self.role,
            reg_text(reg),
            hexline(data)
        );
        self.inner.write(reg, data)
    }
    fn read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> zerorgb_core::Result<()> {
        match self.inner.read(reg, buf) {
            Ok(()) => {
                println!("{} i2c-read {} {}", self.role, reg_text(reg), hexline(buf));
                Ok(())
            }
            Err(e) => {
                println!(
                    "{} i2c-read {} len={} failed: {e}",
                    self.role,
                    reg_text(reg),
                    buf.len()
                );
                Err(e)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Main flow
// ---------------------------------------------------------------------------------------

fn describe(info: &TransportInfo) -> String {
    match info {
        TransportInfo::I2c(b) => format!(
            "i2c path={} adapter={} port={} pci {:04x}:{:04x} subsystem {:04x}:{:04x}",
            b.path, b.adapter, b.port, b.vendor_id, b.product_id, b.subsystem_vendor_id, b.subsystem_product_id
        ),
        TransportInfo::Hid(h) => format!(
            "hid path={} {:04x}:{:04x} usage_page=0x{:04x} usage={} interface={} serial={:?} product={:?}",
            h.path, h.vendor_id, h.product_id, h.usage_page, h.usage, h.interface_number, h.serial_number, h.product
        ),
        TransportInfo::Usb(u) => {
            let ifaces: Vec<String> = u
                .interfaces
                .iter()
                .map(|i| {
                    let eps: Vec<String> = i.endpoints.iter().map(|e| format!("0x{:02x}", e.address)).collect();
                    format!("{}[class {:02x}; ep {}]", i.number, i.class, eps.join(","))
                })
                .collect();
            format!(
                "usb path={} {:04x}:{:04x} driver={} port_chain={:?} serial={:?} product={:?} interfaces=[{}]",
                u.path,
                u.vendor_id,
                u.product_id,
                u.driver.as_deref().unwrap_or("?"),
                u.port_chain,
                u.serial_number,
                u.product,
                ifaces.join(" ")
            )
        }
    }
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args = Args::parse();
    // Plugin `zrgb.log` output goes to stderr (RUST_LOG overrides).
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("zerorgb_plugin=info,warn")),
        )
        .init();
    let actions = args
        .actions
        .iter()
        .map(|a| parse_action(a))
        .collect::<Result<Vec<_>>>()?;
    let settings: DeviceSettings = args
        .settings
        .iter()
        .map(|s| parse_setting(s))
        .collect::<Result<_>>()?;

    let factory = PluginFactory::from_dir(&args.plugin_dir)
        .map_err(|e| anyhow!("cannot load plugin: {e}"))?;
    let manifest = factory.manifest().clone();
    println!(
        "# plugin {} {} (permissions {:?})",
        manifest.id, manifest.version, manifest.permissions
    );

    let backends = match (&args.fixture, args.real) {
        (Some(path), false) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            let fixture: Fixture = serde_json::from_str(&text)
                .with_context(|| format!("invalid fixture {}", path.display()))?;
            fixture_backends(fixture)?
        }
        _ => real_backends(),
    };

    // Enumerate everything; remember which backend listed which path.
    let mut all: Vec<TransportInfo> = Vec::new();
    for b in &backends.hid {
        match b.enumerate() {
            Ok(list) => all.extend(list.into_iter().map(TransportInfo::Hid)),
            Err(e) => println!("# {} enumerate failed: {e}", b.name()),
        }
    }
    for b in &backends.usb {
        match b.enumerate() {
            Ok(list) => all.extend(list.into_iter().map(TransportInfo::Usb)),
            Err(e) => println!("# {} enumerate failed: {e}", b.name()),
        }
    }
    for b in &backends.i2c {
        match b.enumerate() {
            Ok(list) => all.extend(list.into_iter().map(TransportInfo::I2c)),
            Err(e) => println!("# {} enumerate failed: {e}", b.name()),
        }
    }
    println!("# enumerated {} endpoint(s)", all.len());

    // Candidates: everything the plugin's rules could use.
    for info in &all {
        let role = if manifest.matches(info) {
            Some("match".to_owned())
        } else {
            manifest
                .companions
                .iter()
                .find(|c| c.matches(info))
                .map(|c| format!("companion:{}", c.role))
        };
        if let Some(role) = role {
            println!("# candidate [{role}] {}", describe(info));
        }
    }

    // Choose the first primary that yields a plan.
    let mut skipped_missing = Vec::new();
    let mut chosen = None;
    for info in &all {
        if args
            .primary
            .as_deref()
            .is_some_and(|p| !info.path().contains(p))
            || !factory.matches(info)
        {
            continue;
        }
        match factory.plan(info, &all) {
            Some(plan) => {
                chosen = Some(plan);
                break;
            }
            None => skipped_missing.push(info.path().to_owned()),
        }
    }
    let Some(plan) = chosen else {
        if skipped_missing.is_empty() {
            bail!("no endpoint matches the plugin's [[match]] rules (see candidates above)");
        }
        let roles: Vec<&str> = manifest.companion_roles();
        bail!(
            "{:?} match but required companion roles {roles:?} are not all available",
            skipped_missing
        );
    };
    let plan_text: Vec<String> = plan
        .endpoints
        .iter()
        .map(|e| match &e.info {
            TransportInfo::Usb(_) => format!(
                "{}={} (usb interface {})",
                e.role,
                e.info.path(),
                e.usb_interface
            ),
            TransportInfo::Hid(_) => format!("{}={}", e.role, e.info.path()),
            TransportInfo::I2c(_) => format!(
                "{}={} (i2c address 0x{:02x})",
                e.role,
                e.info.path(),
                e.i2c_address
            ),
        })
        .collect();
    println!("# plan: {}", plan_text.join(" "));

    // Open every planned endpoint, wrapped in IO logging. IO lines carry the role; when several
    // endpoints share a role (`multiple = true`) they are told apart as `<role>#1`, `<role>#2`, ...
    // in plan order.
    let mut opened = Vec::new();
    let mut seen_roles: HashMap<&str, usize> = HashMap::new();
    for planned in &plan.endpoints {
        let shared = plan
            .endpoints
            .iter()
            .filter(|e| e.role == planned.role)
            .count()
            > 1;
        let n = seen_roles.entry(planned.role.as_str()).or_default();
        *n += 1;
        let label = if shared {
            format!("{}#{n}", planned.role)
        } else {
            planned.role.clone()
        };
        let handle = match &planned.info {
            TransportInfo::Hid(info) => {
                let mut last_err = None;
                let mut found = None;
                for b in &backends.hid {
                    match b.open(info) {
                        Ok(d) => {
                            found = Some(d);
                            break;
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                let inner = found.ok_or_else(|| match last_err {
                    Some(e) => anyhow!("cannot open HID endpoint {}: {e}", info.path),
                    None => anyhow!("no HID backend available for {}", info.path),
                })?;
                TransportHandle::Hid(Box::new(LogHid { inner, role: label }))
            }
            TransportInfo::Usb(info) => {
                let mut last_err = None;
                let mut found = None;
                for b in &backends.usb {
                    match b.open(info, planned.usb_interface) {
                        Ok(d) => {
                            found = Some(d);
                            break;
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                let inner = found.ok_or_else(|| match last_err {
                    Some(e) => anyhow!("cannot open USB endpoint {}: {e}", info.path),
                    None => anyhow!("no USB backend available for {}", info.path),
                })?;
                TransportHandle::Usb(Box::new(LogUsb { inner, role: label }))
            }
            TransportInfo::I2c(info) => {
                let mut last_err = None;
                let mut found = None;
                for b in &backends.i2c {
                    match b.open(info, planned.i2c_address) {
                        Ok(d) => {
                            found = Some(d);
                            break;
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                let inner = found.ok_or_else(|| match last_err {
                    Some(e) => anyhow!("cannot open I2C endpoint {}: {e}", info.path),
                    None => anyhow!("no I2C backend available for {}", info.path),
                })?;
                TransportHandle::I2c(Box::new(LogI2c { inner, role: label }))
            }
        };
        opened.push(OpenedEndpoint {
            role: planned.role.clone(),
            info: planned.info.clone(),
            handle,
        });
    }
    println!(
        "# opened {} endpoint(s); role {PRIMARY_ROLE:?} is the primary",
        opened.len()
    );

    let mut driver = factory
        .create(opened, &settings)
        .map_err(|e| anyhow!("create failed: {e}"))?;
    let info = driver.info().clone();
    println!(
        "# device id={} name={:?} vendor={:?} max_fps={}",
        info.id, info.name, info.vendor, info.max_fps
    );
    for z in &info.zones {
        let fx: Vec<&str> = z.hardware_effects.iter().map(|e| e.id.as_str()).collect();
        println!(
            "# zone {} leds={} kind={:?} hardware_effects={fx:?}",
            z.id, z.led_count, z.kind
        );
    }
    for f in &info.fans {
        println!(
            "# fan {} rpm={} pump={} min={}% allow_zero={}",
            f.id, f.has_rpm, f.is_pump, f.min_percent, f.allow_zero
        );
    }
    for s in &info.sensors {
        println!("# sensor {} unit={:?}", s.id, s.unit);
    }
    for d in &info.displays {
        println!(
            "# display {} {}x{} shape={:?} format={} max_fps={} max_bytes={} brightness={} keepalive_ms={}",
            d.id,
            d.width,
            d.height,
            format!("{:?}", d.shape).to_lowercase(),
            format_name(d.format),
            d.max_fps,
            d.max_bytes.map_or("-".to_owned(), |v| v.to_string()),
            d.has_brightness,
            d.keepalive_ms.map_or("-".to_owned(), |v| v.to_string()),
        );
    }
    for s in &info.settings {
        let kind = match &s.kind {
            SettingKind::Bool => "bool".to_owned(),
            SettingKind::Int { min, max } => format!("int {min}..={max}"),
            SettingKind::Choice { options } => {
                format!(
                    "choice [{}]",
                    options
                        .iter()
                        .map(|o| o.value.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                )
            }
        };
        println!(
            "# setting {} {kind} default={}",
            s.key,
            serde_json::to_string(&s.default).unwrap_or_default()
        );
    }

    for (raw, action) in args.actions.iter().zip(&actions) {
        println!("# action {raw}");
        run_action(driver.as_mut(), action).with_context(|| format!("action {raw:?} failed"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_parse() {
        assert_eq!(
            parse_action("static:strip:#ff0000").unwrap(),
            Action::Static {
                zone: "strip".into(),
                color: Rgb::new(255, 0, 0)
            }
        );
        assert_eq!(
            parse_action("effect:z:hw:rainbow:40").unwrap(),
            Action::Effect {
                zone: "z".into(),
                id: "hw:rainbow".into(),
                speed: Some(40)
            }
        );
        assert_eq!(
            parse_action("effect:z:hw:rainbow").unwrap(),
            Action::Effect {
                zone: "z".into(),
                id: "hw:rainbow".into(),
                speed: None
            }
        );
        assert_eq!(
            parse_action("effect:z:breathing:5").unwrap(),
            Action::Effect {
                zone: "z".into(),
                id: "breathing".into(),
                speed: Some(5)
            }
        );
        assert_eq!(
            parse_action("fan:g1:40").unwrap(),
            Action::Fan {
                channel: "g1".into(),
                percent: 40
            }
        );
        assert_eq!(parse_action("rpm").unwrap(), Action::Rpm);
        assert!(parse_action("off").is_err());
        assert!(parse_action("static:z:red").is_err());
        assert!(parse_action("bogus").is_err());
    }

    #[test]
    fn image_and_setting_args_parse() {
        let img = |a: &str| match parse_action(a).unwrap() {
            Action::Image {
                display,
                path,
                fit,
                rotation,
            } => (display, path, fit, rotation),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            img("image:lcd:a.png"),
            ("lcd".into(), "a.png".into(), FitMode::Cover, 0)
        );
        assert_eq!(
            img("image:lcd:a.png:contain"),
            ("lcd".into(), "a.png".into(), FitMode::Contain, 0)
        );
        assert_eq!(
            img("image:lcd:a.png:stretch:270"),
            ("lcd".into(), "a.png".into(), FitMode::Stretch, 270)
        );
        // Windows paths contain colons.
        assert_eq!(
            img(r"image:lcd:C:pics.png"),
            ("lcd".into(), r"C:pics.png".into(), FitMode::Cover, 0)
        );
        assert_eq!(
            img(r"image:lcd:C:pics.png:cover:90"),
            ("lcd".into(), r"C:pics.png".into(), FitMode::Cover, 90)
        );
        assert_eq!(
            parse_action("brightness:lcd:70").unwrap(),
            Action::Brightness {
                display: "lcd".into(),
                percent: 70
            }
        );
        assert!(parse_action("brightness:lcd:high").is_err());

        assert_eq!(
            parse_setting("n=60").unwrap(),
            ("n".into(), SettingValue::Int(60))
        );
        assert_eq!(parse_setting("f=true").unwrap().1, SettingValue::Bool(true));
        assert_eq!(
            parse_setting("side=left").unwrap().1,
            SettingValue::Text("left".into())
        );
        assert_eq!(
            parse_setting("c=\"1\"").unwrap().1,
            SettingValue::Text("1".into())
        );
        assert!(parse_setting("novalue").is_err());
    }

    #[test]
    fn fixture_numbers_and_hex() {
        let f: Fixture = serde_json::from_str(
            r#"{"endpoints":[{"transport":"usb","vid":"0x0416","pid":32832,"in":[{"ep":"0x81","data":"01 02:03"}]}]}"#,
        )
        .unwrap();
        let FixtureEndpoint::Usb(u) = &f.endpoints[0] else {
            panic!()
        };
        assert_eq!((u.vid.0, u.pid.0), (0x416, 32832));
        assert_eq!(u.queued[0].data.0, vec![1, 2, 3]);
    }
}
