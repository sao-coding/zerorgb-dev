use serde::Deserialize;
use serde_json::json;
use zerorgb_core::Rgb;

use crate::config::{MqttLightConfig, MqttLightPreset};
use crate::rate_limit::LightOutput;

pub const DEFAULT_GENERIC_TEMPLATE: &str = r#"{"r":{r},"g":{g},"b":{b},"brightness":{brightness}}"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundMqttMessage {
    pub topic: String,
    pub payload: Vec<u8>,
}

/// Normalize `(r, g, b)` into `(brightness 0..=255, full-saturation rgb)` so protocols with
/// separate `brightness` and `color` (like Zigbee2MQTT/HA JSON and WLED) both dim accurately
/// and yield the exact color when multiplied (`color * brightness / 255`).
fn split_brightness_rgb(c: Rgb) -> (u8, Rgb) {
    let max_c = c.r.max(c.g).max(c.b);
    if max_c == 0 {
        return (0, Rgb::BLACK);
    }
    if max_c == 255 {
        return (255, c);
    }
    let scale =
        |v: u8| ((u16::from(v) * 255 + u16::from(max_c) / 2) / u16::from(max_c)).min(255) as u8;
    (max_c, Rgb::new(scale(c.r), scale(c.g), scale(c.b)))
}

/// Derive Tasmota topic prefix (e.g. `cmnd/desk/Color` -> `cmnd/desk`).
pub fn tasmota_prefix(command_topic: &str) -> &str {
    let trimmed = command_topic.trim().trim_end_matches('/');
    if let Some((prefix, last)) = trimmed.rsplit_once('/') {
        let lower = last.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "color" | "color2" | "dimmer" | "power" | "power1"
        ) {
            return prefix;
        }
    }
    trimmed
}

/// Encode a `LightOutput` for an external MQTT light according to its preset.
pub fn encode_light_command(
    cfg: &MqttLightConfig,
    output: LightOutput,
    was_off: bool,
) -> Vec<OutboundMqttMessage> {
    match cfg.preset {
        MqttLightPreset::HaJson => {
            let body = match output {
                LightOutput::Off => json!({ "state": "OFF" }),
                LightOutput::On(c) => {
                    let (bri, nc) = split_brightness_rgb(c);
                    let scale = u32::from(cfg.effective_brightness_scale());
                    let bri = (u32::from(bri) * scale + 127) / 255;
                    json!({
                        "state": "ON",
                        "brightness": bri,
                        "color": { "r": nc.r, "g": nc.g, "b": nc.b },
                    })
                }
            };
            vec![OutboundMqttMessage {
                topic: cfg.command_topic.clone(),
                payload: body.to_string().into_bytes(),
            }]
        }
        MqttLightPreset::Wled => {
            let body = match output {
                LightOutput::Off => json!({ "on": false }),
                LightOutput::On(c) => {
                    let (bri, nc) = split_brightness_rgb(c);
                    json!({
                        "on": true,
                        "bri": bri,
                        "seg": [{ "col": [[nc.r, nc.g, nc.b]] }],
                    })
                }
            };
            vec![OutboundMqttMessage {
                topic: cfg.command_topic.clone(),
                payload: body.to_string().into_bytes(),
            }]
        }
        MqttLightPreset::Tasmota => {
            let prefix = tasmota_prefix(&cfg.command_topic);
            match output {
                LightOutput::Off => vec![OutboundMqttMessage {
                    topic: format!("{prefix}/Power"),
                    payload: b"OFF".to_vec(),
                }],
                LightOutput::On(c) => {
                    let mut msgs = Vec::with_capacity(2);
                    if was_off {
                        msgs.push(OutboundMqttMessage {
                            topic: format!("{prefix}/Power"),
                            payload: b"ON".to_vec(),
                        });
                    }
                    msgs.push(OutboundMqttMessage {
                        topic: format!("{prefix}/Color"),
                        payload: c.to_hex().into_bytes(),
                    });
                    msgs
                }
            }
        }
        MqttLightPreset::GenericTemplate => {
            let tpl = cfg
                .payload_template
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_GENERIC_TEMPLATE);
            let (r, g, b, bri, state) = match output {
                LightOutput::Off => (0, 0, 0, 0, "OFF"),
                LightOutput::On(c) => (c.r, c.g, c.b, c.r.max(c.g).max(c.b), "ON"),
            };
            let bri_pct = ((u16::from(bri) * 100 + 127) / 255) as u8;
            let hex = Rgb::new(r, g, b).to_hex();
            let rendered = tpl
                .replace("{r}", &r.to_string())
                .replace("{g}", &g.to_string())
                .replace("{b}", &b.to_string())
                .replace("{brightness_pct}", &bri_pct.to_string())
                .replace("{brightness}", &bri.to_string())
                .replace("{hex}", &hex)
                .replace("{state}", state);
            vec![OutboundMqttMessage {
                topic: cfg.command_topic.clone(),
                payload: rendered.into_bytes(),
            }]
        }
    }
}

