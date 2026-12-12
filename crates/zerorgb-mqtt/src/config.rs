use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const DEFAULT_PORT: u16 = 1883;
pub const CURRENT_MQTT_CONFIG_VERSION: u32 = 2;
pub const DEFAULT_ZIGBEE2MQTT_BASE: &str = "zigbee2mqtt";
pub const DEFAULT_WLED_PREFIX: &str = "wled";
pub const DEFAULT_DISCOVERY_PREFIX: &str = "homeassistant";
pub const DEFAULT_LIGHT_MAX_HZ: u32 = 10;

/// Sanitize an identifier to `[a-z0-9_]`.
pub fn sanitize_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_underscore = false;
    for ch in raw.chars() {
        let mapped = match ch {
            'a'..='z' | '0'..='9' => Some(ch),
            'A'..='Z' => Some(ch.to_ascii_lowercase()),
            _ => None,
        };
        if let Some(c) = mapped {
            out.push(c);
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "unknown".into()
    } else {
        out
    }
}

/// Default MQTT `client_id`: `zerorgb_<sanitized_hostname>`.
pub fn default_client_id() -> String {
    let host = hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .unwrap_or_else(|| "host".into());
    format!("zerorgb_{}", sanitize_id(&host))
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_z2m_base() -> String {
    DEFAULT_ZIGBEE2MQTT_BASE.into()
}

fn default_wled_prefix() -> String {
    DEFAULT_WLED_PREFIX.into()
}

fn default_discovery_prefix() -> String {
    DEFAULT_DISCOVERY_PREFIX.into()
}

fn default_light_max_hz() -> u32 {
    DEFAULT_LIGHT_MAX_HZ
}

/// Protocol preset for an external MQTT-controlled RGB light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MqttLightPreset {
    /// MQTT JSON light schema (covers Zigbee2MQTT and standard JSON RGB lights).
    #[default]
    HaJson,
    /// WLED JSON API (`wled/<id>/api`).
    Wled,
    /// Tasmota (`cmnd/<t>/Color`, `Dimmer`, `Power`).
    Tasmota,
    /// User-defined payload template with `{r}`, `{g}`, `{b}`, `{brightness}`.
    GenericTemplate,
}

/// Configuration for one external MQTT-controlled RGB light device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MqttLightConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub preset: MqttLightPreset,
    pub command_topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_template: Option<String>,
    #[serde(default = "default_light_max_hz")]
    pub max_hz: u32,
    /// Effect names the device itself advertises (HA discovery `effect_list`). Exposed as
    /// `hw:<name>` hardware effects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    /// HA `brightness_scale` (max brightness value the device uses); `None` = 255.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness_scale: Option<u16>,
}

impl MqttLightConfig {
    pub fn effective_brightness_scale(&self) -> u16 {
        self.brightness_scale.filter(|s| *s > 0).unwrap_or(255)
    }

    pub fn effective_max_hz(&self) -> u32 {
        self.max_hz.clamp(1, 60)
    }
}

/// How an external light candidate was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    Zigbee2mqtt,
    Tasmota,
    WledMqtt,
    WledMdns,
    MqttDiscovery,
}

/// An external light discovered from broker-native topics or mDNS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredMqttLight {
    pub id: String,
    pub name: String,
    pub command_topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_topic: Option<String>,
    pub preset: MqttLightPreset,
    pub source: DiscoverySource,
    /// Effects advertised by the device (`effect_list`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness_scale: Option<u16>,
    /// Discovery topic or mDNS address/hostname for display.
    pub origin: String,
}

/// Where zerorgb's MQTT client connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MqttMode {
    /// A broker run by the user (Mosquitto, Home Assistant, ...): `host`/`port`/credentials.
    #[default]
    External,
    /// zerorgb runs its own broker; its client connects to it over loopback.
    BuiltIn,
}

pub const DEFAULT_BUILTIN_USERNAME: &str = "zerorgb";

/// Settings of the embedded broker (`BuiltinBrokerConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltinBrokerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Listen on all interfaces (`0.0.0.0`) so LAN devices can connect; otherwise loopback only.
    #[serde(default = "default_true")]
    pub lan: bool,
    #[serde(default = "default_builtin_username")]
    pub username: String,
    /// Generated on first enable; kept in the OS credential store, omitted from `config.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_builtin_username() -> String {
    DEFAULT_BUILTIN_USERNAME.into()
}

impl Default for BuiltinBrokerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            lan: true,
            username: DEFAULT_BUILTIN_USERNAME.into(),
            password: None,
        }
    }
}

/// Random 20-character alphanumeric password for the built-in broker.
pub fn generate_broker_password() -> String {
    use rand::distributions::Alphanumeric;
    use rand::Rng;
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(20)
        .map(char::from)
        .collect()
}

