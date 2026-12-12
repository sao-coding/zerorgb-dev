//! Per-device white balance / color temperature correction.

use serde::{Deserialize, Serialize};

use crate::{Error, Result, Rgb};

pub const MIN_TEMP_K: u16 = 2000;
pub const MAX_TEMP_K: u16 = 10000;
pub const DEFAULT_TEMP_K: u16 = 6500;
pub const MAX_GAIN: u8 = 100;

fn d_temp() -> u16 {
    DEFAULT_TEMP_K
}
fn d_gain() -> u8 {
    MAX_GAIN
}

/// Per-device color temperature and RGB channel gain correction.
///
/// Only ever attenuates channels (multipliers are in `0.0..=1.0`) so bright colors
/// never clip. Default (`6500 K`, `100 / 100 / 100`) is the exact identity transform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ColorCorrection {
    #[serde(default = "d_temp")]
    pub temperature_k: u16,
    #[serde(default = "d_gain")]
    pub gain_r: u8,
    #[serde(default = "d_gain")]
    pub gain_g: u8,
    #[serde(default = "d_gain")]
    pub gain_b: u8,
}

impl Default for ColorCorrection {
    fn default() -> Self {
        Self {
            temperature_k: DEFAULT_TEMP_K,
            gain_r: MAX_GAIN,
            gain_g: MAX_GAIN,
            gain_b: MAX_GAIN,
        }
    }
}

/// Tanner Helland blackbody approximation (`K -> [r, g, b]` in `0..=255`).
fn helland_blackbody_rgb(kelvin: u16) -> [f64; 3] {
    let temp = f64::from(kelvin.clamp(MIN_TEMP_K, MAX_TEMP_K)) / 100.0;
    let r = if temp <= 66.0 {
        255.0
    } else {
        (329.698_727_446 * (temp - 60.0).powf(-0.133_204_759_2)).clamp(0.0, 255.0)
    };
    let g = if temp <= 66.0 {
        (99.470_802_586_1 * temp.ln() - 161.119_568_166_1).clamp(0.0, 255.0)
    } else {
        (288.122_169_528_3 * (temp - 60.0).powf(-0.075_514_849_2)).clamp(0.0, 255.0)
    };
    let b = if temp >= 66.0 {
        255.0
    } else if temp <= 19.0 {
        0.0
    } else {
        (138.517_731_223_1 * (temp - 10.0).ln() - 305.044_792_730_7).clamp(0.0, 255.0)
    };
    [r, g, b]
}

/// Normalized color-temperature attenuation multipliers (`0.0..=1.0`) relative to `6500 K`.
pub fn temp_factor(kelvin: u16) -> [f64; 3] {
    let raw = helland_blackbody_rgb(kelvin);
    let ref65 = helland_blackbody_rgb(DEFAULT_TEMP_K);
    let scaled = [raw[0] / ref65[0], raw[1] / ref65[1], raw[2] / ref65[2]];
    let max_c = scaled[0].max(scaled[1]).max(scaled[2]).max(1e-12);
    [scaled[0] / max_c, scaled[1] / max_c, scaled[2] / max_c]
}

impl ColorCorrection {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        if !(MIN_TEMP_K..=MAX_TEMP_K).contains(&self.temperature_k) {
            return Err(Error::InvalidArgument(format!(
                "temperature_k {} out of range ({MIN_TEMP_K}..={MAX_TEMP_K})",
                self.temperature_k
            )));
        }
        if self.gain_r > MAX_GAIN || self.gain_g > MAX_GAIN || self.gain_b > MAX_GAIN {
            return Err(Error::InvalidArgument(format!(
                "RGB gains ({}, {}, {}) must be 0..={MAX_GAIN}",
                self.gain_r, self.gain_g, self.gain_b
            )));
        }
        Ok(())
    }

    /// Effective per-channel attenuation multipliers in `0.0..=1.0`.
    pub fn multipliers(&self) -> [f64; 3] {
        if self.is_identity() {
            return [1.0, 1.0, 1.0];
        }
        let tf = temp_factor(self.temperature_k);
        [
            tf[0] * (f64::from(self.gain_r) / 100.0),
            tf[1] * (f64::from(self.gain_g) / 100.0),
            tf[2] * (f64::from(self.gain_b) / 100.0),
        ]
    }

    /// Precompute a 3x256 lookup table for fast per-frame LED mapping.
    pub fn lut(&self) -> ColorCorrectionLut {
        ColorCorrectionLut::from_correction(self)
    }

    /// Apply correction to a single `Rgb` value (linear multiply with rounding).
    pub fn apply(&self, c: Rgb) -> Rgb {
        if self.is_identity() {
            return c;
        }
        let m = self.multipliers();
        Rgb::new(
            (f64::from(c.r) * m[0]).round().clamp(0.0, 255.0) as u8,
            (f64::from(c.g) * m[1]).round().clamp(0.0, 255.0) as u8,
            (f64::from(c.b) * m[2]).round().clamp(0.0, 255.0) as u8,
        )
    }
}

