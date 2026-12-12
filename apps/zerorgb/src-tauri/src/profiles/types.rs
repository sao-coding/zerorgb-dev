use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zerorgb_core::device::DeviceId;
use zerorgb_core::display::DisplayState;
use zerorgb_core::fan::FanPolicy;
use zerorgb_core::lighting::LightingMode;
use zerorgb_core::settings::DeviceSettings;

pub const PROFILE_FORMAT: &str = "zerorgb.profile";
pub const CONFIG_FORMAT: &str = "zerorgb.config";
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceProfile {
    pub device: DeviceId,
    /// Lighting mode per zone id.
    #[serde(default)]
    pub lighting: BTreeMap<String, LightingMode>,
    #[serde(default)]
    pub fans: BTreeMap<String, FanPolicy>,
    #[serde(default)]
    pub displays: BTreeMap<String, DisplayState>,
    #[serde(default)]
    pub settings: DeviceSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub format: String,
    pub version: u32,
    pub id: String,
    pub name: String,
    /// Unix milliseconds.
    pub updated_at: u64,
    pub devices: Vec<DeviceProfile>,
}

impl Profile {
    pub fn validate(&self) -> Result<(), String> {
        if self.format != PROFILE_FORMAT {
            return Err(format!("not a zerorgb profile (format {:?})", self.format));
        }
        if self.version != VERSION {
            return Err(format!("unsupported profile version {}", self.version));
        }
        Ok(())
    }
    pub fn meta(&self) -> ProfileMeta {
        ProfileMeta {
            id: self.id.clone(),
            name: self.name.clone(),
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileMeta {
    pub id: String,
    pub name: String,
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigFile {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub active_profile: Option<String>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    /// UI language tag chosen by the user (absent in files written before i18n).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// External MQTT device configuration (password stored in Windows Credential Manager).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqtt: Option<zerorgb_mqtt::MqttConfig>,
    /// Local HTTP API settings (the token lives in Windows Credential Manager).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_api: Option<zerorgb_http::HttpConfig>,
    /// Only used when Credential Manager is unavailable; never exported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_token: Option<String>,
    /// OpenRGB SDK compatible server settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openrgb: Option<zerorgb_openrgb::OpenRgbConfig>,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            format: CONFIG_FORMAT.into(),
            version: VERSION,
            active_profile: None,
            profiles: vec![],
            locale: None,
            mqtt: None,
            http_api: None,
            http_token: None,
            openrgb: None,
        }
    }
}

impl ConfigFile {
    pub fn validate(&self) -> Result<(), String> {
        if self.format != CONFIG_FORMAT {
            return Err(format!("not a zerorgb config (format {:?})", self.format));
        }
        if self.version != VERSION {
            return Err(format!("unsupported config version {}", self.version));
        }
        self.profiles.iter().try_for_each(Profile::validate)
    }
}
