//! Widget panels for wide screens (e.g. the 8.8" 1920x480 bar): a 24 hour clock plus up to four
//! sensors, drawn with `tiny-skia` over a flat color, a dimmed image or an animated GIF.
//!
//! Layouts are drawn upright at the size the viewer sees (the panel's `rotation_offset` and the
//! user's rotation are applied afterwards, exactly like for gauges and media) and scale with the
//! panel height, so any landscape rectangle works.
//!
//! * `"dashboard"`: clock on the left, one translucent rounded card per sensor with a progress
//!   ring, a huge value, its unit and a label.
//! * `"minimal_bar"`: clock on the left, one high-contrast horizontal progress bar per sensor with
//!   label and a large value.

use crate::gauge::{
    centered, color, default_gauge_label, dim_white, finish_frame, paint, ring_widget, round_stroke, segments,
    upright_size, value_with_unit, Backdrop, FrameCache, GaugeKey, GAUGE_CACHE_CAP, WHITE,
};
use crate::glyphs::{draw_text, text_units, GLYPH_H};
use crate::{check_args, RenderError, Result};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tiny_skia::{Color, FillRule, Path, PathBuilder, Pixmap, Transform};
use zerorgb_core::display::{default_panel_sensors, DisplayInfo, EncodedImage, PANEL_LAYOUTS, PANEL_MAX_SLOTS};
use zerorgb_core::sensor::SensorUnit;
use zerorgb_core::Rgb;

/// Everything that decides how a panel looks except the time and the sensor values.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelParams {
    pub layout: String,
    /// Sensor key per slot (1..=[`PANEL_MAX_SLOTS`]).
    pub sensors: Vec<String>,
    labels: Vec<String>,
    pub accent: Rgb,
    pub background_color: Rgb,
    pub background: Option<PathBuf>,
}

impl PanelParams {
    /// An empty `sensors` list selects the default four; extra entries beyond the slot count are
    /// ignored.
    pub fn new(layout: &str, sensors: &[String], accent: Rgb, background_color: Rgb, background: Option<&str>) -> Result<Self> {
        if !PANEL_LAYOUTS.contains(&layout) {
            return Err(RenderError::Invalid(format!("unknown panel layout {layout:?}")));
        }
        let mut sensors: Vec<String> = sensors.iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        if sensors.is_empty() {
            sensors = default_panel_sensors();
        }
        sensors.truncate(PANEL_MAX_SLOTS);
        let labels = sensors.iter().map(|s| panel_label(s)).collect();
        Ok(Self {
            layout: layout.to_owned(),
            sensors,
            labels,
            accent,
            background_color,
            background: background.filter(|b| !b.trim().is_empty()).map(PathBuf::from),
        })
    }
}

/// Slot label: the gauge label plus what is measured when the key says so (`GPU TEMP`, `CPU LOAD`).
fn panel_label(sensor: &str) -> String {
    let base = default_gauge_label(sensor);
    let lower = sensor.to_ascii_lowercase();
    let tail = lower.rsplit([':', '.', '/']).next().unwrap_or("");
    let what = match tail {
        "temp" | "temperature" => "TEMP",
        "load" | "usage" | "util" => "LOAD",
        "power" => "POWER",
        "clock" | "freq" => "CLOCK",
        _ => "",
    };
    if what.is_empty() { base } else { format!("{base} {what}") }
}

/// What a panel frame depends on: the clock minute and the rounded value of every slot.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PanelKey {
    /// Minutes since local midnight (`hour * 60 + minute`).
    pub minute: u16,
    pub slots: Vec<GaugeKey>,
}

impl PanelKey {
    pub fn new(minute: u16, slots: Vec<GaugeKey>) -> Self {
        Self { minute: minute % (24 * 60), slots }
    }
}

type PanelCache = FrameCache<(PanelKey, usize)>;

/// Draws and caches the frames of one panel on one screen.
pub struct PanelRenderer {
    info: DisplayInfo,
    params: PanelParams,
    rotation: u16,
    backdrop: Backdrop,
    cache: PanelCache,
    renders: usize,
}

