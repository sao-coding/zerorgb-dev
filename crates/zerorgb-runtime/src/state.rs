//! State layers: override (with optional expiry) > user (persisted) > defaults.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};
use zerorgb_api::{DeviceSnapshot, DeviceStatus, DisplayStatus, FanState, ZoneState};
use zerorgb_core::color_correction::ColorCorrection;
use zerorgb_core::device::{DeviceId, DeviceInfo, HARDWARE_EFFECT_PREFIX};
use zerorgb_core::display::DisplayState;
use zerorgb_core::fan::FanPolicy;
use zerorgb_core::lighting::LightingMode;
use zerorgb_core::settings::DeviceSettings;

/// Current on-disk format version of the user layer.
const STATE_VERSION: u32 = 1;

/// Persisted user layer for one device. Kept even while the device is absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct DeviceUserState {
    #[serde(default)]
    pub lighting: BTreeMap<String, LightingMode>,
    #[serde(default)]
    pub fans: BTreeMap<String, FanPolicy>,
    /// Screens the user configured. Absent = untouched (the device keeps showing what it shows).
    #[serde(default)]
    pub displays: BTreeMap<String, DisplayState>,
    /// Per-device settings chosen by the user (see `DeviceInfo::settings`).
    #[serde(default)]
    pub settings: DeviceSettings,
    /// Per-device white balance / color temperature correction.
    #[serde(default, skip_serializing_if = "ColorCorrection::is_identity")]
    pub color_correction: ColorCorrection,
}

/// The JSON document stored at `RuntimeConfig::state_path`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PersistedState {
    pub version: u32,
    #[serde(default)]
    pub devices: BTreeMap<DeviceId, DeviceUserState>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            devices: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Override<T> {
    pub value: T,
    /// `None` = until cleared.
    pub expires: Option<Instant>,
}

/// Effective desired state of one device, pushed to its worker.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Desired {
    pub lighting: HashMap<String, LightingMode>,
    /// channel -> (policy, overridden)
    pub fans: HashMap<String, (FanPolicy, bool)>,
    /// display -> state; `None` = never configured, so nothing is sent to the screen.
    pub displays: HashMap<String, Option<DisplayState>>,
    pub color_correction: ColorCorrection,
}

/// Worker-reported fan channel values: (percent sent, rpm, reason).
pub(crate) type FanTelemetry = (Option<u8>, Option<u32>, Option<String>);

