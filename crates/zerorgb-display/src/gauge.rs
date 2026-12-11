//! Live sensor gauges: vector-drawn (`tiny-skia`) round dials and a minimal big-number style.
//!
//! A [`GaugeRenderer`] is bound to one display, one gauge configuration and one user rotation.
//! The sensor value is quantized to an integer bucket ([`GaugeKey`]); encoded frames are kept in
//! a small LRU ([`GaugeCache`]) so a value that was shown before costs neither drawing nor JPEG
//! encoding. The runtime shares one renderer between all screens with identical configuration.

use crate::glyphs::{draw_text, text_units, GLYPH_H};
use crate::{check_args, encode, fit_image, open_source, rotate, RenderError, Result};
use image::imageops::FilterType;
use image::RgbImage;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::Arc;
use tiny_skia::{Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};
use zerorgb_core::display::{DisplayInfo, EncodedImage, GAUGE_STYLES};
use zerorgb_core::sensor::SensorUnit;
use zerorgb_core::Rgb;

/// Frames kept per renderer.
pub const GAUGE_CACHE_CAP: usize = 128;
/// Background images are darkened to this brightness for legibility.
const BACKGROUND_DIM: f32 = 0.55;
/// Colors the gauge shifts to above [`WARN_FROM`] of the scale.
pub(crate) const WARN: Rgb = Rgb::new(255, 84, 48);
pub(crate) const WARN_FROM: f32 = 0.85;
pub(crate) const WARM: Rgb = Rgb::new(255, 176, 32);

/// Everything that decides how a gauge looks except the value.
#[derive(Debug, Clone, PartialEq)]
pub struct GaugeParams {
    pub style: String,
    pub label: String,
    pub min: f32,
    pub max: f32,
    pub accent: Rgb,
    pub background_color: Rgb,
    pub background: Option<PathBuf>,
}

impl GaugeParams {
    /// `label: None` derives a short name from the sensor key (see [`default_gauge_label`]).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        style: &str,
        sensor: &str,
        label: Option<&str>,
        min: f32,
        max: f32,
        accent: Rgb,
        background_color: Rgb,
        background: Option<&str>,
    ) -> Result<Self> {
        if !GAUGE_STYLES.contains(&style) {
            return Err(RenderError::Invalid(format!("unknown gauge style {style:?}")));
        }
        if !(min.is_finite() && max.is_finite() && max > min) {
            return Err(RenderError::Invalid("gauge needs finite min < max".into()));
        }
        let label = match label.map(str::trim) {
            Some(l) if !l.is_empty() => l.to_owned(),
            _ => default_gauge_label(sensor),
        };
        Ok(Self {
            style: style.to_owned(),
            label,
            min,
            max,
            accent,
            background_color,
            background: background.filter(|b| !b.trim().is_empty()).map(PathBuf::from),
        })
    }
}

/// Short uppercase label for a sensor key such as `gpu0:temp` -> `GPU`, `system:cpu.load` -> `CPU`.
pub fn default_gauge_label(sensor: &str) -> String {
    let lower = sensor.to_ascii_lowercase();
    for (needle, label) in [("gpu", "GPU"), ("cpu", "CPU"), ("ram", "RAM"), ("mem", "RAM"), ("pump", "PUMP"), ("fan", "FAN"), ("coolant", "COOLANT"), ("liquid", "LIQUID")] {
        if lower.contains(needle) {
            return label.to_owned();
        }
    }
    let tail = lower.rsplit([':', '/', '.']).next().unwrap_or("");
    tail.chars().filter(char::is_ascii_alphanumeric).take(8).collect::<String>().to_ascii_uppercase()
}

/// What a gauge frame depends on: the rounded value and the unit (`None` = no reading).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GaugeKey {
    pub bucket: Option<i32>,
    unit: u8,
}

impl GaugeKey {
    pub const NONE: GaugeKey = GaugeKey { bucket: None, unit: 0 };

    /// Quantize a sensor reading; non-finite values count as "no reading".
    pub fn from_reading(reading: Option<(f32, SensorUnit)>) -> Self {
        match reading {
            Some((v, unit)) if v.is_finite() => GaugeKey {
                bucket: Some(v.round().clamp(-99_999.0, 99_999.0) as i32),
                unit: match unit {
                    SensorUnit::Celsius => 1,
                    SensorUnit::Rpm => 2,
                    SensorUnit::Percent => 3,
                    SensorUnit::Watts => 4,
                    SensorUnit::Mhz => 5,
                    SensorUnit::Megabytes => 6,
                    SensorUnit::Other => 0,
                },
            },
            _ => Self::NONE,
        }
    }

