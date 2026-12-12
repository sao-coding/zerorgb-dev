//! zerorgb control plane.
//!
//! Every front-end (Tauri UI, CLI over named pipe, later REST/MQTT/OpenRGB SDK) talks to the
//! runtime **only** through [`ControlPlane`] using the types below. Front-ends are thin
//! protocol adapters; they never touch drivers directly.
//!
//! Layering (highest wins): safety (engine-internal) > override (has TTL) > user (persisted).

pub mod wire;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use zerorgb_core::color_correction::ColorCorrection;
use zerorgb_core::device::{DeviceId, DeviceInfo};
use zerorgb_core::display::DisplayState;
use zerorgb_core::fan::FanPolicy;
use zerorgb_core::lighting::{EffectDescriptor, LightingMode};
use zerorgb_core::settings::DeviceSettings;

/// Which front-end issued a command (for logging and future permission scopes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Ui,
    Cli,
    Api,
    Mqtt,
    OpenRgb,
    Internal,
}

/// What a lighting command applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    All,
    Device { device: DeviceId },
    Zone { device: DeviceId, zone: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// `ttl_secs: None` changes the persisted user layer; `Some(n)` sets a temporary
    /// override that expires after n seconds (0 = until cleared).
    SetLighting {
        target: Target,
        mode: LightingMode,
        #[serde(default)]
        ttl_secs: Option<u64>,
    },
    SetFanPolicy {
        device: DeviceId,
        channel: String,
        policy: FanPolicy,
        #[serde(default)]
        ttl_secs: Option<u64>,
    },
    /// Set what a screen shows. `ttl_secs: None` changes the persisted user layer; `Some(n)` sets a
    /// temporary override (0 = until cleared), like `SetLighting`.
    SetDisplay {
        device: DeviceId,
        display: String,
        state: DisplayState,
        #[serde(default)]
        ttl_secs: Option<u64>,
    },
    /// Change per-device settings (see `DeviceInfo::settings`). `values` are merged into the
    /// persisted values (keys not mentioned keep their value); keys in `reset` go back to the
    /// driver default. Values are validated against the device's descriptors. When anything
    /// changed the runtime **recreates the driver** (shutdown, reopen, init) and keeps the
    /// lighting, fan and display state; the new `DeviceInfo` arrives as `StateChanged`.
    SetDeviceSettings {
        device: DeviceId,
        #[serde(default)]
        values: DeviceSettings,
        #[serde(default)]
        reset: Vec<String>,
    },
    /// Set per-device white balance / color temperature correction.
    SetColorCorrection {
        device: DeviceId,
        correction: ColorCorrection,
    },
    /// Remove overrides (lighting, fan and display) under `target`.
    ClearOverrides { target: Target },
    /// Re-enumerate HID devices.
    Rescan,
    /// Reload plugins from disk, then rescan.
    ReloadPlugins,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "query", rename_all = "snake_case")]
