//! Widget panels for wide screens (e.g. the 8.8" 1920x480 bar): a free row of widgets (gradient
//! rings, progress bars, clock, big value cards), drawn with `tiny-skia` and `ab_glyph` text over
//! a flat color, a dimmed image or an animated GIF.
//!
//! Panels are drawn upright at the size the viewer sees (the panel's `rotation_offset` and the
//! user's rotation are applied afterwards, exactly like for gauges and media) and scale with the
//! panel height, so any landscape rectangle works.
//!
//! The widget list comes from [`PanelParams::with_widgets`]. Without one, the legacy `layout` +
//! `sensors` pair is converted: `"dashboard"` = clock + one ring per sensor, `"minimal_bar"` =
//! clock + one bar per sensor. All widgets share the width in equal glass cards.

use crate::font;
use crate::gauge::{
    auto_sublabel, color, default_gauge_label, derive_end, finish_frame, paint, pill, ring_widget,
    round_stroke, text_color_alpha, track_color, upright_jpeg, upright_size, value_big, Backdrop,
    FrameCache, GaugeKey, RingLook, GAUGE_CACHE_CAP,
};
use crate::{check_args, RenderError, Result};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tiny_skia::{Color, FillRule, Path, PathBuilder, Pixmap, Transform};
use zerorgb_core::display::{
    default_panel_sensors, DisplayInfo, EncodedImage, PanelWidget, PanelWidgetKind, PANEL_LAYOUTS,
    PANEL_MAX_SLOTS, PANEL_MAX_WIDGETS,
};
use zerorgb_core::sensor::SensorUnit;
use zerorgb_core::Rgb;

/// One resolved card.
#[derive(Debug, Clone, PartialEq)]
struct Widget {
    kind: PanelWidgetKind,
    /// Index into the readings (`None` for clocks).
    slot: Option<usize>,
    label: String,
    sublabel: Option<String>,
    /// Scale; `None` = natural full scale of the unit, from 0.
    scale: Option<(f32, f32)>,
    accent: Rgb,
    end: Rgb,
}

/// Everything that decides how a panel looks except the time and the sensor values.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelParams {
    pub layout: String,
    /// Sensor key per reading slot, in widget order (clocks have none).
    pub sensors: Vec<String>,
    widgets: Vec<Widget>,
    pub accent: Rgb,
    pub background_color: Rgb,
    pub background: Option<PathBuf>,
}

impl PanelParams {
    /// Legacy form: an empty `sensors` list selects the default four; extra entries beyond the
    /// slot count are ignored.
    pub fn new(
        layout: &str,
        sensors: &[String],
        accent: Rgb,
        background_color: Rgb,
        background: Option<&str>,
    ) -> Result<Self> {
        if !PANEL_LAYOUTS.contains(&layout) {
            return Err(RenderError::Invalid(format!(
                "unknown panel layout {layout:?}"
            )));
        }
        let mut sensors: Vec<String> = sensors
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if sensors.is_empty() {
            sensors = default_panel_sensors();
        }
        sensors.truncate(PANEL_MAX_SLOTS);
        let kind = if layout == "minimal_bar" {
            PanelWidgetKind::Bar
        } else {
            PanelWidgetKind::Ring
        };
        let mut widgets = vec![Widget {
            kind: PanelWidgetKind::Clock,
            slot: None,
            label: String::new(),
            sublabel: None,
            scale: None,
            accent,
            end: derive_end(accent),
        }];
        for (i, s) in sensors.iter().enumerate() {
            widgets.push(Widget {
                kind,
                slot: Some(i),
                label: default_gauge_label(s),
                sublabel: None,
                scale: None,
                accent,
                end: derive_end(accent),
            });
        }
        Ok(Self {
            layout: layout.to_owned(),
            sensors,
            widgets,
            accent,
            background_color,
            background: background
                .filter(|b| !b.trim().is_empty())
                .map(PathBuf::from),
        })
    }

