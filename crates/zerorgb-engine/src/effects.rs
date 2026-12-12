use std::f64::consts::TAU;
use zerorgb_core::lighting::{EffectDescriptor, EffectParams, LightingMode};
use zerorgb_core::Rgb;

/// A stateful renderer for one zone.
pub trait Effect: Send {
    /// Fill `out` (len == zone LED count) for time `t_secs` since the effect started.
    fn render(&mut self, t_secs: f64, out: &mut [Rgb]);
    /// True if output never changes over time (lets the runtime skip re-sending frames).
    fn is_static(&self) -> bool {
        false
    }
}

/// Built-in effects. IDs are part of the public API (configs, CLI, HA).
pub fn builtin_effects() -> Vec<EffectDescriptor> {
    let d = |id: &str, name: &str, color_count: u8, uses_speed: bool| EffectDescriptor {
        id: id.into(),
        name: name.into(),
        color_count,
        uses_speed,
    };
    vec![
        d("static", "Static", 1, false),
        d("breathing", "Breathing", 1, true),
        d("color_cycle", "Color Cycle", 0, true),
        d("rainbow_wave", "Rainbow Wave", 0, true),
        d("gradient_wave", "Gradient Wave", 2, true),
        d("comet", "Comet", 1, true),
    ]
}

/// Build a renderer for `mode`. Unknown effect ids return `Err` with the id.
pub fn create_renderer(mode: &LightingMode) -> Result<Box<dyn Effect>, String> {
    match mode {
        LightingMode::Off => Ok(Box::new(Solid(Rgb::BLACK))),
        LightingMode::Static { color } => Ok(Box::new(Solid(*color))),
        LightingMode::Direct { colors } => Ok(Box::new(DirectColors(colors.clone()))),
        LightingMode::Effect { effect, params } => {
            let kind = match effect.as_str() {
                "static" => {
                    let c = params.colors.first().copied().unwrap_or(Rgb::WHITE);
                    return Ok(Box::new(Solid(c.scale(brightness(params)))));
                }
                "breathing" => Kind::Breathing,
                "color_cycle" => Kind::ColorCycle,
                "rainbow_wave" => Kind::RainbowWave,
                "gradient_wave" => Kind::GradientWave,
                "comet" => Kind::Comet,
                other => return Err(other.to_string()),
            };
            Ok(Box::new(Animated::new(kind, params)))
        }
    }
}

fn brightness(p: &EffectParams) -> f32 {
    f32::from(p.brightness.min(100)) / 100.0
}

/// Maps `speed` (0..=100) to a rate in cycles per second.
///
/// Speed 0 is frozen (rate 0). Otherwise the rate is linear from 0.05 cycles/s
/// (speed 1, one cycle per ~20 s) to 1.0 cycles/s (speed 100, one cycle per second).
/// A "cycle" is one full hue rotation, one palette loop, one breath, one wave
/// scrolling across the strip, or one comet lap.
pub fn speed_to_rate(speed: u8) -> f64 {
    if speed == 0 {
        0.0
    } else {
        0.05 + 0.95 * (f64::from(speed.min(100)) - 1.0) / 99.0
    }
}

struct Solid(Rgb);

impl Effect for Solid {
    fn render(&mut self, _t: f64, out: &mut [Rgb]) {
        out.fill(self.0);
    }
    fn is_static(&self) -> bool {
        true
    }
}

struct DirectColors(Vec<Rgb>);

impl Effect for DirectColors {
    fn render(&mut self, _t: f64, out: &mut [Rgb]) {
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.0.get(i).copied().unwrap_or(Rgb::BLACK);
        }
    }
    fn is_static(&self) -> bool {
        true
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Breathing,
    ColorCycle,
    RainbowWave,
    GradientWave,
    Comet,
}

struct Animated {
    kind: Kind,
    palette: Vec<Rgb>,
    custom_palette: bool,
    rate: f64,
    brightness: f32,
    reverse: bool,
}

impl Animated {
    fn new(kind: Kind, p: &EffectParams) -> Self {
        let custom_palette = !p.colors.is_empty();
        let palette = if custom_palette {
            p.colors.clone()
        } else {
            match kind {
                Kind::Breathing => vec![Rgb::WHITE],
                Kind::GradientWave => vec![Rgb::new(0, 128, 255), Rgb::new(255, 0, 200)],
                Kind::Comet => vec![Rgb::new(0, 200, 255)],
                Kind::ColorCycle | Kind::RainbowWave => Vec::new(),
            }
        };
        Self {
            kind,
            palette,
            custom_palette,
            rate: speed_to_rate(p.speed),
            brightness: brightness(p),
            reverse: p.reverse,
        }
    }