#[derive(Debug, Deserialize)]
struct HaStateColor {
    r: Option<u8>,
    g: Option<u8>,
    b: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct HaStatePayload {
    state: Option<String>,
    brightness: Option<u32>,
    color: Option<HaStateColor>,
    #[serde(alias = "fx")]
    effect: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WledSeg {
    col: Option<Vec<Vec<u8>>>,
}

#[derive(Debug, Deserialize)]
struct WledStatePayload {
    on: Option<bool>,
    bri: Option<u8>,
    seg: Option<Vec<WledSeg>>,
}

#[derive(Debug, Deserialize)]
struct TasmotaStatePayload {
    #[serde(alias = "POWER", alias = "POWER1", alias = "power")]
    power: Option<String>,
    #[serde(alias = "Color", alias = "color")]
    color: Option<String>,
    #[serde(alias = "Dimmer", alias = "dimmer")]
    dimmer: Option<u8>,
}

fn parse_on_off(s: &str) -> Option<bool> {
    match s.trim().to_ascii_uppercase().as_str() {
        "ON" | "TRUE" | "1" => Some(true),
        "OFF" | "FALSE" | "0" => Some(false),
        _ => None,
    }
}

fn parse_color_string(s: &str) -> Option<Rgb> {
    let s = s.trim();
    if let Some(rgb) = Rgb::from_hex(s) {
        return Some(rgb);
    }
    // Tasmota can report "255,128,0" or "FF008000" (RGBW/RGBWW -> first 6 hex chars)
    if s.len() >= 6 && s.chars().take(6).all(|c| c.is_ascii_hexdigit()) && !s.contains(',') {
        return Rgb::from_hex(&s[..6]);
    }
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() >= 3 {
        let r = parts[0].trim().parse::<u8>().ok()?;
        let g = parts[1].trim().parse::<u8>().ok()?;
        let b = parts[2].trim().parse::<u8>().ok()?;
        return Some(Rgb::new(r, g, b));
    }
    None
}

fn apply_brightness(c: Rgb, brightness_255: Option<u8>) -> Rgb {
    match brightness_255 {
        Some(bri) if bri < 255 => c.scale(f32::from(bri) / 255.0),
        _ => c,
    }
}

/// Encode "run the device's own effect `name`" (HA JSON schema only; other presets have no
/// generic effect protocol and return nothing).
pub fn encode_effect_command(cfg: &MqttLightConfig, effect: &str) -> Vec<OutboundMqttMessage> {
    match cfg.preset {
        MqttLightPreset::HaJson => vec![OutboundMqttMessage {
            topic: cfg.command_topic.clone(),
            payload: json!({ "state": "ON", "effect": effect })
                .to_string()
                .into_bytes(),
        }],
        _ => Vec::new(),
    }
}

/// A decoded state report: the colour/on-off output plus whether the device reported a colour
/// and which device effect (if any) is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightReport {
    pub output: LightOutput,
    /// The payload carried an explicit colour (otherwise `output` colour is a white placeholder).
    pub has_color: bool,
    /// Running device effect; `None` for absent / empty / `none` / `null`.
    pub effect: Option<String>,
}

/// Decode a state message including the reported device effect.
pub fn decode_light_report(cfg: &MqttLightConfig, payload: &[u8]) -> Option<LightReport> {
    let output = decode_light_state_for(cfg, payload)?;
    let mut report = LightReport {
        output,
        has_color: true,
        effect: None,
    };
    if cfg.preset == MqttLightPreset::HaJson {
        if let Some(text) = std::str::from_utf8(payload).ok().map(str::trim) {
            if let Ok(p) = serde_json::from_str::<HaStatePayload>(text) {
                report.has_color = p
                    .color
                    .as_ref()
                    .is_some_and(|c| c.r.is_some() && c.g.is_some() && c.b.is_some());
                report.effect = p.effect.map(|e| e.trim().to_owned()).filter(|e| {
                    !e.is_empty()
                        && !e.eq_ignore_ascii_case("none")
                        && !e.eq_ignore_ascii_case("null")
                });
            }
        }
    }
    Some(report)
}

/// Decode a state message honoring the light's `brightness_scale`.
pub fn decode_light_state_for(cfg: &MqttLightConfig, payload: &[u8]) -> Option<LightOutput> {
    decode_light_state_scaled(cfg.preset, payload, cfg.effective_brightness_scale())
}

/// Decode an incoming `state_topic` message for an external MQTT light.
pub fn decode_light_state(preset: MqttLightPreset, payload: &[u8]) -> Option<LightOutput> {
    decode_light_state_scaled(preset, payload, 255)
}

fn decode_light_state_scaled(
    preset: MqttLightPreset,
    payload: &[u8],
    bri_scale: u16,
) -> Option<LightOutput> {
    let text = std::str::from_utf8(payload).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    match preset {
        MqttLightPreset::HaJson => {
            if let Ok(p) = serde_json::from_str::<HaStatePayload>(text) {
                if let Some(st) = p.state.as_deref().and_then(parse_on_off) {
                    if !st {
                        return Some(LightOutput::Off);
                    }
                }
                let base_rgb = p
                    .color
                    .and_then(|c| Some(Rgb::new(c.r?, c.g?, c.b?)))
                    .unwrap_or(Rgb::WHITE);
                if p.state.is_some() || p.brightness.is_some() {
                    let bri255 = p.brightness.map(|b| {
                        let scale = u32::from(bri_scale.max(1));
                        ((b * 255 + scale / 2) / scale).min(255) as u8
                    });
                    return Some(LightOutput::On(apply_brightness(base_rgb, bri255)));
                }
            }
            parse_on_off(text).map(|on| {
                if on {
                    LightOutput::On(Rgb::WHITE)
                } else {
                    LightOutput::Off
                }
            })
        }
        MqttLightPreset::Wled => {
            if let Ok(p) = serde_json::from_str::<WledStatePayload>(text) {
                if p.on == Some(false) {
                    return Some(LightOutput::Off);
                }
                let col = p
                    .seg
                    .as_ref()
                    .and_then(|segs| segs.first())
                    .and_then(|s| s.col.as_ref())
                    .and_then(|cols| cols.first())
                    .filter(|c| c.len() >= 3)
                    .map(|c| Rgb::new(c[0], c[1], c[2]))
                    .unwrap_or(Rgb::WHITE);
                if p.on.is_some() || p.bri.is_some() || p.seg.is_some() {
                    return Some(LightOutput::On(apply_brightness(col, p.bri)));
                }
            }
            if let Some(on) = parse_on_off(text) {
                return Some(if on {
                    LightOutput::On(Rgb::WHITE)
                } else {
                    LightOutput::Off
                });
            }
            if let Some(rgb) = Rgb::from_hex(text) {
                return Some(LightOutput::On(rgb));
            }
            if let Ok(bri) = text.parse::<u8>() {
                return Some(if bri == 0 {
                    LightOutput::Off
                } else {
                    LightOutput::On(Rgb::WHITE.scale(f32::from(bri) / 255.0))
                });
            }
            None
        }
        MqttLightPreset::Tasmota => {
            if let Ok(p) = serde_json::from_str::<TasmotaStatePayload>(text) {
                if let Some(pw) = p.power.as_deref().and_then(parse_on_off) {
                    if !pw {
                        return Some(LightOutput::Off);
                    }
                }
                if let Some(col_str) = p.color.as_deref() {
                    if let Some(rgb) = parse_color_string(col_str) {
                        // In Tasmota RESULT JSON, `Color` already reflects `Dimmer` scaling.
                        return Some(LightOutput::On(rgb));
                    }
                }
                if let Some(dim) = p.dimmer {
                    if dim == 0 {
                        return Some(LightOutput::Off);
                    }
                    return Some(LightOutput::On(
                        Rgb::WHITE.scale(f32::from(dim.min(100)) / 100.0),
                    ));
                }
                if p.power.is_some() {
                    return Some(LightOutput::On(Rgb::WHITE));
                }
            }
            if let Some(on) = parse_on_off(text) {
                return Some(if on {
                    LightOutput::On(Rgb::WHITE)
                } else {
                    LightOutput::Off
                });
            }
            parse_color_string(text).map(LightOutput::On)
        }
        MqttLightPreset::GenericTemplate => {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
                if let Some(on) = val
                    .get("state")
                    .and_then(|v| v.as_str())
                    .and_then(parse_on_off)
                    .or_else(|| val.get("on").and_then(|v| v.as_bool()))
                {
                    if !on {
                        return Some(LightOutput::Off);
                    }
                }
                let r = val
                    .get("r")
                    .and_then(|v| v.as_u64())
                    .or_else(|| val.pointer("/color/r").and_then(|v| v.as_u64()));
                let g = val
                    .get("g")
                    .and_then(|v| v.as_u64())
                    .or_else(|| val.pointer("/color/g").and_then(|v| v.as_u64()));
                let b = val
                    .get("b")
                    .and_then(|v| v.as_u64())
                    .or_else(|| val.pointer("/color/b").and_then(|v| v.as_u64()));
                let bri = val
                    .get("brightness")
                    .and_then(|v| v.as_u64())
                    .map(|v| v.min(255) as u8);
                if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                    let c = Rgb::new(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8);
                    return Some(LightOutput::On(c));
                }
                if let Some(bri) = bri {
                    return Some(if bri == 0 {
                        LightOutput::Off
                    } else {
                        LightOutput::On(Rgb::WHITE.scale(f32::from(bri) / 255.0))
                    });
                }
            }
            if let Some(on) = parse_on_off(text) {
                return Some(if on {
                    LightOutput::On(Rgb::WHITE)
                } else {
                    LightOutput::Off
                });
            }
            parse_color_string(text).map(LightOutput::On)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(preset: MqttLightPreset, topic: &str) -> MqttLightConfig {
        MqttLightConfig {
            id: "lamp".into(),
            name: "Lamp".into(),
            enabled: true,
            preset,
            command_topic: topic.into(),
            state_topic: None,
            payload_template: None,
            max_hz: 10,
            effects: Vec::new(),
            brightness_scale: None,
        }
    }

    #[test]
    fn ha_json_encode_and_decode_roundtrip() {
        let c = cfg(MqttLightPreset::HaJson, "zigbee2mqtt/lamp/set");
        let msgs = encode_light_command(&c, LightOutput::On(Rgb::new(128, 0, 64)), false);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].topic, "zigbee2mqtt/lamp/set");
        let decoded = decode_light_state(MqttLightPreset::HaJson, &msgs[0].payload).unwrap();
        assert!(decoded.approx_eq(LightOutput::On(Rgb::new(128, 0, 64)), 2));

