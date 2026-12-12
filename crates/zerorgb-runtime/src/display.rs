//! Display playback engine: one helper thread per device that owns screens.
//!
//! Decoding, resizing and encoding (the heavy part of `zerorgb-display`) happen here and never
//! on the device worker thread. The engine publishes ready frames into one [`FrameSlot`] per
//! display ("latest frame wins") and pokes the worker, which hands them to the driver. A slow
//! device therefore drops animation frames instead of queueing them.
//!
//! Playback rules:
//! * a still image / solid color is rendered once and published once; when the display declares
//!   `keepalive_ms` it is re-published at that interval;
//! * an animated GIF is decoded once, every frame is cached (encoded), and the frames loop with
//!   their own delays (already capped to the display's `max_fps` by `zerorgb-display`);
//! * a new spec for a display cancels a running decode of the old one;
//! * a gauge or panel is a live source: about once per second (or every `keepalive_ms` when that is
//!   shorter) the engine reads the sensor, quantizes it to an integer and publishes a frame only
//!   when that integer changed (or the keepalive is due). Frames come from a [`GaugeRenderer`]
//!   LRU shared by every screen of the device with identical gauge settings.

use crate::sensors::SensorHub;
use crate::worker::WorkerCmd;
use chrono::{Datelike, Timelike};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use zerorgb_api::{AlertLevel, Event};
use zerorgb_core::device::DeviceId;
use zerorgb_core::display::{DisplayInfo, DisplayMode, EncodedImage};
use zerorgb_core::sensor::SensorUnit;
use zerorgb_core::Rgb;
use zerorgb_display::{
    GaugeKey, GaugeParams, GaugeRenderer, MediaFrame, PanelKey, PanelParams, PanelRenderer,
    RenderError,
};

/// Sensor readings older than this count as missing.
const SENSOR_MAX_AGE: Duration = Duration::from_secs(5);
/// How often a gauge looks at the sensor hub.
const GAUGE_POLL: Duration = Duration::from_secs(1);

/// What a screen should show: the user's mode plus rotation (brightness is handled by the worker).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Spec {
    pub mode: DisplayMode,
    pub rotation: u16,
}

/// Mailbox between the engine (producer) and the device worker (consumer).
#[derive(Default)]
pub(crate) struct FrameSlot {
    frame: Mutex<Option<Arc<EncodedImage>>>,
}

impl FrameSlot {
    pub fn take(&self) -> Option<Arc<EncodedImage>> {
        self.frame.lock().take()
    }
}

enum EngineCmd {
    /// `None` stops managing the screen (it keeps showing the last frame).
    Set {
        display: String,
        spec: Option<Spec>,
    },
    Stop,
}

pub(crate) struct DisplayEngine {
    tx: Sender<EngineCmd>,
    slots: HashMap<String, Arc<FrameSlot>>,
    join: Option<JoinHandle<()>>,
}

impl DisplayEngine {
    /// Start the helper thread. `notify` is the worker's own command channel; the engine sends
    /// `WorkerCmd::DisplayReady` after filling a slot.
    pub fn spawn(
        device: DeviceId,
        displays: &[DisplayInfo],
        notify: Sender<WorkerCmd>,
        events: broadcast::Sender<Event>,
        sensors: Arc<SensorHub>,
    ) -> Option<Self> {
        let slots: HashMap<String, Arc<FrameSlot>> = displays
            .iter()
            .map(|d| (d.id.clone(), Arc::new(FrameSlot::default())))
            .collect();
        let (tx, rx) = crossbeam_channel::unbounded();
        let thread_slots = slots.clone();
        let infos = displays.to_vec();
        let join = std::thread::Builder::new()
            .name(format!("zerorgb-disp-{device}"))
            .spawn(move || {
                Runner {
                    device,
                    infos,
                    slots: thread_slots,
                    notify,
                    events,
                    sensors,
                    plays: HashMap::new(),
                    gauges: HashMap::new(),
                }
                .run(&rx)
            })
            .map_err(|e| tracing::error!("cannot spawn display thread: {e}"))
            .ok()?;
        Some(Self {
            tx,
            slots,
            join: Some(join),
        })
    }