    /// Cyclic palette sample, `x` is wrapped into 0..1.
    fn sample(&self, x: f64) -> Rgb {
        let n = self.palette.len();
        match n {
            0 => Rgb::BLACK,
            1 => self.palette[0],
            _ => {
                let pos = x.rem_euclid(1.0) * n as f64;
                let i = (pos.floor() as usize).min(n - 1);
                let frac = (pos - i as f64) as f32;
                self.palette[i].lerp(self.palette[(i + 1) % n], frac)
            }
        }
    }
}

impl Effect for Animated {
    fn render(&mut self, t: f64, out: &mut [Rgb]) {
        let n = out.len();
        if n == 0 {
            return;
        }
        let dir = if self.reverse { -1.0 } else { 1.0 };
        let phase = t.max(0.0) * self.rate;
        match self.kind {
            Kind::Breathing => {
                let level = (0.5 - 0.5 * (TAU * phase).cos()) as f32;
                let idx = (phase.floor() as usize) % self.palette.len();
                out.fill(self.palette[idx].scale(level));
            }
            Kind::ColorCycle => {
                let c = if self.custom_palette {
                    self.sample(phase * dir)
                } else {
                    Rgb::from_hsv((phase * dir * 360.0) as f32, 1.0, 1.0)
                };
                out.fill(c);
            }
            Kind::RainbowWave => {
                for (i, o) in out.iter_mut().enumerate() {
                    let x = i as f64 / n as f64 - phase * dir;
                    *o = Rgb::from_hsv((x.rem_euclid(1.0) * 360.0) as f32, 1.0, 1.0);
                }
            }
            Kind::GradientWave => {
                for (i, o) in out.iter_mut().enumerate() {
                    *o = self.sample(i as f64 / n as f64 - phase * dir);
                }
            }
            Kind::Comet => {
                let nf = n as f64;
                let head = (phase * dir * nf).rem_euclid(nf);
                let tail = (nf / 3.0).max(3.0).min(nf);
                let color = self.palette[0];
                for (i, o) in out.iter_mut().enumerate() {
                    // Distance behind the head, measured against the travel direction.
                    let behind = if self.reverse {
                        i as f64 - head
                    } else {
                        head - i as f64
                    };
                    let d = behind.rem_euclid(nf);
                    *o = if d < tail {
                        let f = 1.0 - d / tail;
                        color.scale((f * f) as f32)
                    } else {
                        Rgb::BLACK
                    };
                }
            }
        }
        if self.brightness < 1.0 {
            for o in out.iter_mut() {
                *o = o.scale(self.brightness);
            }
        }
    }

