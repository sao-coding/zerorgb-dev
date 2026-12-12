//! `DeviceDriver` backed by one sandboxed Luau VM.

use crate::vm::{fast_budget, optional_fn, ModuleMap, Vm, SLOW_BUDGET};
use mlua::{AnyUserData, Buffer, Function, Lua, LuaSerdeExt, Table, Value};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use zerorgb_core::device::HARDWARE_EFFECT_PREFIX;
use zerorgb_core::display::{DisplayInfo, DisplayShape, EncodedImage, ImageFormat};
use zerorgb_core::lighting::{EffectDescriptor, LightingMode};
use zerorgb_core::sensor::SensorUnit;
use zerorgb_core::settings::{
    DeviceSettings, SettingDescriptor, SettingKind, SettingOption, SettingValue,
};
use zerorgb_core::transport::TransportInfo;
use zerorgb_core::{
    DeviceDriver, DeviceId, DeviceInfo, Error, FanChannelInfo, LightingFrame, OpenedEndpoint,
    Result, SensorInfo, ZoneInfo, ZoneKind, PRIMARY_ROLE,
};

/// Table returned by `probe(dev, companions, settings)`.
#[derive(Debug, Deserialize)]
struct Descriptor {
    name: Option<String>,
    #[serde(default)]
    vendor: String,
    max_fps: Option<u32>,
    #[serde(default)]
    zones: Vec<ZoneDesc>,
    #[serde(default)]
    fans: Vec<FanDesc>,
    #[serde(default)]
    sensors: Vec<SensorDesc>,
    #[serde(default)]
    displays: Vec<DisplayDesc>,
    #[serde(default)]
    settings: Vec<SettingDesc>,
}

#[derive(Debug, Deserialize)]
struct ZoneDesc {
    id: String,
    name: Option<String>,
    leds: u32,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    hardware_effects: Vec<HwEffectDesc>,
}

#[derive(Debug, Deserialize)]
struct HwEffectDesc {
    id: String,
    name: Option<String>,
    /// Palette colors the effect uses (0 = none).
    #[serde(default)]
    colors: u8,
    /// Whether the effect honors `params.speed`.
    #[serde(default)]
    speed: bool,
}

#[derive(Debug, Deserialize)]
struct FanDesc {
    id: String,
    name: Option<String>,
    #[serde(default)]
    rpm: bool,
    #[serde(default)]
    pump: bool,
    #[serde(default)]
    min_percent: u8,
    #[serde(default)]
    allow_zero: bool,
}

#[derive(Debug, Deserialize)]
struct SensorDesc {
    id: String,
    name: Option<String>,
    unit: SensorUnit,
}

#[derive(Debug, Deserialize)]
struct DisplayDesc {
    id: String,
    name: Option<String>,
    width: u32,
    height: u32,
    #[serde(default)]
    shape: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    max_fps: Option<u32>,
    #[serde(default)]
    max_bytes: Option<u32>,
    #[serde(default)]
    brightness: bool,
    #[serde(default)]
    keepalive_ms: Option<u32>,
    #[serde(default)]
    rotation: u16,
}

#[derive(Debug, Deserialize)]
struct SettingDesc {
    key: String,
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    min: Option<i64>,
    #[serde(default)]
    max: Option<i64>,
    #[serde(default)]
    options: Vec<SettingOptionDesc>,
    #[serde(default)]
    default: Option<SettingValue>,
}

#[derive(Debug, Deserialize)]
struct SettingOptionDesc {
    value: String,
    name: Option<String>,
}

/// Minimum budget of the `display` call.
const DISPLAY_BUDGET: Duration = Duration::from_millis(1000);
const MAX_DISPLAY_EDGE: u32 = 4096;
const MAX_DISPLAY_FPS: u32 = 60;
const MAX_LEDS_PER_ZONE: u32 = 65_536;

