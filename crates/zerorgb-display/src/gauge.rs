//! Live sensor gauges: vector-drawn (`tiny-skia`) round dials and a minimal big-number style.
//!
//! A [`GaugeRenderer`] is bound to one display, one gauge configuration and one user rotation.
//! The sensor value is quantized to an integer bucket ([`GaugeKey`]); encoded frames are kept in
//! a small LRU ([`GaugeCache`]) so a value that was shown before costs neither drawing nor JPEG
//! encoding. The runtime shares one renderer between all screens with identical configuration.

use crate::font;
use crate::{check_args, encode, fit_image, open_source, rotate, RenderError, Result};
use image::imageops::FilterType;
use image::RgbImage;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tiny_skia::{Color, LineCap, LineJoin, Paint, Pixmap, Stroke};
use zerorgb_core::display::{DisplayInfo, EncodedImage, GAUGE_STYLES};
use zerorgb_core::sensor::SensorUnit;
use zerorgb_core::Rgb;

/// Frames kept per renderer.
pub const GAUGE_CACHE_CAP: usize = 128;
/// Background images are darkened to this brightness for legibility.
const BACKGROUND_DIM: f32 = 0.55;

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
    /// End color of the gradient (derived from `accent` unless set).
    pub accent_end: Rgb,
    pub text_color: Rgb,
    /// `None` = derived from the unit (TEMP, LOAD, RPM, ...).
    pub sublabel: Option<String>,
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
            return Err(RenderError::Invalid(format!(
                "unknown gauge style {style:?}"
            )));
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
            background: background
                .filter(|b| !b.trim().is_empty())
                .map(PathBuf::from),
            accent_end: derive_end(accent),
            text_color: Rgb::WHITE,
            sublabel: None,
        })
    }

    /// Gradient end color, text color and sub label (`None` / blank keep the derived defaults).
    pub fn with_look(
        mut self,
        accent_end: Option<Rgb>,
        text_color: Rgb,
        sublabel: Option<&str>,
    ) -> Self {
        if let Some(e) = accent_end {
            self.accent_end = e;
        }
        self.text_color = text_color;
        self.sublabel = sublabel
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self
    }
}

/// Short uppercase label for a sensor key such as `gpu0:temp` -> `GPU`, `system:cpu.load` -> `CPU`.
pub fn default_gauge_label(sensor: &str) -> String {
    let lower = sensor.to_ascii_lowercase();
    for (needle, label) in [
        ("gpu", "GPU"),
        ("cpu", "CPU"),
        ("ram", "RAM"),
        ("mem", "RAM"),
        ("pump", "PUMP"),
        ("fan", "FAN"),
        ("coolant", "COOLANT"),
        ("liquid", "LIQUID"),
    ] {
        if lower.contains(needle) {
            return label.to_owned();
        }
    }
    let tail = lower.rsplit([':', '/', '.']).next().unwrap_or("");
    tail.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_ascii_uppercase()
}

/// What a gauge frame depends on: the rounded value and the unit (`None` = no reading).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GaugeKey {
    pub bucket: Option<i32>,
    unit: u8,
}

