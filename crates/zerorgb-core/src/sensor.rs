use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorUnit {
    Celsius,
    Rpm,
    Percent,
}

/// Sensor key string form: `"<source>:<id>"`, e.g. `"device:lianli-x/serial:coolant"` or
/// `"system:cpu"`. Kept as a plain string for config/API friendliness.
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
    /// Append current readings into `out`.
    fn poll(&mut self, out: &mut SensorSnapshot);
}