    fn is_static(&self) -> bool {
        self.rate == 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eff(id: &str, p: EffectParams) -> LightingMode {
        LightingMode::Effect {
            effect: id.into(),
            params: p,
        }
    }

    fn render(mode: &LightingMode, t: f64, n: usize) -> Vec<Rgb> {
        let mut r = create_renderer(mode).unwrap();
        let mut out = vec![Rgb::new(1, 2, 3); n];
        r.render(t, &mut out);
        out
    }

    #[test]
    fn descriptors_cover_all_ids() {
        for d in builtin_effects() {
            assert!(
                create_renderer(&eff(&d.id, EffectParams::default())).is_ok(),
                "{}",
                d.id
            );
        }
        assert_eq!(builtin_effects().len(), 6);
    }

    #[test]
    fn unknown_effect_errors() {
        assert_eq!(
            create_renderer(&eff("nope", EffectParams::default())).err(),
            Some("nope".into())
        );
    }

    #[test]
    fn off_static_direct() {
        assert_eq!(render(&LightingMode::Off, 1.0, 3), vec![Rgb::BLACK; 3]);
        let c = Rgb::new(10, 20, 30);
        let m = LightingMode::Static { color: c };
        assert_eq!(render(&m, 1.0, 2), vec![c; 2]);
        assert!(create_renderer(&m).unwrap().is_static());
        let d = LightingMode::Direct {
            colors: vec![c, Rgb::WHITE, c],
        };
        assert!(create_renderer(&d).unwrap().is_static());
        assert_eq!(render(&d, 0.0, 2), vec![c, Rgb::WHITE]);
        assert_eq!(render(&d, 0.0, 4), vec![c, Rgb::WHITE, c, Rgb::BLACK]);
    }

    #[test]
    fn static_effect_uses_palette_and_brightness() {
        assert_eq!(
            render(&eff("static", EffectParams::default()), 0.0, 1),
            vec![Rgb::WHITE]
        );
        let p = EffectParams {
            colors: vec![Rgb::new(200, 100, 0)],
            brightness: 50,
            ..Default::default()
        };
        let m = eff("static", p);
        assert_eq!(render(&m, 0.0, 1), vec![Rgb::new(100, 50, 0)]);
        assert!(create_renderer(&m).unwrap().is_static());
    }

    #[test]
    fn empty_and_single_led_do_not_panic() {
        for d in builtin_effects() {
            for n in [0, 1] {
                let m = eff(&d.id, EffectParams::default());
                assert_eq!(render(&m, 3.3, n).len(), n);
            }
        }
    }

    #[test]
    fn deterministic() {
        for d in builtin_effects() {
            let m = eff(&d.id, EffectParams::default());
            assert_eq!(render(&m, 2.7, 16), render(&m, 2.7, 16));
        }
    }

    #[test]
    fn speed_mapping() {
        assert_eq!(speed_to_rate(0), 0.0);
        assert!((speed_to_rate(1) - 0.05).abs() < 1e-9);
        assert!((speed_to_rate(100) - 1.0).abs() < 1e-9);
        assert!(speed_to_rate(50) > speed_to_rate(10));
    }

    #[test]
    fn speed_zero_is_frozen() {
        let p = EffectParams {
            speed: 0,
            ..Default::default()
        };
        let m = eff("rainbow_wave", p);
        assert_eq!(render(&m, 0.0, 8), render(&m, 100.0, 8));
        assert!(create_renderer(&m).unwrap().is_static());
        assert!(
            !create_renderer(&eff("rainbow_wave", EffectParams::default()))
                .unwrap()
                .is_static()
        );
    }

    #[test]
    fn brightness_zero_is_black() {
        let p = EffectParams {
            brightness: 0,
            ..Default::default()
        };
        for d in builtin_effects() {
            let out = render(&eff(&d.id, p.clone()), 0.4, 8);
            assert!(out.iter().all(|c| *c == Rgb::BLACK), "{}", d.id);
        }
    }

    #[test]
    fn rainbow_starts_red_and_reverse_flips() {
        let fwd = render(&eff("rainbow_wave", EffectParams::default()), 0.0, 6);
        assert_eq!(fwd[0], Rgb::new(255, 0, 0));
        let p = EffectParams {
            reverse: true,
            ..Default::default()
        };
        let a = render(&eff("rainbow_wave", EffectParams::default()), 0.5, 12);
        let b = render(&eff("rainbow_wave", p), 0.5, 12);
        assert_ne!(a, b);
    }

    #[test]
    fn breathing_pulses() {
        let p = EffectParams {
            speed: 100,
            ..Default::default()
        };
        let m = eff("breathing", p);
        assert_eq!(render(&m, 0.0, 2), vec![Rgb::BLACK; 2]);
        assert_eq!(render(&m, 0.5, 2), vec![Rgb::WHITE; 2]);
    }

    #[test]
    fn color_cycle_uniform_and_moves() {
        let m = eff("color_cycle", EffectParams::default());
        let a = render(&m, 0.0, 5);
        assert!(a.iter().all(|c| *c == a[0]));
        assert_ne!(a, render(&m, 3.0, 5));
    }

    #[test]
    fn gradient_scrolls() {
        let m = eff("gradient_wave", EffectParams::default());
        assert_ne!(render(&m, 0.0, 10), render(&m, 1.0, 10));
        let p = EffectParams {
            colors: vec![Rgb::new(255, 0, 0), Rgb::new(0, 0, 255)],
            ..Default::default()
        };
        let out = render(&eff("gradient_wave", p), 0.0, 4);
        assert_eq!(out[0], Rgb::new(255, 0, 0));
    }

    #[test]
    fn comet_head_and_tail() {
        let p = EffectParams {
            speed: 0,
            colors: vec![Rgb::new(255, 0, 0)],
            ..Default::default()
        };
        let out = render(&eff("comet", p.clone()), 0.0, 12);
        assert_eq!(out[0], Rgb::new(255, 0, 0));
        // Tail trails behind the head (wraps to the end of the strip).
        assert!(out[11].r > 0 && out[11].r < 255);
        assert_eq!(out[5], Rgb::BLACK);
        // Moves over time.
        let p2 = EffectParams { speed: 100, ..p };
        let m = eff("comet", p2);
        assert_ne!(render(&m, 0.0, 12), render(&m, 0.25, 12));
    }
}
