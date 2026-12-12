use tokio::sync::mpsc;
use zerorgb_core::device::{DeviceId, DeviceInfo, ZoneInfo, ZoneKind, HARDWARE_EFFECT_PREFIX};
use zerorgb_core::driver::{DeviceDriver, LightingFrame};
use zerorgb_core::lighting::{EffectDescriptor, LightingMode};
use zerorgb_core::Result;

use crate::config::MqttLightConfig;
use crate::rate_limit::LightOutput;

pub const MQTT_LIGHT_PLUGIN_ID: &str = "mqtt_light";

/// Abstraction over runtime driver registration so `zerorgb-mqtt` has no dependency on
/// `zerorgb-runtime`.
pub trait DriverHost: Send + Sync {
    fn register_driver(&self, driver: Box<dyn DeviceDriver>);
    fn unregister_driver(&self, id: &DeviceId);
}

#[derive(Debug)]
pub struct DriverOutbound {
    pub light_id: String,
    pub output: LightOutput,
    /// Set when the device should run one of its own effects (`output` is then ignored).
    pub effect: Option<String>,
}

/// Single-zone RGB `DeviceDriver` representing an external MQTT-controlled light.
pub struct MqttLightDriver {
    light_id: String,
    info: DeviceInfo,
    effects: Vec<String>,
    tx: mpsc::UnboundedSender<DriverOutbound>,
}

impl MqttLightDriver {
    pub fn new(cfg: &MqttLightConfig, tx: mpsc::UnboundedSender<DriverOutbound>) -> Self {
        let id = DeviceId::new(MQTT_LIGHT_PLUGIN_ID, &cfg.id);
        let info = DeviceInfo {
            id,
            name: cfg.name.clone(),
            vendor: "MQTT".into(),
            plugin_id: MQTT_LIGHT_PLUGIN_ID.into(),
            zones: vec![ZoneInfo {
                id: "main".into(),
                name: cfg.name.clone(),
                led_count: 1,
                kind: ZoneKind::Single,
                hardware_effects: cfg
                    .effects
                    .iter()
                    .map(|e| EffectDescriptor {
                        id: format!("{HARDWARE_EFFECT_PREFIX}{e}"),
                        name: e.clone(),
                        color_count: 0,
                        uses_speed: false,
                    })
                    .collect(),
                animation_upload: None,
            }],
            fans: Vec::new(),
            sensors: Vec::new(),
            displays: Vec::new(),
            settings: Vec::new(),
            max_fps: cfg.effective_max_hz(),
        };
        Self {
            light_id: cfg.id.clone(),
            info,
            effects: cfg.effects.clone(),
            tx,
        }
    }

    fn send(&self, output: LightOutput) {
        let _ = self.tx.send(DriverOutbound {
            light_id: self.light_id.clone(),
            output,
            effect: None,
        });
    }
}

impl DeviceDriver for MqttLightDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn apply_hardware_mode(&mut self, zone: &str, mode: &LightingMode) -> Result<bool> {
        if zone != "main" {
            return Ok(false);
        }
        match mode {
            LightingMode::Off => {
                self.send(LightOutput::Off);
                Ok(true)
            }
            LightingMode::Static { color } => {
                self.send(LightOutput::On(*color));
                Ok(true)
            }
            LightingMode::Effect { effect, .. } => {
                let Some(name) = effect.strip_prefix(HARDWARE_EFFECT_PREFIX) else {
                    return Ok(false);
                };
                if !self.effects.iter().any(|e| e == name) {
                    return Err(zerorgb_core::Error::InvalidArgument(format!(
                        "unknown device effect \"{name}\""
                    )));
                }
                let _ = self.tx.send(DriverOutbound {
                    light_id: self.light_id.clone(),
                    output: LightOutput::Off,
                    effect: Some(name.to_owned()),
                });
                Ok(true)
            }
            LightingMode::Direct { .. } => Ok(false),
        }
    }

    fn render(&mut self, frame: &LightingFrame) -> Result<()> {
        if let Some(color) = frame.zones.get("main").and_then(|c| c.first()).copied() {
            self.send(LightOutput::On(color));
        }
        Ok(())
    }

    fn shutdown(&mut self) {
        // Intentionally leave external room/desk lights in their current physical state
        // when zerorgb exits or suspends.
    }
}