    /// Natural full scale of the unit, for panels that have no per-sensor scale setting.
    pub(crate) fn default_max(self) -> f32 {
        match self.unit {
            2 => 3000.0,
            4 => 400.0,
            5 => 6000.0,
            6 => 16384.0,
            _ => 100.0,
        }
    }

    pub(crate) fn unit_text(self) -> &'static str {
        match self.unit {
            1 => "°C",
            2 => "RPM",
            3 => "%",
            4 => "W",
            5 => "MHZ",
            6 => "MB",
            _ => "",
        }
    }
}

/// Small LRU of encoded frames.
pub struct FrameCache<K> {
    cap: usize,
    tick: u64,
    map: HashMap<K, (Arc<EncodedImage>, u64)>,
}

/// Gauge frames by value and background frame index.
pub type GaugeCache = FrameCache<(GaugeKey, usize)>;

impl<K: std::hash::Hash + Eq + Clone> FrameCache<K> {
    pub fn new(cap: usize) -> Self {
        Self { cap: cap.max(1), tick: 0, map: HashMap::new() }
    }

    pub fn get(&mut self, key: &K) -> Option<Arc<EncodedImage>> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(key).map(|e| {
            e.1 = tick;
            Arc::clone(&e.0)
        })
    }

    pub fn put(&mut self, key: K, frame: Arc<EncodedImage>) {
        self.tick += 1;
        if !self.map.contains_key(&key) && self.map.len() >= self.cap {
            if let Some(oldest) = self.map.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| k.clone()) {
                self.map.remove(&oldest);
            }
        }
        self.map.insert(key, (frame, self.tick));
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Animated backgrounds keep at most this many frames.
pub const MAX_BACKGROUND_FRAMES: usize = 60;
/// Animated backgrounds are played at this frame rate at most.
const BACKGROUND_FPS: u32 = 12;
/// Memory budget for the decoded frames of an animated background.
const BACKGROUND_BUDGET: usize = 96 * 1024 * 1024;

/// Prepared background of a gauge or panel: a flat color, one dimmed image, or the pre-scaled
/// and pre-dimmed frames of an animated GIF (frame count and rate limited, see
/// [`MAX_BACKGROUND_FRAMES`]).
pub(crate) struct Backdrop {
    /// Never empty; the delay is meaningful for animations only.
    frames: Vec<(Pixmap, Duration)>,
}

