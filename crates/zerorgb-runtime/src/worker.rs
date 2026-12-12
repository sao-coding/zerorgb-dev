//! One worker thread per device. The worker exclusively owns the `DeviceDriver`; all other
//! threads talk to it through a crossbeam channel and read its telemetry from shared state.

use crate::display::{DisplayEngine, Spec};
use crate::state::{Desired, Telemetry};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use zerorgb_api::{AlertLevel, DeviceStatus, Event, FanState};
use zerorgb_core::color_correction::ColorCorrectionLut;
use zerorgb_core::device::{DeviceId, DeviceInfo, HARDWARE_EFFECT_PREFIX};
use zerorgb_core::display::DisplayMode;
use zerorgb_core::lighting::LightingMode;
use zerorgb_core::sensor::{SensorReading, SensorSnapshot, SensorUnit};
use zerorgb_core::{DeviceDriver, Error, LightingFrame, Result, Rgb};
use zerorgb_engine::effects::{create_renderer, Effect};
use zerorgb_engine::fan::FanEvaluator;

const FAN_TICK: Duration = Duration::from_secs(1);
/// Re-send an unchanged duty at least this often (some controllers revert on silence).
const FAN_RESEND: Duration = Duration::from_secs(5);
const MAX_FPS: u32 = 60;
const MAX_RENDER_BACKOFF: Duration = Duration::from_secs(30);

pub(crate) enum WorkerCmd {
    Apply(Desired),
    /// The display engine put a frame into the slot of this display.
    DisplayReady,
    Stop,
}

/// Messages from workers to the manager thread.
pub(crate) enum WorkerNote {
    /// Status changed (Online <-> Error); manager emits `StateChanged`.
    StatusChanged(DeviceId),
    /// The worker exited because the device is gone.
    Gone(DeviceId, u64),
}

pub(crate) struct WorkerCtx {
    pub driver: Box<dyn DeviceDriver>,
    pub info: DeviceInfo,
    pub rx: Receiver<WorkerCmd>,
    /// Sender side of `rx`, handed to the display engine so it can wake the worker.
    pub self_tx: Sender<WorkerCmd>,
    pub notes: Sender<crate::ManagerMsg>,
    pub events: broadcast::Sender<Event>,
    pub telemetry: Arc<Mutex<Telemetry>>,
    pub desired: Desired,
    /// Unique per spawned worker; lets the manager ignore notes from stale workers.
    pub generation: u64,
    /// System sensors merged into every fan evaluation.
    pub sensors: Arc<crate::sensors::SensorHub>,
}

/// Run a driver call, turning a panic into an error so a buggy plugin cannot kill the worker.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(Error::Other("driver panicked".into())))
}

struct ZoneRender {
    mode: LightingMode,
    effect: Box<dyn Effect>,
    started: Instant,
    buf: Vec<Rgb>,
    /// Static output already delivered to the device.
    sent: bool,
    /// The device runs this mode by itself (`apply_hardware_mode` returned `Ok(true)`):
    /// no frames are streamed to the zone.
    hardware: bool,
}

impl ZoneRender {
    /// Does this zone still need frames sent to the device?
    fn wants_frame(&self) -> bool {
        !self.hardware && (!self.effect.is_static() || !self.sent)
    }
}

struct FanChan {
    evaluator: FanEvaluator,
    policy_key: Option<String>,
    last_sent: Option<u8>,
    last_sent_at: Option<Instant>,
    in_fallback: bool,
    failing: bool,
    rpm: Option<u32>,
    reason: Option<String>,
}

/// What the worker knows about one screen.
#[derive(Default)]
struct DisplayRun {
    spec: Option<Spec>,
    /// Last brightness handed to the driver.
    brightness: Option<u8>,
    /// The last `display_frame` failed (log once per streak).
    failing: bool,
}

