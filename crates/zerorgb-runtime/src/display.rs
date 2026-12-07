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
//! * a new spec for a display cancels a running decode of the old one.

use crate::worker::WorkerCmd;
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
use zerorgb_core::Rgb;
use zerorgb_display::{MediaFrame, RenderError};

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
    Set { display: String, spec: Option<Spec> },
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
    ) -> Option<Self> {
        let slots: HashMap<String, Arc<FrameSlot>> =
            displays.iter().map(|d| (d.id.clone(), Arc::new(FrameSlot::default()))).collect();
        let (tx, rx) = crossbeam_channel::unbounded();
        let thread_slots = slots.clone();
        let infos = displays.to_vec();
        let join = std::thread::Builder::new()
            .name(format!("zerorgb-disp-{device}"))
            .spawn(move || Runner { device, infos, slots: thread_slots, notify, events, plays: HashMap::new() }.run(&rx))
            .map_err(|e| tracing::error!("cannot spawn display thread: {e}"))
            .ok()?;
        Some(Self { tx, slots, join: Some(join) })
    }

    pub fn set(&self, display: &str, spec: Option<Spec>) {
        let _ = self.tx.send(EngineCmd::Set { display: display.to_owned(), spec });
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
}

struct Runner {
    device: DeviceId,
    infos: Vec<DisplayInfo>,
    slots: HashMap<String, Arc<FrameSlot>>,
    notify: Sender<WorkerCmd>,
    events: broadcast::Sender<Event>,
    plays: HashMap<String, Play>,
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
        let due: Vec<String> = self.plays.iter().filter(|(_, p)| p.due.is_some_and(|t| t <= now)).map(|(d, _)| d.clone()).collect();
        for display in due {
            let Some(play) = self.plays.get_mut(&display) else { continue };
            let idx = play.next_idx % play.frames.len();
            let frame = Arc::clone(&play.frames[idx].image);
            let delay = play.frames[idx].delay;
            let animated = play.frames.len() > 1;
            play.next_idx = (idx + 1) % play.frames.len();
            let step = if animated { Some(delay) } else { play.keepalive };
            play.due = step.map(|s| now + s);
            self.publish(&display, &frame);
        }
    }

    fn apply(&mut self, display: &str, spec: Option<Spec>, rx: &Receiver<EngineCmd>) -> Result<(), RenderError> {
        let Some(spec) = spec else {
            self.plays.remove(display);
            return Ok(());
        };
        if self.plays.get(display).is_some_and(|p| p.spec == spec) {
            return Ok(());
        }
        let Some(info) = self.infos.iter().find(|d| d.id == display).cloned() else {
            return Ok(());
        };
        let cancel = || !rx.is_empty();
        let rendered = match &spec.mode {
            DisplayMode::Off => zerorgb_display::render_solid(&info, Rgb::BLACK).map(single),
            DisplayMode::Color { color } => zerorgb_display::render_solid(&info, *color).map(single),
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
                let keepalive = info.keepalive_ms.map(|ms| Duration::from_millis(u64::from(ms)));
                self.plays.insert(
                    display.to_owned(),
                    Play { spec, frames, next_idx: 0, due: Some(Instant::now()), keepalive },
                );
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

fn single(image: EncodedImage) -> Vec<MediaFrame> {
    vec![MediaFrame { image: Arc::new(image), delay: Duration::ZERO }]
}
