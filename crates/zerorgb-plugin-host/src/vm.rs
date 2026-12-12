//! Sandboxed Luau VM construction: limits, the `zrgb` library and the `dev` userdata.

use crate::HOST_API_VERSION;
use mlua::{
    AnyUserData, FromLuaMulti, Function, IntoLuaMulti, Lua, LuaOptions, StdLib, Table, UserData,
    UserDataFields, UserDataMethods, Value, VmState,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zerorgb_core::transport::{HidDevice, I2cDevice, TransportHandle, TransportInfo, UsbDevice};
use zerorgb_core::Error;

/// Hard memory cap per VM.
pub const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
/// Minimum time budget for `render`, `set_fan`, `read_fans`, `read_sensors`. The effective
/// budget is `max(FAST_BUDGET, 2 * frame interval)` (see [`fast_budget`]).
pub const FAST_BUDGET: Duration = Duration::from_millis(100);
/// Time budget for the entry script, `probe`, `init`, `shutdown` and `apply_mode`.
pub const SLOW_BUDGET: Duration = Duration::from_secs(5);
/// Largest single `zrgb.sleep` argument in milliseconds.
pub const MAX_SLEEP_MS: f64 = 1000.0;
/// Default and maximum timeout of `dev:write_ep` / `dev:read_ep` in milliseconds.
pub const DEFAULT_USB_TIMEOUT_MS: f64 = 1000.0;
pub const MAX_USB_TIMEOUT_MS: f64 = 5000.0;
/// Largest report / buffer a plugin may send or request.
const MAX_REPORT_LEN: usize = 65_535;
/// Largest single I2C transfer (data bytes, excluding the register byte).
pub const MAX_I2C_LEN: usize = 255;

/// Budget for the frequently called methods: `max(100 ms, 2 * 1000 / max_fps ms)`, raised to
/// the manifest's `call_budget_ms` when that is larger.
pub fn fast_budget(max_fps: u32, call_budget_ms: Option<u32>) -> Duration {
    let two_frames = Duration::from_millis(2000 / u64::from(max_fps.max(1)));
    let manifest = Duration::from_millis(u64::from(call_budget_ms.unwrap_or(0)));
    FAST_BUDGET.max(two_frames).max(manifest)
}

/// Compiled plugin modules (manifest `modules`): name -> Luau bytecode. Shared by every VM of
/// a plugin; each VM loads a module at most once, on its first `require`.
pub type ModuleMap = Arc<HashMap<String, Vec<u8>>>;

/// Registry key of the per-VM table holding the results of loaded modules.
const LOADED_MODULES_KEY: &str = "zerorgb.loaded_modules";

const NO_DEADLINE: u64 = u64::MAX;

/// Wall-clock budget for the currently running plugin call. The whole call counts,
/// including `zrgb.sleep` and blocking HID IO; sleeps and reads are clamped to what remains.
pub(crate) struct Budget {
    base: Instant,
    deadline_ns: AtomicU64,
    limit_ms: AtomicU64,
}

impl Budget {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            deadline_ns: AtomicU64::new(NO_DEADLINE),
            limit_ms: AtomicU64::new(0),
        })
    }

    fn now_ns(&self) -> u64 {
        u64::try_from(self.base.elapsed().as_nanos()).unwrap_or(u64::MAX - 1)
    }

    fn arm(&self, limit: Duration) {
        let limit_ns = u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX / 2);
        self.limit_ms
            .store(limit.as_millis() as u64, Ordering::Relaxed);
        self.deadline_ns
            .store(self.now_ns().saturating_add(limit_ns), Ordering::Release);
    }

    fn disarm(&self) {
        self.deadline_ns.store(NO_DEADLINE, Ordering::Release);
    }

    fn exceeded(&self) -> bool {
        let d = self.deadline_ns.load(Ordering::Acquire);
        d != NO_DEADLINE && self.now_ns() > d
    }

    /// Time left, or `None` when no call is being timed.
    fn remaining(&self) -> Option<Duration> {
        let d = self.deadline_ns.load(Ordering::Acquire);
        (d != NO_DEADLINE).then(|| Duration::from_nanos(d.saturating_sub(self.now_ns())))
    }

    fn error(&self) -> mlua::Error {
        mlua::Error::runtime(format!(
            "time budget exceeded ({} ms)",
            self.limit_ms.load(Ordering::Relaxed)
        ))
    }
}