impl PanelRenderer {
    pub fn new(info: &DisplayInfo, params: PanelParams, rotation: u16) -> Result<Self> {
        check_args(info, rotation)?;
        let size = upright_size(info, rotation);
        let backdrop = Backdrop::new(info, size, params.background.as_deref(), params.background_color)?;
        Ok(Self { info: info.clone(), params, rotation, backdrop, cache: PanelCache::new(GAUGE_CACHE_CAP), renders: 0 })
    }

    /// Sensor keys of the slots, in order.
    pub fn sensors(&self) -> &[String] {
        &self.params.sensors
    }

    /// Number of background frames (1 unless the background is an animated GIF).
    pub fn frame_count(&self) -> usize {
        self.backdrop.len()
    }

    /// How long background frame `idx` stays on screen (zero for a still background).
    pub fn frame_delay(&self, idx: usize) -> Duration {
        self.backdrop.delay(idx)
    }

    /// Cached frame for `key` over background frame `idx`; draws and encodes it on a miss.
    pub fn frame_at(&mut self, key: &PanelKey, idx: usize) -> Result<Arc<EncodedImage>> {
        let idx = idx % self.backdrop.len();
        if let Some(hit) = self.cache.get(&(key.clone(), idx)) {
            return Ok(hit);
        }
        let frame = Arc::new(self.render_uncached(key, idx)?);
        self.renders += 1;
        self.cache.put((key.clone(), idx), Arc::clone(&frame));
        Ok(frame)
    }

    /// How many frames were actually drawn (cache misses).
    pub fn renders(&self) -> usize {
        self.renders
    }

    fn render_uncached(&self, key: &PanelKey, idx: usize) -> Result<EncodedImage> {
        let mut pm = self.backdrop.frame(idx).clone();
        let slots: Vec<Slot> = self
            .params
            .labels
            .iter()
            .enumerate()
            .map(|(i, label)| Slot { key: key.slots.get(i).copied().unwrap_or(GaugeKey::NONE), label })
            .collect();
        match self.params.layout.as_str() {
            "minimal_bar" => draw_minimal_bar(&mut pm, key.minute, &slots, self.params.accent),
            _ => draw_dashboard(&mut pm, key.minute, &slots, self.params.accent),
        }
        finish_frame(&self.info, self.rotation, &pm)
    }
}

/// One-shot render without cache (also used by the tests).
pub fn render_panel(
    info: &DisplayInfo,
    params: &PanelParams,
    rotation: u16,
    minute: u16,
    readings: &[Option<(f32, SensorUnit)>],
) -> Result<EncodedImage> {
    let slots = readings.iter().map(|r| GaugeKey::from_reading(*r)).collect();
    PanelRenderer::new(info, params.clone(), rotation)?.render_uncached(&PanelKey::new(minute, slots), 0)
}

// ------------------------------------------------------------------------------------------
// Drawing
// ------------------------------------------------------------------------------------------

struct Slot<'a> {
    key: GaugeKey,
    label: &'a str,
}

impl Slot<'_> {
    fn fraction(&self) -> Option<f32> {
        self.key.bucket.map(|b| (b as f32 / self.key.default_max()).clamp(0.0, 1.0))
    }
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = r * 0.552_285;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Dark translucent rounded plate with a faint rim: keeps text readable on busy backgrounds.
fn plate(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32) {
    if let Some(p) = rounded_rect(x, y, w, h, r) {
        pm.fill_path(&p, &paint(Color::from_rgba8(8, 10, 16, 120)), FillRule::Winding, Transform::identity(), None);
        let mut rim = round_stroke((h.min(w) * 0.008).max(1.0));
        rim.line_cap = tiny_skia::LineCap::Butt;
        pm.stroke_path(&p, &paint(Color::from_rgba8(255, 255, 255, 34)), &rim, Transform::identity(), None);
    }
}

/// `HH:MM` clock centered in the box (`x`, `w`), vertically around `cy`, with an accent underline.
fn draw_clock(pm: &mut Pixmap, minute: u16, x: f32, w: f32, cy: f32, h: f32, accent: Rgb) {
    let text = format!("{:02}:{:02}", minute / 60 % 24, minute % 60);
    let s = (h * 0.36 / GLYPH_H).min(w * 0.9 / text_units(&text));
    let top = cy - GLYPH_H * s / 2.0 - h * 0.03;
    draw_text(pm, &text, x + (w - text_units(&text) * s) / 2.0, top, s, WHITE);
    let bar_w = w * 0.30;
    let y = top + GLYPH_H * s + h * 0.075;
    let mut pb = PathBuilder::new();
    pb.move_to(x + (w - bar_w) / 2.0, y);
    pb.line_to(x + (w + bar_w) / 2.0, y);
    if let Some(line) = pb.finish() {
        pm.stroke_path(&line, &paint(color(accent, 255)), &round_stroke(h * 0.022), Transform::identity(), None);
    }
}

