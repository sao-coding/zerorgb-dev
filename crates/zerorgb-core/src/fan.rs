use serde::{Deserialize, Serialize};

/// User policy for one fan/pump channel. Evaluated by `zerorgb-engine::fan`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum FanPolicy {
    /// Fixed duty in percent.
    Fixed { percent: u8 },
    /// Interpolated curve over a sensor.
    Curve(FanCurve),
    /// Leave the hardware alone (e.g. motherboard PWM sync). The engine sends nothing.
    #[default]
    Hardware,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FanCurve {
    /// Sensor key as in [`crate::sensor::SensorKey`] string form.
    pub sensor: String,
    /// (temperature °C, percent) points; need not be sorted on input.
    pub points: Vec<CurvePoint>,
    /// Percent to use when the sensor is missing/stale. Default 100 (fail safe).
    #[serde(default = "d100")]
    pub fallback_percent: u8,
    /// Hysteresis in °C applied when temperature falls. Default 2.0.
    #[serde(default = "d2")]
    pub hysteresis_c: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    pub temp_c: f32,
    pub percent: u8,
}

fn d100() -> u8 {
    100
}
fn d2() -> f32 {
    2.0
}