impl GaugeKey {
    pub const NONE: GaugeKey = GaugeKey {
        bucket: None,
        unit: 0,
    };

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
        Self {
            cap: cap.max(1),
            tick: 0,
            map: HashMap::new(),
        }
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
            if let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, e)| e.1)
                .map(|(k, _)| k.clone())
            {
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
    pub(crate) fn new(
        info: &DisplayInfo,
        size: (u32, u32),
        path: Option<&Path>,
        flat: Rgb,
    ) -> Result<Self> {
        let blank = || {
            Pixmap::new(size.0, size.1)
                .ok_or_else(|| RenderError::Invalid("display has no size".into()))
        };
        let Some(path) = path else {
            let mut pm = blank()?;
            pm.fill(color(flat, 255));
            return Ok(Self {
                frames: vec![(pm, Duration::ZERO)],
            });
        };
        let dimmed = |src: RgbImage, filter: FilterType| -> Result<Pixmap> {
            let fitted = fit_image(
                src,
                size.0,
                size.1,
                zerorgb_core::display::FitMode::Cover,
                0,
                filter,
            );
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
        let (first, d0) = source
            .next()
            .ok_or_else(|| RenderError::Decode("image has no frames".into()))??;
        let norm = |d: Duration| {
            if d < crate::MIN_GIF_DELAY {
                crate::DEFAULT_GIF_DELAY
            } else {
                d
            }
        };
        let mut delays = vec![norm(d0)];
        for item in source {
            delays.push(norm(item?.1));
        }
        if delays.len() == 1 {
            return Ok(Self {
                frames: vec![(dimmed(first, FilterType::Lanczos3)?, Duration::ZERO)],
            });
        }
        let interval =
            Duration::from_secs_f64(1.0 / f64::from(info.max_fps.clamp(1, BACKGROUND_FPS)));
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
        let cap = MAX_BACKGROUND_FRAMES
            .min(BACKGROUND_BUDGET / (size.0 as usize * size.1 as usize * 4).max(1))
            .max(1);
        if keep.len() > cap {
            keep = (0..cap).map(|k| keep[k * keep.len() / cap]).collect();
        }
        if keep.len() == 1 {
            return Ok(Self {
                frames: vec![(dimmed(first, FilterType::Lanczos3)?, Duration::ZERO)],
            });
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
                frames.push((
                    dimmed(img, FilterType::Triangle)?,
                    (end - starts[i]).max(interval),
                ));
                next += 1;
            }
        }
        if frames.is_empty() {
            return Err(RenderError::Decode("image has no frames".into()));
        }
        Ok(Self { frames })
    }

    /// Single-frame backdrop for previews: the first frame of `path` (dimmed) or the flat color.
    pub(crate) fn still(size: (u32, u32), path: Option<&Path>, flat: Rgb) -> Result<Self> {
        let mut pm = Pixmap::new(size.0, size.1)
            .ok_or_else(|| RenderError::Invalid("display has no size".into()))?;
        match path {
            None => pm.fill(color(flat, 255)),
            Some(p) => {
                let (src, _) = open_source(p)?
                    .next()
                    .ok_or_else(|| RenderError::Decode("image has no frames".into()))??;
                let fitted = fit_image(
                    src,
                    size.0,
                    size.1,
                    zerorgb_core::display::FitMode::Cover,
                    0,
                    FilterType::Triangle,
                );
                let data = pm.data_mut();
                for (i, rgb) in fitted.pixels().enumerate() {
                    for (c, v) in rgb.0.iter().enumerate() {
                        data[i * 4 + c] = (f32::from(*v) * BACKGROUND_DIM).round() as u8;
                    }
                    data[i * 4 + 3] = 255;
                }
            }
        }
        Ok(Self {
            frames: vec![(pm, Duration::ZERO)],
        })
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
    let (vw, vh) = if offset % 180 == 90 {
        (info.height, info.width)
    } else {
        (info.width, info.height)
    };
    if rotation % 180 == 90 {
        (vh, vw)
    } else {
        (vw, vh)
    }
}

/// Pixmap -> upright RGB image -> rotated into the panel's native orientation -> encoded.
pub(crate) fn finish_frame(info: &DisplayInfo, rotation: u16, pm: &Pixmap) -> Result<EncodedImage> {
    let mut img = RgbImage::new(pm.width(), pm.height());
    let data = pm.data();
    for (i, dst) in img.pixels_mut().enumerate() {
        dst.0 = [data[i * 4], data[i * 4 + 1], data[i * 4 + 2]];
    }
    encode(
        info,
        &rotate(rotate(img, rotation), info.rotation_offset % 360),
    )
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
        let backdrop = Backdrop::new(
            info,
            size,
            params.background.as_deref(),
            params.background_color,
        )?;
        Ok(Self {
            info: info.clone(),
            params,
            rotation,
            backdrop,
            cache: GaugeCache::new(GAUGE_CACHE_CAP),
            renders: 0,
        })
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
pub fn render_gauge(
    info: &DisplayInfo,
    params: &GaugeParams,
    rotation: u16,
    reading: Option<(f32, SensorUnit)>,
) -> Result<EncodedImage> {
    GaugeRenderer::new(info, params.clone(), rotation)?
        .render_uncached(GaugeKey::from_reading(reading), 0)
}

/// Upright pixmap -> JPEG whose longer edge is at most `max_edge` (live previews in the UI).
pub(crate) fn upright_jpeg(pm: &Pixmap, max_edge: u32) -> Result<Vec<u8>> {
    let mut img = RgbImage::new(pm.width(), pm.height());
    for (i, dst) in img.pixels_mut().enumerate() {
        let d = pm.data();
        dst.0 = [d[i * 4], d[i * 4 + 1], d[i * 4 + 2]];
    }
    let scale = (f64::from(max_edge.max(16)) / f64::from(pm.width().max(pm.height()))).min(1.0);
    if scale < 1.0 {
        let (w, h) = (
            ((f64::from(pm.width()) * scale).round() as u32).max(1),
            ((f64::from(pm.height()) * scale).round() as u32).max(1),
        );
        img = image::imageops::resize(&img, w, h, FilterType::Triangle);
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut std::io::Cursor::new(&mut out), 85)
        .encode_image(&img)
        .map_err(|e| RenderError::Decode(e.to_string()))?;
    Ok(out)
}

/// Small upright JPEG of a gauge as the viewer sees it (rotation and panel offset decide the
/// aspect ratio, the picture itself is never turned). Uses the first frame of an animated background.
pub fn preview_gauge_jpeg(
    info: &DisplayInfo,
    params: &GaugeParams,
    rotation: u16,
    reading: Option<(f32, SensorUnit)>,
    max_edge: u32,
) -> Result<Vec<u8>> {
    check_args(info, rotation)?;
    let mut pm = Backdrop::still(
        upright_size(info, rotation),
        params.background.as_deref(),
        params.background_color,
    )?
    .frame(0)
    .clone();
    let key = GaugeKey::from_reading(reading);
    match params.style.as_str() {
        "minimal" => draw_minimal(&mut pm, params, key),
        _ => draw_ring(&mut pm, params, key),
    }
    upright_jpeg(&pm, max_edge)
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
    key.bucket
        .map(|b| ((b as f32 - p.min) / (p.max - p.min)).clamp(0.0, 1.0))
}

pub(crate) fn round_stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    }
}