/// MQTT connection and external light configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MqttConfig {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub mode: MqttMode,
    #[serde(default)]
    pub builtin: BuiltinBrokerConfig,
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Held in memory / Windows Credential Manager; omitted from `config.json` when stored in keyring.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default)]
    pub tls: bool,
    #[serde(default)]
    pub tls_allow_self_signed: bool,
    #[serde(default = "default_client_id", alias = "node_id")]
    pub client_id: String,
    #[serde(default = "default_z2m_base")]
    pub zigbee2mqtt_base_topic: String,
    #[serde(default = "default_wled_prefix")]
    pub wled_topic_prefix: String,
    #[serde(default = "default_discovery_prefix")]
    pub discovery_prefix: String,
    #[serde(default)]
    pub lights: Vec<MqttLightConfig>,
}

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_MQTT_CONFIG_VERSION,
            enabled: false,
            mode: MqttMode::External,
            builtin: BuiltinBrokerConfig::default(),
            host: String::new(),
            port: DEFAULT_PORT,
            username: None,
            password: None,
            tls: false,
            tls_allow_self_signed: false,
            client_id: default_client_id(),
            zigbee2mqtt_base_topic: DEFAULT_ZIGBEE2MQTT_BASE.into(),
            wled_topic_prefix: DEFAULT_WLED_PREFIX.into(),
            discovery_prefix: DEFAULT_DISCOVERY_PREFIX.into(),
            lights: Vec::new(),
        }
    }
}

impl MqttConfig {
    pub fn clean_client_id(&self) -> String {
        let trimmed = self.client_id.trim();
        if trimmed.is_empty() {
            default_client_id()
        } else {
            sanitize_id(trimmed)
        }
    }

    pub fn clean_z2m_base(&self) -> &str {
        let p = self.zigbee2mqtt_base_topic.trim().trim_matches('/');
        if p.is_empty() {
            DEFAULT_ZIGBEE2MQTT_BASE
        } else {
            p
        }
    }

    pub fn clean_wled_prefix(&self) -> &str {
        let p = self.wled_topic_prefix.trim().trim_matches('/');
        if p.is_empty() {
            DEFAULT_WLED_PREFIX
        } else {
            p
        }
    }

    pub fn clean_discovery_prefix(&self) -> &str {
        let p = self.discovery_prefix.trim().trim_matches('/');
        if p.is_empty() {
            DEFAULT_DISCOVERY_PREFIX
        } else {
            p
        }
    }

    /// Migrate legacy (v0/v1) `enabled`/`mode` config to the separated 3-card structure:
    /// if a legacy config had `enabled = true` and `mode = built_in`, keep the built-in
    /// broker running (`builtin.enabled = true`).
    pub fn migrated(mut self) -> Self {
        if self.version < CURRENT_MQTT_CONFIG_VERSION {
            if self.enabled && self.is_builtin() {
                self.builtin.enabled = true;
            }
            self.version = CURRENT_MQTT_CONFIG_VERSION;
        }
        self
    }

    pub fn is_builtin(&self) -> bool {
        self.mode == MqttMode::BuiltIn
    }

    /// The configuration the MQTT *client* actually connects with: in built-in mode, the local
    /// broker over loopback with its generated credentials.
    pub fn effective(&self) -> MqttConfig {
        let mut c = self.clone();
        if self.is_builtin() {
            c.mode = MqttMode::External;
            c.host = "127.0.0.1".into();
            c.port = self.builtin.port;
            c.username = Some(self.builtin.username.clone()).filter(|u| !u.is_empty());
            c.password = self.builtin.password.clone();
            c.tls = false;
            c.tls_allow_self_signed = false;
        }
        c
    }

    /// Normalize fields and validate user input before persisting or connecting.
    pub fn normalized_and_validated(mut self) -> Result<Self, String> {
        self = self.migrated();
        self.host = self.host.trim().to_owned();
        if self.port == 0 {
            return Err("MQTT port must be between 1 and 65535".into());
        }
        self.username = self
            .username
            .map(|u| u.trim().to_owned())
            .filter(|u| !u.is_empty());
        self.password = self.password.filter(|p| !p.is_empty());
        self.client_id = if self.client_id.trim().is_empty() {
            default_client_id()
        } else {
            sanitize_id(&self.client_id)
        };
        self.zigbee2mqtt_base_topic = self.clean_z2m_base().to_owned();
        self.wled_topic_prefix = self.clean_wled_prefix().to_owned();
        self.discovery_prefix = self.clean_discovery_prefix().to_owned();

        if self.builtin.port == 0 {
            return Err("Built-in broker port must be between 1 and 65535".into());
        }
        self.builtin.username = self.builtin.username.trim().to_owned();
        if self.builtin.username.is_empty() {
            self.builtin.username = DEFAULT_BUILTIN_USERNAME.into();
        }
        self.builtin.password = self.builtin.password.take().filter(|p| !p.is_empty());
        if (self.builtin.enabled || (self.enabled && self.is_builtin()))
            && self.builtin.password.is_none()
        {
            self.builtin.password = Some(generate_broker_password());
        }

        if self.enabled && !self.is_builtin() && self.host.is_empty() {
            return Err("MQTT broker host is required when connected to an external broker".into());
        }

        let mut seen_ids = HashSet::new();
        for light in &mut self.lights {
            light.name = light.name.trim().to_owned();
            if light.name.is_empty() {
                return Err("External MQTT light name cannot be empty".into());
            }
            light.command_topic = light.command_topic.trim().to_owned();
            if light.command_topic.is_empty() {
                return Err(format!("Command topic is required for \"{}\"", light.name));
            }
            light.state_topic = light
                .state_topic
                .take()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            light.payload_template = light
                .payload_template
                .take()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            light.max_hz = light.effective_max_hz();
            let base_id = if light.id.trim().is_empty() {
                sanitize_id(&light.name)
            } else {
                sanitize_id(&light.id)
            };
            let mut candidate = base_id.clone();
            let mut n = 2u32;
            while !seen_ids.insert(candidate.clone()) {
                candidate = format!("{base_id}_{n}");
                n += 1;
            }
            light.id = candidate;
        }
        Ok(self)
    }
}