    /// Replace the legacy slots by a free widget list (an empty list changes nothing).
    pub fn with_widgets(mut self, list: &[PanelWidget]) -> Result<Self> {
        if list.is_empty() {
            return Ok(self);
        }
        if list.len() > PANEL_MAX_WIDGETS {
            return Err(RenderError::Invalid(format!(
                "a panel shows at most {PANEL_MAX_WIDGETS} widgets"
            )));
        }
        let mut sensors = Vec::new();
        let mut widgets = Vec::new();
        for w in list {
            let accent = w.accent.unwrap_or(self.accent);
            let end = w.accent_end.unwrap_or_else(|| derive_end(accent));
            let slot = if w.kind == PanelWidgetKind::Clock {
                None
            } else {
                let key = w.sensor.trim();
                if key.is_empty() {
                    return Err(RenderError::Invalid("panel widget needs a sensor".into()));
                }
                if !(w.min.is_finite() && w.max.is_finite() && w.max > w.min) {
                    return Err(RenderError::Invalid(
                        "panel widget needs finite min < max".into(),
                    ));
                }
                sensors.push(key.to_owned());
                Some(sensors.len() - 1)
            };
            let label = match w.label.as_deref().map(str::trim) {
                Some(l) if !l.is_empty() => l.to_owned(),
                _ => default_gauge_label(&w.sensor),
            };
            let sublabel = w
                .sublabel
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            // The serde default scale (0..100) means "natural scale of the unit".
            let scale =
                (slot.is_some() && !(w.min == 0.0 && w.max == 100.0)).then_some((w.min, w.max));
            widgets.push(Widget {
                kind: w.kind,
                slot,
                label,
                sublabel,
                scale,
                accent,
                end,
            });
        }
        self.sensors = sensors;
        self.widgets = widgets;
        Ok(self)
    }
}

/// What a panel frame depends on: the clock minute and date and the rounded value of every slot.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PanelKey {
    /// Minutes since local midnight (`hour * 60 + minute`).
    pub minute: u16,
    /// Local date as `yyyymmdd`, 0 = not shown.
    pub date: u32,
    pub slots: Vec<GaugeKey>,
}

impl PanelKey {
    pub fn new(minute: u16, slots: Vec<GaugeKey>) -> Self {
        Self {
            minute: minute % (24 * 60),
            date: 0,
            slots,
        }
    }

    /// Also show the date (`yyyymmdd`) on clock widgets.
    pub fn with_date(mut self, date: u32) -> Self {
        self.date = date;
        self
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
            cache: PanelCache::new(GAUGE_CACHE_CAP),
            renders: 0,
        })
    }

    /// Sensor keys of the reading slots, in order.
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
        draw_panel(&mut pm, &self.params.widgets, key);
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
    let slots = readings
        .iter()
        .map(|r| GaugeKey::from_reading(*r))
        .collect();
    PanelRenderer::new(info, params.clone(), rotation)?
        .render_uncached(&PanelKey::new(minute, slots), 0)
}

/// Small upright JPEG of a panel as the viewer sees it (see [`crate::preview_gauge_jpeg`]).
pub fn preview_panel_jpeg(
    info: &DisplayInfo,
    params: &PanelParams,
    rotation: u16,
    key: &PanelKey,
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
    draw_panel(&mut pm, &params.widgets, key);
    upright_jpeg(&pm, max_edge)
}

// ------------------------------------------------------------------------------------------
// Drawing
// ------------------------------------------------------------------------------------------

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