impl Backdrop {
    /// `size` is the upright size the overlay is drawn at.
    pub(crate) fn new(info: &DisplayInfo, size: (u32, u32), path: Option<&Path>, flat: Rgb) -> Result<Self> {
        let blank = || Pixmap::new(size.0, size.1).ok_or_else(|| RenderError::Invalid("display has no size".into()));
        let Some(path) = path else {
            let mut pm = blank()?;
            pm.fill(color(flat, 255));
            return Ok(Self { frames: vec![(pm, Duration::ZERO)] });
        };
        let dimmed = |src: RgbImage, filter: FilterType| -> Result<Pixmap> {
            let fitted = fit_image(src, size.0, size.1, zerorgb_core::display::FitMode::Cover, 0, filter);
            let mut pm = blank()?;
            let data = pm.data_mut();
            for (i, rgb) in fitted.pixels().enumerate() {
                for (c, v) in rgb.0.iter().enumerate() {
                    data[i * 4 + c] = (f32::from(*v) * BACKGROUND_DIM).round() as u8;
                }
                data[i * 4 + 3] = 255;
            }
            Ok(pm)
        };
        // Pass 1: frame timing only (frames are dropped right away), so memory stays flat.
        let mut source = open_source(path)?;
        let (first, d0) = source.next().ok_or_else(|| RenderError::Decode("image has no frames".into()))??;
        let norm = |d: Duration| if d < crate::MIN_GIF_DELAY { crate::DEFAULT_GIF_DELAY } else { d };
        let mut delays = vec![norm(d0)];
        for item in source {
            delays.push(norm(item?.1));
        }
        if delays.len() == 1 {
            return Ok(Self { frames: vec![(dimmed(first, FilterType::Lanczos3)?, Duration::ZERO)] });
        }
        let interval = Duration::from_secs_f64(1.0 / f64::from(info.max_fps.clamp(1, BACKGROUND_FPS)));
        let mut starts = Vec::with_capacity(delays.len());
        let mut t = Duration::ZERO;
        for d in &delays {
            starts.push(t);
            t += *d;
        }
        let total = t;
        // Keep a frame once `interval` has passed since the last kept one, then thin evenly.
        let mut keep = vec![0usize];
        for (i, s) in starts.iter().enumerate().skip(1) {
            if *s + Duration::from_millis(1) >= starts[*keep.last().unwrap_or(&0)] + interval {
                keep.push(i);
            }
        }
        let cap = MAX_BACKGROUND_FRAMES.min(BACKGROUND_BUDGET / (size.0 as usize * size.1 as usize * 4).max(1)).max(1);
        if keep.len() > cap {
            keep = (0..cap).map(|k| keep[k * keep.len() / cap]).collect();
        }
        if keep.len() == 1 {
            return Ok(Self { frames: vec![(dimmed(first, FilterType::Lanczos3)?, Duration::ZERO)] });
        }
        // Pass 2: decode again and keep only the selected frames, scaled and dimmed.
        let mut frames = Vec::with_capacity(keep.len());
        let mut next = 0usize;
        for (i, item) in open_source(path)?.enumerate() {
            if next >= keep.len() {
                break;
            }
            let (img, _) = item?;
            if i == keep[next] {
                let end = keep.get(next + 1).map_or(total, |&n| starts[n]);
                frames.push((dimmed(img, FilterType::Triangle)?, (end - starts[i]).max(interval)));
                next += 1;
            }
        }
        if frames.is_empty() {
            return Err(RenderError::Decode("image has no frames".into()));
        }
        Ok(Self { frames })
    }

    pub(crate) fn len(&self) -> usize {
        self.frames.len()
    }

    pub(crate) fn frame(&self, idx: usize) -> &Pixmap {
        &self.frames[idx % self.frames.len()].0
    }

    pub(crate) fn delay(&self, idx: usize) -> Duration {
        self.frames[idx % self.frames.len()].1
    }
}

/// Size of the upright picture for a panel, the user's rotation and the mounting offset.
pub(crate) fn upright_size(info: &DisplayInfo, rotation: u16) -> (u32, u32) {
    let offset = info.rotation_offset % 360;
    let (vw, vh) = if offset % 180 == 90 { (info.height, info.width) } else { (info.width, info.height) };
    if rotation % 180 == 90 { (vh, vw) } else { (vw, vh) }
}

/// Pixmap -> upright RGB image -> rotated into the panel's native orientation -> encoded.
pub(crate) fn finish_frame(info: &DisplayInfo, rotation: u16, pm: &Pixmap) -> Result<EncodedImage> {
    let mut img = RgbImage::new(pm.width(), pm.height());
    let data = pm.data();
    for (i, dst) in img.pixels_mut().enumerate() {
        dst.0 = [data[i * 4], data[i * 4 + 1], data[i * 4 + 2]];
    }
    encode(info, &rotate(rotate(img, rotation), info.rotation_offset % 360))
}

/// Draws and caches the frames of one gauge on one panel.
pub struct GaugeRenderer {
    info: DisplayInfo,
    params: GaugeParams,
    rotation: u16,
    backdrop: Backdrop,
    cache: GaugeCache,
    renders: usize,
}

impl GaugeRenderer {
    pub fn new(info: &DisplayInfo, params: GaugeParams, rotation: u16) -> Result<Self> {
        check_args(info, rotation)?;
        // Same geometry as media: the viewer sees `fit` after the panel offset; the user's own
        // rotation turns the upright picture.
        let size = upright_size(info, rotation);
        let backdrop = Backdrop::new(info, size, params.background.as_deref(), params.background_color)?;
        Ok(Self { info: info.clone(), params, rotation, backdrop, cache: GaugeCache::new(GAUGE_CACHE_CAP), renders: 0 })
    }

    /// Number of background frames (1 unless the background is an animated GIF).
    pub fn frame_count(&self) -> usize {
        self.backdrop.len()
    }