fn bad(plugin: &str, msg: impl Into<String>) -> Error {
    Error::Plugin {
        plugin: plugin.to_string(),
        message: msg.into(),
    }
}

fn check_unique<'a>(plugin: &str, what: &str, ids: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        if id.is_empty() {
            return Err(bad(plugin, format!("probe: empty {what} id")));
        }
        if !seen.insert(id) {
            return Err(bad(plugin, format!("probe: duplicate {what} id {id:?}")));
        }
    }
    Ok(())
}

fn build_displays(plugin: &str, descs: Vec<DisplayDesc>) -> Result<Vec<DisplayInfo>> {
    let mut out = Vec::new();
    for d in descs {
        for (what, v) in [("width", d.width), ("height", d.height)] {
            if !(1..=MAX_DISPLAY_EDGE).contains(&v) {
                return Err(bad(
                    plugin,
                    format!(
                        "probe: display {:?} has invalid {what} {v} (1..={MAX_DISPLAY_EDGE})",
                        d.id
                    ),
                ));
            }
        }
        let max_fps = d.max_fps.unwrap_or(20);
        if !(1..=MAX_DISPLAY_FPS).contains(&max_fps) {
            return Err(bad(
                plugin,
                format!(
                    "probe: display {:?} max_fps {max_fps} out of range 1..={MAX_DISPLAY_FPS}",
                    d.id
                ),
            ));
        }
        let shape = match d.shape.as_deref().unwrap_or("rect") {
            "rect" => DisplayShape::Rect,
            "circle" => DisplayShape::Circle,
            other => {
                return Err(bad(
                    plugin,
                    format!(
                        "probe: display {:?} has unknown shape {other:?} (rect|circle)",
                        d.id
                    ),
                ))
            }
        };
        let format = match d.format.as_deref().unwrap_or("jpeg") {
            "jpeg" => ImageFormat::Jpeg,
            "rgb888" => ImageFormat::Rgb888,
            "rgb565le" => ImageFormat::Rgb565Le,
            other => {
                return Err(bad(
                    plugin,
                    format!(
                        "probe: display {:?} has unknown format {other:?} (jpeg|rgb888|rgb565le)",
                        d.id
                    ),
                ))
            }
        };
        if d.max_bytes == Some(0) {
            return Err(bad(
                plugin,
                format!("probe: display {:?} max_bytes must be positive", d.id),
            ));
        }
        if d.keepalive_ms.is_some_and(|k| !(100..=60_000).contains(&k)) {
            return Err(bad(
                plugin,
                format!(
                    "probe: display {:?} keepalive_ms out of range 100..=60000",
                    d.id
                ),
            ));
        }
        if !matches!(d.rotation, 0 | 90 | 180 | 270) {
            return Err(bad(
                plugin,
                format!(
                    "probe: display {:?} rotation must be 0, 90, 180 or 270",
                    d.id
                ),
            ));
        }
        out.push(DisplayInfo {
            name: d.name.unwrap_or_else(|| d.id.clone()),
            id: d.id,
            width: d.width,
            height: d.height,
            shape,
            format,
            max_fps,
            max_bytes: d.max_bytes,
            has_brightness: d.brightness,
            keepalive_ms: d.keepalive_ms,
            rotation_offset: d.rotation,
        });
    }
    Ok(out)
}