    pub fn set(&self, display: &str, spec: Option<Spec>) {
        let _ = self.tx.send(EngineCmd::Set {
            display: display.to_owned(),
            spec,
        });
    }

    pub fn slots(&self) -> impl Iterator<Item = (&String, &Arc<FrameSlot>)> {
        self.slots.iter()
    }
}

impl Drop for DisplayEngine {
    fn drop(&mut self) {
        let _ = self.tx.send(EngineCmd::Stop);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Playback state of one display.
struct Play {
    spec: Spec,
    frames: Vec<MediaFrame>,
    /// Index of the frame to publish next.
    next_idx: usize,
    /// When to publish the next frame (animation step or keepalive); `None` = idle.
    due: Option<Instant>,
    keepalive: Option<Duration>,
    /// Set for gauges: they poll a sensor instead of walking `frames`.
    live: Option<Live>,
}

/// Live gauge / panel state of one display.
struct Live {
    /// Sensor keys, one per gauge / panel slot.
    sensors: Vec<String>,
    /// Key into `Runner::gauges`.
    renderer: String,
    /// What was published last, and when.
    last: Option<(LiveKey, Instant)>,
    /// The last render failed (alert once per streak).
    failing: bool,
}

/// Everything the picture of a live screen depends on besides its animated background.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LiveKey {
    /// Clock minute of the day (panels only).
    minute: Option<(u16, u32)>,
    slots: Vec<GaugeKey>,
}

/// A gauge or a panel renderer (both own a frame cache).
enum Renderer {
    Gauge(GaugeRenderer),
    Panel(PanelRenderer),
}

impl Renderer {
    fn is_panel(&self) -> bool {
        matches!(self, Renderer::Panel(_))
    }

    fn frame_count(&self) -> usize {
        match self {
            Renderer::Gauge(r) => r.frame_count(),
            Renderer::Panel(r) => r.frame_count(),
        }
    }

    fn frame_delay(&self, idx: usize) -> Duration {
        match self {
            Renderer::Gauge(r) => r.frame_delay(idx),
            Renderer::Panel(r) => r.frame_delay(idx),
        }
    }

    fn frame_at(&mut self, key: &LiveKey, idx: usize) -> Result<Arc<EncodedImage>, RenderError> {
        match self {
            Renderer::Gauge(r) => {
                r.frame_at(key.slots.first().copied().unwrap_or(GaugeKey::NONE), idx)
            }
            Renderer::Panel(r) => {
                let (minute, date) = key.minute.unwrap_or((0, 0));
                r.frame_at(
                    &PanelKey::new(minute, key.slots.clone()).with_date(date),
                    idx,
                )
            }
        }
    }
}

/// Local time of day in minutes and the local date as `yyyymmdd`.
fn local_minute() -> (u16, u32) {
    let now = chrono::Local::now();
    (
        (now.hour() * 60 + now.minute()) as u16,
        now.year() as u32 * 10_000 + now.month() * 100 + now.day(),
    )
}

struct Runner {
    device: DeviceId,
    infos: Vec<DisplayInfo>,
    slots: HashMap<String, Arc<FrameSlot>>,
    notify: Sender<WorkerCmd>,
    events: broadcast::Sender<Event>,
    sensors: Arc<SensorHub>,
    plays: HashMap<String, Play>,
    /// Gauge renderers (with their frame caches) by configuration, shared between displays.
    gauges: HashMap<String, Renderer>,
}

impl Runner {
    fn run(mut self, rx: &Receiver<EngineCmd>) {
        // display -> latest requested spec, waiting to be rendered.
        let mut pending: HashMap<String, Option<Spec>> = HashMap::new();
        loop {
            let next_due = self.plays.values().filter_map(|p| p.due).min();
            let first = if !pending.is_empty() {
                None
            } else {
                match next_due {
                    Some(t) => match rx.recv_timeout(t.saturating_duration_since(Instant::now())) {
                        Ok(c) => Some(c),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    },
                    None => match rx.recv() {
                        Ok(c) => Some(c),
                        Err(_) => return,
                    },
                }
            };
            for cmd in first.into_iter().chain(rx.try_iter()) {
                match cmd {
                    EngineCmd::Stop => return,
                    EngineCmd::Set { display, spec } => {
                        pending.insert(display, spec);
                    }
                }
            }
            if let Some(display) = pending.keys().next().cloned() {
                let spec = pending.remove(&display).flatten();
                if let Err(RenderError::Cancelled) = self.apply(&display, spec.clone(), rx) {
                    // A newer command arrived while decoding; it wins for the same display.
                    pending.entry(display).or_insert(spec);
                }
            }
            self.tick(Instant::now());
        }
    }

