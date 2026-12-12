//! NVIDIA GPUs through a dynamically loaded `nvml.dll` (no SDK needed at build time).
//! Without NVIDIA driver / card the source is simply empty.
//!
//! Keys: `gpu<N>:temp` (°C), `gpu<N>:load` (%), `gpu<N>:fan` (%), `gpu<N>:power` (W).

use libloading::Library;
use std::ffi::c_void;
use std::time::Instant;
use zerorgb_core::sensor::{SensorReading, SensorSnapshot, SensorSource, SensorUnit};

type Device = *mut c_void;
type FnInit = unsafe extern "C" fn() -> i32;
type FnCount = unsafe extern "C" fn(*mut u32) -> i32;
type FnHandle = unsafe extern "C" fn(u32, *mut Device) -> i32;
type FnU32 = unsafe extern "C" fn(Device, *mut u32) -> i32;
type FnTemp = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
type FnUtil = unsafe extern "C" fn(Device, *mut Utilization) -> i32;
type FnShutdown = unsafe extern "C" fn() -> i32;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

struct Api {
    // Keeps the code of the pointers below mapped.
    _lib: Library,
    temp: FnTemp,
    util: Option<FnUtil>,
    fan: Option<FnU32>,
    power: Option<FnU32>,
    shutdown: Option<FnShutdown>,
    devices: Vec<Device>,
}

// SAFETY: NVML is thread-safe; the handles are only used from the polling thread anyway.
unsafe impl Send for Api {}

impl Drop for Api {
    fn drop(&mut self) {
        if let Some(f) = self.shutdown {
            // SAFETY: library is still loaded (`_lib` drops after this).
            unsafe { f() };
        }
    }
}

fn load() -> Option<Api> {
    let lib = [
        "nvml.dll",
        r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll",
        "libnvidia-ml.so.1",
    ]
    .iter()
    // SAFETY: loading NVIDIA's own library; its initializers are benign.
    .find_map(|n| unsafe { Library::new(*n) }.ok())?;
    // SAFETY: symbol signatures match NVML's C API.
    unsafe {
        let init: FnInit = *lib.get(b"nvmlInit_v2\0").ok()?;
        let count: FnCount = *lib.get(b"nvmlDeviceGetCount_v2\0").ok()?;
        let handle: FnHandle = *lib.get(b"nvmlDeviceGetHandleByIndex_v2\0").ok()?;
        let temp: FnTemp = *lib.get(b"nvmlDeviceGetTemperature\0").ok()?;
        let util = lib
            .get::<FnUtil>(b"nvmlDeviceGetUtilizationRates\0")
            .ok()
            .map(|s| *s);
        let fan = lib
            .get::<FnU32>(b"nvmlDeviceGetFanSpeed\0")
            .ok()
            .map(|s| *s);
        let power = lib
            .get::<FnU32>(b"nvmlDeviceGetPowerUsage\0")
            .ok()
            .map(|s| *s);
        let shutdown = lib.get::<FnShutdown>(b"nvmlShutdown\0").ok().map(|s| *s);
        if init() != 0 {
            return None;
        }
        let mut api = Api {
            _lib: lib,
            temp,
            util,
            fan,
            power,
            shutdown,
            devices: vec![],
        };
        let mut n = 0u32;
        if count(&mut n) == 0 {
            for i in 0..n.min(16) {
                let mut d: Device = std::ptr::null_mut();
                if handle(i, &mut d) == 0 && !d.is_null() {
                    api.devices.push(d);
                }
            }
        }
        // Dropping `api` with no devices calls nvmlShutdown, which is what we want.
        (!api.devices.is_empty()).then_some(api)
    }
}

pub struct NvmlSource {
    api: Option<Api>,
    tried: bool,
}

impl NvmlSource {
    pub fn new() -> Self {
        Self {
            api: None,
            tried: false,
        }
    }
}

impl Default for NvmlSource {
    fn default() -> Self {
        Self::new()
    }
}

impl SensorSource for NvmlSource {
    fn id(&self) -> &str {
        "nvml"
    }

    fn label(&self, key: &str) -> String {
        let Some((gpu, what)) = key.split_once(':') else {
            return key.to_owned();
        };
        let n = gpu.trim_start_matches("gpu");
        let what = match what {
            "temp" => "temperature",
            "load" => "load",
            "fan" => "fan",
            "power" => "power",
            o => o,
        };
        format!("GPU {n} {what}")
    }

    fn poll(&mut self, out: &mut SensorSnapshot) {
        if !self.tried {
            self.tried = true;
            self.api = load();
            if let Some(a) = &self.api {
                tracing::info!("NVML: {} GPU(s)", a.devices.len());
            }
        }
        let Some(api) = &self.api else { return };
        let at = Instant::now();
        let mut put = |i: usize, what: &str, value: f32, unit| {
            out.readings
                .insert(format!("gpu{i}:{what}"), SensorReading { value, unit, at });
        };
        for (i, &d) in api.devices.iter().enumerate() {
            let mut v = 0u32;
            // SAFETY (all calls): valid handle from NVML and valid out pointers.
            if unsafe { (api.temp)(d, 0, &mut v) } == 0 {
                put(i, "temp", v as f32, SensorUnit::Celsius);
            }
            if let Some(f) = api.util {
                let mut u = Utilization::default();
                if unsafe { f(d, &mut u) } == 0 {
                    put(i, "load", u.gpu as f32, SensorUnit::Percent);
                }
            }
            if let Some(f) = api.fan {
                if unsafe { f(d, &mut v) } == 0 {
                    put(i, "fan", v as f32, SensorUnit::Percent);
                }
            }
            if let Some(f) = api.power {
                if unsafe { f(d, &mut v) } == 0 {
                    put(i, "power", v as f32 / 1000.0, SensorUnit::Watts);
                }
            }
        }
    }
}