fn build_settings(plugin: &str, descs: Vec<SettingDesc>) -> Result<Vec<SettingDescriptor>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in descs {
        let key = s.key;
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(bad(
                plugin,
                format!("probe: setting key {key:?} must match [a-z0-9_]+"),
            ));
        }
        if !seen.insert(key.clone()) {
            return Err(bad(plugin, format!("probe: duplicate setting key {key:?}")));
        }
        let (kind, default) = match s.kind.as_str() {
            "bool" => (
                SettingKind::Bool,
                s.default.unwrap_or(SettingValue::Bool(false)),
            ),
            "int" => {
                let (Some(min), Some(max)) = (s.min, s.max) else {
                    return Err(bad(
                        plugin,
                        format!("probe: int setting {key:?} needs min and max (whole numbers)"),
                    ));
                };
                if min > max {
                    return Err(bad(
                        plugin,
                        format!("probe: int setting {key:?} has min > max"),
                    ));
                }
                let default = s.default.ok_or_else(|| {
                    bad(plugin, format!("probe: setting {key:?} needs a default"))
                })?;
                (SettingKind::Int { min, max }, default)
            }
            "choice" => {
                let mut values = HashSet::new();
                let mut options = Vec::new();
                for o in s.options {
                    if !values.insert(o.value.clone()) {
                        return Err(bad(
                            plugin,
                            format!("probe: setting {key:?} has duplicate option {:?}", o.value),
                        ));
                    }
                    options.push(SettingOption {
                        name: o.name.unwrap_or_else(|| o.value.clone()),
                        value: o.value,
                    });
                }
                if options.is_empty() {
                    return Err(bad(
                        plugin,
                        format!("probe: choice setting {key:?} needs options"),
                    ));
                }
                let default = s.default.ok_or_else(|| {
                    bad(plugin, format!("probe: setting {key:?} needs a default"))
                })?;
                (SettingKind::Choice { options }, default)
            }
            other => {
                return Err(bad(
                    plugin,
                    format!("probe: setting {key:?} has unknown type {other:?} (bool|int|choice)"),
                ))
            }
        };
        let descriptor = SettingDescriptor {
            name: s.name.unwrap_or_else(|| key.clone()),
            key,
            description: s.description,
            kind,
            default,
        };
        descriptor
            .validate(&descriptor.default)
            .map_err(|e| bad(plugin, format!("probe: invalid default: {e}")))?;
        out.push(descriptor);
    }
    Ok(out)
}

