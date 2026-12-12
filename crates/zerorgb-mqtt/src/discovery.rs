use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::Deserialize;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::config::{sanitize_id, DiscoveredMqttLight, DiscoverySource, MqttLightPreset};

const WLED_MDNS_TYPE: &str = "_wled._tcp.local.";

// ---- Zigbee2MQTT (`<base>/bridge/devices`) ----

#[derive(Debug, Deserialize)]
struct Z2mDevice {
    #[serde(default)]
    friendly_name: String,
    #[serde(rename = "type", default)]
    device_type: String,
    #[serde(default = "default_true")]
    supported: bool,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    definition: Option<Z2mDefinition>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct Z2mDefinition {
    #[serde(default)]
    exposes: Vec<Z2mExpose>,
}

#[derive(Debug, Deserialize)]
struct Z2mExpose {
    #[serde(rename = "type", default)]
    expose_type: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    features: Vec<Z2mExpose>,
}

fn expose_has_color_light(expose: &Z2mExpose) -> bool {
    if expose.expose_type == "light" {
        let has_color = expose
            .features
            .iter()
            .any(|f| matches!(f.name.as_deref(), Some("color_xy" | "color_hs" | "color")));
        if has_color {
            return true;
        }
    }
    expose.features.iter().any(expose_has_color_light)
}

/// Parse a retained `<z2m_base>/bridge/devices` JSON array for color-capable lights.
pub fn parse_zigbee2mqtt_devices(base_topic: &str, payload: &[u8]) -> Vec<DiscoveredMqttLight> {
    let base = base_topic.trim().trim_matches('/');
    let Ok(devices) = serde_json::from_slice::<Vec<Z2mDevice>>(payload) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devices {
        if dev.device_type == "Coordinator"
            || !dev.supported
            || dev.disabled
            || dev.friendly_name.trim().is_empty()
        {
            continue;
        }
        let is_color_light = dev
            .definition
            .as_ref()
            .is_some_and(|d| d.exposes.iter().any(expose_has_color_light));
        if !is_color_light {
            continue;
        }
        let name = dev.friendly_name.trim().to_owned();
        out.push(DiscoveredMqttLight {
            id: sanitize_id(&name),
            name: name.clone(),
            command_topic: format!("{base}/{name}/set"),
            state_topic: Some(format!("{base}/{name}")),
            preset: MqttLightPreset::HaJson,
            source: DiscoverySource::Zigbee2mqtt,
            effects: Vec::new(),
            brightness_scale: None,
            origin: format!("{base}/bridge/devices"),
        });
    }
    out
}

// ---- Tasmota (`tasmota/discovery/+/config`) ----

#[derive(Debug, Deserialize)]
struct TasmotaDiscoveryRaw {
    #[serde(default)]
    dn: String,
    #[serde(rename = "fn", default)]
    fn_list: Vec<Option<String>>,
    #[serde(default)]
    t: String,
    #[serde(default)]
    ft: String,
    #[serde(default)]
    tp: Vec<String>,
    #[serde(default)]
    lt_st: u8,
    #[serde(default)]
    mac: String,
    #[serde(default)]
    ip: String,
}

/// Parse a `tasmota/discovery/<mac>/config` JSON payload (native SetOption19 0 discovery).
/// `lt_st >= 3` indicates RGB / RGBW / RGBCCT light support.
pub fn parse_tasmota_discovery(topic: &str, payload: &[u8]) -> Option<DiscoveredMqttLight> {
    if payload.is_empty() {
        return None;
    }
    let d: TasmotaDiscoveryRaw = serde_json::from_slice(payload).ok()?;
    if d.lt_st < 3 || d.t.trim().is_empty() {
        return None;
    }
    let ft = if d.ft.trim().is_empty() {
        "%prefix%/%topic%/"
    } else {
        d.ft.as_str()
    };
    let cmnd_prefix =
        d.tp.first()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("cmnd");
    let stat_prefix =
        d.tp.get(1)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("stat");
    let cmnd_base = ft
        .replace("%prefix%", cmnd_prefix)
        .replace("%topic%", d.t.trim())
        .trim_matches('/')
        .to_owned();
    let stat_base = ft
        .replace("%prefix%", stat_prefix)
        .replace("%topic%", d.t.trim())
        .trim_matches('/')
        .to_owned();
    let name = [
        d.dn.trim(),
        d.fn_list
            .first()
            .and_then(|s| s.as_deref())
            .unwrap_or("")
            .trim(),
        d.t.trim(),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or("Tasmota Light")
    .to_owned();
    let id_seed = if !d.mac.trim().is_empty() {
        format!(
            "{name}_{}",
            &d.mac.trim()[d.mac.trim().len().saturating_sub(4)..]
        )
    } else {
        name.clone()
    };
    let origin = if d.ip.trim().is_empty() {
        topic.to_owned()
    } else {
        format!("{topic} ({})", d.ip.trim())
    };
    Some(DiscoveredMqttLight {
        id: sanitize_id(&id_seed),
        name,
        command_topic: format!("{cmnd_base}/Color"),
        state_topic: Some(format!("{stat_base}/RESULT")),
        preset: MqttLightPreset::Tasmota,
        source: DiscoverySource::Tasmota,
        effects: Vec::new(),
        brightness_scale: None,
        origin,
    })
}

// ---- WLED (`<prefix>/+/status` and mDNS `_wled._tcp.local.`) ----

/// Parse a `<wled_prefix>/<id>/status` MQTT message.
pub fn parse_wled_status(
    wled_prefix: &str,
    topic: &str,
    payload: &[u8],
) -> Option<DiscoveredMqttLight> {
    let prefix = wled_prefix.trim().trim_matches('/');
    let rest = topic.strip_prefix(prefix)?.strip_prefix('/')?;
    let device_seg = rest.strip_suffix("/status")?;
    if device_seg.is_empty() || device_seg.contains('/') {
        return None;
    }
    let text = std::str::from_utf8(payload).ok()?.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("offline") {
        return None;
    }
    Some(DiscoveredMqttLight {
        id: sanitize_id(device_seg),
        name: format!("WLED ({device_seg})"),
        command_topic: format!("{prefix}/{device_seg}/api"),
        state_topic: None,
        preset: MqttLightPreset::Wled,
        source: DiscoverySource::WledMqtt,
        effects: Vec::new(),
        brightness_scale: None,
        origin: topic.to_owned(),
    })
}

/// Build a suggested `DiscoveredMqttLight` from a resolved mDNS `_wled._tcp.local.` service.
pub fn wled_from_mdns_fields(
    wled_prefix: &str,
    fullname: &str,
    hostname: &str,
    ip: Option<&str>,
) -> DiscoveredMqttLight {
    let prefix = wled_prefix.trim().trim_matches('/');
    let instance = fullname
        .strip_suffix(WLED_MDNS_TYPE)
        .or_else(|| fullname.strip_suffix("_wled._tcp.local"))
        .unwrap_or(fullname)
        .trim_end_matches('.');
    let clean_host = hostname.trim_end_matches(".local.").trim_end_matches('.');
    let display_name = if !instance.is_empty() {
        instance
    } else if !clean_host.is_empty() {
        clean_host
    } else {
        "WLED"
    };
    let slug = sanitize_id(display_name);
    let origin = match ip {
        Some(ip) if !ip.is_empty() => format!("mDNS {clean_host} ({ip})"),
        _ => format!("mDNS {clean_host}"),
    };
    DiscoveredMqttLight {
        id: slug.clone(),
        name: display_name.to_owned(),
        command_topic: format!("{prefix}/{slug}/api"),
        state_topic: None,
        preset: MqttLightPreset::Wled,
        source: DiscoverySource::WledMdns,
        effects: Vec::new(),
        brightness_scale: None,
        origin,
    }
}

/// Browse the local LAN for `_wled._tcp.local.` services for `timeout`.
pub fn scan_wled_mdns(
    wled_prefix: &str,
    timeout: Duration,
) -> Result<Vec<DiscoveredMqttLight>, String> {
    let daemon = ServiceDaemon::new().map_err(|e| format!("mDNS init failed: {e}"))?;
    let rx = daemon
        .browse(WLED_MDNS_TYPE)
        .map_err(|e| format!("mDNS browse failed: {e}"))?;
    let deadline = Instant::now() + timeout;
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
        if rem.is_zero() {
            break;
        }
        match rx.recv_timeout(rem) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let fullname = info.get_fullname().to_owned();
                if !seen.insert(fullname.clone()) {
                    continue;
                }
                let ip = info
                    .get_addresses_v4()
                    .into_iter()
                    .next()
                    .map(|a| a.to_string());
                found.push(wled_from_mdns_fields(
                    wled_prefix,
                    &fullname,
                    info.get_hostname(),
                    ip.as_deref(),
                ));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = daemon.shutdown();
    Ok(found)
}

// ---- Generic MQTT discovery (`<prefix>/light/[<node_id>/]<object_id>/config`) ----

/// HA discovery payload. Supports the documented abbreviations (`cmd_t`, `stat_t`, `uniq_id`,
/// `dev`, `sup_clrm`, `fx_list`, `bri_scl`, `~`, ...).
#[derive(Debug, Deserialize)]
struct MqttDiscoveryLightRaw {
    #[serde(default)]
    name: Option<String>,
    #[serde(alias = "uniq_id", default)]
    unique_id: Option<String>,
    #[serde(rename = "~", default)]
    base: Option<String>,
    #[serde(alias = "cmd_t", default)]
    command_topic: Option<String>,
    #[serde(alias = "stat_t", default)]
    state_topic: Option<String>,
    #[serde(default)]
    schema: Option<String>,
    #[serde(alias = "sup_clrm", default)]
    supported_color_modes: Vec<String>,
    #[serde(alias = "rgb_cmd_t", default)]
    rgb_command_topic: Option<String>,
    #[serde(alias = "fx_list", default)]
    effect_list: Vec<String>,
    #[serde(alias = "bri_scl", default)]
    brightness_scale: Option<u16>,
    #[serde(alias = "dev", default)]
    device: Option<MqttDiscoveryDevice>,
}

#[derive(Debug, Deserialize)]
struct MqttDiscoveryDevice {
    #[serde(default)]
    name: Option<String>,
}

/// Expand HA's `~` base-topic abbreviation (leading or trailing `~`).
fn expand_base(base: Option<&str>, topic: &str) -> String {
    let topic = topic.trim();
    let Some(base) = base.map(str::trim).filter(|b| !b.is_empty()) else {
        return topic.to_owned();
    };
    if let Some(rest) = topic.strip_prefix('~') {
        format!("{base}{rest}")
    } else if let Some(rest) = topic.strip_suffix('~') {
        format!("{rest}{base}")
    } else {
        topic.to_owned()
    }
}

/// Parse a `<prefix>/light/[<node_id>/]<object_id>/config` discovery message, returning the
/// reason it was rejected on failure (logged by the manager for field debugging).
pub fn try_parse_mqtt_discovery_light(
    discovery_prefix: &str,
    topic: &str,
    payload: &[u8],
) -> Result<DiscoveredMqttLight, String> {
    let prefix = discovery_prefix.trim().trim_matches('/');
    let rest = topic
        .strip_prefix(prefix)
        .and_then(|r| r.strip_prefix("/light/"))
        .ok_or_else(|| format!("topic is not under {prefix}/light/"))?;
    let ids = rest
        .strip_suffix("/config")
        .ok_or("topic does not end in /config")?;
    let segments: Vec<&str> = ids.split('/').collect();
    if !(1..=2).contains(&segments.len()) || segments.iter().any(|s| s.is_empty()) {
        return Err(format!(
            "expected <prefix>/light/<object_id>/config or <prefix>/light/<node_id>/<object_id>/config, got {} id segments",
            segments.len()
        ));
    }
    if payload.is_empty() {
        return Err("empty payload (device removed)".into());
    }
    let raw: MqttDiscoveryLightRaw =
        serde_json::from_slice(payload).map_err(|e| format!("payload is not valid JSON: {e}"))?;
    let schema = raw
        .schema
        .as_deref()
        .unwrap_or("default")
        .to_ascii_lowercase();
    if schema != "json" {
        return Err(format!(
            "light schema \"{schema}\" is not supported (only \"json\")"
        ));
    }
    let cmd_topic = raw
        .command_topic
        .as_deref()
        .or(raw.rgb_command_topic.as_deref())
        .map(|t| expand_base(raw.base.as_deref(), t))
        .filter(|s| !s.is_empty())
        .ok_or("no command topic (command_topic / cmd_t)")?;
    let has_color_mode = raw.supported_color_modes.iter().any(|m| {
        matches!(
            m.to_ascii_lowercase().as_str(),
            "rgb" | "rgbw" | "rgbww" | "xy" | "hs"
        )
    });
    if !raw.supported_color_modes.is_empty() && !has_color_mode {
        return Err(format!(
            "no RGB-capable color mode in supported_color_modes {:?}",
            raw.supported_color_modes
        ));
    }
    let name = raw
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw.device
                .as_ref()
                .and_then(|d| d.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("MQTT Light")
        .to_owned();
    let id_seed = raw
        .unique_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&name);
    let effects: Vec<String> = raw
        .effect_list
        .iter()
        .map(|e| e.trim().to_owned())
        .filter(|e| !e.is_empty())
        .collect();
    Ok(DiscoveredMqttLight {
        id: sanitize_id(id_seed),
        name,
        command_topic: cmd_topic,
        state_topic: raw
            .state_topic
            .as_deref()
            .map(|t| expand_base(raw.base.as_deref(), t))
            .filter(|s| !s.is_empty()),
        preset: MqttLightPreset::HaJson,
        source: DiscoverySource::MqttDiscovery,
        effects,
        brightness_scale: raw.brightness_scale.filter(|s| *s > 0 && *s != 255),
        origin: topic.to_owned(),
    })
}

/// Parse a Home Assistant MQTT discovery light config already published on the broker.
pub fn parse_mqtt_discovery_light(
    discovery_prefix: &str,
    topic: &str,
    payload: &[u8],
) -> Option<DiscoveredMqttLight> {
    try_parse_mqtt_discovery_light(discovery_prefix, topic, payload).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zigbee2mqtt_bridge_devices() {
        let payload = br#"[
            {
                "friendly_name": "Coordinator",
                "type": "Coordinator",
                "supported": true
            },
            {
                "friendly_name": "Desk Bulb",
                "type": "Router",
                "supported": true,
                "definition": {
                    "exposes": [
                        {
                            "type": "light",
                            "features": [
                                { "type": "binary", "name": "state" },
                                { "type": "numeric", "name": "brightness" },
                                { "type": "composite", "name": "color_xy" }
                            ]
                        }
                    ]
                }
            },
            {
                "friendly_name": "Desk Plug",
                "type": "Router",
                "supported": true,
                "definition": {
                    "exposes": [{ "type": "switch", "features": [{ "type": "binary", "name": "state" }] }]
                }
            }
        ]"#;
        let list = parse_zigbee2mqtt_devices("zigbee2mqtt", payload);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Desk Bulb");
        assert_eq!(list[0].command_topic, "zigbee2mqtt/Desk Bulb/set");
        assert_eq!(
            list[0].state_topic.as_deref(),
            Some("zigbee2mqtt/Desk Bulb")
        );
        assert_eq!(list[0].preset, MqttLightPreset::HaJson);
        assert_eq!(list[0].source, DiscoverySource::Zigbee2mqtt);
    }

    #[test]
    fn parses_tasmota_native_discovery() {
        let payload = br#"{
            "ip": "192.168.1.55",
            "dn": "Monitor Strip",
            "fn": ["Monitor Strip", null],
            "hn": "tasmota-1A2B3C",
            "mac": "AABBCC1A2B3C",
            "md": "WS2812",
            "t": "tasmota_1A2B3C",
            "ft": "%prefix%/%topic%/",
            "tp": ["cmnd", "stat", "tele"],
            "lt_st": 3
        }"#;
        let light =
            parse_tasmota_discovery("tasmota/discovery/AABBCC1A2B3C/config", payload).unwrap();
        assert_eq!(light.name, "Monitor Strip");
        assert_eq!(light.command_topic, "cmnd/tasmota_1A2B3C/Color");
        assert_eq!(
            light.state_topic.as_deref(),
            Some("stat/tasmota_1A2B3C/RESULT")
        );
        assert_eq!(light.preset, MqttLightPreset::Tasmota);
        assert_eq!(light.source, DiscoverySource::Tasmota);

        // Non-RGB relay (lt_st = 0) should be ignored.
        let relay = br#"{"dn":"Relay","t":"tasmota_rel","ft":"%prefix%/%topic%/","tp":["cmnd","stat","tele"],"lt_st":0}"#;
        assert!(parse_tasmota_discovery("tasmota/discovery/1122/config", relay).is_none());
    }