    fn alert(&self, screen: &str, message: String) {
        tracing::warn!("{}: display {screen}: {message}", self.device);
        let _ = self.events.send(Event::Alert {
            level: AlertLevel::Warning,
            message: format!("{} display {screen}: {message}", self.device),
        });
    }

    fn publish(&self, display: &str, frame: &Arc<EncodedImage>) {
        if let Some(slot) = self.slots.get(display) {
            *slot.frame.lock() = Some(Arc::clone(frame));
            let _ = self.notify.send(WorkerCmd::DisplayReady);
        }
    }

    /// Publish every frame that is due and schedule the next one.
    fn tick(&mut self, now: Instant) {
        let due: Vec<String> = self
            .plays
            .iter()
            .filter(|(_, p)| p.due.is_some_and(|t| t <= now))
            .map(|(d, _)| d.clone())
            .collect();
        for display in due {
            if self.plays.get(&display).is_some_and(|p| p.live.is_some()) {
                self.tick_gauge(&display, now);
                continue;
            }
            let Some(play) = self.plays.get_mut(&display) else {
                continue;
            };
            let idx = play.next_idx % play.frames.len();
            let frame = Arc::clone(&play.frames[idx].image);
            let delay = play.frames[idx].delay;
            let animated = play.frames.len() > 1;
            play.next_idx = (idx + 1) % play.frames.len();
            let step = if animated {
                Some(delay)
            } else {
                play.keepalive
            };
            play.due = step.map(|s| now + s);
            self.publish(&display, &frame);
        }
    }

    /// Poll the sensors of a live gauge / panel. A still background publishes a frame only when
    /// the shown integers (or the panel's clock minute) changed or the keepalive is due; an
    /// animated background publishes every frame at the GIF's pace.
    fn tick_gauge(&mut self, display: &str, now: Instant) {
        let Some(play) = self.plays.get_mut(display) else {
            return;
        };
        let Some(live) = play.live.as_mut() else {
            return;
        };
        let Some(renderer) = self.gauges.get_mut(&live.renderer) else {
            return;
        };
        let snapshot = self.sensors.snapshot();
        let slots = live
            .sensors
            .iter()
            .map(|s| {
                let reading = snapshot
                    .fresh(s, SENSOR_MAX_AGE, now)
                    .and_then(|v| snapshot.readings.get(s).map(|r| (v, r.unit)));
                GaugeKey::from_reading(reading)
            })
            .collect();
        let key = LiveKey {
            minute: renderer.is_panel().then(local_minute),
            slots,
        };
        let frames = renderer.frame_count();
        let idx = play.next_idx % frames;
        let keepalive_due = match (live.last.as_ref().map(|l| l.1), play.keepalive) {
            (Some(at), Some(k)) => now.saturating_duration_since(at) >= k,
            _ => false,
        };
        if frames > 1 {
            play.next_idx = (idx + 1) % frames;
            play.due = Some(now + renderer.frame_delay(idx));
        } else {
            let step = play.keepalive.map_or(GAUGE_POLL, |k| k.min(GAUGE_POLL));
            play.due = Some(now + step);
            if live.last.as_ref().is_some_and(|(k, _)| *k == key) && !keepalive_due {
                return;
            }
        }
        match renderer.frame_at(&key, idx) {
            Ok(frame) => {
                live.last = Some((key, now));
                live.failing = false;
                self.publish(display, &frame);
            }
            Err(e) => {
                let first = !live.failing;
                live.failing = true;
                if first {
                    self.alert(display, e.to_string());
                }
            }
        }
    }