fn build_info(
    plugin: &str,
    primary: &TransportInfo,
    d: Descriptor,
    fallback_name: &str,
) -> Result<DeviceInfo> {
    check_unique(plugin, "zone", d.zones.iter().map(|z| z.id.as_str()))?;
    check_unique(plugin, "fan", d.fans.iter().map(|f| f.id.as_str()))?;
    check_unique(plugin, "sensor", d.sensors.iter().map(|s| s.id.as_str()))?;
    check_unique(plugin, "display", d.displays.iter().map(|x| x.id.as_str()))?;
    let displays = build_displays(plugin, d.displays)?;
    let settings = build_settings(plugin, d.settings)?;

    let mut zones = Vec::new();
    for z in d.zones {
        if z.leds == 0 || z.leds > MAX_LEDS_PER_ZONE {
            return Err(bad(
                plugin,
                format!("probe: zone {:?} has invalid leds {}", z.id, z.leds),
            ));
        }
        let kind = match z.kind.as_deref().unwrap_or("linear") {
            "linear" => ZoneKind::Linear,
            "single" => ZoneKind::Single,
            "matrix" => {
                let (w, h) = (z.width.unwrap_or(0), z.height.unwrap_or(0));
                if w == 0 || h == 0 || w.checked_mul(h) != Some(z.leds) {
                    return Err(bad(
                        plugin,
                        format!("probe: matrix zone {:?} needs width*height == leds", z.id),
                    ));
                }
                ZoneKind::Matrix {
                    width: w,
                    height: h,
                }
            }
            other => {
                return Err(bad(
                    plugin,
                    format!(
                        "probe: zone {:?} has unknown kind {other:?} (linear|single|matrix)",
                        z.id
                    ),
                ))
            }
        };
        let mut seen_fx = HashSet::new();
        let mut hardware_effects = Vec::new();
        for fx in z.hardware_effects {
            if !fx.id.starts_with(HARDWARE_EFFECT_PREFIX)
                || fx.id.len() == HARDWARE_EFFECT_PREFIX.len()
            {
                return Err(bad(
                    plugin,
                    format!(
                        "probe: zone {:?}: hardware effect id {:?} must start with {HARDWARE_EFFECT_PREFIX:?} and name an effect",
                        z.id, fx.id
                    ),
                ));
            }
            if !seen_fx.insert(fx.id.clone()) {
                return Err(bad(
                    plugin,
                    format!(
                        "probe: zone {:?}: duplicate hardware effect id {:?}",
                        z.id, fx.id
                    ),
                ));
            }
            hardware_effects.push(EffectDescriptor {
                name: fx
                    .name
                    .unwrap_or_else(|| fx.id[HARDWARE_EFFECT_PREFIX.len()..].to_owned()),
                id: fx.id,
                color_count: fx.colors,
                uses_speed: fx.speed,
            });
        }
        zones.push(ZoneInfo {
            name: z.name.unwrap_or_else(|| z.id.clone()),
            id: z.id,
            led_count: z.leds,
            kind,
            hardware_effects,
            animation_upload: None,
        });
    }

    let mut fans = Vec::new();
    for f in d.fans {
        if f.min_percent > 100 {
            return Err(bad(
                plugin,
                format!("probe: fan {:?} min_percent > 100", f.id),
            ));
        }
        fans.push(FanChannelInfo {
            name: f.name.unwrap_or_else(|| f.id.clone()),
            id: f.id,
            has_rpm: f.rpm,
            is_pump: f.pump,
            min_percent: f.min_percent,
            allow_zero: f.allow_zero,
        });
    }

    let sensors = d
        .sensors
        .into_iter()
        .map(|s| SensorInfo {
            name: s.name.unwrap_or_else(|| s.id.clone()),
            id: s.id,
            unit: s.unit,
        })
        .collect();

    let max_fps = d.max_fps.unwrap_or(30);
    if !(1..=240).contains(&max_fps) {
        return Err(bad(
            plugin,
            format!("probe: max_fps {max_fps} out of range 1..=240"),
        ));
    }

    let key = primary
        .serial_number()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| primary.path());
    Ok(DeviceInfo {
        id: DeviceId::new(plugin, key),
        name: d.name.unwrap_or_else(|| fallback_name.to_string()),
        vendor: d.vendor,
        plugin_id: plugin.to_string(),
        zones,
        fans,
        sensors,
        displays,
        settings,
        max_fps,
    })
}

/// The compiled scripts of a plugin.
pub(crate) struct PluginCode<'a> {
    /// Entry file name (chunk name in error messages).
    pub entry: &'a str,
    /// Entry bytecode.
    pub bytecode: &'a [u8],
    /// Bytecode of the manifest's `modules`, served to `require`.
    pub modules: &'a ModuleMap,
    /// Companion roles declared `multiple = true`: the plugin sees `companions.<role>` as an array
    /// (possibly empty).
    pub multiple_roles: &'a [String],
}

pub(crate) struct PluginDriver {
    info: DeviceInfo,
    vm: Vm,
    dev: AnyUserData,
    /// Time budget of `render`, `set_fan`, `read_fans`, `read_sensors`.
    fast: Duration,
    render_fn: Option<Function>,
    apply_mode_fn: Option<Function>,
    flush_fn: Option<Function>,
    set_fan_fn: Option<Function>,
    read_fans_fn: Option<Function>,
    read_sensors_fn: Option<Function>,
    shutdown_fn: Option<Function>,
    display_fn: Option<Function>,
    display_brightness_fn: Option<Function>,
    /// Budget of `display` (frames can be ~100 KB): at least [`DISPLAY_BUDGET`].
    display_budget: Duration,
    /// Table passed to `render`; reused every frame.
    frame_table: Table,
    /// One reusable buffer per zone (3 bytes per LED).
    zone_buffers: HashMap<String, Buffer>,
    scratch: Vec<u8>,
}

