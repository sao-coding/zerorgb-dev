use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorUnit {
    Celsius,
    Rpm,
    Percent,
    Watts,
    Mhz,
    Megabytes,
    /// Unit not covered above (voltage, current...).
    Other,
}

/// Sensor key string form: `"<source>:<id>"`. Kept as a plain string for config/API friendliness.
///
/// Stable namespaces:
/// - `system:cpu.load`, `system:ram.load`, `system:ram.used_mb` (Win32);
/// - `system:cpu.temp` (alias of the best CPU temperature found in HWiNFO);
/// - `gpu<N>:temp|load|fan|power` (NVML);
/// - `hwinfo:<sensor>/<label>` (every HWiNFO reading);
/// - `device:<device id>:<sensor>` (a device's own sensors, added by its worker).
pub type SensorKey = String;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SensorReading {
    pub value: f32,
    pub unit: SensorUnit,
    pub at: Instant,
}

/// Latest readings, keyed by [`SensorKey`].
#[derive(Debug, Clone, Default)]
pub struct SensorSnapshot {
    pub readings: HashMap<SensorKey, SensorReading>,
}

impl SensorSnapshot {
    /// Reading if present and not older than `max_age`.
    pub fn fresh(&self, key: &str, max_age: std::time::Duration, now: Instant) -> Option<f32> {
        self.readings
            .get(key)
            .filter(|r| now.saturating_duration_since(r.at) <= max_age)
            .map(|r| r.value)
    }
}

/// A provider of system sensors (CPU/GPU temps...). v0.1 ships none in the core;
/// implementations live in the runtime or helpers.
pub trait SensorSource: Send {
    fn id(&self) -> &str;
    /// Human label for a key this source produced (default: the key itself).
    fn label(&self, key: &str) -> String {
        key.to_owned()
    }
    /// Append current readings into `out`.
    fn poll(&mut self, out: &mut SensorSnapshot);
}

/// One sensor as listed to API clients / UIs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensorInfo {
    pub key: SensorKey,
    pub label: String,
    /// Provider id (`system`, `nvml`, `hwinfo`...).
    pub source: String,
    pub unit: SensorUnit,
    pub value: f32,
}

/// Well-known keys.
pub mod keys {
    pub const CPU_LOAD: &str = "system:cpu.load";
    pub const CPU_TEMP: &str = "system:cpu.temp";
    pub const RAM_LOAD: &str = "system:ram.load";
    pub const RAM_USED_MB: &str = "system:ram.used_mb";
}