/// A VM plus its time budget. One per device.
pub(crate) struct Vm {
    pub lua: Lua,
    budget: Arc<Budget>,
    pub plugin: String,
}

impl Vm {
    /// Build a locked-down VM exposing `zrgb` and a `require` limited to `modules`. Device
    /// objects are added with [`Vm::make_dev`].
    pub fn new(plugin: &str, modules: &ModuleMap) -> mlua::Result<Vm> {
        // No io / os / debug / package: only pure libraries are opened.
        let libs = StdLib::COROUTINE
            | StdLib::TABLE
            | StdLib::STRING
            | StdLib::UTF8
            | StdLib::BIT
            | StdLib::MATH
            | StdLib::BUFFER
            | StdLib::VECTOR;
        let lua = Lua::new_with(libs, LuaOptions::default())?;
        lua.set_memory_limit(MEMORY_LIMIT)?;
        let budget = Budget::new();

        let globals = lua.globals();
        // mlua installs `require` (filesystem) and `loadstring`; remove everything that can
        // load code or escape the sandbox.
        for name in [
            "require",
            "loadstring",
            "load",
            "dofile",
            "getfenv",
            "setfenv",
            "newproxy",
        ] {
            globals.raw_set(name, Value::Nil)?;
        }
        // Our own `require`: only the plugin's declared modules, from precompiled bytecode.
        globals.raw_set("require", make_require(&lua, modules.clone())?)?;
        let plugin_name: Arc<str> = plugin.into();
        let log = {
            let p = plugin_name.clone();
            lua.create_function(move |_, msg: mlua::LuaString| {
                log_message(&p, &msg.to_string_lossy());
                Ok(())
            })?
        };
        globals.raw_set("print", log.clone())?;

        let zrgb = lua.create_table()?;
        zrgb.raw_set("log", log)?;
        zrgb.raw_set("version", HOST_API_VERSION)?;
        {
            let b = budget.clone();
            zrgb.raw_set(
                "clock",
                lua.create_function(move |_, ()| Ok(b.base.elapsed().as_secs_f64() * 1000.0))?,
            )?;
        }
        {
            let b = budget.clone();
            zrgb.raw_set(
                "sleep",
                lua.create_function(move |_, ms: f64| {
                    if !(0.0..=MAX_SLEEP_MS).contains(&ms) {
                        return Err(mlua::Error::runtime(format!(
                            "zrgb.sleep: argument must be within 0..={MAX_SLEEP_MS} ms"
                        )));
                    }
                    let want = Duration::from_secs_f64(ms / 1000.0);
                    match b.remaining() {
                        Some(rem) if rem < want => {
                            std::thread::sleep(rem);
                            Err(b.error())
                        }
                        _ => {
                            std::thread::sleep(want);
                            Ok(())
                        }
                    }
                })?,
            )?;
        }
        zrgb.raw_set(
            "crc16_ccitt",
            lua.create_function(|_, data: Value| Ok(crc16_ccitt(&value_to_bytes(&data)?)))?,
        )?;
        zrgb.raw_set(
            "crc32",
            lua.create_function(|_, data: Value| Ok(crc32(&value_to_bytes(&data)?)))?,
        )?;
        zrgb.raw_set(
            "des_cbc_encrypt",
            lua.create_function(|lua, (key, iv, data): (Value, Value, Value)| {
                let out = des_cbc_encrypt(
                    &value_to_bytes(&key)?,
                    &value_to_bytes(&iv)?,
                    &value_to_bytes(&data)?,
                )
                .map_err(mlua::Error::runtime)?;
                lua.create_buffer(out)
            })?,
        )?;
        globals.raw_set("zrgb", zrgb)?;

        // Make all libraries (and `zrgb`) read-only and give scripts their own globals table.
        lua.sandbox(true)?;
        {
            let b = budget.clone();
            lua.set_interrupt(move |_| {
                if b.exceeded() {
                    Err(b.error())
                } else {
                    Ok(VmState::Continue)
                }
            });
        }

        Ok(Vm {
            lua,
            budget,
            plugin: plugin.to_string(),
        })
    }