impl PluginDriver {
    /// Build a VM, run the entry bytecode, `probe` and `init`. `endpoints[0]` is the primary
    /// endpoint (role `main`); the others become the `companions` table.
    pub fn create(
        plugin: &str,
        plugin_name: &str,
        code: PluginCode<'_>,
        call_budget_ms: Option<u32>,
        endpoints: Vec<OpenedEndpoint>,
        settings: &DeviceSettings,
    ) -> Result<Self> {
        let mut endpoints = endpoints.into_iter();
        let primary = endpoints.next().ok_or_else(|| {
            Error::InvalidArgument("driver needs at least the primary endpoint".into())
        })?;
        if primary.role != PRIMARY_ROLE {
            return Err(Error::InvalidArgument(format!(
                "first endpoint must have role {PRIMARY_ROLE:?}, got {:?}",
                primary.role
            )));
        }
        let PluginCode {
            entry,
            bytecode,
            modules,
            multiple_roles,
        } = code;
        let vm = Vm::new(plugin, modules).map_err(|e| bad(plugin, format!("vm setup: {e}")))?;
        let setup = |e: mlua::Error| bad(plugin, format!("vm setup: {e}"));
        let primary_info = primary.info.clone();
        let dev = vm.make_dev(primary.handle, primary.info).map_err(setup)?;
        let companions = vm.lua.create_table().map_err(setup)?;
        for role in multiple_roles {
            companions
                .set(role.as_str(), vm.lua.create_table().map_err(setup)?)
                .map_err(setup)?;
        }
        for ep in endpoints {
            let multiple = multiple_roles.contains(&ep.role);
            if ep.role == PRIMARY_ROLE
                || (!multiple && companions.contains_key(ep.role.as_str()).map_err(setup)?)
            {
                return Err(Error::InvalidArgument(format!(
                    "duplicate endpoint role {:?}",
                    ep.role
                )));
            }
            let companion = vm.make_dev(ep.handle, ep.info).map_err(setup)?;
            if multiple {
                let list: Table = companions.get(ep.role.as_str()).map_err(setup)?;
                list.push(companion).map_err(setup)?;
            } else {
                companions.set(ep.role.as_str(), companion).map_err(setup)?;
            }
        }

        let module = vm
            .timed(SLOW_BUDGET, || {
                vm.lua
                    .load(bytecode)
                    .set_name(format!("={entry}"))
                    .set_mode(mlua::chunk::ChunkMode::Binary)
                    .eval::<Value>()
            })
            .map_err(|e| vm.map_err("load", &e))?;
        let Value::Table(module) = module else {
            return Err(bad(plugin, "entry script must `return` a module table"));
        };

        let probe = optional_fn(&module, "probe")
            .map_err(|e| vm.map_err("load", &e))?
            .ok_or_else(|| bad(plugin, "module has no `probe` function"))?;
        let settings_table = settings_to_lua(&vm.lua, settings).map_err(setup)?;
        let desc: Value = vm.call(
            "probe",
            SLOW_BUDGET,
            &probe,
            (&dev, &companions, &settings_table),
        )?;
        if matches!(desc, Value::Nil | Value::Boolean(false)) {
            return Err(Error::Unsupported(format!(
                "plugin {plugin} declined this device"
            )));
        }
        if !matches!(desc, Value::Table(_)) {
            return Err(bad(plugin, "probe must return a descriptor table or nil"));
        }
        let descriptor: Descriptor = vm
            .lua
            .from_value(desc)
            .map_err(|e| bad(plugin, format!("probe: invalid descriptor: {e}")))?;
        let fallback = primary_info.product().unwrap_or(plugin_name);
        let info = build_info(plugin, &primary_info, descriptor, fallback)?;
        let fast = fast_budget(info.max_fps, call_budget_ms);
        let display_budget = fast.max(DISPLAY_BUDGET);

        let opt = |name: &str| optional_fn(&module, name).map_err(|e| vm.map_err("load", &e));
        let render_fn = opt("render")?;
        if render_fn.is_none() && !info.zones.is_empty() {
            return Err(bad(
                plugin,
                "module declares zones but has no `render` function",
            ));
        }
        let apply_mode_fn = opt("apply_mode")?;
        let flush_fn = opt("flush")?;
        let (set_fan_fn, read_fans_fn, read_sensors_fn, shutdown_fn) = (
            opt("set_fan")?,
            opt("read_fans")?,
            opt("read_sensors")?,
            opt("shutdown")?,
        );
        let (display_fn, display_brightness_fn) = (opt("display")?, opt("set_display_brightness")?);
        if display_fn.is_none() && !info.displays.is_empty() {
            return Err(bad(
                plugin,
                "module declares displays but has no `display` function",
            ));
        }
        if display_brightness_fn.is_none() && info.displays.iter().any(|d| d.has_brightness) {
            return Err(bad(
                plugin,
                "a display declares brightness but module has no `set_display_brightness`",
            ));
        }

        if let Some(init) = opt("init")? {
            vm.call::<_, ()>(
                "init",
                SLOW_BUDGET,
                &init,
                (&dev, &companions, &settings_table),
            )?;
        }

        let mut zone_buffers = HashMap::new();
        for z in &info.zones {
            let buf = vm
                .lua
                .create_buffer_with_capacity(z.led_count as usize * 3)
                .map_err(|e| vm.map_err("alloc frame buffer", &e))?;
            zone_buffers.insert(z.id.clone(), buf);
        }
        let frame_table = vm
            .lua
            .create_table()
            .map_err(|e| vm.map_err("alloc frame table", &e))?;

        Ok(Self {
            info,
            vm,
            dev,
            fast,
            render_fn,
            apply_mode_fn,
            flush_fn,
            set_fan_fn,
            read_fans_fn,
            read_sensors_fn,
            shutdown_fn,
            display_fn,
            display_brightness_fn,
            display_budget,
            frame_table,
            zone_buffers,
            scratch: Vec::new(),
        })
    }