    /// How long background frame `idx` stays on screen (zero for a still background).
    pub fn frame_delay(&self, idx: usize) -> Duration {
        self.backdrop.delay(idx)
    }

    /// Cached frame for `key` over the first background frame.
    pub fn frame(&mut self, key: GaugeKey) -> Result<Arc<EncodedImage>> {
        self.frame_at(key, 0)
    }

    /// Cached frame for `key` over background frame `idx`; draws and encodes it on a miss.
    pub fn frame_at(&mut self, key: GaugeKey, idx: usize) -> Result<Arc<EncodedImage>> {
        let idx = idx % self.backdrop.len();
        if let Some(hit) = self.cache.get(&(key, idx)) {
            return Ok(hit);
        }
        let frame = Arc::new(self.render_uncached(key, idx)?);
        self.renders += 1;
        self.cache.put((key, idx), Arc::clone(&frame));
        Ok(frame)
    }

    /// How many frames were actually drawn (cache misses).
    pub fn renders(&self) -> usize {
        self.renders
    }

    pub fn cached_frames(&self) -> usize {
        self.cache.len()
    }

    fn render_uncached(&self, key: GaugeKey, idx: usize) -> Result<EncodedImage> {
        let mut pm = self.backdrop.frame(idx).clone();
        match self.params.style.as_str() {
            "minimal" => draw_minimal(&mut pm, &self.params, key),
            _ => draw_ring(&mut pm, &self.params, key),
        }
        finish_frame(&self.info, self.rotation, &pm)
    }
}

/// One-shot render without cache (also used by plugin tooling and the tests).
pub fn render_gauge(info: &DisplayInfo, params: &GaugeParams, rotation: u16, reading: Option<(f32, SensorUnit)>) -> Result<EncodedImage> {
    GaugeRenderer::new(info, params.clone(), rotation)?.render_uncached(GaugeKey::from_reading(reading), 0)
}

// ------------------------------------------------------------------------------------------
// Drawing
// ------------------------------------------------------------------------------------------

pub(crate) fn color(c: Rgb, a: u8) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, a)
}

pub(crate) fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

pub(crate) fn lerp(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Rgb::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// Position of the value on the scale, 0..=1.
fn fraction(p: &GaugeParams, key: GaugeKey) -> Option<f32> {
    key.bucket.map(|b| ((b as f32 - p.min) / (p.max - p.min)).clamp(0.0, 1.0))
}

/// Parts of the scale to paint, as `(from, to, color)` fractions: the accent up to 85 %, then a
/// warm amber -> red-orange segment that deepens towards the end of the scale.
pub(crate) fn segments(accent: Rgb, frac: f32) -> Vec<(f32, f32, Rgb)> {
    let mut v = vec![(0.0, frac.min(WARN_FROM), accent)];
    if frac > WARN_FROM {
        let t = (frac - WARN_FROM) / (1.0 - WARN_FROM);
        v.push((WARN_FROM, frac, lerp(WARM, WARN, t)));
    }
    v
}

/// Circular arc as cubic Béziers; angles in degrees, clockwise from 3 o'clock (y points down).
pub(crate) fn arc_path(cx: f32, cy: f32, r: f32, start: f32, sweep: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let steps = (sweep.abs() / 90.0).ceil().max(1.0) as u32;
    let da = (sweep / steps as f32).to_radians();
    let k = 4.0 / 3.0 * (da / 4.0).tan();
    let mut a = start.to_radians();
    pb.move_to(cx + r * a.cos(), cy + r * a.sin());
    for _ in 0..steps {
        let b = a + da;
        let (p0, p1) = ((a.cos(), a.sin()), (b.cos(), b.sin()));
        pb.cubic_to(cx + r * (p0.0 - k * p0.1), cy + r * (p0.1 + k * p0.0), cx + r * (p1.0 + k * p1.1), cy + r * (p1.1 - k * p1.0), cx + r * p1.0, cy + r * p1.1);
        a = b;
    }
    pb.finish()
}

pub(crate) fn round_stroke(width: f32) -> Stroke {
    Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() }
}

pub(crate) fn value_text(key: GaugeKey) -> String {
    key.bucket.map_or_else(|| "--".to_owned(), |b| b.to_string())
}

pub(crate) const WHITE: Color = Color::WHITE;

pub(crate) fn dim_white() -> Color {
    Color::from_rgba8(255, 255, 255, 165)
}