/// Live, worker-reported part of a device snapshot.
#[derive(Debug, Clone)]
pub(crate) struct Telemetry {
    pub status: DeviceStatus,
    /// channel -> telemetry
    pub fans: HashMap<String, FanTelemetry>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self {
            status: DeviceStatus::Online,
            fans: HashMap::new(),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct StateStore {
    pub user: PersistedState,
    pub light_overrides: HashMap<(DeviceId, String), Override<LightingMode>>,
    pub fan_overrides: HashMap<(DeviceId, String), Override<FanPolicy>>,
    pub display_overrides: HashMap<(DeviceId, String), Override<DisplayState>>,
    /// Set when the user layer changed and has not been written yet.
    pub dirty_since: Option<Instant>,
    /// Set when a discrete user change (e.g. setting display media/mode) should flush immediately.
    pub dirty_immediate: bool,
}

impl StateStore {
    pub fn effective_zone(&self, dev: &DeviceId, zone: &str) -> (LightingMode, bool) {
        if let Some(o) = self.light_overrides.get(&(dev.clone(), zone.to_owned())) {
            return (o.value.clone(), true);
        }
        let user = self
            .user
            .devices
            .get(dev)
            .and_then(|d| d.lighting.get(zone))
            .cloned();
        (user.unwrap_or_default(), false)
    }

    pub fn effective_fan(&self, dev: &DeviceId, channel: &str) -> (FanPolicy, bool) {
        if let Some(o) = self.fan_overrides.get(&(dev.clone(), channel.to_owned())) {
            return (o.value.clone(), true);
        }
        let user = self
            .user
            .devices
            .get(dev)
            .and_then(|d| d.fans.get(channel))
            .cloned();
        (user.unwrap_or(FanPolicy::Hardware), false)
    }

    /// `None` while the user never configured the screen.
    pub fn effective_display(&self, dev: &DeviceId, display: &str) -> (Option<DisplayState>, bool) {
        if let Some(o) = self
            .display_overrides
            .get(&(dev.clone(), display.to_owned()))
        {
            return (Some(o.value.clone()), true);
        }
        (
            self.user
                .devices
                .get(dev)
                .and_then(|d| d.displays.get(display))
                .cloned(),
            false,
        )
    }

    /// Persisted setting values of a device (possibly empty).
    pub fn settings_of(&self, dev: &DeviceId) -> DeviceSettings {
        self.user
            .devices
            .get(dev)
            .map(|d| d.settings.clone())
            .unwrap_or_default()
    }

    pub fn color_correction_of(&self, dev: &DeviceId) -> ColorCorrection {
        self.user
            .devices
            .get(dev)
            .map(|d| d.color_correction)
            .unwrap_or_default()
    }

    pub fn desired(&self, info: &DeviceInfo) -> Desired {
        Desired {
            lighting: info
                .zones
                .iter()
                .map(|z| (z.id.clone(), self.effective_zone(&info.id, &z.id).0))
                .collect(),
            fans: info
                .fans
                .iter()
                .map(|c| (c.id.clone(), self.effective_fan(&info.id, &c.id)))
                .collect(),
            displays: info
                .displays
                .iter()
                .map(|d| (d.id.clone(), self.effective_display(&info.id, &d.id).0))
                .collect(),
            color_correction: self.color_correction_of(&info.id),
        }
    }

    pub fn snapshot(&self, info: &DeviceInfo, telemetry: &Telemetry) -> DeviceSnapshot {
        let lighting = info
            .zones
            .iter()
            .map(|z| {
                let (mode, overridden) = self.effective_zone(&info.id, &z.id);
                let uncorrectable = match &mode {
                    LightingMode::Effect { effect, .. }
                        if effect.starts_with(HARDWARE_EFFECT_PREFIX) =>
                    {
                        z.hardware_effects
                            .iter()
                            .find(|e| e.id == *effect)
                            .is_some_and(|e| e.color_count == 0)
                    }
                    _ => false,
                };
                (
                    z.id.clone(),
                    ZoneState {
                        mode,
                        overridden,
                        uncorrectable,
                    },
                )
            })
            .collect();
        let fans = info
            .fans
            .iter()
            .map(|c| {
                let (policy, overridden) = self.effective_fan(&info.id, &c.id);
                let (percent, rpm, reason) = telemetry.fans.get(&c.id).cloned().unwrap_or_default();
                (
                    c.id.clone(),
                    FanState {
                        policy,
                        overridden,
                        percent,
                        rpm,
                        reason,
                    },
                )
            })
            .collect();
        let displays = info
            .displays
            .iter()
            .map(|d| {
                let (state, overridden) = self.effective_display(&info.id, &d.id);
                (
                    d.id.clone(),
                    DisplayStatus {
                        state: state.unwrap_or_default(),
                        overridden,
                    },
                )
            })
            .collect();
        DeviceSnapshot {
            info: info.clone(),
            status: telemetry.status.clone(),
            lighting,
            fans,
            displays,
            settings: self.settings_of(&info.id),
            color_correction: self.color_correction_of(&info.id),
        }
    }

    pub fn set_zone(
        &mut self,
        dev: &DeviceId,
        zone: &str,
        mode: LightingMode,
        ttl: Option<u64>,
        now: Instant,
    ) {
        let key = (dev.clone(), zone.to_owned());
        match ttl {
            None => {
                self.user
                    .devices
                    .entry(dev.clone())
                    .or_default()
                    .lighting
                    .insert(zone.to_owned(), mode);
                self.mark_dirty(now);
            }
            Some(secs) => {
                self.light_overrides.insert(
                    key,
                    Override {
                        value: mode,
                        expires: expiry(secs, now),
                    },
                );
            }
        }
    }

    pub fn set_fan(
        &mut self,
        dev: &DeviceId,
        channel: &str,
        policy: FanPolicy,
        ttl: Option<u64>,
        now: Instant,
    ) {
        let key = (dev.clone(), channel.to_owned());
        match ttl {
            None => {
                self.user
                    .devices
                    .entry(dev.clone())
                    .or_default()
                    .fans
                    .insert(channel.to_owned(), policy);
                self.mark_dirty(now);
            }
            Some(secs) => {
                self.fan_overrides.insert(
                    key,
                    Override {
                        value: policy,
                        expires: expiry(secs, now),
                    },
                );
            }
        }
    }

    pub fn set_display(
        &mut self,
        dev: &DeviceId,
        display: &str,
        state: DisplayState,
        ttl: Option<u64>,
        now: Instant,
    ) {
        match ttl {
            None => {
                let displays = &mut self.user.devices.entry(dev.clone()).or_default().displays;
                let mode_or_rot_changed = displays
                    .get(display)
                    .is_none_or(|prev| prev.mode != state.mode || prev.rotation != state.rotation);
                displays.insert(display.to_owned(), state);
                self.mark_dirty(now);
                if mode_or_rot_changed {
                    self.dirty_immediate = true;
                }
            }
            Some(secs) => {
                self.display_overrides.insert(
                    (dev.clone(), display.to_owned()),
                    Override {
                        value: state,
                        expires: expiry(secs, now),
                    },
                );
            }
        }
    }

    /// Replace the persisted settings of a device.
    pub fn set_settings(&mut self, dev: &DeviceId, settings: DeviceSettings, now: Instant) {
        self.user.devices.entry(dev.clone()).or_default().settings = settings;
        self.mark_dirty(now);
    }

    /// Replace the persisted white balance / color correction of a device.
    pub fn set_color_correction(
        &mut self,
        dev: &DeviceId,
        correction: ColorCorrection,
        now: Instant,
    ) {
        self.user
            .devices
            .entry(dev.clone())
            .or_default()
            .color_correction = correction;
        self.mark_dirty(now);
    }

    /// Remove overrides matching `pred(device, zone_or_channel)`; returns affected devices.
    pub fn clear_overrides(&mut self, pred: impl Fn(&DeviceId, &str) -> bool) -> Vec<DeviceId> {
        let mut affected = Vec::new();
        self.light_overrides.retain(|(d, z), _| {
            let hit = pred(d, z);
            if hit {
                affected.push(d.clone());
            }
            !hit
        });
        self.fan_overrides.retain(|(d, _), _| {
            // Fan overrides are cleared per device (zone targets never address fans).
            let hit = pred(d, "");
            if hit {
                affected.push(d.clone());
            }
            !hit
        });
        self.display_overrides.retain(|(d, _), _| {
            // Like fans: cleared per device.
            let hit = pred(d, "");
            if hit {
                affected.push(d.clone());
            }
            !hit
        });
        affected.sort();
        affected.dedup();
        affected
    }

    /// Drop expired overrides; returns affected devices.
    pub fn expire(&mut self, now: Instant) -> Vec<DeviceId> {
        let mut affected = Vec::new();
        let live = |e: &Option<Instant>| e.is_none_or(|t| t > now);
        self.light_overrides.retain(|(d, _), o| {
            let keep = live(&o.expires);
            if !keep {
                affected.push(d.clone());
            }
            keep
        });
        self.fan_overrides.retain(|(d, _), o| {
            let keep = live(&o.expires);
            if !keep {
                affected.push(d.clone());
            }
            keep
        });
        self.display_overrides.retain(|(d, _), o| {
            let keep = live(&o.expires);
            if !keep {
                affected.push(d.clone());
            }
            keep
        });
        affected.sort();
        affected.dedup();
        affected
    }

    fn mark_dirty(&mut self, now: Instant) {
        if self.dirty_since.is_none() {
            self.dirty_since = Some(now);
        }
    }
}

fn expiry(secs: u64, now: Instant) -> Option<Instant> {
    if secs == 0 {
        None
    } else {
        now.checked_add(Duration::from_secs(secs))
    }
}

/// Load the user layer. A missing file yields defaults; an unreadable one is moved aside
/// (`<name>.bad`) so it is not silently overwritten.
pub(crate) fn load(path: &Path) -> PersistedState {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return PersistedState::default(),
        Err(e) => {
            tracing::warn!("cannot read state file {}: {e}", path.display());
            return PersistedState::default();
        }
    };
    match serde_json::from_str::<PersistedState>(&text) {
        Ok(s) => s,
        Err(e) => {
            let bad = path.with_extension("json.bad");
            tracing::warn!(
                "state file {} is invalid ({e}); moving it to {}",
                path.display(),
                bad.display()
            );
            let _ = std::fs::rename(path, &bad);
            PersistedState::default()
        }
    }
}

/// Atomic write: temp file in the same directory, then rename over the target.
pub(crate) fn save(path: &Path, state: &PersistedState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}