    fn lua_err(&self, what: &str, e: mlua::Error) -> Error {
        self.vm.map_err(what, &e)
    }

    /// Parse `{ id = number }` return tables, keeping only ids declared in the descriptor.
    fn number_map(
        &self,
        what: &str,
        value: Value,
        known: impl Fn(&str) -> bool,
    ) -> Result<HashMap<String, f64>> {
        let t = match value {
            Value::Nil => return Ok(HashMap::new()),
            Value::Table(t) => t,
            other => {
                return Err(bad(
                    &self.vm.plugin,
                    format!("{what} must return a table, got {}", other.type_name()),
                ))
            }
        };
        let mut out = HashMap::new();
        for pair in t.pairs::<String, f64>() {
            let (k, v) = pair.map_err(|e| self.lua_err(what, e))?;
            if known(&k) && v.is_finite() {
                out.insert(k, v);
            }
        }
        Ok(out)
    }
}

impl DeviceDriver for PluginDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn render(&mut self, frame: &LightingFrame) -> Result<()> {
        let Some(render) = self.render_fn.clone() else {
            return Ok(());
        };
        for id in frame.zones.keys() {
            if !self.zone_buffers.contains_key(id) {
                return Err(Error::InvalidArgument(format!("unknown zone {id:?}")));
            }
        }
        for z in &self.info.zones {
            match frame.zones.get(&z.id) {
                Some(colors) => {
                    if colors.len() != z.led_count as usize {
                        return Err(Error::InvalidArgument(format!(
                            "zone {:?} expects {} colors, got {}",
                            z.id,
                            z.led_count,
                            colors.len()
                        )));
                    }
                    self.scratch.clear();
                    self.scratch
                        .extend(colors.iter().flat_map(|c| [c.r, c.g, c.b]));
                    let buf = &self.zone_buffers[&z.id];
                    buf.write_bytes(0, &self.scratch);
                    self.frame_table
                        .raw_set(z.id.as_str(), buf.clone())
                        .map_err(|e| self.lua_err("render", e))?;
                }
                None => self
                    .frame_table
                    .raw_set(z.id.as_str(), Value::Nil)
                    .map_err(|e| self.lua_err("render", e))?,
            }
        }
        self.vm
            .call::<_, ()>("render", self.fast, &render, (&self.dev, &self.frame_table))
    }

    fn apply_hardware_mode(&mut self, zone: &str, mode: &LightingMode) -> Result<bool> {
        if matches!(mode, LightingMode::Direct { .. }) {
            return Ok(false);
        }
        let zone_info = self
            .info
            .zones
            .iter()
            .find(|z| z.id == zone)
            .ok_or_else(|| Error::NotFound(format!("zone {zone:?}")))?;
        let hw_id = match mode {
            LightingMode::Effect { effect, .. } if effect.starts_with(HARDWARE_EFFECT_PREFIX) => {
                Some(effect.as_str())
            }
            _ => None,
        };
        if let Some(id) = hw_id {
            if !zone_info.hardware_effects.iter().any(|e| e.id == id) {
                return Err(Error::InvalidArgument(format!(
                    "zone {zone:?} has no hardware effect {id:?}"
                )));
            }
        }
        let Some(f) = self.apply_mode_fn.clone() else {
            return match hw_id {
                Some(id) => Err(Error::Unsupported(format!(
                    "plugin has no apply_mode, cannot run {id:?}"
                ))),
                None => Ok(false),
            };
        };
        let table = mode_to_lua(&self.vm.lua, mode).map_err(|e| self.lua_err("apply_mode", e))?;
        let accepted: Value =
            self.vm
                .call("apply_mode", SLOW_BUDGET, &f, (&self.dev, zone, table))?;
        let accepted = !matches!(accepted, Value::Nil | Value::Boolean(false));
        match (accepted, hw_id) {
            (false, Some(id)) => Err(Error::Unsupported(format!(
                "plugin declined hardware effect {id:?}"
            ))),
            (accepted, _) => Ok(accepted),
        }
    }

    fn flush_lighting(&mut self) -> Result<()> {
        let Some(f) = self.flush_fn.clone() else {
            return Ok(());
        };
        self.vm.call::<_, ()>("flush", SLOW_BUDGET, &f, &self.dev)
    }

    fn set_fan_percent(&mut self, channel: &str, percent: u8) -> Result<()> {
        let Some(f) = self.set_fan_fn.clone() else {
            return Err(Error::Unsupported("fan control".into()));
        };
        if !self.info.fans.iter().any(|c| c.id == channel) {
            return Err(Error::NotFound(format!("fan channel {channel:?}")));
        }
        self.vm.call::<_, ()>(
            "set_fan",
            self.fast,
            &f,
            (&self.dev, channel, percent.min(100)),
        )
    }

    fn read_fan_rpm(&mut self) -> Result<HashMap<String, u32>> {
        let Some(f) = self.read_fans_fn.clone() else {
            return Ok(HashMap::new());
        };
        let ret: Value = self.vm.call("read_fans", self.fast, &f, &self.dev)?;
        let fans = &self.info.fans;
        let map = self.number_map("read_fans", ret, |k| {
            fans.iter().any(|c| c.id == k && c.has_rpm)
        })?;
        Ok(map
            .into_iter()
            .map(|(k, v)| (k, v.max(0.0).round().min(f64::from(u32::MAX)) as u32))
            .collect())
    }

    fn read_sensors(&mut self) -> Result<HashMap<String, f32>> {
        let Some(f) = self.read_sensors_fn.clone() else {
            return Ok(HashMap::new());
        };
        let ret: Value = self.vm.call("read_sensors", self.fast, &f, &self.dev)?;
        let sensors = &self.info.sensors;
        let map = self.number_map("read_sensors", ret, |k| sensors.iter().any(|s| s.id == k))?;
        Ok(map.into_iter().map(|(k, v)| (k, v as f32)).collect())
    }

    fn display_frame(&mut self, display: &str, image: &EncodedImage) -> Result<()> {
        let info = self
            .info
            .displays
            .iter()
            .find(|d| d.id == display)
            .ok_or_else(|| Error::NotFound(format!("display {display:?}")))?;
        if (image.width, image.height, image.format) != (info.width, info.height, info.format) {
            return Err(Error::InvalidArgument(format!(
                "display {display:?} expects {}x{} {:?}, got {}x{} {:?}",
                info.width, info.height, info.format, image.width, image.height, image.format
            )));
        }
        let Some(f) = self.display_fn.clone() else {
            return Err(Error::Unsupported("displays".into()));
        };
        let buf = self
            .vm
            .lua
            .create_buffer(&image.data)
            .map_err(|e| self.lua_err("display", e))?;
        self.vm.call::<_, ()>(
            "display",
            self.display_budget,
            &f,
            (&self.dev, display, buf),
        )
    }

    fn set_display_brightness(&mut self, display: &str, percent: u8) -> Result<()> {
        let info = self
            .info
            .displays
            .iter()
            .find(|d| d.id == display)
            .ok_or_else(|| Error::NotFound(format!("display {display:?}")))?;
        let (true, Some(f)) = (info.has_brightness, self.display_brightness_fn.clone()) else {
            return Err(Error::Unsupported("display brightness".into()));
        };
        self.vm.call::<_, ()>(
            "set_display_brightness",
            self.fast,
            &f,
            (&self.dev, display, percent.min(100)),
        )
    }

    fn shutdown(&mut self) {
        if let Some(f) = self.shutdown_fn.take() {
            if let Err(e) = self
                .vm
                .call::<_, ()>("shutdown", SLOW_BUDGET, &f, &self.dev)
            {
                tracing::warn!(plugin = %self.vm.plugin, "shutdown failed: {e}");
            }
        }
    }
}