/// Dark translucent rounded glass plate with a faint rim: keeps text readable on busy backgrounds.
fn plate(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32) {
    if let Some(p) = rounded_rect(x, y, w, h, r) {
        pm.fill_path(
            &p,
            &paint(Color::from_rgba8(8, 10, 16, 130)),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let mut rim = round_stroke((h.min(w) * 0.008).max(1.0));
        rim.line_cap = tiny_skia::LineCap::Butt;
        pm.stroke_path(
            &p,
            &paint(Color::from_rgba8(255, 255, 255, 38)),
            &rim,
            Transform::identity(),
            None,
        );
    }
}

const WEEKDAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

/// `SAT  12 DEC` for `yyyymmdd`; `None` for 0 or an impossible date.
fn date_text(date: u32) -> Option<String> {
    let (y, m, d) = (
        (date / 10_000) as i32,
        (date / 100 % 100) as usize,
        date % 100,
    );
    if y == 0 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Sakamoto's day-of-week.
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    let wd = (yy + yy / 4 - yy / 100 + yy / 400 + T[m - 1] + d as i32).rem_euclid(7) as usize;
    Some(format!("{}  {} {}", WEEKDAYS[wd], d, MONTHS[m - 1]))
}

fn draw_panel(pm: &mut Pixmap, widgets: &[Widget], key: &PanelKey) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let m = h * 0.07;
    let gap = h * 0.04;
    let n = widgets.len().max(1) as f32;
    let card_w = ((w - 2.0 * m - gap * (n - 1.0)) / n).max(1.0);
    let card_h = (h - 2.0 * m).max(1.0);
    for (i, wd) in widgets.iter().enumerate() {
        let x = m + i as f32 * (card_w + gap);
        plate(pm, x, m, card_w, card_h, card_w.min(card_h) * 0.10);
        let reading = wd.slot.map_or(GaugeKey::NONE, |s| {
            key.slots.get(s).copied().unwrap_or(GaugeKey::NONE)
        });
        let frac = reading.bucket.map(|b| {
            let (lo, hi) = wd.scale.unwrap_or((0.0, reading.default_max()));
            ((b as f32 - lo) / (hi - lo)).clamp(0.0, 1.0)
        });
        let card = Card {
            x,
            y: m,
            w: card_w,
            h: card_h,
        };
        match wd.kind {
            PanelWidgetKind::Ring => {
                let r = card_w.min(card_h) / 2.0 * 0.94;
                let look = RingLook {
                    accent: wd.accent,
                    end: wd.end,
                    text: Rgb::WHITE,
                    label: &wd.label,
                    sublabel: wd.sublabel.as_deref(),
                };
                ring_widget(pm, card.cx(), card.y + card.h / 2.0, r, frac, look, reading);
            }
            PanelWidgetKind::Bar => draw_bar(pm, &card, wd, frac, reading),
            PanelWidgetKind::Value => draw_value(pm, &card, wd, reading),
            PanelWidgetKind::Clock => draw_clock(pm, &card, wd, key),
        }
    }
}

struct Card {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Card {
    fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }

    /// Y at `f` (0..=1) of the card height.
    fn at(&self, f: f32) -> f32 {
        self.y + self.h * f
    }
}

fn sub_text(wd: &Widget, key: GaugeKey) -> &str {
    wd.sublabel.as_deref().unwrap_or_else(|| auto_sublabel(key))
}

#[allow(clippy::too_many_arguments)]
fn small_text(
    pm: &mut Pixmap,
    text: &str,
    cx: f32,
    cy: f32,
    px: f32,
    max_w: f32,
    alpha: f32,
    bold: bool,
) {
    font::draw_text_centered(
        pm,
        text,
        cx,
        cy,
        font::fit_px(text, px, max_w, bold),
        text_color_alpha(Rgb::WHITE, alpha),
        bold,
    );
}

fn draw_bar(pm: &mut Pixmap, c: &Card, wd: &Widget, frac: Option<f32>, key: GaugeKey) {
    let inner = c.w * 0.82;
    small_text(
        pm,
        &wd.label,
        c.cx(),
        c.at(0.2),
        c.h * 0.11,
        inner,
        0.75,
        true,
    );
    value_big(
        pm,
        key,
        c.cx(),
        c.at(0.46),
        c.h * 0.22,
        inner,
        color(Rgb::WHITE, 255),
    );
    let (x0, x1) = (c.cx() - inner / 2.0, c.cx() + inner / 2.0);
    let th = c.h * 0.075;
    pill(
        pm,
        x0,
        x1,
        c.at(0.68),
        th,
        track_color(wd.end),
        track_color(wd.end),
        1.0,
    );
    if let Some(f) = frac.filter(|f| *f > 0.0) {
        pill(
            pm,
            x0,
            (x0 + (x1 - x0) * f).max(x0 + th),
            c.at(0.68),
            th,
            wd.accent,
            wd.end,
            1.0,
        );
    }
    small_text(
        pm,
        sub_text(wd, key),
        c.cx(),
        c.at(0.83),
        c.h * 0.09,
        inner,
        0.6,
        false,
    );
}

fn draw_value(pm: &mut Pixmap, c: &Card, wd: &Widget, key: GaugeKey) {
    let inner = c.w * 0.84;
    small_text(
        pm,
        &wd.label,
        c.cx(),
        c.at(0.2),
        c.h * 0.12,
        inner,
        0.75,
        true,
    );
    value_big(
        pm,
        key,
        c.cx(),
        c.at(0.5),
        c.h * 0.34,
        inner,
        color(Rgb::WHITE, 255),
    );
    let bw = (c.w * 0.2).min(c.h * 0.4);
    pill(
        pm,
        c.cx() - bw / 2.0,
        c.cx() + bw / 2.0,
        c.at(0.71),
        c.h * 0.035,
        wd.accent,
        wd.end,
        1.0,
    );
    small_text(
        pm,
        sub_text(wd, key),
        c.cx(),
        c.at(0.83),
        c.h * 0.095,
        inner,
        0.6,
        false,
    );
}

