use std::time::{Duration, Instant};
use zerorgb_core::device::FanChannelInfo;
use zerorgb_core::fan::{FanCurve, FanPolicy};
use zerorgb_core::sensor::SensorSnapshot;

/// Sensor readings older than this are treated as missing (=> fail-safe fallback).
pub const SENSOR_MAX_AGE: Duration = Duration::from_secs(5);

/// Absolute minimum duty for pump channels, in percent.
///
/// This is a conservative floor: stopping or starving a pump stops coolant flow and
/// can overheat (and damage) the components it cools, so the engine never commands
/// a pump below this value regardless of policy or per-channel settings.
pub const PUMP_MIN_PERCENT: u8 = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanDecision {
    /// `None` = send nothing (FanPolicy::Hardware).
    pub percent: Option<u8>,
    /// Human-readable reason, e.g. "curve 52.0°C", "fallback: sensor missing", "clamped to min 30%".
    pub reason: String,
}

/// Per-channel evaluator; keeps hysteresis state between calls.
#[derive(Debug, Default)]
pub struct FanEvaluator {
    /// Temperature that produced `held_percent`, and that (pre-limit) curve percent.
    held: Option<(f32, u8)>,
}

impl FanEvaluator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn evaluate(
        &mut self,
        policy: &FanPolicy,
        channel: &FanChannelInfo,
        sensors: &SensorSnapshot,
        now: Instant,
    ) -> FanDecision {
        match policy {
            FanPolicy::Hardware => {
                self.held = None;
                FanDecision {
                    percent: None,
                    reason: "hardware control".into(),
                }
            }
            FanPolicy::Fixed { percent } => {
                self.held = None;
                let p = (*percent).min(100);
                finish(p, format!("fixed {p}%"), channel)
            }
            FanPolicy::Curve(curve) => self.eval_curve(curve, channel, sensors, now),
        }
    }

    fn eval_curve(
        &mut self,
        curve: &FanCurve,
        channel: &FanChannelInfo,
        sensors: &SensorSnapshot,
        now: Instant,
    ) -> FanDecision {
        let fallback = |this: &mut Self, why: &str| {
            this.held = None;
            let p = curve.fallback_percent.min(100);
            finish(p, format!("fallback: {why}, using {p}%"), channel)
        };

        let Some(temp) = sensors.fresh(&curve.sensor, SENSOR_MAX_AGE, now) else {
            return fallback(self, "sensor missing or stale");
        };
        if !temp.is_finite() {
            return fallback(self, "sensor value invalid");
        }
        let mut points: Vec<(f32, u8)> = curve
            .points
            .iter()
            .filter(|p| p.temp_c.is_finite())
            .map(|p| (p.temp_c, p.percent.min(100)))
            .collect();
        if points.is_empty() {
            return fallback(self, "curve has no points");
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));

        let hyst = if curve.hysteresis_c.is_finite() {
            curve.hysteresis_c.max(0.0)
        } else {
            0.0
        };
        let mut held_note = "";
        let percent = match self.held {
            Some((held_temp, held_pct)) if temp < held_temp && held_temp - temp <= hyst => {
                held_note = " (hysteresis hold)";
                held_pct
            }
            _ => {
                let p = interpolate(&points, temp);
                self.held = Some((temp, p));
                p
            }
        };
        finish(
            percent,
            format!("curve {temp:.1}°C -> {percent}%{held_note}"),
            channel,
        )
    }
}

fn interpolate(points: &[(f32, u8)], temp: f32) -> u8 {
    let first = points[0];
    let last = points[points.len() - 1];
    if temp <= first.0 {
        return first.1;
    }
    if temp >= last.0 {
        return last.1;
    }
    for w in points.windows(2) {
        let (t0, p0) = w[0];
        let (t1, p1) = w[1];
        if temp >= t0 && temp <= t1 {
            if t1 <= t0 {
                return p1.max(p0);
            }
            let f = (temp - t0) / (t1 - t0);
            let v = f32::from(p0) + (f32::from(p1) - f32::from(p0)) * f;
            return v.round().clamp(0.0, 100.0) as u8;
        }
    }
    last.1
}