/// Lua view of the persisted setting values: `{ key = true | integer | "text" }`.
fn settings_to_lua(lua: &Lua, settings: &DeviceSettings) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    for (key, value) in settings {
        match value {
            SettingValue::Bool(b) => t.set(key.as_str(), *b)?,
            // Luau numbers are doubles; settings are small integers.
            SettingValue::Int(i) => t.set(key.as_str(), *i as f64)?,
            SettingValue::Text(s) => t.set(key.as_str(), s.as_str())?,
        }
    }
    Ok(t)
}

/// Lua view of a lighting mode for `apply_mode`: `{mode="off"}`, `{mode="static", color={r,g,b}}`
/// or `{mode="effect", effect=id, params={speed, brightness, reverse, colors={{r,g,b},...}}}`.
fn mode_to_lua(lua: &Lua, mode: &LightingMode) -> mlua::Result<Table> {
    let rgb = |c: &zerorgb_core::Rgb| -> mlua::Result<Table> {
        let t = lua.create_table()?;
        t.set("r", c.r)?;
        t.set("g", c.g)?;
        t.set("b", c.b)?;
        Ok(t)
    };
    let t = lua.create_table()?;
    match mode {
        LightingMode::Off => t.set("mode", "off")?,
        LightingMode::Static { color } => {
            t.set("mode", "static")?;
            t.set("color", rgb(color)?)?;
        }
        LightingMode::Effect { effect, params } => {
            t.set("mode", "effect")?;
            t.set("effect", effect.as_str())?;
            let p = lua.create_table()?;
            p.set("speed", params.speed)?;
            p.set("brightness", params.brightness)?;
            p.set("reverse", params.reverse)?;
            let colors = lua.create_table()?;
            for c in &params.colors {
                colors.push(rgb(c)?)?;
            }
            p.set("colors", colors)?;
            t.set("params", p)?;
        }
        LightingMode::Direct { .. } => t.set("mode", "direct")?,
    }
    Ok(t)
}