    /// Wrap an opened endpoint into the `dev` userdata handed to the plugin.
    pub fn make_dev(
        &self,
        handle: TransportHandle,
        info: TransportInfo,
    ) -> mlua::Result<AnyUserData> {
        self.lua.create_userdata(DevHandle {
            io: Mutex::new(handle),
            budget: self.budget.clone(),
            info,
        })
    }

    /// Call `f` with a wall-clock budget. Errors are mapped to `zerorgb_core::Error`.
    pub fn call<A: IntoLuaMulti, R: FromLuaMulti>(
        &self,
        what: &str,
        limit: Duration,
        f: &Function,
        args: A,
    ) -> zerorgb_core::Result<R> {
        let res = self.timed(limit, || f.call::<R>(args));
        res.map_err(|e| self.map_err(what, &e))
    }

    /// Run an arbitrary Lua-touching closure under a budget.
    pub fn timed<T>(&self, limit: Duration, f: impl FnOnce() -> T) -> T {
        self.budget.arm(limit);
        let out = f();
        self.budget.disarm();
        out
    }

    /// Convert a Lua error: HID disconnect/timeout errors pass through, the rest become
    /// `Error::Plugin` carrying the Luau message (which includes chunk:line and traceback).
    pub fn map_err(&self, what: &str, e: &mlua::Error) -> Error {
        match find_core_error(e) {
            Some(Error::Disconnected) => Error::Disconnected,
            Some(Error::Timeout) => Error::Timeout,
            _ => Error::Plugin {
                plugin: self.plugin.clone(),
                message: format!("{what}: {e}"),
            },
        }
    }
}

/// `require(name)`: loads a declared module once per VM and returns its (cached) result.
/// The module runs inside the calling host call, so it counts against that call's budget.
fn make_require(lua: &Lua, modules: ModuleMap) -> mlua::Result<Function> {
    lua.set_named_registry_value(LOADED_MODULES_KEY, lua.create_table()?)?;
    let loading: Arc<Mutex<HashSet<String>>> = Arc::default();
    lua.create_function(move |lua, name: String| {
        let Some(code) = modules.get(&name) else {
            return Err(mlua::Error::runtime(format!(
                "require: unknown module {name:?} (list it in `modules` of plugin.toml)"
            )));
        };
        let loaded: Table = lua.named_registry_value(LOADED_MODULES_KEY)?;
        let cached: Value = loaded.raw_get(name.as_str())?;
        if !cached.is_nil() {
            return Ok(cached);
        }
        if !loading.lock().insert(name.clone()) {
            return Err(mlua::Error::runtime(format!(
                "require: module {name:?} is still loading (circular require)"
            )));
        }
        let result = lua
            .load(&code[..])
            .set_name(format!("={name}.luau"))
            .set_mode(mlua::chunk::ChunkMode::Binary)
            .call::<Value>(());
        loading.lock().remove(&name);
        let value = match result? {
            Value::Nil => Value::Boolean(true),
            v => v,
        };
        loaded.raw_set(name.as_str(), &value)?;
        Ok(value)
    })
}

fn find_core_error(e: &mlua::Error) -> Option<&Error> {
    match e {
        mlua::Error::CallbackError { cause, .. } => find_core_error(cause),
        mlua::Error::WithContext { cause, .. } => find_core_error(cause),
        mlua::Error::ExternalError(inner) => inner.downcast_ref::<Error>(),
        _ => None,
    }
}

pub(crate) fn log_message(plugin: &str, msg: &str) {
    const MAX: usize = 1024;
    let msg = if msg.len() > MAX {
        let mut end = MAX;
        while !msg.is_char_boundary(end) {
            end -= 1;
        }
        &msg[..end]
    } else {
        msg
    };
    tracing::info!(target: "zerorgb_plugin", plugin = %plugin, "{msg}");
}