/// Live connection state of the MQTT client.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MqttStatus {
    #[default]
    Disconnected,
    Connecting {
        attempt: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_error: Option<String>,
    },
    Connected,
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_id_rules() {
        assert_eq!(sanitize_id("LianLi-SL/01"), "lianli_sl_01");
        assert_eq!(sanitize_id("  ___Hello!!World___ "), "hello_world");
        assert_eq!(sanitize_id("---"), "unknown");
    }

    #[test]
    fn config_normalization_dedups_ids_and_validates() {
        let cfg = MqttConfig {
            enabled: true,
            host: " 192.168.1.10 ".into(),
            port: 1883,
            lights: vec![
                MqttLightConfig {
                    id: "".into(),
                    name: "Desk Strip".into(),
                    enabled: true,
                    preset: MqttLightPreset::Wled,
                    command_topic: " wled/desk/api ".into(),
                    state_topic: Some("  ".into()),
                    payload_template: None,
                    max_hz: 120,
                    effects: Vec::new(),
                    brightness_scale: None,
                },
                MqttLightConfig {
                    id: "".into(),
                    name: "Desk Strip".into(),
                    enabled: true,
                    preset: MqttLightPreset::HaJson,
                    command_topic: "zigbee2mqtt/desk/set".into(),
                    state_topic: Some("zigbee2mqtt/desk".into()),
                    payload_template: None,
                    max_hz: 0,
                    effects: Vec::new(),
                    brightness_scale: None,
                },
            ],
            ..Default::default()
        };
        let norm = cfg.normalized_and_validated().unwrap();
        assert_eq!(norm.host, "192.168.1.10");
        assert_eq!(norm.lights[0].id, "desk_strip");
        assert_eq!(norm.lights[0].max_hz, 60);
        assert_eq!(norm.lights[0].state_topic, None);
        assert_eq!(norm.lights[1].id, "desk_strip_2");
        assert_eq!(norm.lights[1].max_hz, 1);

        let bad = MqttConfig {
            enabled: true,
            host: " ".into(),
            ..Default::default()
        };
        assert!(bad.normalized_and_validated().is_err());
    }

    #[test]
    fn legacy_config_migrates_builtin_and_light_enabled_without_losing_fields() {
        let old_builtin_json = r#"{
            "enabled": true,
            "mode": "built_in",
            "builtin": { "port": 1884, "lan": false, "username": "myuser" },
            "host": "10.0.0.5",
            "port": 1883,
            "lights": [
                { "id": "l1", "name": "Strip", "command_topic": "wled/s/api" }
            ]
        }"#;
        let parsed: MqttConfig = serde_json::from_str(old_builtin_json).unwrap();
        assert_eq!(parsed.version, 0);
        let migrated = parsed.migrated().normalized_and_validated().unwrap();
        assert_eq!(migrated.version, CURRENT_MQTT_CONFIG_VERSION);
        assert!(migrated.enabled);
        assert!(migrated.builtin.enabled);
        assert_eq!(migrated.builtin.port, 1884);
        assert!(!migrated.builtin.lan);
        assert_eq!(migrated.builtin.username, "myuser");
        assert!(migrated.builtin.password.is_some());
        assert_eq!(migrated.host, "10.0.0.5");
        assert!(migrated.lights[0].enabled);

        let old_external_json = r#"{
            "enabled": true,
            "mode": "external",
            "host": "broker.local",
            "port": 8883,
            "tls": true,
            "lights": []
        }"#;
        let ext: MqttConfig = serde_json::from_str(old_external_json).unwrap();
        let ext_mig = ext.migrated().normalized_and_validated().unwrap();
        assert!(ext_mig.enabled);
        assert!(!ext_mig.builtin.enabled);
        assert_eq!(ext_mig.mode, MqttMode::External);
        assert_eq!(ext_mig.host, "broker.local");
        assert_eq!(ext_mig.port, 8883);
        assert!(ext_mig.tls);
    }
}
