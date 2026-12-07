use serde::{Deserialize, Serialize};

/// Stable device identifier: `"<plugin-id>/<instance-key>"`, where the instance key is the
/// HID serial number if present, otherwise the HID path. Must survive restarts when possible.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

impl DeviceId {
    pub fn new(plugin_id: &str, instance_key: &str) -> Self {
        Self(format!("{plugin_id}/{instance_key}"))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Everything a driver reports about one physical device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    /// Human-readable name, e.g. "UNI HUB SL".
    pub name: String,
    pub vendor: String,
    /// Plugin that drives this device.
    pub plugin_id: String,
    #[serde(default)]
    pub zones: Vec<ZoneInfo>,
    #[serde(default)]
    pub fans: Vec<FanChannelInfo>,
    #[serde(default)]
    pub sensors: Vec<SensorInfo>,
    /// Screens (LCD fans, pump heads, ...).
    #[serde(default)]
    pub displays: Vec<crate::display::DisplayInfo>,
    /// User-editable per-device settings; changing one recreates the driver.
    #[serde(default)]
    pub settings: Vec<crate::settings::SettingDescriptor>,
    /// Max useful lighting update rate. The engine never renders faster than this.
    #[serde(default = "default_max_fps")]
    pub max_fps: u32,
}

fn default_max_fps() -> u32 {
    30
}

/// One addressable lighting region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZoneInfo {
    /// Unique within the device, e.g. "port1".
    pub id: String,
    pub name: String,
    pub led_count: u32,
    #[serde(default)]
    pub kind: ZoneKind,
    /// Effects the device can run by itself (no host streaming). Ids must start with
    /// [`HARDWARE_EFFECT_PREFIX`] (`"hw:"`). Selected via `LightingMode::Effect { effect: "hw:..." }`.
    #[serde(default)]
    pub hardware_effects: Vec<crate::lighting::EffectDescriptor>,
    /// Set when the device can store and loop an uploaded animation by itself (e.g. Lian Li
    /// wireless fans, which cannot be streamed). Software effects on such zones are rendered
    /// once into a [`crate::driver::LoopAnimation`] and uploaded instead of streamed.
    #[serde(default)]
    pub animation_upload: Option<AnimationUploadInfo>,
}

/// Limits of a zone's on-device animation loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimationUploadInfo {
    /// Most frames one loop may hold.
    pub max_frames: u32,
    /// Allowed frame interval range in milliseconds.
    pub min_interval_ms: u32,
    pub max_interval_ms: u32,
}

/// Prefix of device-provided (hardware) effect ids, e.g. `"hw:rainbow"`.
pub const HARDWARE_EFFECT_PREFIX: &str = "hw:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ZoneKind {
    /// LEDs in a line; effects flow along index order.
    #[default]
    Linear,
    /// Whole zone is one color (led_count is still the physical count).
    Single,
    /// Row-major matrix.
    Matrix { width: u32, height: u32 },
}

/// One controllable fan or pump channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FanChannelInfo {
    /// Unique within the device, e.g. "group1".
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub has_rpm: bool,
    #[serde(default)]
    pub is_pump: bool,
    /// Hardware-safe lower bound in percent (0..=100). The engine never commands below it
    /// (except an explicit 0 for non-pump fans when `allow_zero` is true).
    #[serde(default)]
    pub min_percent: u8,
    #[serde(default)]
    pub allow_zero: bool,
}

/// A read-only sensor exposed by a device (e.g. coolant temperature).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensorInfo {
    pub id: String,
    pub name: String,
    pub unit: crate::sensor::SensorUnit,
}