fn draw_clock(pm: &mut Pixmap, c: &Card, wd: &Widget, key: &PanelKey) {
    let inner = c.w * 0.86;
    let time = format!("{:02}:{:02}", key.minute / 60 % 24, key.minute % 60);
    let date = date_text(key.date);
    let ty = if date.is_some() { 0.44 } else { 0.5 };
    let px = font::fit_px(&time, c.h * 0.40, inner, true);
    font::draw_text_centered(
        pm,
        &time,
        c.cx(),
        c.at(ty),
        px,
        color(Rgb::WHITE, 255),
        true,
    );
    if let Some(d) = &date {
        small_text(pm, d, c.cx(), c.at(0.68), c.h * 0.10, inner, 0.7, false);
    }
    let bw = (c.w * 0.3).min(c.h * 0.6);
    let y = if date.is_some() { 0.82 } else { 0.72 };
    pill(
        pm,
        c.cx() - bw / 2.0,
        c.cx() + bw / 2.0,
        c.at(y),
        c.h * 0.03,
        wd.accent,
        wd.end,
        1.0,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerorgb_core::display::PanelWidget;
    use zerorgb_core::display::{DisplayShape, ImageFormat};

    fn wide(offset: u16) -> DisplayInfo {
        // 8.8" bar: 1920x480 landscape, delivered to the device as 480x1920 portrait.
        let (width, height) = if offset == 90 {
            (480, 1920)
        } else {
            (1920, 480)
        };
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
        PanelParams::new(
            layout,
            &[],
            Rgb::new(0, 229, 255),
            Rgb::new(11, 13, 18),
            None,
        )
        .unwrap()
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
                let none =
                    render_panel(&info, &p, 0, 9 * 60 + 41, &[None, None, None, None]).unwrap();
                for f in [&a, &b, &c, &none] {
                    assert_eq!(
                        (f.width, f.height),
                        (info.width, info.height),
                        "{layout} offset {offset}"
                    );
                    assert_eq!(&f.data[..2], &[0xFF, 0xD8], "{layout}");
                    assert!(f.data.len() <= 400_000, "{layout}: {} bytes", f.data.len());
                }
                assert_ne!(
                    a.data, b.data,
                    "{layout}: the clock minute changes the frame"
                );
                assert_ne!(a.data, c.data, "{layout}: the values change the frame");
                assert_ne!(a.data, none.data, "{layout}");
            }
        }
    }

    #[test]
    fn fewer_slots_and_validation() {
        let two = PanelParams::new(
            "dashboard",
            &["gpu0:temp".into(), "system:cpu.load".into()],
            Rgb::WHITE,
            Rgb::BLACK,
            None,
        )
        .unwrap();
        assert_eq!(two.sensors.len(), 2);
        let f = render_panel(&wide(90), &two, 90, 0, &readings(10.0)[..2]).unwrap();
        assert_eq!((f.width, f.height), (480, 1920));
        let many: Vec<String> = (0..9).map(|i| format!("s:{i}")).collect();
        assert_eq!(
            PanelParams::new("minimal_bar", &many, Rgb::WHITE, Rgb::BLACK, None)
                .unwrap()
                .sensors
                .len(),
            PANEL_MAX_SLOTS
        );
        assert_eq!(params("dashboard").sensors, default_panel_sensors());
        assert!(PanelParams::new("nope", &[], Rgb::WHITE, Rgb::BLACK, None).is_err());
    }

    fn widget(kind: PanelWidgetKind, sensor: &str) -> PanelWidget {
        PanelWidget {
            kind,
            sensor: sensor.into(),
            label: None,
            sublabel: None,
            min: 0.0,
            max: 100.0,
            accent: None,
            accent_end: None,
        }
    }

    #[test]
    fn free_widget_lists_render_one_to_eight_cards() {
        let info = wide(0);
        let kinds = [
            PanelWidgetKind::Ring,
            PanelWidgetKind::Bar,
            PanelWidgetKind::Clock,
            PanelWidgetKind::Value,
        ];
        let mut prev: Option<Vec<u8>> = None;
        for n in 1..=PANEL_MAX_WIDGETS {
            let list: Vec<PanelWidget> =
                (0..n).map(|i| widget(kinds[i % 4], "gpu0:temp")).collect();
            let p = params("dashboard").with_widgets(&list).unwrap();
            assert_eq!(
                p.sensors.len(),
                list.iter()
                    .filter(|w| w.kind != PanelWidgetKind::Clock)
                    .count()
            );
            let f =
                render_panel(&info, &p, 0, 600, &[Some((55.0, SensorUnit::Celsius)); 8]).unwrap();
            assert_eq!((f.width, f.height), (1920, 480));
            assert_eq!(&f.data[..2], &[0xFF, 0xD8]);
            assert_ne!(prev.replace(f.data.clone()), Some(f.data), "{n} widgets");
        }
        assert!(params("dashboard")
            .with_widgets(&vec![widget(PanelWidgetKind::Clock, ""); 9])
            .is_err());
        assert!(params("dashboard")
            .with_widgets(&[widget(PanelWidgetKind::Ring, " ")])
            .is_err());
        // Empty list keeps the legacy slots.
        assert_eq!(
            params("dashboard").with_widgets(&[]).unwrap().sensors,
            default_panel_sensors()
        );
    }

    #[test]
    fn widget_colors_and_date_change_the_frame() {
        let info = wide(0);
        let base = params("dashboard")
            .with_widgets(&[
                widget(PanelWidgetKind::Ring, "a"),
                widget(PanelWidgetKind::Clock, ""),
            ])
            .unwrap();
        let mut tinted_w = widget(PanelWidgetKind::Ring, "a");
        tinted_w.accent = Some(Rgb::new(255, 0, 170));
        let tinted = params("dashboard")
            .with_widgets(&[tinted_w, widget(PanelWidgetKind::Clock, "")])
            .unwrap();
        let rd = [Some((40.0, SensorUnit::Percent))];
        let a = render_panel(&info, &base, 0, 90, &rd).unwrap();
        assert_ne!(
            a.data,
            render_panel(&info, &tinted, 0, 90, &rd).unwrap().data
        );
        let mut r = PanelRenderer::new(&info, base, 0).unwrap();
        let slots = vec![GaugeKey::from_reading(rd[0])];
        let d1 = r
            .frame_at(&PanelKey::new(90, slots.clone()).with_date(20261212), 0)
            .unwrap();
        let d2 = r
            .frame_at(&PanelKey::new(90, slots).with_date(0), 0)
            .unwrap();
        assert_ne!(d1.data, d2.data);
        assert_eq!(date_text(20261212).as_deref(), Some("SAT  12 DEC"));
        assert_eq!(date_text(0), None);
    }
    #[test]
    fn cache_reuses_identical_states() {
        let mut r = PanelRenderer::new(&wide(90), params("dashboard"), 0).unwrap();
        let slots = |v: f32| {
            readings(v)
                .into_iter()
                .map(GaugeKey::from_reading)
                .collect::<Vec<_>>()
        };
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
        let Some(dir) = std::env::var_os("ZERORGB_PANEL_DUMP") else {
            return;
        };
        let info = wide(0);
        for layout in PANEL_LAYOUTS {
            let f = render_panel(&info, &params(layout), 0, 13 * 60 + 7, &readings(62.0)).unwrap();
            std::fs::write(
                std::path::Path::new(&dir).join(format!("{layout}.jpg")),
                &f.data,
            )
            .unwrap();
        }
        let mixed = [
            PanelWidgetKind::Clock,
            PanelWidgetKind::Ring,
            PanelWidgetKind::Ring,
            PanelWidgetKind::Bar,
            PanelWidgetKind::Value,
        ]
        .map(|k| {
            widget(
                k,
                if k == PanelWidgetKind::Value {
                    "fan:rpm"
                } else {
                    "gpu0:temp"
                },
            )
        });
        let p = params("dashboard").with_widgets(&mixed).unwrap();
        let rd = [
            Some((67.0, SensorUnit::Celsius)),
            Some((39.0, SensorUnit::Percent)),
            Some((11.0, SensorUnit::Percent)),
            Some((980.0, SensorUnit::Rpm)),
        ];
        let key = PanelKey::new(
            13 * 60 + 7,
            rd.iter().map(|r| GaugeKey::from_reading(*r)).collect(),
        )
        .with_date(20261212);
        let f = PanelRenderer::new(&info, p, 0)
            .unwrap()
            .frame_at(&key, 0)
            .unwrap();
        std::fs::write(std::path::Path::new(&dir).join("widgets.jpg"), &f.data).unwrap();
    }
}
