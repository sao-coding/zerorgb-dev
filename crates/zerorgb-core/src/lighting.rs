use crate::Rgb;
use serde::{Deserialize, Serialize};

/// What a zone should show. Rendered by `zerorgb-engine` into per-LED colors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum LightingMode {
    Off,
    Static {
        color: Rgb,
    },
    Effect {
        effect: String,
        #[serde(default)]
        params: EffectParams,
    },
    /// Raw per-LED colors set by an API client; held until replaced.
    Direct {
        colors: Vec<Rgb>,
    },
}

impl Default for LightingMode {
    fn default() -> Self {
        LightingMode::Effect {
            effect: "rainbow_wave".into(),
            params: EffectParams::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectParams {
    /// 0..=100
    #[serde(default = "d50")]
    pub speed: u8,
    /// 0..=100
    #[serde(default = "d100")]
    pub brightness: u8,
    /// Effect palette; meaning depends on the effect. Empty = effect default.
    #[serde(default)]
    pub colors: Vec<Rgb>,
    #[serde(default)]
    pub reverse: bool,
}

fn d50() -> u8 {
    50
}
fn d100() -> u8 {
    100
}

impl Default for EffectParams {
    fn default() -> Self {
        Self {
            speed: 50,
            brightness: 100,
            colors: Vec::new(),
            reverse: false,
        }
    }
}

/// Description of a built-in effect, for UIs / API discovery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectDescriptor {
    pub id: String,
    pub name: String,
    /// How many palette colors the effect uses (0 = none / generated).
    pub color_count: u8,
    pub uses_speed: bool,
}