/// Text of the big number: the rounded value, with `°C`, `%` or `W` attached (RPM and the other
/// units go to the sub label), `--` without a reading.
pub(crate) fn value_text(key: GaugeKey) -> String {
    match key.bucket {
        None => "--".to_owned(),
        Some(b) => match key.unit {
            1 | 3 | 4 => format!("{b}{}", key.unit_text()),
            _ => b.to_string(),
        },
    }
}

/// Sub label derived from the unit: `TEMP`, `LOAD`, `RPM`, `POWER`, `MHZ`, `MB`.
pub(crate) fn auto_sublabel(key: GaugeKey) -> &'static str {
    match key.unit {
        1 => "TEMP",
        2 => "RPM",
        3 => "LOAD",
        4 => "POWER",
        5 => "MHZ",
        6 => "MB",
        _ => "",
    }
}

/// Fallback end color of a gradient: shift the hue by 45 degrees (towards blue/violet for cool
/// colors, towards purple for pinks) and make it bright.
pub(crate) fn derive_end(c: Rgb) -> Rgb {
    let (r, g, b) = (
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let mut h = if d <= f32::EPSILON {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max <= 0.0 { 0.0 } else { d / max };
    let (s, v) = (
        if s < 0.05 { s } else { (s * 0.95).max(0.45) },
        max.max(0.9),
    );
    h = (if h >= 250.0 { h - 45.0 } else { h + 45.0 }).rem_euclid(360.0);
    let (c_, hp) = (v * s, h / 60.0);
    let x = c_ * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r1, g1, b1) = match hp as u32 {
        0 => (c_, x, 0.0),
        1 => (x, c_, 0.0),
        2 => (0.0, c_, x),
        3 => (0.0, x, c_),
        4 => (x, 0.0, c_),
        _ => (c_, 0.0, x),
    };
    let m = v - c_;
    let q = |f: f32| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgb::new(q(r1), q(g1), q(b1))
}

/// Dark saturated base ring under the gradient arc.
pub(crate) fn track_color(end: Rgb) -> Rgb {
    end.scale(0.24)
}

/// Fill a signed-distance shape: `f(x, y)` gives the distance to the shape's edge in pixels
/// (negative inside) and its color; the edge is anti-aliased over one pixel.
fn fill_sdf(
    pm: &mut Pixmap,
    bbox: (f32, f32, f32, f32),
    opacity: f32,
    f: impl Fn(f32, f32) -> (f32, Rgb),
) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let (x0, y0) = (
        (bbox.0.floor() as i32).max(0),
        (bbox.1.floor() as i32).max(0),
    );
    let (x1, y1) = ((bbox.2.ceil() as i32).min(w), (bbox.3.ceil() as i32).min(h));
    let data = pm.data_mut();
    for y in y0..y1 {
        for x in x0..x1 {
            let (sd, c) = f(x as f32 + 0.5, y as f32 + 0.5);
            let a = (0.5 - sd).clamp(0.0, 1.0) * opacity;
            if a <= 0.0 {
                continue;
            }
            let i = (y as usize * w as usize + x as usize) * 4;
            let blend =
                |dst: u8, src: u8| (f32::from(src) * a + f32::from(dst) * (1.0 - a)).round() as u8;
            data[i] = blend(data[i], c.r);
            data[i + 1] = blend(data[i + 1], c.g);
            data[i + 2] = blend(data[i + 2], c.b);
            data[i + 3] = (255.0 * a + f32::from(data[i + 3]) * (1.0 - a)).round() as u8;
        }
    }
}

