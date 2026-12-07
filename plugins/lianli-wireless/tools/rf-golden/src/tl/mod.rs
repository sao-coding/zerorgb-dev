//! TL fan effect renderers copied from sgtaziz/lian-li-linux @ ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109
//! (MIT, Copyright (c) 2026 sgtaziz): crates/lianli-media/src/rgb/tl/{palette,composition,engine,
//! solid,rainbow,morph,breathing,meteor,runway,cycle}.rs, rgb/color.rs and rgb/effects/chase.rs
//! (runway / meteor). They let `gen` produce the expected animation of the plugin's `hw:` effects
//! independently of the Luau port. Files are verbatim except for these DEVIATIONs:
//!   * import paths: `lianli_shared::rgb::` -> `super::types::` (a minimal copy of the shared
//!     types below), `crate::rgb::color::` -> `super::color::`, `crate::rgb::effects::chase::`
//!     -> `super::chase::`;
//!   * this file holds `render` / `render_region` from tl/mod.rs with the dispatch trimmed to
//!     the renderers copied here; chase.rs stops before `ping_pong`.

#![allow(dead_code)]

mod breathing;
mod chase;
mod color;
mod composition;
mod cycle;
mod engine;
mod meteor;
mod morph;
mod palette;
mod rainbow;
mod runway;
mod solid;

use anyhow::{bail, ensure, Result};
use types::{is_brightness_off, RgbEffect, RgbMode, RgbRegionConfig, RgbScope};

/// The parts of lianli_shared::rgb (crates/lianli-shared/src/rgb.rs) the renderers use.
pub mod types {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum RgbMode {
        Off,
        Static,
        Rainbow,
        RainbowMorph,
        Breathing,
        Runway,
        Meteor,
        ColorCycle,
        Stack,
        Twinkle,
        Voice,
        Kaleidoscope,
        MeteorShower,
        Collide,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum RgbDirection {
        #[default]
        Clockwise,
        CounterClockwise,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum RgbScope {
        #[default]
        All,
        Top,
        Bottom,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RgbEffect {
        pub mode: RgbMode,
        pub colors: Vec<[u8; 3]>,
        pub speed: u8,
        pub brightness: u8,
        pub direction: RgbDirection,
        pub scope: RgbScope,
        pub disabled: bool,
    }

    impl Default for RgbEffect {
        fn default() -> Self {
            Self {
                mode: RgbMode::Static,
                colors: vec![[255, 255, 255]],
                speed: 2,
                brightness: 4,
                direction: RgbDirection::default(),
                scope: RgbScope::default(),
                disabled: false,
            }
        }
    }

    pub const BRIGHTNESS_OFF: u8 = 255;

    pub fn is_brightness_off(brightness: u8) -> bool {
        brightness == BRIGHTNESS_OFF
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RgbRegionConfig {
        pub effect: RgbEffect,
        pub flip: bool,
    }
}

/// ref: rgb/animation.rs (secondary timing omitted, always `None` for TL)
pub struct Animation {
    pub frames: Vec<Vec<[u8; 3]>>,
    pub interval_hundredths: u32,
}

pub fn render(regions: &[RgbRegionConfig], fans: usize) -> Result<Animation> {
    ensure!((1..=4).contains(&fans), "TL fan count must be 1..=4");
    let mut top = None;
    let mut bottom = None;
    for region in regions {
        match region.effect.scope {
            RgbScope::All => {
                top = Some(region);
                bottom = Some(region);
            }
            RgbScope::Top => top = Some(region),
            RgbScope::Bottom => bottom = Some(region),
        }
    }
    let off = RgbRegionConfig {
        effect: RgbEffect {
            mode: RgbMode::Off,
            ..Default::default()
        },
        flip: regions.last().is_some_and(|r| r.flip),
    };
    let top = top.unwrap_or(&off);
    let bottom = bottom.unwrap_or(&off);
    ensure!(
        top.flip == bottom.flip,
        "TL region orientation must agree across the group"
    );
    let speed = regions.last().map_or(2, |r| r.effect.speed);
    ensure!(speed <= 4, "RGB speed must be 0..=4");
    let interval = u32::from(7 - speed)
        * if top.effect.mode == RgbMode::Collide {
            16
        } else {
            11
        };
    let top_frames = render_region(top, fans, false)?;
    let bottom_frames = render_region(bottom, fans, true)?;
    Ok(Animation {
        frames: if top.flip {
            composition::combine(bottom_frames, top_frames, interval)?
        } else {
            composition::combine(top_frames, bottom_frames, interval)?
        },
        interval_hundredths: interval * 100,
    })
}

fn render_region(region: &RgbRegionConfig, fans: usize, bottom: bool) -> Result<Vec<Vec<[u8; 3]>>> {
    let effect = &region.effect;
    ensure!(
        effect.colors.len() <= 4,
        "TL palette supports at most four colors"
    );
    ensure!(
        effect.brightness <= 4 || is_brightness_off(effect.brightness),
        "invalid RGB brightness"
    );
    if effect.disabled || is_brightness_off(effect.brightness) || effect.mode == RgbMode::Off {
        return Ok(vec![vec![[0; 3]; fans * 26]; 30]);
    }
    let prepared = palette::prepare(effect, bottom);
    let effect = &prepared;
    let mut frames = match effect.mode {
        RgbMode::Static => solid::render(effect, fans, bottom),
        RgbMode::Rainbow => rainbow::render(effect, fans, bottom),
        RgbMode::RainbowMorph => morph::render(effect, fans, bottom),
        RgbMode::Breathing => breathing::render(effect, fans, bottom),
        RgbMode::Runway => runway::render(effect, fans, bottom),
        RgbMode::Meteor => meteor::render(effect, fans, bottom),
        RgbMode::ColorCycle => cycle::render(effect, fans, bottom),
        _ => bail!("TL effect {:?} has no verified renderer", effect.mode),
    }?;
    if region.flip {
        for frame in &mut frames {
            for fan in frame.as_chunks_mut::<26>().0.iter_mut() {
                let (top, bottom) = fan.split_at_mut(13);
                top.swap_with_slice(bottom);
            }
        }
    }
    Ok(frames)
}
