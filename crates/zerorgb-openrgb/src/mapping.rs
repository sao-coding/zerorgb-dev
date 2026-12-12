//! zerorgb device <-> OpenRGB `RGBController` mapping.

use crate::protocol::*;
use std::collections::HashMap;
use zerorgb_api::ZoneState;
use zerorgb_core::device::{DeviceInfo, ZoneInfo, ZoneKind};
use zerorgb_core::lighting::{EffectDescriptor, EffectParams, LightingMode};
use zerorgb_core::Rgb;

/// Most LEDs a controller can carry (the LED and color counts are `u16` on the wire).
pub const MAX_LEDS: usize = u16::MAX as usize;

/// What one OpenRGB mode does when selected.
#[derive(Debug, Clone, PartialEq)]
pub enum ModeKind {
    /// Mode 0: per-LED colors streamed by the client.
    Direct,
    Off,
    Static,
    Effect(EffectDescriptor),
}

impl ModeKind {
    pub fn name(&self) -> &str {
        match self {
            Self::Direct => "Direct",
            Self::Off => "Off",
            Self::Static => "Static",
            Self::Effect(d) => &d.name,
        }
    }
}

/// Modes every controller offers: Direct first, then Off, Static and the built-in effects.
pub fn mode_kinds(effects: &[EffectDescriptor]) -> Vec<ModeKind> {
    let mut v = vec![ModeKind::Direct, ModeKind::Off, ModeKind::Static];
    v.extend(
        effects
            .iter()
            .filter(|e| e.id != "static")
            .cloned()
            .map(ModeKind::Effect),
    );
    v
}

pub fn lighting_zones(info: &DeviceInfo) -> Vec<&ZoneInfo> {
    info.zones.iter().filter(|z| z.led_count > 0).collect()
}

pub fn has_lighting(info: &DeviceInfo) -> bool {
    info.zones.iter().any(|z| z.led_count > 0)
}

/// Best matching OpenRGB device type from names (zerorgb has no device class of its own).
pub fn device_type_for(info: &DeviceInfo) -> u32 {
    let hay = format!("{} {} {}", info.name, info.vendor, info.plugin_id).to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| hay.contains(w));
    if info.vendor == "MQTT" || has(&["mqtt"]) {
        device_type::LIGHT
    } else if has(&["dram", "dimm", "memory", "ddr4", "ddr5", "ram "])
        || info.plugin_id.contains("ram")
    {
        device_type::DRAM
    } else if has(&["motherboard", "mainboard", "mobo"]) {
        device_type::MOTHERBOARD
    } else if has(&["geforce", "radeon", "rtx", "gpu", "graphics"]) {
        device_type::GPU
    } else if has(&["keyboard"]) {
        device_type::KEYBOARD
    } else if has(&["mouse"]) {
        device_type::MOUSE
    } else if has(&["strip", "ledstrip", "led strip"]) {
        device_type::LEDSTRIP
    } else if !info.fans.is_empty()
        || has(&["fan", "cooler", "aio", "pump", "hub", "infinity", "uni "])
    {
        // OpenRGB has no fan class; fans and pumps are coolers.
        device_type::COOLER
    } else {
        device_type::UNKNOWN_COMPAT
    }
}