/// Ring band around (`cx`, `cy`) with centerline radius `r` and width `thick`, starting at 12
/// o'clock and running clockwise over `frac` (0..=1) of the circle. `frac >= 1` is a closed ring;
/// shorter arcs get round end caps. The color sweeps from `from` to `to` along the arc.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sweep_ring(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    thick: f32,
    frac: f32,
    from: Rgb,
    to: Rgb,
) {
    use std::f32::consts::{FRAC_PI_2, TAU};
    let sweep = frac.clamp(0.0, 1.0) * TAU;
    if sweep <= 0.0 {
        return;
    }
    let closed = sweep >= TAU - 1e-3;
    let half = thick / 2.0;
    let cap = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
    let (c0, c1) = (cap(-FRAC_PI_2), cap(-FRAC_PI_2 + sweep));
    let ext = r + half + 1.0;
    fill_sdf(pm, (cx - ext, cy - ext, cx + ext, cy + ext), 1.0, |x, y| {
        let (dx, dy) = (x - cx, y - cy);
        let band = ((dx * dx + dy * dy).sqrt() - r).abs() - half;
        let rel = (dy.atan2(dx) + FRAC_PI_2).rem_euclid(TAU);
        if closed {
            return (band, lerp(from, to, rel / TAU));
        }
        if rel <= sweep {
            return (band, lerp(from, to, rel / sweep));
        }
        let (d0, d1) = ((x - c0.0).hypot(y - c0.1), (x - c1.0).hypot(y - c1.1));
        if d0 < d1 {
            (d0 - half, from)
        } else {
            (d1 - half, to)
        }
    });
}