    #[test]
    fn parses_wled_status_and_mdns_suggestion() {
        let wled = parse_wled_status("wled", "wled/desk_bar/status", b"online").unwrap();
        assert_eq!(wled.command_topic, "wled/desk_bar/api");
        assert_eq!(wled.preset, MqttLightPreset::Wled);
        assert_eq!(wled.source, DiscoverySource::WledMqtt);

        assert!(parse_wled_status("wled", "wled/desk_bar/status", b"offline").is_none());

        let mdns = wled_from_mdns_fields(
            "wled",
            "wled-shelf._wled._tcp.local.",
            "wled-shelf.local.",
            Some("192.168.1.88"),
        );
        assert_eq!(mdns.name, "wled-shelf");
        assert_eq!(mdns.command_topic, "wled/wled_shelf/api");
        assert_eq!(mdns.source, DiscoverySource::WledMdns);
        assert!(mdns.origin.contains("192.168.1.88"));
    }

    #[test]
    fn parses_mqtt_discovery_light() {
        let payload = br#"{
            "name": "Shelf LED",
            "unique_id": "esphome_shelf_rgb",
            "schema": "json",
            "command_topic": "shelf_led/light/rgb/command",
            "state_topic": "shelf_led/light/rgb/state",
            "supported_color_modes": ["rgb"]
        }"#;
        let light = parse_mqtt_discovery_light(
            "homeassistant",
            "homeassistant/light/shelf_led/rgb/config",
            payload,
        )
        .unwrap();
        assert_eq!(light.id, "esphome_shelf_rgb");
        assert_eq!(light.name, "Shelf LED");
        assert_eq!(light.command_topic, "shelf_led/light/rgb/command");
        assert_eq!(
            light.state_topic.as_deref(),
            Some("shelf_led/light/rgb/state")
        );
        assert_eq!(light.source, DiscoverySource::MqttDiscovery);
    }

    const REAL_PAYLOAD: &str = r#"{"name":"PC Dock Monitor Stand Light","unique_id":"pcdock_monitor_stand_light","schema":"json","cmd_t":"homeassistant/light/AABBCC/set","stat_t":"homeassistant/light/AABBCC/state","optimistic":false,"brightness":true,"supported_color_modes":["rgb"],"effect":true,"effect_list":["固定色","場景 1","場景 2","場景 15"],"device":{"identifiers":["AABBCC"],"name":"PC Dock Monitor Stand","model":"L7171","manufacturer":"PCDock"}}"#;

    #[test]
    fn parses_real_device_three_level_topic_without_node_id() {
        let light = parse_mqtt_discovery_light(
            "homeassistant",
            "homeassistant/light/AABBCC/config",
            REAL_PAYLOAD.as_bytes(),
        )
        .expect("3-level topic must be accepted");
        assert_eq!(light.id, "pcdock_monitor_stand_light");
        assert_eq!(light.name, "PC Dock Monitor Stand Light");
        assert_eq!(light.command_topic, "homeassistant/light/AABBCC/set");
        assert_eq!(
            light.state_topic.as_deref(),
            Some("homeassistant/light/AABBCC/state")
        );
        assert_eq!(light.preset, MqttLightPreset::HaJson);
        assert_eq!(light.effects, vec!["固定色", "場景 1", "場景 2", "場景 15"]);
        assert_eq!(light.origin, "homeassistant/light/AABBCC/config");
    }

    #[test]
    fn real_payload_also_parses_with_node_id_four_level_topic() {
        let light = try_parse_mqtt_discovery_light(
            "homeassistant",
            "homeassistant/light/pcdock/AABBCC/config",
            REAL_PAYLOAD.as_bytes(),
        )
        .unwrap();
        assert_eq!(light.id, "pcdock_monitor_stand_light");
    }

    #[test]
    fn expands_abbreviations_and_base_topic() {
        let payload = br#"{
            "~": "strip/kitchen",
            "name": "Kitchen",
            "uniq_id": "kitchen_strip",
            "schema": "json",
            "cmd_t": "~/set",
            "stat_t": "~/state",
            "sup_clrm": ["rgb"],
            "fx_list": ["rainbow", "", "pulse"],
            "bri_scl": 100,
            "dev": {"name": "Kitchen Controller"}
        }"#;
        let light = parse_mqtt_discovery_light(
            "homeassistant",
            "homeassistant/light/kitchen/config",
            payload,
        )
        .unwrap();
        assert_eq!(light.id, "kitchen_strip");
        assert_eq!(light.command_topic, "strip/kitchen/set");
        assert_eq!(light.state_topic.as_deref(), Some("strip/kitchen/state"));
        assert_eq!(light.effects, vec!["rainbow", "pulse"]);
        assert_eq!(light.brightness_scale, Some(100));

        // Trailing "~" form.
        let trailing = br#"{"~":"a/b","schema":"json","cmd_t":"x/~","sup_clrm":["rgb"]}"#;
        let l =
            parse_mqtt_discovery_light("homeassistant", "homeassistant/light/x/config", trailing)
                .unwrap();
        assert_eq!(l.command_topic, "x/a/b");
    }

    #[test]
    fn reports_reasons_for_rejected_discovery() {
        let p = "homeassistant";
        let err = |topic: &str, payload: &[u8]| {
            try_parse_mqtt_discovery_light(p, topic, payload).unwrap_err()
        };
        assert!(err("homeassistant/light/a/config", b"").contains("empty"));
        assert!(err("homeassistant/light/a/config", b"not json").contains("JSON"));
        assert!(err("homeassistant/light/a/b/c/config", b"{}").contains("segments"));
        assert!(err("homeassistant/switch/a/config", b"{}").contains("not under"));
        assert!(err(
            "homeassistant/light/a/config",
            br#"{"cmd_t":"t","sup_clrm":["rgb"]}"#
        )
        .contains("schema"));
        assert!(err(
            "homeassistant/light/a/config",
            br#"{"schema":"json","sup_clrm":["rgb"]}"#
        )
        .contains("command topic"));
        assert!(err(
            "homeassistant/light/a/config",
            br#"{"schema":"json","cmd_t":"t","sup_clrm":["brightness"]}"#
        )
        .contains("color mode"));
    }
}