        let off = encode_light_command(&c, LightOutput::Off, false);
        assert_eq!(
            std::str::from_utf8(&off[0].payload).unwrap(),
            r#"{"state":"OFF"}"#
        );
        assert_eq!(
            decode_light_state(MqttLightPreset::HaJson, &off[0].payload),
            Some(LightOutput::Off)
        );
    }

    #[test]
    fn wled_encode_and_decode_roundtrip() {
        let c = cfg(MqttLightPreset::Wled, "wled/desk/api");
        let msgs = encode_light_command(&c, LightOutput::On(Rgb::new(0, 255, 128)), false);
        assert_eq!(msgs[0].topic, "wled/desk/api");
        let decoded = decode_light_state(MqttLightPreset::Wled, &msgs[0].payload).unwrap();
        assert_eq!(decoded, LightOutput::On(Rgb::new(0, 255, 128)));

        let off = encode_light_command(&c, LightOutput::Off, false);
        assert_eq!(
            decode_light_state(MqttLightPreset::Wled, &off[0].payload),
            Some(LightOutput::Off)
        );
        assert_eq!(
            decode_light_state(MqttLightPreset::Wled, b"#112233"),
            Some(LightOutput::On(Rgb::new(0x11, 0x22, 0x33)))
        );
    }

    #[test]
    fn tasmota_encode_and_decode() {
        let c = cfg(MqttLightPreset::Tasmota, "cmnd/strip1/Color");
        // Turning on from off sends Power ON then Color.
        let msgs = encode_light_command(&c, LightOutput::On(Rgb::new(255, 16, 0)), true);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].topic, "cmnd/strip1/Power");
        assert_eq!(msgs[0].payload, b"ON");
        assert_eq!(msgs[1].topic, "cmnd/strip1/Color");
        assert_eq!(msgs[1].payload, b"#ff1000");

        let off = encode_light_command(&c, LightOutput::Off, false);
        assert_eq!(off.len(), 1);
        assert_eq!(off[0].topic, "cmnd/strip1/Power");
        assert_eq!(off[0].payload, b"OFF");

        assert_eq!(
            decode_light_state(
                MqttLightPreset::Tasmota,
                br#"{"POWER":"ON","Dimmer":80,"Color":"CC3300"}"#
            ),
            Some(LightOutput::On(Rgb::new(0xcc, 0x33, 0x00)))
        );
        assert_eq!(
            decode_light_state(MqttLightPreset::Tasmota, br#"{"POWER":"OFF"}"#),
            Some(LightOutput::Off)
        );
    }

    #[test]
    fn generic_template_encode_and_decode() {
        let mut c = cfg(MqttLightPreset::GenericTemplate, "custom/light/cmd");
        c.payload_template =
            Some(r#"{"r":{r},"g":{g},"b":{b},"brightness":{brightness},"state":"{state}"}"#.into());
        let msgs = encode_light_command(&c, LightOutput::On(Rgb::new(10, 200, 30)), false);
        let s = std::str::from_utf8(&msgs[0].payload).unwrap();
        assert_eq!(
            s,
            r#"{"r":10,"g":200,"b":30,"brightness":200,"state":"ON"}"#
        );
        assert_eq!(
            decode_light_state(MqttLightPreset::GenericTemplate, &msgs[0].payload),
            Some(LightOutput::On(Rgb::new(10, 200, 30)))
        );

        let off = encode_light_command(&c, LightOutput::Off, false);
        assert_eq!(
            decode_light_state(MqttLightPreset::GenericTemplate, &off[0].payload),
            Some(LightOutput::Off)
        );
    }

    #[test]
    fn ha_json_brightness_scale_and_effect_command() {
        let mut c = cfg(MqttLightPreset::HaJson, "homeassistant/light/x/set");
        c.brightness_scale = Some(100);
        let msgs = encode_light_command(&c, LightOutput::On(Rgb::new(255, 0, 0)), false);
        let v: serde_json::Value = serde_json::from_slice(&msgs[0].payload).unwrap();
        assert_eq!(v["brightness"], 100);
        let decoded = decode_light_state_for(
            &c,
            br#"{"state":"ON","brightness":100,"color":{"r":255,"g":0,"b":0}}"#,
        );
        assert_eq!(decoded, Some(LightOutput::On(Rgb::new(255, 0, 0))));
        let half = decode_light_state_for(
            &c,
            br#"{"state":"ON","brightness":50,"color":{"r":200,"g":0,"b":0}}"#,
        );
        assert!(matches!(half, Some(LightOutput::On(r)) if r.r > 90 && r.r < 110));

        let fx = encode_effect_command(&c, "場景 1");
        let v: serde_json::Value = serde_json::from_slice(&fx[0].payload).unwrap();
        assert_eq!(v["effect"], "場景 1");
        assert_eq!(v["state"], "ON");
        assert!(encode_effect_command(&cfg(MqttLightPreset::Wled, "w"), "x").is_empty());
    }
}