// ---------------------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------------------

/// Accepts a Luau buffer, a string, or an array of integers 0..=255.
pub(crate) fn value_to_bytes(v: &Value) -> mlua::Result<Vec<u8>> {
    match v {
        Value::Buffer(b) => Ok(b.to_vec()),
        Value::String(s) => Ok(s.as_bytes().to_vec()),
        Value::Table(t) => {
            if t.raw_len() > MAX_REPORT_LEN {
                return Err(mlua::Error::runtime("byte array too large"));
            }
            t.sequence_values::<u8>().collect()
        }
        other => Err(mlua::Error::runtime(format!(
            "expected buffer, string or array of bytes, got {}",
            other.type_name()
        ))),
    }
}

const CRC16: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_XMODEM);
const CRC32: crc::Crc<u32> = crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC);

/// CRC-16/CCITT (XMODEM variant: poly 0x1021, init 0, no reflection). `"123456789"` -> 0x31C3.
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    CRC16.checksum(data)
}

/// Standard CRC-32 (ISO-HDLC / zlib). `"123456789"` -> 0xCBF43926.
pub fn crc32(data: &[u8]) -> u32 {
    CRC32.checksum(data)
}

/// DES-CBC encryption with PKCS#7 padding.
pub fn des_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    use cbc::cipher::{block_padding::Pkcs7, BlockModeEncrypt, KeyIvInit};
    if key.len() != 8 || iv.len() != 8 {
        return Err("des_cbc_encrypt: key and iv must be exactly 8 bytes".into());
    }
    let enc = cbc::Encryptor::<des::Des>::new_from_slices(key, iv)
        .map_err(|e| format!("des_cbc_encrypt: {e}"))?;
    Ok(enc.encrypt_padded_vec::<Pkcs7>(data))
}

// ---------------------------------------------------------------------------------------
// `dev` userdata
// ---------------------------------------------------------------------------------------

struct DevHandle {
    io: Mutex<TransportHandle>,
    budget: Arc<Budget>,
    info: TransportInfo,
}

fn io_err(e: Error) -> mlua::Error {
    mlua::Error::external(e)
}

impl DevHandle {
    fn hid<R>(
        &self,
        method: &str,
        f: impl FnOnce(&mut dyn HidDevice) -> zerorgb_core::Result<R>,
    ) -> mlua::Result<R> {
        match &mut *self.io.lock() {
            TransportHandle::Hid(d) => f(d.as_mut()).map_err(io_err),
            other => Err(mlua::Error::runtime(format!(
                "dev:{method} is a HID method but this is a {} device ({})",
                handle_kind(other),
                methods_hint(other)
            ))),
        }
    }

    fn usb<R>(
        &self,
        method: &str,
        f: impl FnOnce(&mut dyn UsbDevice) -> zerorgb_core::Result<R>,
    ) -> mlua::Result<R> {
        match &mut *self.io.lock() {
            TransportHandle::Usb(d) => f(d.as_mut()).map_err(io_err),
            other => Err(mlua::Error::runtime(format!(
                "dev:{method} is a USB method but this is a {} device ({})",
                handle_kind(other),
                methods_hint(other)
            ))),
        }
    }

    fn i2c<R>(
        &self,
        method: &str,
        f: impl FnOnce(&mut dyn I2cDevice) -> zerorgb_core::Result<R>,
    ) -> mlua::Result<R> {
        match &mut *self.io.lock() {
            TransportHandle::I2c(d) => f(d.as_mut()).map_err(io_err),
            other => Err(mlua::Error::runtime(format!(
                "dev:{method} is an I2C method but this is a {} device ({})",
                handle_kind(other),
                methods_hint(other)
            ))),
        }
    }