/// One mode table entry in its default state.
pub fn default_mode(kind: &ModeKind, value: u32) -> Mode {
    let mut m = Mode {
        name: kind.name().to_owned(),
        value,
        flags: mode_flag::MANUAL_SAVE,
        ..Default::default()
    };
    match kind {
        ModeKind::Direct => {
            m.flags |= mode_flag::HAS_PER_LED_COLOR;
            m.color_mode = color_mode::PER_LED;
        }
        ModeKind::Off => {}
        ModeKind::Static => {
            m.flags |= mode_flag::HAS_MODE_SPECIFIC_COLOR;
            m.colors_min = 1;
            m.colors_max = 1;
            m.color_mode = color_mode::MODE_SPECIFIC;
            m.colors = vec![rgb_to_u32(Rgb::WHITE)];
        }
        ModeKind::Effect(d) => {
            m.flags |= mode_flag::HAS_BRIGHTNESS;
            m.brightness_min = 0;
            m.brightness_max = 100;
            m.brightness = 100;
            if d.uses_speed {
                m.flags |= mode_flag::HAS_SPEED;
                m.speed_min = 0;
                m.speed_max = 100;
                m.speed = 50;
            }
            if matches!(d.id.as_str(), "rainbow_wave" | "gradient_wave" | "comet") {
                m.flags |= mode_flag::HAS_DIRECTION_LR;
                m.direction = DIRECTION_LEFT;
            }
            if d.color_count > 0 {
                m.flags |= mode_flag::HAS_MODE_SPECIFIC_COLOR;
                m.colors_min = u32::from(d.color_count);
                m.colors_max = u32::from(d.color_count);
                m.color_mode = color_mode::MODE_SPECIFIC;
                m.colors = vec![rgb_to_u32(Rgb::WHITE); usize::from(d.color_count)];
            } else {
                m.color_mode = color_mode::NONE;
            }
        }
    }
    m
}

/// Index of the mode that matches the effective lighting of a zone, with its current values.
fn active_mode(kinds: &[ModeKind], state: &ZoneState) -> Option<(usize, Mode)> {
    match &state.mode {
        LightingMode::Direct { .. } => Some((0, default_mode(&kinds[0], 0))),
        LightingMode::Off => Some((1, default_mode(&kinds[1], 1))),
        LightingMode::Static { color } => {
            let mut m = default_mode(&kinds[2], 2);
            m.colors = vec![rgb_to_u32(*color)];
            Some((2, m))
        }
        LightingMode::Effect { effect, params } => {
            if effect == "static" {
                let mut m = default_mode(&kinds[2], 2);
                if let Some(c) = params.colors.first() {
                    m.colors = vec![rgb_to_u32(*c)];
                }
                return Some((2, m));
            }
            let (i, kind) = kinds
                .iter()
                .enumerate()
                .find(|(_, k)| matches!(k, ModeKind::Effect(d) if &d.id == effect))?;
            let mut m = default_mode(kind, i as u32);
            if m.flags & mode_flag::HAS_SPEED != 0 {
                m.speed = u32::from(params.speed.min(100));
            }
            m.brightness = u32::from(params.brightness.min(100));
            if m.flags & mode_flag::HAS_DIRECTION_LR != 0 && params.reverse {
                m.direction = DIRECTION_RIGHT;
            }
            if m.colors_max > 0 && !params.colors.is_empty() {
                m.colors = params
                    .colors
                    .iter()
                    .take(m.colors_max as usize)
                    .map(|c| rgb_to_u32(*c))
                    .collect();
            }
            Some((i, m))
        }
    }
}

fn zone_to_openrgb(z: &ZoneInfo) -> Zone {
    let n = z.led_count.min(MAX_LEDS as u32);
    let (kind, matrix) = match z.kind {
        ZoneKind::Single => (zone_type::SINGLE, None),
        ZoneKind::Matrix { width, height } if width.checked_mul(height) == Some(n) && n > 0 => (
            zone_type::MATRIX,
            Some(MatrixMap {
                height,
                width,
                map: (0..n).collect(),
            }),
        ),
        _ => (zone_type::LINEAR, None),
    };
    Zone {
        name: z.name.clone(),
        kind,
        leds_min: n,
        leds_max: n,
        leds_count: n,
        matrix,
    }
}

/// Total LEDs over the lighting zones (capped at [`MAX_LEDS`]).
pub fn total_leds(info: &DeviceInfo) -> usize {
    lighting_zones(info)
        .iter()
        .map(|z| z.led_count as usize)
        .sum::<usize>()
        .min(MAX_LEDS)
}