    fn apply(
        &mut self,
        display: &str,
        spec: Option<Spec>,
        rx: &Receiver<EngineCmd>,
    ) -> Result<(), RenderError> {
        let Some(spec) = spec else {
            self.plays.remove(display);
            self.drop_unused_gauges();
            return Ok(());
        };
        if self.plays.get(display).is_some_and(|p| p.spec == spec) {
            return Ok(());
        }
        let Some(info) = self.infos.iter().find(|d| d.id == display).cloned() else {
            return Ok(());
        };
        match &spec.mode {
            DisplayMode::Gauge {
                style,
                sensor,
                label,
                min,
                max,
                accent,
                background_color,
                background,
                accent_end,
                text_color,
                sublabel,
            } => {
                let sensors = vec![sensor.clone()];
                let rotation = spec.rotation;
                return self.apply_live(display, &info, spec.clone(), sensors, || {
                    let params = GaugeParams::new(
                        style,
                        sensor,
                        label.as_deref(),
                        *min,
                        *max,
                        *accent,
                        *background_color,
                        background.as_deref(),
                    )?
                    .with_look(*accent_end, *text_color, sublabel.as_deref());
                    GaugeRenderer::new(&info, params, rotation).map(Renderer::Gauge)
                });
            }
            DisplayMode::Panel {
                layout,
                sensors,
                accent,
                background_color,
                background,
                widgets,
            } => {
                let rotation = spec.rotation;
                let params = PanelParams::new(
                    layout,
                    sensors,
                    *accent,
                    *background_color,
                    background.as_deref(),
                )
                .and_then(|p| p.with_widgets(widgets));
                let slots = params
                    .as_ref()
                    .map(|p| p.sensors.clone())
                    .unwrap_or_default();
                return self.apply_live(display, &info, spec.clone(), slots, || {
                    PanelRenderer::new(&info, params?, rotation).map(Renderer::Panel)
                });
            }
            _ => {}
        }
        let cancel = || !rx.is_empty();
        let rendered = match &spec.mode {
            DisplayMode::Off => zerorgb_display::render_solid(&info, Rgb::BLACK).map(single),
            DisplayMode::Color { color } => {
                zerorgb_display::render_solid(&info, *color).map(single)
            }
            DisplayMode::Gauge { .. } | DisplayMode::Panel { .. } => unreachable!("handled above"),
            DisplayMode::Media { path, fit } => zerorgb_display::render_media_with(
                &info,
                Path::new(path),
                *fit,
                spec.rotation,
                &Default::default(),
                &cancel,
            )
            .map(|m| {
                if let Some(w) = &m.warning {
                    self.alert(display, w.clone());
                }
                m.frames
            }),
        };
        match rendered {
            Ok(frames) => {
                let keepalive = info
                    .keepalive_ms
                    .map(|ms| Duration::from_millis(u64::from(ms)));
                self.plays.insert(
                    display.to_owned(),
                    Play {
                        spec,
                        frames,
                        next_idx: 0,
                        due: Some(Instant::now()),
                        keepalive,
                        live: None,
                    },
                );
                self.drop_unused_gauges();
                Ok(())
            }
            Err(RenderError::Cancelled) => Err(RenderError::Cancelled),
            Err(e) => {
                self.alert(display, e.to_string());
                Ok(())
            }
        }
    }
}

impl Runner {
    /// Start a live screen (gauge or panel) whose renderer is built by `build` unless a screen
    /// with identical settings already owns one.
    fn apply_live(
        &mut self,
        display: &str,
        info: &DisplayInfo,
        spec: Spec,
        sensors: Vec<String>,
        build: impl FnOnce() -> Result<Renderer, RenderError>,
    ) -> Result<(), RenderError> {
        // Screens with the same panel geometry and settings share one renderer + cache.
        let renderer = format!(
            "{}x{} {:?} {:?} off{} {:?} rot{}",
            info.width,
            info.height,
            info.format,
            info.max_bytes,
            info.rotation_offset,
            spec.mode,
            spec.rotation
        );
        if !self.gauges.contains_key(&renderer) {
            match build() {
                Ok(r) => {
                    self.gauges.insert(renderer.clone(), r);
                }
                Err(e) => {
                    self.alert(display, e.to_string());
                    self.plays.remove(display);
                    self.drop_unused_gauges();
                    return Ok(());
                }
            }
        }
        let keepalive = info
            .keepalive_ms
            .map(|ms| Duration::from_millis(u64::from(ms)));
        self.plays.insert(
            display.to_owned(),
            Play {
                spec,
                frames: Vec::new(),
                next_idx: 0,
                due: Some(Instant::now()),
                keepalive,
                live: Some(Live {
                    sensors,
                    renderer,
                    last: None,
                    failing: false,
                }),
            },
        );
        self.drop_unused_gauges();
        Ok(())
    }