/// Draw `text` horizontally centered on `cx`, glyph tops at `top`, glyph height `h` pixels.
pub(crate) fn centered(pm: &mut Pixmap, text: &str, cx: f32, top: f32, h: f32, c: Color) {
    let s = h / GLYPH_H;
    draw_text(pm, text, cx - text_units(text) * s / 2.0, top, s, c);
}

/// Big value with the unit small at its top-right, the pair centered on `cx`; the value's glyph
/// height is at most `h` and shrinks so that the pair fits `max_w` pixels.
pub(crate) fn value_with_unit(pm: &mut Pixmap, key: GaugeKey, cx: f32, top: f32, h: f32, max_w: f32) {
    let text = value_text(key);
    let unit = key.unit_text();
    const UNIT_SCALE: f32 = 0.45;
    let units = text_units(&text) + if unit.is_empty() { 0.0 } else { 1.6 + text_units(unit) * UNIT_SCALE };
    let s = (h / GLYPH_H).min(max_w / units);
    // Keep the vertical center when the value shrank.
    let top = top + (h - s * GLYPH_H) / 2.0;
    let x0 = cx - units * s / 2.0;
    draw_text(pm, &text, x0, top, s, WHITE);
    if !unit.is_empty() {
        let ux = x0 + (text_units(&text) + 1.6) * s;
        draw_text(pm, unit, ux, top, s * UNIT_SCALE, dim_white());
    }
}

fn draw_ring(pm: &mut Pixmap, p: &GaugeParams, key: GaugeKey) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    ring_widget(pm, w / 2.0, h / 2.0, w.min(h) / 2.0, fraction(p, key), p.accent, key, &p.label);
}

/// Round dial of outer radius `r` centered on (`cx`, `cy`): 270 degree track and progress arc,
/// the value with its unit in the middle and `label` below it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ring_widget(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, frac: Option<f32>, accent: Rgb, key: GaugeKey, label: &str) {
    let arc_r = r * 0.80;
    let thick = r * 0.105;
    if let Some(track) = arc_path(cx, cy, arc_r, 135.0, 270.0) {
        pm.stroke_path(&track, &paint(Color::from_rgba8(255, 255, 255, 38)), &round_stroke(thick), Transform::identity(), None);
    }
    if let Some(frac) = frac {
        for (f0, f1, c) in segments(accent, frac).into_iter().filter(|s| s.1 > s.0) {
            if let Some(fg) = arc_path(cx, cy, arc_r, 135.0 + 270.0 * f0, 270.0 * (f1 - f0)) {
                pm.stroke_path(&fg, &paint(color(c, 255)), &round_stroke(thick), Transform::identity(), None);
            }
        }
    }
    value_with_unit(pm, key, cx, cy - r * 0.40, r * 0.52, r * 1.12);
    centered(pm, label, cx, cy + r * 0.33, r * 0.15, dim_white());
}