pub enum Query {
    Devices,
    Effects,
    Plugins,
    Status,
    /// Current system sensors (usable as `FanCurve.sensor` keys).
    Sensors,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Response {
    Devices(Vec<DeviceSnapshot>),
    Effects(Vec<EffectDescriptor>),
    Plugins(Vec<PluginSummary>),
    Status(StatusInfo),
    Sensors(Vec<zerorgb_core::sensor::SensorInfo>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Event {
    DeviceAdded(DeviceSnapshot),
    DeviceRemoved {
        id: DeviceId,
    },
    /// Effective state of a device changed (any layer).
    StateChanged(DeviceSnapshot),
    /// Periodic fan telemetry (about 1 Hz).
    FanTelemetry {
        device: DeviceId,
        channels: HashMap<String, FanState>,
    },
    Alert {
        level: AlertLevel,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertLevel {
    Info,
    Warning,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceSnapshot {
    pub info: DeviceInfo,
    pub status: DeviceStatus,
    /// Effective lighting per zone id.
    pub lighting: HashMap<String, ZoneState>,
    /// Per fan channel id.
    pub fans: HashMap<String, FanState>,
    /// Effective state per display id. Displays nobody configured yet show the default state.
    #[serde(default)]
    pub displays: HashMap<String, DisplayStatus>,
    /// Persisted setting values the user chose (keys never set are absent; the descriptor's
    /// `default` applies).
    #[serde(default)]
    pub settings: DeviceSettings,
    /// Per-device white balance / color temperature correction.
    #[serde(default)]
    pub color_correction: ColorCorrection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", content = "message", rename_all = "snake_case")]
pub enum DeviceStatus {
    Online,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZoneState {
    pub mode: LightingMode,
    /// True if `mode` comes from an override rather than the user layer.
    pub overridden: bool,
    /// True when the active mode is a hardware effect without user colors (cannot be white-balanced).
    #[serde(default)]
    pub uncorrectable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayStatus {
    pub state: DisplayState,
    /// True if `state` comes from an override rather than the user layer.
    pub overridden: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FanState {
    pub policy: FanPolicy,
    pub overridden: bool,
    /// Last duty actually sent, if any.
    pub percent: Option<u8>,
    pub rpm: Option<u32>,
    /// Why the engine chose `percent` (e.g. "curve", "fallback: sensor missing", "min clamp").
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: String,
    pub permissions: Vec<String>,
    pub path: String,
    /// None = loaded fine.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusInfo {
    pub version: String,
    pub uptime_secs: u64,
    pub device_count: usize,
    pub plugin_count: usize,
    pub plugin_dirs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?}: {message}")]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    InvalidArgument,
    Unsupported,
    PermissionDenied,
    Internal,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<zerorgb_core::Error> for ApiError {
    fn from(e: zerorgb_core::Error) -> Self {
        use zerorgb_core::Error as E;
        let code = match &e {
            E::NotFound(_) => ErrorCode::NotFound,
            E::InvalidArgument(_) => ErrorCode::InvalidArgument,
            E::Unsupported(_) => ErrorCode::Unsupported,
            E::PermissionDenied(_) => ErrorCode::PermissionDenied,
            _ => ErrorCode::Internal,
        };
        ApiError::new(code, e.to_string())
    }
}

/// Implemented by `zerorgb-runtime`. Cheap to call from any thread; must not block on IO.
pub trait ControlPlane: Send + Sync {
    fn execute(&self, cmd: Command, origin: Origin) -> Result<(), ApiError>;
    fn query(&self, q: Query) -> Result<Response, ApiError>;
    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerorgb_core::display::{DisplayMode, FitMode};
    use zerorgb_core::settings::SettingValue;

    /// The JSON the UI / CLI send; `apps/zerorgb/src/lib/api-types.ts` mirrors these shapes.
    #[test]
    fn settings_and_display_commands_have_stable_json() {
        let cmd: Command = serde_json::from_str(
            r#"{"cmd":"set_device_settings","device":"p/x","values":{"leds":60,"on":true,"side":"left"},"reset":["old"]}"#,
        )
        .unwrap();
        let Command::SetDeviceSettings {
            device,
            values,
            reset,
        } = cmd
        else {
            panic!("variant")
        };
        assert_eq!(device.as_str(), "p/x");
        assert_eq!(values["leds"], SettingValue::Int(60));
        assert_eq!(values["on"], SettingValue::Bool(true));
        assert_eq!(values["side"], SettingValue::Text("left".into()));
        assert_eq!(reset, vec!["old".to_owned()]);

        // `values` and `reset` are optional.
        let cmd: Command =
            serde_json::from_str(r#"{"cmd":"set_device_settings","device":"p/x"}"#).unwrap();
        assert!(
            matches!(cmd, Command::SetDeviceSettings { values, reset, .. } if values.is_empty() && reset.is_empty())
        );

        let cmd: Command = serde_json::from_str(
            r#"{"cmd":"set_display","device":"p/x","display":"lcd",
                "state":{"mode":{"mode":"media","path":"C:/a.png","fit":"contain"},"brightness":70,"rotation":90}}"#,
        )
        .unwrap();
        let Command::SetDisplay {
            display,
            state,
            ttl_secs,
            ..
        } = cmd
        else {
            panic!("variant")
        };
        assert_eq!(display, "lcd");
        assert_eq!(ttl_secs, None);
        assert_eq!(
            state.mode,
            DisplayMode::Media {
                path: "C:/a.png".into(),
                fit: FitMode::Contain
            }
        );
        assert_eq!((state.brightness, state.rotation), (70, 90));

        let cmd: Command = serde_json::from_str(
            r##"{"cmd":"set_display","device":"p/x","display":"lcd","state":{"mode":{"mode":"color","color":"#ff0000"}},"ttl_secs":5}"##,
        )
        .unwrap();
        assert!(
            matches!(cmd, Command::SetDisplay { state, ttl_secs: Some(5), .. } if state.brightness == 80 && state.rotation == 0)
        );
    }

    #[test]
    fn old_snapshots_without_new_fields_still_parse() {
        let s = r#"{"info":{"id":"p/x","name":"n","vendor":"v","plugin_id":"p"},
                    "status":{"state":"online"},"lighting":{},"fans":{}}"#;
        let snap: DeviceSnapshot = serde_json::from_str(s).unwrap();
        assert!(snap.displays.is_empty() && snap.settings.is_empty());
    }
}