    fn drop_unused_gauges(&mut self) {
        let used: std::collections::HashSet<&str> = self
            .plays
            .values()
            .filter_map(|p| p.live.as_ref().map(|l| l.renderer.as_str()))
            .collect();
        self.gauges.retain(|k, _| used.contains(k.as_str()));
    }
}

fn single(image: EncodedImage) -> Vec<MediaFrame> {
    vec![MediaFrame {
        image: Arc::new(image),
        delay: Duration::ZERO,
    }]
}

/// Example reading for a sensor key that has no live value (so previews always show something):
/// `58 °C` for temperatures, `980 RPM` for fans, `120 W` for power, `42 %` otherwise.
fn sample_reading(sensor: &str) -> (f32, SensorUnit) {
    let k = sensor.to_ascii_lowercase();
    if k.contains("temp") {
        (58.0, SensorUnit::Celsius)
    } else if k.contains("rpm") || k.contains("fan") || k.contains("pump") {
        (980.0, SensorUnit::Rpm)
    } else if k.contains("power") {
        (120.0, SensorUnit::Watts)
    } else {
        (42.0, SensorUnit::Percent)
    }
}

/// Upright JPEG preview (longer edge at most `max_edge`) of a gauge or panel mode with the
/// current sensor readings, falling back to example values for sensors without a fresh reading.
/// `Ok(None)` for every other mode.
pub fn preview_live_jpeg(
    sensors: &SensorHub,
    info: &DisplayInfo,
    mode: &DisplayMode,
    rotation: u16,
    max_edge: u32,
) -> Result<Option<Vec<u8>>, RenderError> {
    let snapshot = sensors.snapshot();
    let now = Instant::now();
    let read = |s: &str| -> (f32, SensorUnit) {
        snapshot
            .fresh(s, SENSOR_MAX_AGE, now)
            .and_then(|v| snapshot.readings.get(s).map(|r| (v, r.unit)))
            .unwrap_or_else(|| sample_reading(s))
    };
    match mode {
        DisplayMode::Gauge {
            style,
            sensor,
            label,
            min,
            max,
            accent,
            background_color,
            background,
            accent_end,
            text_color,
            sublabel,
        } => {
            let params = GaugeParams::new(
                style,
                sensor,
                label.as_deref(),
                *min,
                *max,
                *accent,
                *background_color,
                background.as_deref(),
            )?
            .with_look(*accent_end, *text_color, sublabel.as_deref());
            zerorgb_display::preview_gauge_jpeg(
                info,
                &params,
                rotation,
                Some(read(sensor)),
                max_edge,
            )
            .map(Some)
        }
        DisplayMode::Panel {
            layout,
            sensors: keys,
            accent,
            background_color,
            background,
            widgets,
        } => {
            let params = PanelParams::new(
                layout,
                keys,
                *accent,
                *background_color,
                background.as_deref(),
            )?
            .with_widgets(widgets)?;
            let slots = params
                .sensors
                .iter()
                .map(|s| GaugeKey::from_reading(Some(read(s))))
                .collect();
            let (minute, date) = local_minute();
            let key = PanelKey::new(minute, slots).with_date(date);
            zerorgb_display::preview_panel_jpeg(info, &params, rotation, &key, max_edge).map(Some)
        }
        _ => Ok(None),
    }
}