pub(crate) fn run(mut ctx: WorkerCtx) {
    let id = ctx.info.id.clone();
    let fps = ctx.info.max_fps.clamp(1, MAX_FPS);
    let frame = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut zones: HashMap<String, ZoneRender> = HashMap::new();
    let mut fans: HashMap<String, FanChan> = HashMap::new();
    let mut next_render = Instant::now();
    let mut next_fan = Instant::now();
    let mut render_backoff = Duration::ZERO;
    let mut gone = false;
    let engine = if ctx.info.displays.is_empty() {
        None
    } else {
        DisplayEngine::spawn(
            id.clone(),
            &ctx.info.displays,
            ctx.self_tx.clone(),
            ctx.events.clone(),
            Arc::clone(&ctx.sensors),
        )
    };
    let mut displays: HashMap<String, DisplayRun> = HashMap::new();
    let mut lut = ctx.desired.color_correction.lut();

    if let Err(Error::Disconnected) = sync_zones(&mut ctx, &mut zones, &lut, false) {
        gone = true;
    }
    if let Err(Error::Disconnected) = sync_displays(&mut ctx, engine.as_ref(), &mut displays) {
        gone = true;
    }

    'outer: loop {
        if gone {
            break;
        }
        // Sleep until the next deadline or a command.
        let now = Instant::now();
        let render_due = zones.values().any(ZoneRender::wants_frame);
        let deadline = if render_due {
            next_render.min(next_fan)
        } else {
            next_fan
        };
        let wait = deadline.saturating_duration_since(now);
        match ctx.rx.recv_timeout(wait) {
            Ok(WorkerCmd::Apply(d)) => {
                let mut corr_changed = d.color_correction != ctx.desired.color_correction;
                if corr_changed {
                    lut = d.color_correction.lut();
                }
                ctx.desired = d;
                let mut synced = sync_zones(&mut ctx, &mut zones, &lut, corr_changed);
                synced =
                    synced.and_then(|()| sync_displays(&mut ctx, engine.as_ref(), &mut displays));
                // Drain further queued commands before rendering.
                while let Ok(cmd) = ctx.rx.try_recv() {
                    match cmd {
                        WorkerCmd::Apply(d) => {
                            if d.color_correction != ctx.desired.color_correction {
                                lut = d.color_correction.lut();
                                corr_changed = true;
                            }
                            ctx.desired = d;
                            synced = synced.and_then(|()| {
                                sync_zones(&mut ctx, &mut zones, &lut, corr_changed)
                            });
                            synced = synced.and_then(|()| {
                                sync_displays(&mut ctx, engine.as_ref(), &mut displays)
                            });
                        }
                        WorkerCmd::DisplayReady => {}
                        WorkerCmd::Stop => break 'outer,
                    }
                }
                if let Err(Error::Disconnected) = synced {
                    gone = true;
                    break;
                }
                if render_backoff.is_zero() {
                    next_render = next_render.min(Instant::now());
                }
                next_fan = next_fan.min(Instant::now());
            }
            Ok(WorkerCmd::DisplayReady) | Err(RecvTimeoutError::Timeout) => {}
            Ok(WorkerCmd::Stop) | Err(RecvTimeoutError::Disconnected) => break,
        }

        if let Some(engine) = &engine {
            if let Err(Error::Disconnected) = pump_displays(&mut ctx, engine, &mut displays) {
                gone = true;
                break;
            }
        }

        let now = Instant::now();
        if now >= next_render && zones.values().any(ZoneRender::wants_frame) {
            match render(&mut ctx, &mut zones, &lut, now) {
                Ok(()) => {
                    if !render_backoff.is_zero() {
                        render_backoff = Duration::ZERO;
                        set_status(&ctx, DeviceStatus::Online);
                    }
                    next_render += frame;
                    if next_render < now {
                        next_render = now + frame;
                    }
                }
                Err(Error::Disconnected) => {
                    gone = true;
                    break;
                }
                Err(e) => {
                    render_backoff = if render_backoff.is_zero() {
                        Duration::from_secs(1)
                    } else {
                        (render_backoff * 2).min(MAX_RENDER_BACKOFF)
                    };
                    tracing::warn!("{id}: render failed: {e}; retrying in {render_backoff:?}");
                    set_status(&ctx, DeviceStatus::Error(e.to_string()));
                    zones
                        .values_mut()
                        .filter(|z| !z.hardware)
                        .for_each(|z| z.sent = false);
                    next_render = now + render_backoff;
                }
            }
        }

        if now >= next_fan {
            if let Err(Error::Disconnected) = fan_tick(&mut ctx, &mut fans, now) {
                gone = true;
                break;
            }
            next_fan = now + FAN_TICK;
        }
    }

    if gone {
        tracing::info!("{id}: device disconnected");
    } else {
        // Clean stop: leave the device in a sane standalone state.
        let _ = guarded(|| {
            ctx.driver.shutdown();
            Ok(())
        });
    }
    if gone {
        let _ = ctx.notes.send(crate::ManagerMsg::Worker(WorkerNote::Gone(
            id,
            ctx.generation,
        )));
    }
}