    /// Requested USB timeout: default 1000 ms, at most 5000 ms, and never beyond what is left
    /// of the current call's budget.
    fn usb_timeout(&self, requested: Option<f64>) -> u32 {
        let ms = requested.unwrap_or(DEFAULT_USB_TIMEOUT_MS);
        let mut ms = if ms.is_finite() {
            ms.clamp(0.0, MAX_USB_TIMEOUT_MS)
        } else {
            DEFAULT_USB_TIMEOUT_MS
        };
        if let Some(rem) = self.budget.remaining() {
            ms = ms.min(rem.as_millis() as f64);
        }
        ms as u32
    }
}

/// Which methods to use instead, per transport kind.
fn methods_hint(h: &TransportHandle) -> &'static str {
    match h {
        TransportHandle::Hid(_) => "use write / read / send_feature / get_feature",
        TransportHandle::Usb(_) => "use write_ep / read_ep",
        TransportHandle::I2c(_) => "use i2c_write / i2c_read",
    }
}

fn handle_kind(h: &TransportHandle) -> &'static str {
    match h {
        TransportHandle::Hid(_) => "hid",
        TransportHandle::Usb(_) => "usb",
        TransportHandle::I2c(_) => "i2c",
    }
}

/// Optional register byte argument: `nil` or an integer 0..=255.
fn reg_arg(v: &Value, method: &str) -> mlua::Result<Option<u8>> {
    let bad = || mlua::Error::runtime(format!("dev:{method}: register must be 0..=255 or nil"));
    match v {
        Value::Nil => Ok(None),
        Value::Integer(i) => u8::try_from(*i).map(Some).map_err(|_| bad()),
        Value::Number(n) if n.fract() == 0.0 && (0.0..=255.0).contains(n) => Ok(Some(*n as u8)),
        _ => Err(bad()),
    }
}