fn draw_minimal(pm: &mut Pixmap, p: &GaugeParams, key: GaugeKey) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let s = w.min(h);
    value_with_unit(pm, key, cx, cy - s * 0.30, s * 0.40, s * 0.80);
    // Progress bar: a stroked line with round caps is a pill.
    let bar_w = s * 0.56;
    let bar_h = s * 0.045;
    let y = cy + s * 0.20;
    let (x0, x1) = (cx - bar_w / 2.0 + bar_h / 2.0, cx + bar_w / 2.0 - bar_h / 2.0);
    let line = |a: f32, b: f32| {
        let mut pb = PathBuilder::new();
        pb.move_to(a, y);
        pb.line_to(b, y);
        pb.finish()
    };
    if let Some(track) = line(x0, x1) {
        pm.stroke_path(&track, &paint(Color::from_rgba8(255, 255, 255, 38)), &round_stroke(bar_h), Transform::identity(), None);
    }
    if let Some(frac) = fraction(p, key) {
        for (f0, f1, c) in segments(p.accent, frac) {
            if let Some(fg) = line(x0 + (x1 - x0) * f0, x0 + (x1 - x0) * f1) {
                pm.stroke_path(&fg, &paint(color(c, 255)), &round_stroke(bar_h), Transform::identity(), None);
            }
        }
    }
    centered(pm, &p.label, cx, cy + s * 0.31, s * 0.075, dim_white());
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerorgb_core::display::{DisplayShape, ImageFormat};

    fn info(w: u32, h: u32, shape: DisplayShape) -> DisplayInfo {
        DisplayInfo {
            id: "lcd".into(),
            name: "LCD".into(),
            width: w,
            height: h,
            shape,
            format: ImageFormat::Jpeg,
            max_fps: 20,
            max_bytes: Some(60_000),
            has_brightness: false,
            keepalive_ms: None,
            rotation_offset: 0,
        }
    }

    fn params(style: &str) -> GaugeParams {
        GaugeParams::new(style, "gpu0:temp", None, 0.0, 100.0, Rgb::new(0, 229, 255), Rgb::new(11, 13, 18), None).unwrap()
    }

    fn rd(v: f32) -> Option<(f32, SensorUnit)> {
        Some((v, SensorUnit::Celsius))
    }

    #[test]
    fn styles_render_valid_jpegs_that_differ_by_value() {
        for (w, h, shape) in [(400, 400, DisplayShape::Circle), (320, 320, DisplayShape::Circle), (480, 272, DisplayShape::Rect)] {
            let i = info(w, h, shape);
            for style in GAUGE_STYLES {
                let p = params(style);
                let a = render_gauge(&i, &p, 0, rd(20.0)).unwrap();
                let b = render_gauge(&i, &p, 0, rd(80.0)).unwrap();
                let n = render_gauge(&i, &p, 0, None).unwrap();
                for f in [&a, &b, &n] {
                    assert_eq!((f.width, f.height), (w, h));
                    assert_eq!(&f.data[..2], &[0xFF, 0xD8], "{style} {w}x{h}");
                    assert!(f.data.len() <= 60_000, "{style} {w}x{h}: {} bytes", f.data.len());
                }
                assert_ne!(a.data, b.data, "{style} {w}x{h}");
                assert_ne!(a.data, n.data, "{style} {w}x{h}");
                assert_ne!(b.data, n.data, "{style} {w}x{h}");
            }
        }
    }

    #[test]
    fn rotation_and_offset_change_the_frame_and_keep_the_size() {
        let mut i = info(400, 300, DisplayShape::Rect);
        let p = params("ring");
        let up = render_gauge(&i, &p, 0, rd(50.0)).unwrap();
        let turned = render_gauge(&i, &p, 180, rd(50.0)).unwrap();
        assert_ne!(up.data, turned.data);
        i.rotation_offset = 90;
        let off = render_gauge(&i, &p, 90, rd(50.0)).unwrap();
        assert_eq!((off.width, off.height), (400, 300));
    }

    #[test]
    fn cache_hits_the_same_integer_and_evicts_the_oldest() {
        let mut r = GaugeRenderer::new(&info(160, 160, DisplayShape::Circle), params("ring"), 0).unwrap();
        let a = r.frame(GaugeKey::from_reading(rd(45.0))).unwrap();
        let b = r.frame(GaugeKey::from_reading(rd(45.2))).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(r.renders(), 1);
        r.frame(GaugeKey::from_reading(rd(46.0))).unwrap();
        assert_eq!(r.renders(), 2);
        for v in 0..200 {
            r.frame(GaugeKey::from_reading(rd(v as f32))).unwrap();
        }
        assert_eq!(r.cached_frames(), GAUGE_CACHE_CAP);
    }

    #[test]
    fn labels_and_validation() {
        assert_eq!(default_gauge_label("gpu0:temp"), "GPU");
        assert_eq!(default_gauge_label("system:cpu.load"), "CPU");
        assert_eq!(default_gauge_label("device:x/y:coolant"), "COOLANT");
        assert_eq!(default_gauge_label("foo:bar_baz"), "BARBAZ");
        assert!(GaugeParams::new("nope", "a", None, 0.0, 1.0, Rgb::WHITE, Rgb::BLACK, None).is_err());
        assert!(GaugeParams::new("ring", "a", None, 5.0, 5.0, Rgb::WHITE, Rgb::BLACK, None).is_err());
    }

    /// Writes sample frames for eyeballing: `ZERORGB_GAUGE_DUMP=<dir> cargo test -p zerorgb-display dump -- --ignored`.
    #[test]
    #[ignore]
    fn dump_gauges() {
        let Some(dir) = std::env::var_os("ZERORGB_GAUGE_DUMP") else { return };
        let i = info(400, 400, DisplayShape::Circle);
        for style in GAUGE_STYLES {
            for (n, r) in [("cpu", Some((53.0, SensorUnit::Celsius))), ("hot", Some((93.0, SensorUnit::Percent))), ("rpm", Some((1850.0, SensorUnit::Rpm))), ("none", None)] {
                let f = render_gauge(&i, &params(style), 0, r).unwrap();
                std::fs::write(std::path::Path::new(&dir).join(format!("{style}-{n}.jpg")), &f.data).unwrap();
            }
        }
    }

    #[test]
    fn every_glyph_draws_without_panicking() {
        let mut pm = Pixmap::new(400, 60).unwrap();
        draw_text(&mut pm, "0123456789 .-%°ABCDEFGHIJKLMNOPQRSTUVWXYZ", 2.0, 10.0, 2.0, Color::WHITE);
        assert!(pm.data().iter().any(|&b| b != 0));
    }
}