fn draw_dashboard(pm: &mut Pixmap, minute: u16, slots: &[Slot], accent: Rgb) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let m = h * 0.07;
    let clock_w = (w * 0.27).min(h * 1.9);
    draw_clock(pm, minute, m, clock_w, h / 2.0, h, accent);
    let n = slots.len().max(1) as f32;
    let gap = h * 0.04;
    let x0 = m + clock_w + gap;
    let card_w = ((w - m - x0 - gap * (n - 1.0)) / n).max(1.0);
    let card_h = h - 2.0 * m;
    for (i, slot) in slots.iter().enumerate() {
        let x = x0 + i as f32 * (card_w + gap);
        plate(pm, x, m, card_w, card_h, card_w.min(card_h) * 0.10);
        let r = card_w.min(card_h) / 2.0 * 0.94;
        ring_widget(pm, x + card_w / 2.0, m + card_h / 2.0 + r * 0.06, r, slot.fraction(), accent, slot.key, slot.label);
    }
}

fn draw_minimal_bar(pm: &mut Pixmap, minute: u16, slots: &[Slot], accent: Rgb) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let m = h * 0.07;
    let clock_w = (w * 0.27).min(h * 1.9);
    draw_clock(pm, minute, m, clock_w, h / 2.0, h, accent);
    let n = slots.len().max(1) as f32;
    let gap = h * 0.035;
    let x0 = m + clock_w + gap * 1.5;
    let row_w = (w - m - x0).max(1.0);
    let row_h = ((h - 2.0 * m - gap * (n - 1.0)) / n).max(1.0);
    let pad = row_h * 0.22;
    let label_w = row_w * 0.17;
    let value_w = row_w * 0.24;
    for (i, slot) in slots.iter().enumerate() {
        let y = m + i as f32 * (row_h + gap);
        plate(pm, x0, y, row_w, row_h, row_h * 0.30);
        // Label, left.
        let label_h = row_h * 0.26;
        let lx = x0 + pad + label_w / 2.0;
        let cy = y + row_h / 2.0;
        centered(pm, slot.label, lx, cy - label_h / 2.0, label_h, dim_white());
        // Bar, middle.
        let thick = row_h * 0.30;
        let (bx0, bx1) = (x0 + pad + label_w + pad + thick / 2.0, x0 + row_w - pad - value_w - pad - thick / 2.0);
        let line = |a: f32, b: f32| {
            let mut pb = PathBuilder::new();
            pb.move_to(a, cy);
            pb.line_to(b, cy);
            pb.finish()
        };
        if let Some(track) = line(bx0, bx1) {
            pm.stroke_path(&track, &paint(Color::from_rgba8(255, 255, 255, 64)), &round_stroke(thick), Transform::identity(), None);
        }
        if let Some(frac) = slot.fraction().filter(|f| *f > 0.0) {
            for (f0, f1, c) in segments(accent, frac) {
                if let Some(fg) = line(bx0 + (bx1 - bx0) * f0, bx0 + (bx1 - bx0) * f1) {
                    pm.stroke_path(&fg, &paint(color(c, 255)), &round_stroke(thick), Transform::identity(), None);
                }
            }
        }
        // Value, right.
        let vh = row_h * 0.50;
        value_with_unit(pm, slot.key, x0 + row_w - pad - value_w / 2.0, cy - vh / 2.0, vh, value_w);
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use zerorgb_core::display::{DisplayShape, ImageFormat};

    fn wide(offset: u16) -> DisplayInfo {
        // 8.8" bar: 1920x480 landscape, delivered to the device as 480x1920 portrait.
        let (width, height) = if offset == 90 { (480, 1920) } else { (1920, 480) };
        DisplayInfo {
            id: "bar".into(),
            name: "Bar".into(),
            width,
            height,
            shape: DisplayShape::Rect,
            format: ImageFormat::Jpeg,
            max_fps: 20,
            max_bytes: Some(400_000),
            has_brightness: false,
            keepalive_ms: None,
            rotation_offset: offset,
        }
    }

    fn params(layout: &str) -> PanelParams {
        PanelParams::new(layout, &[], Rgb::new(0, 229, 255), Rgb::new(11, 13, 18), None).unwrap()
    }

    fn readings(v: f32) -> Vec<Option<(f32, SensorUnit)>> {
        vec![
            Some((v, SensorUnit::Celsius)),
            Some((v / 2.0, SensorUnit::Percent)),
            Some((v / 3.0, SensorUnit::Percent)),
            Some((v + 10.0, SensorUnit::Percent)),
        ]
    }

    #[test]
    fn layouts_render_valid_jpegs_on_a_rotated_wide_panel() {
        for offset in [90, 0] {
            let info = wide(offset);
            for layout in PANEL_LAYOUTS {
                let p = params(layout);
                let a = render_panel(&info, &p, 0, 9 * 60 + 41, &readings(40.0)).unwrap();
                let b = render_panel(&info, &p, 0, 9 * 60 + 42, &readings(40.0)).unwrap();
                let c = render_panel(&info, &p, 0, 9 * 60 + 41, &readings(88.0)).unwrap();
                let none = render_panel(&info, &p, 0, 9 * 60 + 41, &[None, None, None, None]).unwrap();
                for f in [&a, &b, &c, &none] {
                    assert_eq!((f.width, f.height), (info.width, info.height), "{layout} offset {offset}");
                    assert_eq!(&f.data[..2], &[0xFF, 0xD8], "{layout}");
                    assert!(f.data.len() <= 400_000, "{layout}: {} bytes", f.data.len());
                }
                assert_ne!(a.data, b.data, "{layout}: the clock minute changes the frame");
                assert_ne!(a.data, c.data, "{layout}: the values change the frame");
                assert_ne!(a.data, none.data, "{layout}");
            }
        }
    }

    #[test]
    fn fewer_slots_and_validation() {
        let two = PanelParams::new("dashboard", &["gpu0:temp".into(), "system:cpu.load".into()], Rgb::WHITE, Rgb::BLACK, None).unwrap();
        assert_eq!(two.sensors.len(), 2);
        let f = render_panel(&wide(90), &two, 90, 0, &readings(10.0)[..2]).unwrap();
        assert_eq!((f.width, f.height), (480, 1920));
        let many: Vec<String> = (0..9).map(|i| format!("s:{i}")).collect();
        assert_eq!(PanelParams::new("minimal_bar", &many, Rgb::WHITE, Rgb::BLACK, None).unwrap().sensors.len(), PANEL_MAX_SLOTS);
        assert_eq!(params("dashboard").sensors, default_panel_sensors());
        assert!(PanelParams::new("nope", &[], Rgb::WHITE, Rgb::BLACK, None).is_err());
    }

    #[test]
    fn cache_reuses_identical_states() {
        let mut r = PanelRenderer::new(&wide(90), params("dashboard"), 0).unwrap();
        let slots = |v: f32| readings(v).into_iter().map(GaugeKey::from_reading).collect::<Vec<_>>();
        let a = r.frame_at(&PanelKey::new(600, slots(40.0)), 0).unwrap();
        let b = r.frame_at(&PanelKey::new(600, slots(40.2)), 0).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(r.renders(), 1);
        r.frame_at(&PanelKey::new(601, slots(40.0)), 0).unwrap();
        assert_eq!(r.renders(), 2);
    }

    /// Writes sample frames for eyeballing: `ZERORGB_PANEL_DUMP=<dir> cargo test -p zerorgb-display dump_panels -- --ignored`.
    #[test]
    #[ignore]
    fn dump_panels() {
        let Some(dir) = std::env::var_os("ZERORGB_PANEL_DUMP") else { return };
        let info = wide(0);
        for layout in PANEL_LAYOUTS {
            let f = render_panel(&info, &params(layout), 0, 13 * 60 + 7, &readings(62.0)).unwrap();
            std::fs::write(std::path::Path::new(&dir).join(format!("{layout}.jpg")), &f.data).unwrap();
        }
    }
}