/// Compare the desired screen states with what was handed to the engine / driver and push the
/// differences: new specs go to the engine (which renders off-thread), brightness goes to the driver.
/// Only `Error::Disconnected` is returned.
fn sync_displays(
    ctx: &mut WorkerCtx,
    engine: Option<&DisplayEngine>,
    runs: &mut HashMap<String, DisplayRun>,
) -> Result<()> {
    let Some(engine) = engine else { return Ok(()) };
    let infos = ctx.info.displays.clone();
    for d in infos {
        let run = runs.entry(d.id.clone()).or_default();
        let desired = ctx.desired.displays.get(&d.id).cloned().flatten();
        let Some(state) = desired else {
            if run.spec.take().is_some() {
                engine.set(&d.id, None);
            }
            continue;
        };
        let spec = Spec {
            mode: state.mode.clone(),
            rotation: state.rotation,
        };
        if run.spec.as_ref() != Some(&spec) {
            engine.set(&d.id, Some(spec.clone()));
            run.spec = Some(spec);
        }
        if d.has_brightness {
            let want = if matches!(state.mode, DisplayMode::Off) {
                0
            } else {
                state.brightness.min(100)
            };
            if run.brightness != Some(want) {
                match guarded(|| ctx.driver.set_display_brightness(&d.id, want)) {
                    Ok(()) => {
                        run.brightness = Some(want);
                    }
                    Err(Error::Disconnected) => return Err(Error::Disconnected),
                    Err(e) => {
                        tracing::warn!(
                            "{}: display {}: set brightness failed: {e}",
                            ctx.info.id,
                            d.id
                        );
                        let _ = ctx.events.send(Event::Alert {
                            level: AlertLevel::Warning,
                            message: format!(
                                "{} display {}: brightness failed: {e}",
                                ctx.info.id, d.id
                            ),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

/// Hand ready frames (at most one per display) to the driver.
fn pump_displays(
    ctx: &mut WorkerCtx,
    engine: &DisplayEngine,
    runs: &mut HashMap<String, DisplayRun>,
) -> Result<()> {
    for (screen, slot) in engine.slots() {
        let Some(frame) = slot.take() else { continue };
        let run = runs.entry(screen.clone()).or_default();
        match guarded(|| ctx.driver.display_frame(screen, &frame)) {
            Ok(()) => run.failing = false,
            Err(Error::Disconnected) => return Err(Error::Disconnected),
            Err(e) => {
                if !run.failing {
                    run.failing = true;
                    tracing::warn!("{}: display {screen}: frame failed: {e}", ctx.info.id);
                    let _ = ctx.events.send(Event::Alert {
                        level: AlertLevel::Warning,
                        message: format!("{} display {screen}: {e}", ctx.info.id),
                    });
                }
            }
        }
    }
    Ok(())
}

fn set_status(ctx: &WorkerCtx, status: DeviceStatus) {
    ctx.telemetry.lock().status = status;
    let _ = ctx
        .notes
        .send(crate::ManagerMsg::Worker(WorkerNote::StatusChanged(
            ctx.info.id.clone(),
        )));
}

fn map_mode_colors(mode: &LightingMode, lut: &ColorCorrectionLut) -> LightingMode {
    if lut.is_identity() {
        return mode.clone();
    }
    match mode {
        LightingMode::Off => LightingMode::Off,
        LightingMode::Static { color } => LightingMode::Static {
            color: lut.apply(*color),
        },
        LightingMode::Effect { effect, params } => {
            let mut mapped = params.clone();
            for c in &mut mapped.colors {
                *c = lut.apply(*c);
            }
            LightingMode::Effect {
                effect: effect.clone(),
                params: mapped,
            }
        }
        LightingMode::Direct { colors } => LightingMode::Direct {
            colors: colors.iter().map(|&c| lut.apply(c)).collect(),
        },
    }
}

/// (Re)create renderers for zones whose mode changed. Every change is first offered to the
/// driver via `apply_hardware_mode`; zones the device takes over stop receiving frames.
/// Only `Error::Disconnected` is returned; other failures are logged and raised as alerts.
fn sync_zones(
    ctx: &mut WorkerCtx,
    zones: &mut HashMap<String, ZoneRender>,
    lut: &ColorCorrectionLut,
    force_reapply: bool,
) -> Result<()> {
    let zone_list: Vec<(String, u32)> = ctx
        .info
        .zones
        .iter()
        .map(|z| (z.id.clone(), z.led_count))
        .collect();
    let mut touched = false;
    for (zone_id, led_count) in zone_list {
        let mode = ctx
            .desired
            .lighting
            .get(&zone_id)
            .cloned()
            .unwrap_or_default();
        if !force_reapply && zones.get(&zone_id).is_some_and(|r| r.mode == mode) {
            continue;
        }
        let device = ctx.info.id.clone();
        let alert = |ctx: &WorkerCtx, message: String| {
            tracing::warn!("{device}: zone {zone_id}: {message}");
            let _ = ctx.events.send(Event::Alert {
                level: AlertLevel::Warning,
                message: format!("{device} zone {zone_id}: {message}"),
            });
        };
        touched = true;
        let is_hw_id = matches!(&mode, LightingMode::Effect { effect, .. } if effect.starts_with(HARDWARE_EFFECT_PREFIX));
        let mapped_mode = map_mode_colors(&mode, lut);
        let mut hardware = false;
        let mut force_off = false;
        // `Direct` frames are always software; the device is never asked about them.
        if !matches!(mode, LightingMode::Direct { .. }) {
            match guarded(|| ctx.driver.apply_hardware_mode(&zone_id, &mapped_mode)) {
                Ok(true) => hardware = true,
                Ok(false) if is_hw_id => {
                    force_off = true;
                    alert(
                        ctx,
                        "device did not accept its hardware effect (invalid argument), turning off"
                            .into(),
                    );
                }
                Ok(false) => {}
                Err(Error::Disconnected) => return Err(Error::Disconnected),
                Err(e) => {
                    force_off = is_hw_id;
                    alert(
                        ctx,
                        format!(
                            "hardware mode failed: {e}{}",
                            if is_hw_id {
                                ", turning off"
                            } else {
                                ", rendering in software"
                            }
                        ),
                    );
                }
            }
        }
        let effect = if hardware || force_off || is_hw_id {
            off_renderer()
        } else {
            match catch_unwind(AssertUnwindSafe(|| create_renderer(&mode))) {
                Ok(Ok(e)) => e,
                Ok(Err(unknown)) => {
                    tracing::warn!(
                        "{}: zone {zone_id}: unknown effect {unknown:?}, turning off",
                        ctx.info.id
                    );
                    off_renderer()
                }
                Err(_) => {
                    tracing::error!(
                        "{}: zone {zone_id}: renderer creation panicked, turning off",
                        ctx.info.id
                    );
                    off_renderer()
                }
            }
        };
        zones.insert(
            zone_id,
            ZoneRender {
                mode,
                effect,
                started: Instant::now(),
                buf: vec![Rgb::BLACK; led_count as usize],
                // A hardware zone has nothing to send; a forced-off one still gets a black frame.
                sent: hardware,
                hardware,
            },
        );
    }
    // One flush per pass lets drivers coalesce slow device traffic (e.g. one radio upload per
    // fan group instead of one per zone).
    if touched {
        match guarded(|| ctx.driver.flush_lighting()) {
            Ok(()) => {}
            Err(Error::Disconnected) => return Err(Error::Disconnected),
            Err(e) => {
                tracing::warn!("{}: flush_lighting failed: {e}", ctx.info.id);
                let _ = ctx.events.send(Event::Alert {
                    level: AlertLevel::Warning,
                    message: format!("{}: applying lighting failed: {e}", ctx.info.id),
                });
            }
        }
    }
    Ok(())
}

fn off_renderer() -> Box<dyn Effect> {
    struct Off;
    impl Effect for Off {
        fn render(&mut self, _t: f64, out: &mut [Rgb]) {
            out.fill(Rgb::BLACK);
        }
        fn is_static(&self) -> bool {
            true
        }
    }
    create_renderer(&LightingMode::Off).unwrap_or_else(|_| Box::new(Off))
}

fn render(
    ctx: &mut WorkerCtx,
    zones: &mut HashMap<String, ZoneRender>,
    lut: &ColorCorrectionLut,
    now: Instant,
) -> Result<()> {
    let mut frame = LightingFrame::default();
    for (id, z) in zones.iter_mut() {
        if !z.wants_frame() {
            continue;
        }
        let t = now.saturating_duration_since(z.started).as_secs_f64();
        let ok = catch_unwind(AssertUnwindSafe(|| z.effect.render(t, &mut z.buf))).is_ok();
        if !ok {
            tracing::error!("{}: zone {id}: effect panicked, turning off", ctx.info.id);
            z.effect = off_renderer();
            z.buf.fill(Rgb::BLACK);
        }
        let corrected = if lut.is_identity() {
            z.buf.clone()
        } else {
            z.buf.iter().map(|&c| lut.apply(c)).collect()
        };
        frame.zones.insert(id.clone(), corrected);
    }
    if frame.zones.is_empty() {
        return Ok(());
    }
    guarded(|| ctx.driver.render(&frame))?;
    for id in frame.zones.keys() {
        if let Some(z) = zones.get_mut(id) {
            z.sent = true;
        }
    }
    Ok(())
}

fn fan_tick(ctx: &mut WorkerCtx, fans: &mut HashMap<String, FanChan>, now: Instant) -> Result<()> {
    if ctx.info.fans.is_empty() {
        return Ok(());
    }
    // System sensors first; the device's own readings (`device:<id>:<sensor>`) are added on top.
    let mut snapshot = SensorSnapshot::clone(&ctx.sensors.snapshot());
    match guarded(|| ctx.driver.read_sensors()) {
        Ok(values) => {
            for (sid, value) in values {
                let unit = ctx
                    .info
                    .sensors
                    .iter()
                    .find(|s| s.id == sid)
                    .map(|s| s.unit)
                    .unwrap_or(SensorUnit::Celsius);
                let key = format!("device:{}:{sid}", ctx.info.id);
                snapshot.readings.insert(
                    key,
                    SensorReading {
                        value,
                        unit,
                        at: now,
                    },
                );
            }
        }
        Err(Error::Disconnected) => return Err(Error::Disconnected),
        Err(e) => tracing::debug!("{}: read_sensors failed: {e}", ctx.info.id),
    }

    let mut report = HashMap::new();
    let channels = ctx.info.fans.clone();
    for ch in &channels {
        let (policy, overridden) = ctx.desired.fans.get(&ch.id).cloned().unwrap_or_default();
        let st = fans.entry(ch.id.clone()).or_insert_with(|| FanChan {
            evaluator: FanEvaluator::new(),
            policy_key: None,
            last_sent: None,
            last_sent_at: None,
            in_fallback: false,
            failing: false,
            rpm: None,
            reason: None,
        });
        // Fresh evaluator (no stale hysteresis) when the policy changes.
        let key = format!("{policy:?}");
        if st.policy_key.as_deref() != Some(key.as_str()) {
            st.evaluator = FanEvaluator::new();
            st.policy_key = Some(key);
            st.last_sent_at = None;
        }
        let decision = match catch_unwind(AssertUnwindSafe(|| {
            st.evaluator.evaluate(&policy, ch, &snapshot, now)
        })) {
            Ok(d) => d,
            Err(_) => {
                tracing::error!("{}: fan evaluator panicked on {}", ctx.info.id, ch.id);
                continue;
            }
        };

        let fallback = decision.reason.starts_with("fallback:");
        if fallback && !st.in_fallback {
            let _ = ctx.events.send(Event::Alert {
                level: AlertLevel::Warning,
                message: format!("{} fan {}: {}", ctx.info.id, ch.id, decision.reason),
            });
        } else if !fallback && st.in_fallback {
            let _ = ctx.events.send(Event::Alert {
                level: AlertLevel::Info,
                message: format!(
                    "{} fan {}: recovered ({})",
                    ctx.info.id, ch.id, decision.reason
                ),
            });
        }
        st.in_fallback = fallback;
        st.reason = Some(decision.reason.clone());

        match decision.percent {
            Some(p) => {
                let stale = st
                    .last_sent_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= FAN_RESEND);
                if st.last_sent != Some(p) || stale {
                    match guarded(|| ctx.driver.set_fan_percent(&ch.id, p)) {
                        Ok(()) => {
                            st.last_sent = Some(p);
                            st.last_sent_at = Some(now);
                            st.failing = false;
                        }
                        Err(Error::Disconnected) => return Err(Error::Disconnected),
                        Err(e) => {
                            // Log only the first failure of a streak.
                            if !st.failing {
                                tracing::warn!(
                                    "{}: set_fan_percent({}, {p}) failed: {e}",
                                    ctx.info.id,
                                    ch.id
                                );
                                st.failing = true;
                            }
                            st.last_sent = None;
                            st.last_sent_at = Some(now);
                        }
                    }
                }
            }
            None => {
                st.last_sent = None;
                st.last_sent_at = None;
            }
        }
        report.insert(ch.id.clone(), (policy, overridden));
    }

    match guarded(|| ctx.driver.read_fan_rpm()) {
        Ok(rpm) => {
            for (cid, st) in fans.iter_mut() {
                st.rpm = rpm.get(cid).copied();
            }
        }
        Err(Error::Disconnected) => return Err(Error::Disconnected),
        Err(e) => tracing::debug!("{}: read_fan_rpm failed: {e}", ctx.info.id),
    }

    let mut channels_out = HashMap::new();
    {
        let mut tel = ctx.telemetry.lock();
        for (cid, (policy, overridden)) in report {
            let st = &fans[&cid];
            tel.fans
                .insert(cid.clone(), (st.last_sent, st.rpm, st.reason.clone()));
            channels_out.insert(
                cid,
                FanState {
                    policy,
                    overridden,
                    percent: st.last_sent,
                    rpm: st.rpm,
                    reason: st.reason.clone(),
                },
            );
        }
    }
    let _ = ctx.events.send(Event::FanTelemetry {
        device: ctx.info.id.clone(),
        channels: channels_out,
    });
    Ok(())
}
