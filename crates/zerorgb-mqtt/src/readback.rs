//! Decides how a device state report should be reflected into zerorgb, so that the echo of our
//! own commands (colour *or* device effect) never overwrites what the user selected.

use std::time::{Duration, Instant};

use zerorgb_core::device::HARDWARE_EFFECT_PREFIX;
use zerorgb_core::lighting::{EffectParams, LightingMode};

use crate::presets::LightReport;
use crate::rate_limit::LightOutput;

const ECHO_WINDOW: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reported {
    output: LightOutput,
    effect: Option<String>,
}

/// Per-light read-back tracking.
#[derive(Debug, Default)]
pub struct ReadBackTrack {
    /// Device effect zerorgb last commanded (cleared when a colour/off is sent).
    last_effect_sent: Option<(String, Instant)>,
    /// Previously reported device state.
    reported: Option<Reported>,
}

impl ReadBackTrack {
    pub fn effect_sent(&mut self, effect: &str, now: Instant) {
        self.last_effect_sent = Some((effect.to_owned(), now));
    }

    pub fn color_sent(&mut self) {
        self.last_effect_sent = None;
    }

    /// Returns the mode to apply, or `None` to ignore the report.
    pub fn decide(
        &mut self,
        device_effects: &[String],
        last_sent: Option<LightOutput>,
        last_sent_age: Option<Duration>,
        report: &LightReport,
        now: Instant,
    ) -> Option<LightingMode> {
        let prev = self.reported.clone();
        let recent_effect_cmd = self
            .last_effect_sent
            .as_ref()
            .is_some_and(|(_, t)| now.saturating_duration_since(*t) < ECHO_WINDOW);
        let recent_color_cmd = last_sent_age.is_some_and(|a| a < ECHO_WINDOW);

        // Update tracked state (brightness-only reports keep the previous colour/effect).
        let carries_state = report.has_color || report.effect.is_some();
        let merged = match (&report.output, &prev) {
            (LightOutput::Off, _) => Reported {
                output: LightOutput::Off,
                effect: None,
            },
            (_, Some(p)) if !carries_state && p.output != LightOutput::Off => p.clone(),
            _ => Reported {
                output: report.output,
                effect: report.effect.clone(),
            },
        };
        self.reported = Some(merged);

        if report.output == LightOutput::Off {
            self.last_effect_sent = None;
            let echo = recent_color_cmd && last_sent == Some(LightOutput::Off);
            let unchanged = prev.as_ref().is_some_and(|p| p.output == LightOutput::Off);
            return (!echo && !unchanged).then_some(LightingMode::Off);
        }

        if let Some(effect) = report.effect.as_deref() {
            if self
                .last_effect_sent
                .as_ref()
                .is_some_and(|(e, _)| e == effect)
            {
                return None; // echo of the effect we sent
            }
            let changed = prev.as_ref().and_then(|p| p.effect.as_deref()) != Some(effect);
            if changed && device_effects.iter().any(|e| e == effect) {
                self.last_effect_sent = Some((effect.to_owned(), now));
                return Some(LightingMode::Effect {
                    effect: format!("{HARDWARE_EFFECT_PREFIX}{effect}"),
                    params: EffectParams::default(),
                });
            }
            return None;
        }

        // No effect in the report.
        if !report.has_color {
            // Brightness-only: never turns an effect into a static colour.
            let in_effect = self.last_effect_sent.is_some()
                || prev.as_ref().is_some_and(|p| p.effect.is_some());
            if in_effect || prev.is_some() {
                return None;
            }
        }
        if recent_effect_cmd {
            return None; // lagging report from before the device switched to the effect
        }
        if recent_color_cmd && last_sent.is_some_and(|l| l.approx_eq(report.output, 2)) {
            return None; // echo of our colour
        }
        if prev
            .as_ref()
            .is_some_and(|p| p.effect.is_none() && p.output.approx_eq(report.output, 2))
        {
            return None; // nothing changed
        }
        self.last_effect_sent = None;
        match report.output {
            LightOutput::On(color) => Some(LightingMode::Static { color }),
            LightOutput::Off => Some(LightingMode::Off),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MqttLightConfig, MqttLightPreset};
    use crate::presets::decode_light_report;
    use zerorgb_core::Rgb;

    fn cfg() -> MqttLightConfig {
        MqttLightConfig {
            id: "dock".into(),
            name: "PC Dock".into(),
            enabled: true,
            preset: MqttLightPreset::HaJson,
            command_topic: "dock/set".into(),
            state_topic: Some("dock/state".into()),
            payload_template: None,
            max_hz: 10,
            effects: vec!["場景 1".into(), "場景 2".into(), "場景 3".into()],
            brightness_scale: None,
        }
    }

    fn rep(json: &str) -> LightReport {
        decode_light_report(&cfg(), json.as_bytes()).unwrap()
    }

    const S3: &str = r#"{"state":"ON","brightness":200,"color_mode":"rgb","effect":"場景 3","color":{"r":10,"g":200,"b":30}}"#;

    #[test]
    fn decodes_effect_and_abbreviation() {
        assert_eq!(rep(S3).effect.as_deref(), Some("場景 3"));
        assert_eq!(
            rep(r#"{"state":"ON","fx":"場景 1"}"#).effect.as_deref(),
            Some("場景 1")
        );
        assert_eq!(rep(r#"{"state":"ON","effect":"None"}"#).effect, None);
    }

    #[test]
    fn effect_echo_keeps_effect_mode() {
        let mut t = ReadBackTrack::default();
        let now = Instant::now();
        t.effect_sent("場景 3", now);
        let e = cfg().effects;
        assert_eq!(t.decide(&e, None, None, &rep(S3), now), None);
        // repeated echo with a changing colour is still ignored
        let again = rep(
            r#"{"state":"ON","brightness":200,"effect":"場景 3","color":{"r":90,"g":1,"b":2}}"#,
        );
        assert_eq!(t.decide(&e, None, None, &again, now), None);
        // brightness-only report is ignored too
        assert_eq!(
            t.decide(
                &e,
                None,
                None,
                &rep(r#"{"state":"ON","brightness":120}"#),
                now
            ),
            None
        );
    }

    #[test]
    fn external_effect_change_applies_effect() {
        let mut t = ReadBackTrack::default();
        let now = Instant::now();
        let e = cfg().effects;
        t.effect_sent("場景 3", now);
        assert_eq!(t.decide(&e, None, None, &rep(S3), now), None);
        let ext =
            rep(r#"{"state":"ON","brightness":200,"effect":"場景 1","color":{"r":1,"g":2,"b":3}}"#);
        match t.decide(&e, None, None, &ext, now) {
            Some(LightingMode::Effect { effect, .. }) => assert_eq!(effect, "hw:場景 1"),
            other => panic!("{other:?}"),
        }
        // unknown effect is ignored
        let unk = rep(r#"{"state":"ON","effect":"沒有","color":{"r":1,"g":2,"b":3}}"#);
        assert_eq!(t.decide(&e, None, None, &unk, now), None);
    }

    #[test]
    fn external_color_change_applies_static() {
        let mut t = ReadBackTrack::default();
        let now = Instant::now();
        let e = cfg().effects;
        t.effect_sent("場景 3", now);
        t.decide(&e, None, None, &rep(S3), now);
        let later = now + Duration::from_secs(10);
        let c = rep(
            r#"{"state":"ON","brightness":255,"color_mode":"rgb","effect":null,"color":{"r":255,"g":0,"b":0}}"#,
        );
        assert_eq!(
            t.decide(&e, None, None, &c, later),
            Some(LightingMode::Static {
                color: Rgb::new(255, 0, 0)
            })
        );
        // same colour again: nothing changed
        assert_eq!(t.decide(&e, None, None, &c, later), None);
    }

    #[test]
    fn color_echo_is_ignored() {
        let mut t = ReadBackTrack::default();
        let now = Instant::now();
        let e = cfg().effects;
        let sent = Some(LightOutput::On(Rgb::new(255, 0, 0)));
        let c = rep(r#"{"state":"ON","brightness":255,"color":{"r":255,"g":0,"b":0}}"#);
        assert_eq!(
            t.decide(&e, sent, Some(Duration::from_millis(300)), &c, now),
            None
        );
    }

    #[test]
    fn off_maps_to_off() {
        let mut t = ReadBackTrack::default();
        let off = rep(r#"{"state":"OFF"}"#);
        assert_eq!(
            t.decide(&[], None, None, &off, Instant::now()),
            Some(LightingMode::Off)
        );
    }
}