#[cfg(test)]
mod gif_tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, RgbaImage};
    use zerorgb_core::display::{DisplayShape, ImageFormat};

    /// Writes an in-memory-built animated GIF of `n` frames (each a different gray) to a temp file.
    fn write_gif(name: &str, n: u32, delay_ms: u32) -> PathBuf {
        let path = std::env::temp_dir().join(format!("zerorgb-{name}-{}.gif", std::process::id()));
        let mut enc = GifEncoder::new(std::fs::File::create(&path).unwrap());
        for i in 0..n {
            let v = (i * 255 / n.max(1)) as u8;
            let img = RgbaImage::from_pixel(32, 32, image::Rgba([v, 255 - v, 90, 255]));
            enc.encode_frame(Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(delay_ms, 1))).unwrap();
        }
        path
    }

    fn info() -> DisplayInfo {
        DisplayInfo {
            id: "lcd".into(),
            name: "LCD".into(),
            width: 200,
            height: 200,
            shape: DisplayShape::Circle,
            format: ImageFormat::Jpeg,
            max_fps: 30,
            max_bytes: Some(60_000),
            has_brightness: false,
            keepalive_ms: None,
            rotation_offset: 0,
        }
    }

    fn renderer(path: &std::path::Path) -> GaugeRenderer {
        let p = GaugeParams::new("ring", "gpu0:temp", None, 0.0, 100.0, Rgb::new(0, 229, 255), Rgb::BLACK, path.to_str()).unwrap();
        GaugeRenderer::new(&info(), p, 0).unwrap()
    }

    #[test]
    fn animated_background_yields_distinct_frames_within_the_limit() {
        let small = write_gif("gauge-small", 5, 100);
        let mut r = renderer(&small);
        assert_eq!(r.frame_count(), 5);
        let key = GaugeKey::from_reading(Some((50.0, SensorUnit::Celsius)));
        let frames: Vec<_> = (0..5).map(|i| r.frame_at(key, i).unwrap()).collect();
        for f in &frames {
            assert_eq!(&f.data[..2], &[0xFF, 0xD8]);
        }
        assert_ne!(frames[0].data, frames[1].data);
        assert_ne!(frames[1].data, frames[4].data);
        assert!(r.frame_delay(0) >= Duration::from_millis(83));
        // Wraps around; the loop's second lap comes from the cache.
        let renders = r.renders();
        assert!(Arc::ptr_eq(&frames[0], &r.frame_at(key, 5).unwrap()));
        assert_eq!(r.renders(), renders);

        // 150 frames are thinned to the limit.
        let big = write_gif("gauge-big", 150, 100);
        let r = renderer(&big);
        assert!(r.frame_count() > 1 && r.frame_count() <= MAX_BACKGROUND_FRAMES, "{}", r.frame_count());

        // 50 fps source: capped to ~12 fps, so far fewer frames than the source has.
        let fast = write_gif("gauge-fast", 40, 20);
        let r = renderer(&fast);
        assert!(r.frame_count() < 40 && r.frame_count() > 1, "{}", r.frame_count());
        assert!(r.frame_delay(0) >= Duration::from_millis(80));
        for p in [small, big, fast] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn a_still_background_has_one_frame() {
        let one = write_gif("gauge-one", 1, 100);
        assert_eq!(renderer(&one).frame_count(), 1);
        let _ = std::fs::remove_file(one);
    }
}