/// Build the controller description. `colors` is the controller's shared color buffer.
pub fn build_controller(
    info: &DeviceInfo,
    lighting: &HashMap<String, ZoneState>,
    kinds: &[ModeKind],
    colors: &[u32],
) -> Controller {
    let zones_info = lighting_zones(info);
    let mut modes: Vec<Mode> = kinds
        .iter()
        .enumerate()
        .map(|(i, k)| default_mode(k, i as u32))
        .collect();
    let mut active = 0;
    if let Some((i, m)) = zones_info
        .first()
        .and_then(|z| lighting.get(&z.id))
        .and_then(|s| active_mode(kinds, s))
    {
        active = i;
        modes[i] = m;
    }
    let mut zones = Vec::new();
    let mut leds = Vec::new();
    let mut remaining = MAX_LEDS;
    for z in zones_info {
        let oz = zone_to_openrgb(z);
        let n = (oz.leds_count as usize).min(remaining);
        remaining -= n;
        for i in 0..n {
            let name = if z.led_count == 1 {
                z.name.clone()
            } else {
                format!("{} {}", z.name, i + 1)
            };
            leds.push(Led {
                name,
                value: leds.len() as u32,
            });
        }
        zones.push(Zone {
            leds_min: n as u32,
            leds_max: n as u32,
            leds_count: n as u32,
            ..oz
        });
    }
    let mut buf = colors.to_vec();
    buf.resize(leds.len(), 0);
    Controller {
        kind: device_type_for(info),
        name: info.name.clone(),
        vendor: info.vendor.clone(),
        description: info.name.clone(),
        version: String::new(),
        serial: info.id.as_str().to_owned(),
        location: format!("zerorgb:{}", info.id),
        active_mode: active as i32,
        modes,
        zones,
        leds,
        colors: buf,
    }
}

/// Initial color buffer from the effective lighting (static colors and direct frames).
pub fn initial_colors(info: &DeviceInfo, lighting: &HashMap<String, ZoneState>) -> Vec<u32> {
    let mut out = Vec::new();
    for z in lighting_zones(info) {
        let n = z.led_count as usize;
        let start = out.len();
        out.resize(start + n, 0);
        match lighting.get(&z.id).map(|s| &s.mode) {
            Some(LightingMode::Static { color }) => out[start..].fill(rgb_to_u32(*color)),
            Some(LightingMode::Direct { colors }) => {
                for (o, c) in out[start..].iter_mut().zip(colors) {
                    *o = rgb_to_u32(*c);
                }
            }
            _ => {}
        }
    }
    out.truncate(MAX_LEDS);
    out.resize(total_leds(info), 0);
    out
}

/// Lighting a (non-Direct) OpenRGB mode stands for. `version` < 3 clients send no brightness.
pub fn mode_to_lighting(kind: &ModeKind, mode: &Mode, version: u32) -> Option<LightingMode> {
    match kind {
        ModeKind::Direct => None,
        ModeKind::Off => Some(LightingMode::Off),
        ModeKind::Static => Some(LightingMode::Static {
            color: mode.colors.first().map_or(Rgb::WHITE, |c| u32_to_rgb(*c)),
        }),
        ModeKind::Effect(d) => {
            let defaults = EffectParams::default();
            let mut colors: Vec<Rgb> = mode
                .colors
                .iter()
                .take(usize::from(d.color_count))
                .map(|c| u32_to_rgb(*c))
                .collect();
            if let Some(last) = colors.last().copied() {
                colors.resize(usize::from(d.color_count), last);
            }
            Some(LightingMode::Effect {
                effect: d.id.clone(),
                params: EffectParams {
                    speed: if d.uses_speed {
                        mode.speed.min(100) as u8
                    } else {
                        defaults.speed
                    },
                    brightness: if version >= 3 {
                        mode.brightness.min(100) as u8
                    } else {
                        defaults.brightness
                    },
                    colors,
                    reverse: mode.flags & mode_flag::HAS_DIRECTION_LR != 0
                        && mode.direction == DIRECTION_RIGHT,
                },
            })
        }
    }
}