/// Apply channel safety limits last and build the decision.
fn finish(percent: u8, mut reason: String, ch: &FanChannelInfo) -> FanDecision {
    let min = ch.min_percent.min(100);
    let (limited, note) = if ch.is_pump {
        let floor = min.max(PUMP_MIN_PERCENT);
        (percent.max(floor), format!("pump floor {floor}%"))
    } else if percent == 0 && ch.allow_zero {
        (0, String::new())
    } else {
        // Zero is not allowed here, so the floor is at least 1% even if min is 0.
        let floor = min.max(1);
        (percent.max(floor), format!("min {floor}%"))
    };
    if limited != percent {
        reason.push_str(&format!("; clamped to {note}"));
    }
    FanDecision {
        percent: Some(limited),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerorgb_core::fan::CurvePoint;
    use zerorgb_core::sensor::{SensorReading, SensorUnit};

    const KEY: &str = "system:cpu";

    fn ch() -> FanChannelInfo {
        FanChannelInfo {
            id: "g1".into(),
            name: "Fan".into(),
            has_rpm: true,
            is_pump: false,
            min_percent: 0,
            allow_zero: true,
        }
    }

    fn snap(temp: f32, at: Instant) -> SensorSnapshot {
        let mut s = SensorSnapshot::default();
        s.readings.insert(
            KEY.into(),
            SensorReading {
                value: temp,
                unit: SensorUnit::Celsius,
                at,
            },
        );
        s
    }

    fn curve(points: &[(f32, u8)]) -> FanPolicy {
        FanPolicy::Curve(FanCurve {
            sensor: KEY.into(),
            points: points
                .iter()
                .map(|&(t, p)| CurvePoint {
                    temp_c: t,
                    percent: p,
                })
                .collect(),
            fallback_percent: 80,
            hysteresis_c: 2.0,
        })
    }

    fn run(ev: &mut FanEvaluator, pol: &FanPolicy, c: &FanChannelInfo, temp: f32) -> FanDecision {
        let now = Instant::now();
        ev.evaluate(pol, c, &snap(temp, now), now)
    }

    #[test]
    fn hardware_sends_nothing() {
        let now = Instant::now();
        let d = FanEvaluator::new().evaluate(
            &FanPolicy::Hardware,
            &ch(),
            &SensorSnapshot::default(),
            now,
        );
        assert_eq!(d.percent, None);
    }

    #[test]
    fn fixed_clamps_and_limits() {
        let now = Instant::now();
        let s = SensorSnapshot::default();
        let mut ev = FanEvaluator::new();
        assert_eq!(
            ev.evaluate(&FanPolicy::Fixed { percent: 55 }, &ch(), &s, now)
                .percent,
            Some(55)
        );
        assert_eq!(
            ev.evaluate(&FanPolicy::Fixed { percent: 250 }, &ch(), &s, now)
                .percent,
            Some(100)
        );
        let mut c = ch();
        c.min_percent = 30;
        c.allow_zero = false;
        let d = ev.evaluate(&FanPolicy::Fixed { percent: 10 }, &c, &s, now);
        assert_eq!(d.percent, Some(30));
        assert!(d.reason.contains("clamped"));
        let d = ev.evaluate(&FanPolicy::Fixed { percent: 0 }, &c, &s, now);
        assert_eq!(d.percent, Some(30));
    }

    #[test]
    fn zero_rules() {
        let now = Instant::now();
        let s = SensorSnapshot::default();
        let mut ev = FanEvaluator::new();
        let p = FanPolicy::Fixed { percent: 0 };
        assert_eq!(ev.evaluate(&p, &ch(), &s, now).percent, Some(0));
        let mut c = ch();
        c.allow_zero = false;
        c.min_percent = 20;
        assert_eq!(ev.evaluate(&p, &c, &s, now).percent, Some(20));
        c.min_percent = 0;
        assert_eq!(ev.evaluate(&p, &c, &s, now).percent, Some(1));
    }

    #[test]
    fn pump_never_below_floor() {
        let now = Instant::now();
        let s = SensorSnapshot::default();
        let mut ev = FanEvaluator::new();
        let mut c = ch();
        c.is_pump = true;
        assert_eq!(
            ev.evaluate(&FanPolicy::Fixed { percent: 0 }, &c, &s, now)
                .percent,
            Some(PUMP_MIN_PERCENT)
        );
        let d = ev.evaluate(&FanPolicy::Fixed { percent: 10 }, &c, &s, now);
        assert_eq!(d.percent, Some(PUMP_MIN_PERCENT));
        assert!(d.reason.contains("clamped"));
        c.min_percent = 60;
        assert_eq!(
            ev.evaluate(&FanPolicy::Fixed { percent: 50 }, &c, &s, now)
                .percent,
            Some(60)
        );
        assert_eq!(
            ev.evaluate(&FanPolicy::Fixed { percent: 90 }, &c, &s, now)
                .percent,
            Some(90)
        );
    }

    #[test]
    fn curve_interpolation_and_ends() {
        let pol = curve(&[(60.0, 60), (30.0, 20), (80.0, 100)]); // unsorted
        let c = ch();
        let mut ev = FanEvaluator::new();
        assert_eq!(run(&mut ev, &pol, &c, 10.0).percent, Some(20));
        assert_eq!(
            run(&mut FanEvaluator::new(), &pol, &c, 30.0).percent,
            Some(20)
        );
        assert_eq!(
            run(&mut FanEvaluator::new(), &pol, &c, 45.0).percent,
            Some(40)
        );
        assert_eq!(
            run(&mut FanEvaluator::new(), &pol, &c, 70.0).percent,
            Some(80)
        );
        assert_eq!(
            run(&mut FanEvaluator::new(), &pol, &c, 95.0).percent,
            Some(100)
        );
    }

    #[test]
    fn empty_points_use_fallback() {
        let d = run(&mut FanEvaluator::new(), &curve(&[]), &ch(), 40.0);
        assert_eq!(d.percent, Some(80));
        assert!(d.reason.starts_with("fallback:"));
    }

    #[test]
    fn missing_stale_nan_inf_use_fallback() {
        let pol = curve(&[(30.0, 20), (80.0, 100)]);
        let c = ch();
        let now = Instant::now();
        let mut ev = FanEvaluator::new();
        let d = ev.evaluate(&pol, &c, &SensorSnapshot::default(), now);
        assert_eq!(
            (d.percent, d.reason.starts_with("fallback:")),
            (Some(80), true)
        );

        if let Some(old) = now.checked_sub(SENSOR_MAX_AGE + Duration::from_secs(1)) {
            let d = ev.evaluate(&pol, &c, &snap(40.0, old), now);
            assert_eq!(
                (d.percent, d.reason.starts_with("fallback:")),
                (Some(80), true)
            );
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let d = ev.evaluate(&pol, &c, &snap(bad, now), now);
            assert_eq!(
                (d.percent, d.reason.starts_with("fallback:")),
                (Some(80), true)
            );
        }
    }

    #[test]
    fn fallback_is_clamped_too() {
        let mut c = ch();
        c.is_pump = true;
        let pol = FanPolicy::Curve(FanCurve {
            sensor: KEY.into(),
            points: vec![],
            fallback_percent: 5,
            hysteresis_c: 2.0,
        });
        let d = run(&mut FanEvaluator::new(), &pol, &c, 40.0);
        assert_eq!(d.percent, Some(PUMP_MIN_PERCENT));
        assert!(d.reason.starts_with("fallback:"));
    }

    #[test]
    fn hysteresis_up_immediate_down_delayed() {
        let pol = curve(&[(30.0, 0), (80.0, 100)]); // 2 %/degC, hyst 2.0
        let c = ch();
        let mut ev = FanEvaluator::new();
        assert_eq!(run(&mut ev, &pol, &c, 50.0).percent, Some(40));
        // Rising applies immediately.
        assert_eq!(run(&mut ev, &pol, &c, 52.0).percent, Some(44));
        // Falling within hysteresis keeps previous output.
        assert_eq!(run(&mut ev, &pol, &c, 51.0).percent, Some(44));
        assert_eq!(run(&mut ev, &pol, &c, 50.0).percent, Some(44));
        // Exactly at the hysteresis band edge still holds.
        assert_eq!(run(&mut ev, &pol, &c, 50.0).percent, Some(44));
        // More than 2C below the producing temp (52) releases.
        let d = run(&mut ev, &pol, &c, 49.5);
        assert_eq!(d.percent, Some(39));
        // New reference temp is 49.5; slight fall holds again.
        assert_eq!(run(&mut ev, &pol, &c, 48.0).percent, Some(39));
        // Rising again applies at once, even if below an older reference.
        assert_eq!(run(&mut ev, &pol, &c, 49.5).percent, Some(39));
        assert_eq!(run(&mut ev, &pol, &c, 55.0).percent, Some(50));
    }

    #[test]
    fn hysteresis_reset_on_fallback() {
        let pol = curve(&[(30.0, 0), (80.0, 100)]);
        let c = ch();
        let now = Instant::now();
        let mut ev = FanEvaluator::new();
        assert_eq!(run(&mut ev, &pol, &c, 60.0).percent, Some(60));
        let d = ev.evaluate(&pol, &c, &SensorSnapshot::default(), now);
        assert_eq!(d.percent, Some(80));
        // After fallback, no stale hold: the new temperature applies directly.
        assert_eq!(run(&mut ev, &pol, &c, 59.0).percent, Some(58));
    }

    #[test]
    fn curve_output_is_limited_last() {
        let pol = curve(&[(30.0, 0), (80.0, 100)]);
        let mut c = ch();
        c.min_percent = 25;
        c.allow_zero = false;
        let d = run(&mut FanEvaluator::new(), &pol, &c, 20.0);
        assert_eq!(d.percent, Some(25));
        assert!(d.reason.contains("clamped"));
        // Hysteresis hold is based on the pre-limit curve value, limits still apply.
        let mut ev = FanEvaluator::new();
        run(&mut ev, &pol, &c, 40.0);
        assert_eq!(run(&mut ev, &pol, &c, 39.0).percent, Some(25));
    }

    #[test]
    fn zero_hysteresis_follows_curve() {
        let pol = FanPolicy::Curve(FanCurve {
            sensor: KEY.into(),
            points: vec![
                CurvePoint {
                    temp_c: 30.0,
                    percent: 0,
                },
                CurvePoint {
                    temp_c: 80.0,
                    percent: 100,
                },
            ],
            fallback_percent: 100,
            hysteresis_c: 0.0,
        });
        let c = ch();
        let mut ev = FanEvaluator::new();
        assert_eq!(run(&mut ev, &pol, &c, 60.0).percent, Some(60));
        assert_eq!(run(&mut ev, &pol, &c, 59.0).percent, Some(58));
    }
}