/// Horizontal pill from `x0` to `x1` (outer edges) centered on `cy`, with a gradient from `from` to `to`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pill(
    pm: &mut Pixmap,
    x0: f32,
    x1: f32,
    cy: f32,
    h: f32,
    from: Rgb,
    to: Rgb,
    opacity: f32,
) {
    let half = h / 2.0;
    let (a, b) = (x0 + half, (x1 - half).max(x0 + half));
    fill_sdf(
        pm,
        (x0 - 1.0, cy - half - 1.0, x1 + 1.0, cy + half + 1.0),
        opacity,
        |x, y| {
            let nx = x.clamp(a, b);
            (
                (x - nx).hypot(y - cy) - half,
                lerp(from, to, ((x - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0)),
            )
        },
    );
}

/// `c` with its alpha scaled by `a` (0..=1).
pub(crate) fn text_color_alpha(c: Rgb, a: f32) -> Color {
    color(c, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Draw `text` horizontally centered on `cx`, glyph tops at `top`, glyph height `h` pixels.
pub(crate) fn centered(pm: &mut Pixmap, text: &str, cx: f32, top: f32, h: f32, c: Color) {
    font::draw_text_centered(pm, text, cx, top + h / 2.0, h / 0.72, c, false);
}

/// Big bold value (`67°C`, `11%`, `980`) centered on (`cx`, `cy`); the glyphs are about `h` pixels
/// high and shrink so that the text fits `max_w`.
pub(crate) fn value_big(
    pm: &mut Pixmap,
    key: GaugeKey,
    cx: f32,
    cy: f32,
    h: f32,
    max_w: f32,
    c: Color,
) {
    let text = value_text(key);
    let px = font::fit_px(&text, h / 0.72, max_w, true);
    font::draw_text_centered(pm, &text, cx, cy, px, c, true);
}

/// Text colors of a ring.
#[derive(Clone, Copy)]
pub(crate) struct RingLook<'a> {
    pub accent: Rgb,
    pub end: Rgb,
    pub text: Rgb,
    pub label: &'a str,
    /// `None` = derived from the unit.
    pub sublabel: Option<&'a str>,
}

fn draw_ring(pm: &mut Pixmap, p: &GaugeParams, key: GaugeKey) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let look = RingLook {
        accent: p.accent,
        end: p.accent_end,
        text: p.text_color,
        label: &p.label,
        sublabel: p.sublabel.as_deref(),
    };
    ring_widget(
        pm,
        w / 2.0,
        h / 2.0,
        w.min(h) / 2.0,
        fraction(p, key),
        look,
        key,
    );
}

/// L-Connect style dial inside a square of half size `r` centered on (`cx`, `cy`): a thick
/// 360 degree ring (dark track plus gradient arc from 12 o'clock, clockwise) with the label above,
/// the huge value in the middle and the sub label below.
pub(crate) fn ring_widget(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    frac: Option<f32>,
    look: RingLook,
    key: GaugeKey,
) {
    let outer = r * 0.88;
    let thick = r * 0.25;
    let mid = outer - thick / 2.0;
    sweep_ring(
        pm,
        cx,
        cy,
        mid,
        thick,
        1.0,
        track_color(look.end),
        track_color(look.end),
    );
    if let Some(frac) = frac.filter(|f| *f > 0.0) {
        sweep_ring(pm, cx, cy, mid, thick, frac, look.accent, look.end);
    }
    let inner_w = (outer - thick) * 1.55;
    font::draw_text_centered(
        pm,
        look.label,
        cx,
        cy - 0.34 * r,
        font::fit_px(look.label, r * 0.19, inner_w, true),
        text_color_alpha(look.text, 0.75),
        true,
    );
    value_big(
        pm,
        key,
        cx,
        cy + 0.02 * r,
        r * 0.34,
        inner_w,
        color(look.text, 255),
    );
    let sub = look
        .sublabel
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| auto_sublabel(key));
    font::draw_text_centered(
        pm,
        sub,
        cx,
        cy + 0.38 * r,
        font::fit_px(sub, r * 0.16, inner_w, false),
        text_color_alpha(look.text, 0.6),
        false,
    );
}