/// Per-zone slices of a controller color buffer: `(zone id, first LED, LED count)`.
pub fn zone_ranges(info: &DeviceInfo) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for z in lighting_zones(info) {
        let n = (z.led_count as usize).min(MAX_LEDS.saturating_sub(start));
        out.push((z.id.clone(), start, n));
        start += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub fn info() -> DeviceInfo {
        serde_json::from_value(json!({
            "id": "p/x", "name": "Test Strip", "vendor": "ACME", "plugin_id": "p",
            "zones": [
                {"id": "a", "name": "Ch A", "led_count": 3},
                {"id": "none", "name": "Empty", "led_count": 0},
                {"id": "b", "name": "Ring", "led_count": 1, "kind": {"type": "single"}},
                {"id": "m", "name": "Grid", "led_count": 4, "kind": {"type": "matrix", "width": 2, "height": 2}}
            ]
        }))
        .unwrap()
    }

    fn effects() -> Vec<EffectDescriptor> {
        let d = |id: &str, name: &str, c: u8, s: bool| EffectDescriptor {
            id: id.into(),
            name: name.into(),
            color_count: c,
            uses_speed: s,
        };
        vec![
            d("static", "Static", 1, false),
            d("breathing", "Breathing", 1, true),
            d("rainbow_wave", "Rainbow Wave", 0, true),
        ]
    }

    #[test]
    fn controller_layout() {
        let kinds = mode_kinds(&effects());
        assert_eq!(
            kinds.iter().map(|k| k.name()).collect::<Vec<_>>(),
            ["Direct", "Off", "Static", "Breathing", "Rainbow Wave"]
        );
        let c = build_controller(&info(), &HashMap::new(), &kinds, &[]);
        assert_eq!(c.zones.len(), 3, "zones without LEDs are hidden");
        assert_eq!(c.leds.len(), 8);
        assert_eq!(c.colors.len(), 8);
        assert_eq!(c.leds[0].name, "Ch A 1");
        assert_eq!(c.leds[3].name, "Ring");
        assert_eq!(c.zones[1].kind, zone_type::SINGLE);
        assert_eq!(c.zones[2].kind, zone_type::MATRIX);
        assert_eq!(c.zones[2].matrix.as_ref().unwrap().map, vec![0, 1, 2, 3]);
        assert_eq!(c.modes[0].name, "Direct");
        assert_eq!(
            c.modes[0].flags & mode_flag::HAS_PER_LED_COLOR,
            mode_flag::HAS_PER_LED_COLOR
        );
        assert_eq!(c.serial, "p/x");
        assert_eq!(c.active_mode, 0);
        // serializes at every version
        for v in 0..=4 {
            let b = serialize_controller(&c, v);
            assert!(parse_controller(&b, v).is_ok());
        }
    }

    #[test]
    fn active_mode_follows_lighting() {
        let kinds = mode_kinds(&effects());
        let mut l = HashMap::new();
        let zs = |mode| ZoneState {
            mode,
            overridden: false,
            uncorrectable: false,
        };
        l.insert(
            "a".to_string(),
            zs(LightingMode::Effect {
                effect: "breathing".into(),
                params: EffectParams {
                    speed: 70,
                    brightness: 40,
                    colors: vec![Rgb::new(1, 2, 3)],
                    reverse: false,
                },
            }),
        );
        let c = build_controller(&info(), &l, &kinds, &[]);
        assert_eq!(c.active_mode, 3);
        let m = &c.modes[3];
        assert_eq!(
            (m.speed, m.brightness, m.colors.clone()),
            (70, 40, vec![0x0003_0201])
        );
        l.insert(
            "a".to_string(),
            zs(LightingMode::Static {
                color: Rgb::new(9, 0, 0),
            }),
        );
        assert_eq!(build_controller(&info(), &l, &kinds, &[]).active_mode, 2);
        l.insert(
            "a".to_string(),
            zs(LightingMode::Effect {
                effect: "hw:wild".into(),
                params: Default::default(),
            }),
        );
        assert_eq!(
            build_controller(&info(), &l, &kinds, &[]).active_mode,
            0,
            "unknown effects fall back to Direct"
        );
    }

    #[test]
    fn mode_conversion() {
        let kinds = mode_kinds(&effects());
        let mut m = default_mode(&kinds[3], 3);
        m.speed = 250;
        m.brightness = 30;
        m.colors = vec![0x0000_00ff];
        let got = mode_to_lighting(&kinds[3], &m, 4).unwrap();
        assert_eq!(
            got,
            LightingMode::Effect {
                effect: "breathing".into(),
                params: EffectParams {
                    speed: 100,
                    brightness: 30,
                    colors: vec![Rgb::new(255, 0, 0)],
                    reverse: false
                },
            }
        );
        // clients older than 3 never send brightness: keep it at 100
        let LightingMode::Effect { params, .. } = mode_to_lighting(&kinds[3], &m, 2).unwrap()
        else {
            panic!()
        };
        assert_eq!(params.brightness, 100);
        assert_eq!(mode_to_lighting(&kinds[1], &m, 4), Some(LightingMode::Off));
        assert_eq!(mode_to_lighting(&kinds[0], &m, 4), None);
        let st = Mode {
            colors: vec![0x0010_0000],
            ..default_mode(&kinds[2], 2)
        };
        assert_eq!(
            mode_to_lighting(&kinds[2], &st, 4),
            Some(LightingMode::Static {
                color: Rgb::new(0, 0, 16)
            })
        );
    }

    #[test]
    fn device_types() {
        let mk = |name: &str, vendor: &str, plugin: &str| -> DeviceInfo {
            serde_json::from_value(
                json!({"id": "p/x", "name": name, "vendor": vendor, "plugin_id": plugin}),
            )
            .unwrap()
        };
        assert_eq!(
            device_type_for(&mk("Lamp", "MQTT", "zerorgb.mqtt")),
            device_type::LIGHT
        );
        assert_eq!(
            device_type_for(&mk("Trident Z5 DDR5", "G.Skill", "x")),
            device_type::DRAM
        );
        assert_eq!(
            device_type_for(&mk("ROG Strix mainboard", "ASUS", "x")),
            device_type::MOTHERBOARD
        );
        assert_eq!(
            device_type_for(&mk("UNI HUB SL", "Lian Li", "x")),
            device_type::COOLER
        );
        assert_eq!(
            device_type_for(&mk("RTX 4090", "NVIDIA", "x")),
            device_type::GPU
        );
        assert_eq!(
            device_type_for(&mk("Thing", "Who", "x")),
            device_type::UNKNOWN_COMPAT
        );
    }

    #[test]
    fn initial_colors_and_ranges() {
        let mut l = HashMap::new();
        l.insert(
            "a".into(),
            ZoneState {
                mode: LightingMode::Static {
                    color: Rgb::new(1, 0, 0),
                },
                overridden: false,
                uncorrectable: false,
            },
        );
        l.insert(
            "b".into(),
            ZoneState {
                mode: LightingMode::Direct {
                    colors: vec![Rgb::new(0, 2, 0)],
                },
                overridden: true,
                uncorrectable: false,
            },
        );
        let c = initial_colors(&info(), &l);
        assert_eq!(c, vec![1, 1, 1, 0x200, 0, 0, 0, 0]);
        assert_eq!(
            zone_ranges(&info()),
            vec![("a".into(), 0, 3), ("b".into(), 3, 1), ("m".into(), 4, 4)]
        );
    }
}