impl UserData for DevHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("transport", |_, t| {
            Ok(match t.info {
                TransportInfo::Hid(_) => "hid",
                TransportInfo::Usb(_) => "usb",
                TransportInfo::I2c(_) => "i2c",
            })
        });
        fields.add_field_method_get("vid", |_, t| Ok(t.info.vendor_id()));
        fields.add_field_method_get("pid", |_, t| Ok(t.info.product_id()));
        fields.add_field_method_get("serial", |_, t| {
            Ok(t.info.serial_number().map(str::to_owned))
        });
        fields.add_field_method_get("path", |_, t| Ok(t.info.path().to_owned()));
        fields.add_field_method_get("product", |_, t| Ok(t.info.product().map(str::to_owned)));
        // USB only (nil on HID devices).
        fields.add_field_method_get("interface", |_, t| match (&t.info, &*t.io.lock()) {
            (TransportInfo::Usb(_), TransportHandle::Usb(d)) => {
                Ok(Value::Integer(d.interface_number().into()))
            }
            _ => Ok(Value::Nil),
        });
        fields.add_field_method_get("port_chain", |lua, t| match &t.info {
            TransportInfo::Usb(u) => Ok(Value::Table(
                lua.create_sequence_from(u.port_chain.iter().copied())?,
            )),
            _ => Ok(Value::Nil),
        });
        // I2C only (nil otherwise).
        fields.add_field_method_get("subsys_vid", |_, t| match &t.info {
            TransportInfo::I2c(b) => Ok(Some(b.subsystem_vendor_id)),
            _ => Ok(None),
        });
        fields.add_field_method_get("subsys_pid", |_, t| match &t.info {
            TransportInfo::I2c(b) => Ok(Some(b.subsystem_product_id)),
            _ => Ok(None),
        });
        fields.add_field_method_get("port", |_, t| match &t.info {
            TransportInfo::I2c(b) => Ok(Some(b.port)),
            _ => Ok(None),
        });
        fields.add_field_method_get("address", |_, t| match &*t.io.lock() {
            TransportHandle::I2c(d) => Ok(Some(d.address())),
            _ => Ok(None),
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // ---- HID ----
        methods.add_method("write", |_, t, data: Value| {
            let bytes = value_to_bytes(&data)?;
            if bytes.is_empty() {
                return Err(mlua::Error::runtime("dev:write: empty report"));
            }
            t.hid("write", |d| d.write(&bytes))
        });
        methods.add_method("send_feature", |_, t, data: Value| {
            let bytes = value_to_bytes(&data)?;
            if bytes.is_empty() {
                return Err(mlua::Error::runtime("dev:send_feature: empty report"));
            }
            t.hid("send_feature", |d| d.send_feature_report(&bytes))
        });
        methods.add_method("get_feature", |lua, t, (report_id, len): (u8, usize)| {
            if !(1..=MAX_REPORT_LEN).contains(&len) {
                return Err(mlua::Error::runtime(
                    "dev:get_feature: len must be 1..=65535",
                ));
            }
            let mut buf = vec![0u8; len];
            buf[0] = report_id;
            let n = t.hid("get_feature", |d| d.get_feature_report(&mut buf))?;
            buf.truncate(n.min(len));
            lua.create_buffer(buf)
        });
        methods.add_method("read", |lua, t, (len, timeout_ms): (usize, f64)| {
            if !(1..=MAX_REPORT_LEN).contains(&len) {
                return Err(mlua::Error::runtime("dev:read: len must be 1..=65535"));
            }
            let mut timeout = timeout_ms.clamp(0.0, i32::MAX as f64) as i32;
            if let Some(rem) = t.budget.remaining() {
                timeout = timeout.min(i32::try_from(rem.as_millis()).unwrap_or(i32::MAX));
            }
            let mut buf = vec![0u8; len];
            let n = t.hid("read", |d| d.read_timeout(&mut buf, timeout))?;
            if n == 0 {
                return Ok(None);
            }
            buf.truncate(n.min(len));
            lua.create_buffer(buf).map(Some)
        });

        // ---- USB ----
        methods.add_method(
            "write_ep",
            |_, t, (ep, data, timeout_ms): (u8, Value, Option<f64>)| {
                let bytes = value_to_bytes(&data)?;
                let timeout = t.usb_timeout(timeout_ms);
                t.usb("write_ep", |d| d.write_endpoint(ep, &bytes, timeout))
            },
        );
        methods.add_method(
            "read_ep",
            |lua, t, (ep, len, timeout_ms): (u8, usize, Option<f64>)| {
                if !(1..=MAX_REPORT_LEN).contains(&len) {
                    return Err(mlua::Error::runtime("dev:read_ep: len must be 1..=65535"));
                }
                let timeout = t.usb_timeout(timeout_ms);
                let mut buf = vec![0u8; len];
                let n = t.usb("read_ep", |d| d.read_endpoint(ep, &mut buf, timeout))?;
                buf.truncate(n.min(len));
                lua.create_string(&buf)
            },
        );

        // ---- I2C (bound to the manifest's slave address) ----
        methods.add_method("i2c_write", |_, t, (reg, data): (Value, Value)| {
            let reg = reg_arg(&reg, "i2c_write")?;
            let bytes = value_to_bytes(&data)?;
            if bytes.len() > MAX_I2C_LEN || (bytes.is_empty() && reg.is_none()) {
                return Err(mlua::Error::runtime(format!(
                    "dev:i2c_write: data must be 0..={MAX_I2C_LEN} bytes (at least 1 without a register)"
                )));
            }
            t.i2c("i2c_write", |d| d.write(reg, &bytes))
        });
        methods.add_method("i2c_read", |lua, t, (reg, len): (Value, usize)| {
            let reg = reg_arg(&reg, "i2c_read")?;
            if !(1..=MAX_I2C_LEN).contains(&len) {
                return Err(mlua::Error::runtime(format!(
                    "dev:i2c_read: len must be 1..={MAX_I2C_LEN}"
                )));
            }
            let mut buf = vec![0u8; len];
            t.i2c("i2c_read", |d| d.read(reg, &mut buf))?;
            lua.create_buffer(buf)
        });
    }
}

/// Fetch an optional function field of the module table.
pub(crate) fn optional_fn(module: &Table, name: &str) -> mlua::Result<Option<Function>> {
    match module.get::<Value>(name)? {
        Value::Nil => Ok(None),
        Value::Function(f) => Ok(Some(f)),
        other => Err(mlua::Error::runtime(format!(
            "module field `{name}` must be a function, got {}",
            other.type_name()
        ))),
    }
}