fn draw_minimal(pm: &mut Pixmap, p: &GaugeParams, key: GaugeKey) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let s = w.min(h);
    value_big(
        pm,
        key,
        cx,
        cy - s * 0.10,
        s * 0.40,
        s * 0.80,
        color(p.text_color, 255),
    );
    let bar_w = s * 0.56;
    let bar_h = s * 0.045;
    let y = cy + s * 0.20;
    pill(
        pm,
        cx - bar_w / 2.0,
        cx + bar_w / 2.0,
        y,
        bar_h,
        track_color(p.accent_end),
        track_color(p.accent_end),
        1.0,
    );
    if let Some(frac) = fraction(p, key).filter(|f| *f > 0.0) {
        let end = cx - bar_w / 2.0 + bar_w * frac;
        pill(
            pm,
            cx - bar_w / 2.0,
            end.max(cx - bar_w / 2.0 + bar_h),
            y,
            bar_h,
            p.accent,
            p.accent_end,
            1.0,
        );
    }
    centered(
        pm,
        &p.label,
        cx,
        cy + s * 0.31,
        s * 0.075,
        text_color_alpha(p.text_color, 0.65),
    );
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
        GaugeParams::new(
            style,
            "gpu0:temp",
            None,
            0.0,
            100.0,
            Rgb::new(0, 229, 255),
            Rgb::new(11, 13, 18),
            None,
        )
        .unwrap()
    }

    fn rd(v: f32) -> Option<(f32, SensorUnit)> {
        Some((v, SensorUnit::Celsius))
    }

    #[test]
    fn styles_render_valid_jpegs_that_differ_by_value() {
        for (w, h, shape) in [
            (400, 400, DisplayShape::Circle),
            (320, 320, DisplayShape::Circle),
            (480, 272, DisplayShape::Rect),
        ] {
            let i = info(w, h, shape);
            for style in GAUGE_STYLES {
                let p = params(style);
                let a = render_gauge(&i, &p, 0, rd(20.0)).unwrap();
                let b = render_gauge(&i, &p, 0, rd(80.0)).unwrap();
                let n = render_gauge(&i, &p, 0, None).unwrap();
                for f in [&a, &b, &n] {
                    assert_eq!((f.width, f.height), (w, h));
                    assert_eq!(&f.data[..2], &[0xFF, 0xD8], "{style} {w}x{h}");
                    assert!(
                        f.data.len() <= 60_000,
                        "{style} {w}x{h}: {} bytes",
                        f.data.len()
                    );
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
        let mut r =
            GaugeRenderer::new(&info(160, 160, DisplayShape::Circle), params("ring"), 0).unwrap();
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
    fn ring_is_a_full_gradient_dial_with_real_text() {
        let i = info(400, 400, DisplayShape::Circle);
        let p = params("ring");
        let low = render_gauge(&i, &p, 0, rd(5.0)).unwrap();
        let high = render_gauge(&i, &p, 0, rd(95.0)).unwrap();
        assert_ne!(low.data, high.data);
        // Custom colors and sub label change the picture.
        let custom = params("ring").with_look(
            Some(Rgb::new(255, 0, 200)),
            Rgb::new(255, 230, 0),
            Some("CORE"),
        );
        assert_ne!(
            render_gauge(&i, &custom, 0, rd(60.0)).unwrap().data,
            render_gauge(&i, &p, 0, rd(60.0)).unwrap().data
        );
        assert_eq!(custom.sublabel.as_deref(), Some("CORE"));
        assert_eq!(auto_sublabel(GaugeKey::from_reading(rd(1.0))), "TEMP");
        assert_eq!(
            auto_sublabel(GaugeKey::from_reading(Some((1.0, SensorUnit::Rpm)))),
            "RPM"
        );
        assert_eq!(value_text(GaugeKey::from_reading(rd(67.2))), "67°C");
        assert_eq!(
            value_text(GaugeKey::from_reading(Some((980.0, SensorUnit::Rpm)))),
            "980"
        );
        assert_eq!(value_text(GaugeKey::NONE), "--");
    }

    #[test]
    fn sweep_ring_paints_only_the_swept_part_with_a_gradient() {
        let mut pm = Pixmap::new(200, 200).unwrap();
        sweep_ring(
            &mut pm,
            100.0,
            100.0,
            80.0,
            20.0,
            0.5,
            Rgb::new(255, 0, 0),
            Rgb::new(0, 0, 255),
        );
        let px = |x: usize, y: usize| {
            let d = pm.data();
            (
                d[(y * 200 + x) * 4],
                d[(y * 200 + x) * 4 + 2],
                d[(y * 200 + x) * 4 + 3],
            )
        };
        // Right side (3 o'clock, a quarter turn in) is painted and mixes red and blue; left side is empty.
        let (r, b, a) = px(180, 100);
        assert!(a > 250 && r > 80 && b > 80, "{r} {b} {a}");
        assert_eq!(px(20, 100).2, 0);
        // The start at 12 o'clock is nearly pure red, the end at 6 o'clock nearly pure blue.
        let (r0, b0, _) = px(100, 22);
        let (r1, b1, _) = px(100, 178);
        assert!(
            r0 > 200 && b0 < 60 && r1 < 60 && b1 > 200,
            "{r0} {b0} {r1} {b1}"
        );
    }

    #[test]
    fn derived_end_color_differs_from_the_accent() {
        for c in [
            Rgb::new(0, 229, 255),
            Rgb::new(255, 80, 200),
            Rgb::new(120, 255, 0),
            Rgb::WHITE,
        ] {
            let e = derive_end(c);
            if c != Rgb::WHITE {
                assert_ne!(e, c);
            }
        }
    }
    #[test]
    fn labels_and_validation() {
        assert_eq!(default_gauge_label("gpu0:temp"), "GPU");
        assert_eq!(default_gauge_label("system:cpu.load"), "CPU");
        assert_eq!(default_gauge_label("device:x/y:coolant"), "COOLANT");
        assert_eq!(default_gauge_label("foo:bar_baz"), "BARBAZ");
        assert!(
            GaugeParams::new("nope", "a", None, 0.0, 1.0, Rgb::WHITE, Rgb::BLACK, None).is_err()
        );
        assert!(
            GaugeParams::new("ring", "a", None, 5.0, 5.0, Rgb::WHITE, Rgb::BLACK, None).is_err()
        );
    }

    /// Writes sample frames for eyeballing: `ZERORGB_GAUGE_DUMP=<dir> cargo test -p zerorgb-display dump -- --ignored`.
    #[test]
    #[ignore]
    fn dump_gauges() {
        let Some(dir) = std::env::var_os("ZERORGB_GAUGE_DUMP") else {
            return;
        };
        let i = info(400, 400, DisplayShape::Circle);
        for style in GAUGE_STYLES {
            for (n, r) in [
                ("cpu", Some((53.0, SensorUnit::Celsius))),
                ("hot", Some((93.0, SensorUnit::Percent))),
                ("rpm", Some((1850.0, SensorUnit::Rpm))),
                ("none", None),
            ] {
                let f = render_gauge(&i, &params(style), 0, r).unwrap();
                std::fs::write(
                    std::path::Path::new(&dir).join(format!("{style}-{n}.jpg")),
                    &f.data,
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn every_glyph_draws_without_panicking() {
        let mut pm = Pixmap::new(400, 60).unwrap();
        crate::glyphs::draw_text(
            &mut pm,
            "0123456789 .-%°ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            2.0,
            10.0,
            2.0,
            Color::WHITE,
        );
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
            enc.encode_frame(Frame::from_parts(
                img,
                0,
                0,
                Delay::from_numer_denom_ms(delay_ms, 1),
            ))
            .unwrap();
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
        let p = GaugeParams::new(
            "ring",
            "gpu0:temp",
            None,
            0.0,
            100.0,
            Rgb::new(0, 229, 255),
            Rgb::BLACK,
            path.to_str(),
        )
        .unwrap();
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
        assert!(
            r.frame_count() > 1 && r.frame_count() <= MAX_BACKGROUND_FRAMES,
            "{}",
            r.frame_count()
        );

        // 50 fps source: capped to ~12 fps, so far fewer frames than the source has.
        let fast = write_gif("gauge-fast", 40, 20);
        let r = renderer(&fast);
        assert!(
            r.frame_count() < 40 && r.frame_count() > 1,
            "{}",
            r.frame_count()
        );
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