/// Precomputed 3x256 lookup table for a [`ColorCorrection`].
#[derive(Debug, Clone)]
pub struct ColorCorrectionLut {
    identity: bool,
    r: [u8; 256],
    g: [u8; 256],
    b: [u8; 256],
}

impl ColorCorrectionLut {
    pub fn from_correction(corr: &ColorCorrection) -> Self {
        let mut r = [0u8; 256];
        let mut g = [0u8; 256];
        let mut b = [0u8; 256];
        if corr.is_identity() {
            for i in 0..256 {
                let v = i as u8;
                r[i] = v;
                g[i] = v;
                b[i] = v;
            }
            return Self {
                identity: true,
                r,
                g,
                b,
            };
        }
        let m = corr.multipliers();
        for i in 0..256 {
            let v = i as f64;
            r[i] = (v * m[0]).round().clamp(0.0, 255.0) as u8;
            g[i] = (v * m[1]).round().clamp(0.0, 255.0) as u8;
            b[i] = (v * m[2]).round().clamp(0.0, 255.0) as u8;
        }
        Self {
            identity: false,
            r,
            g,
            b,
        }
    }

    #[inline]
    pub fn is_identity(&self) -> bool {
        self.identity
    }

    #[inline]
    pub fn apply(&self, c: Rgb) -> Rgb {
        if self.identity {
            return c;
        }
        Rgb::new(
            self.r[usize::from(c.r)],
            self.g[usize::from(c.g)],
            self.b[usize::from(c.b)],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_identity_and_6500k_is_neutral() {
        let def = ColorCorrection::default();
        assert!(def.is_identity());
        assert_eq!(def.multipliers(), [1.0, 1.0, 1.0]);
        assert_eq!(temp_factor(6500), [1.0, 1.0, 1.0]);
        let lut = def.lut();
        for v in [0u8, 1, 127, 255] {
            let c = Rgb::new(v, 255 - v, v / 2);
            assert_eq!(def.apply(c), c);
            assert_eq!(lut.apply(c), c);
        }
    }

    #[test]
    fn lower_k_reduces_blue_and_never_exceeds_input() {
        let warm = ColorCorrection {
            temperature_k: 2700,
            ..Default::default()
        };
        let m = warm.multipliers();
        assert!(
            m[2] < m[1] && m[1] < m[0],
            "expected b < g < r at 2700K: {m:?}"
        );
        for &k in &[2000u16, 2700, 4000, 6500, 9000, 10000] {
            let cc = ColorCorrection {
                temperature_k: k,
                ..Default::default()
            };
            let lut = cc.lut();
            let c = Rgb::new(200, 180, 220);
            let out = cc.apply(c);
            assert_eq!(out, lut.apply(c));
            assert!(out.r <= c.r && out.g <= c.g && out.b <= c.b);
        }
    }

    #[test]
    fn gain_zero_zeroes_channel_and_validation_rejects_out_of_range() {
        let cc = ColorCorrection {
            temperature_k: 6500,
            gain_r: 100,
            gain_g: 0,
            gain_b: 50,
        };
        let out = cc.apply(Rgb::new(200, 200, 200));
        assert_eq!(out, Rgb::new(200, 0, 100));
        assert_eq!(cc.lut().apply(Rgb::new(200, 200, 200)), out);

        assert!(ColorCorrection {
            temperature_k: 1999,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(ColorCorrection {
            temperature_k: 10001,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(ColorCorrection {
            gain_r: 101,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(cc.validate().is_ok());
    }

    #[test]
    fn print_sample_kelvin_multipliers() {
        for &k in &[2700u16, 4000, 6500, 9000] {
            let m = temp_factor(k);
            eprintln!("K={k} -> [{:.4}, {:.4}, {:.4}]", m[0], m[1], m[2]);
        }
    }
}
