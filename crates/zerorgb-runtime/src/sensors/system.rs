//! `system:cpu.load`, `system:ram.load`, `system:ram.used_mb` through Win32 (no-op elsewhere).

use std::time::Instant;
use zerorgb_core::sensor::{keys, SensorReading, SensorSnapshot, SensorSource, SensorUnit};

#[derive(Default)]
pub struct SystemSource {
    #[cfg_attr(not(windows), allow(dead_code))]
    prev: Option<(u64, u64)>,
}

impl SystemSource {
    pub fn new() -> Self {
        Self::default()
    }
}

/// CPU load in percent from two (idle, total) tick samples.
#[cfg_attr(not(windows), allow(dead_code))]
fn cpu_load(prev: (u64, u64), now: (u64, u64)) -> Option<f32> {
    let total = now.1.checked_sub(prev.1)?;
    let idle = now.0.checked_sub(prev.0)?;
    if total == 0 {
        return None;
    }
    Some((total.saturating_sub(idle) as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32)
}

#[cfg(windows)]
mod ffi {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }
    impl FileTime {
        pub fn as_u64(self) -> u64 {
            (u64::from(self.high) << 32) | u64::from(self.low)
        }
    }
    #[repr(C)]
    pub struct MemoryStatusEx {
        pub length: u32,
        pub memory_load: u32,
        pub total_phys: u64,
        pub avail_phys: u64,
        pub total_page_file: u64,
        pub avail_page_file: u64,
        pub total_virtual: u64,
        pub avail_virtual: u64,
        pub avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetSystemTimes(
            idle: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        pub fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
    }
}

impl SensorSource for SystemSource {
    fn id(&self) -> &str {
        "system"
    }

    fn label(&self, key: &str) -> String {
        match key {
            keys::CPU_LOAD => "CPU load",
            keys::RAM_LOAD => "RAM load",
            keys::RAM_USED_MB => "RAM used",
            _ => key,
        }
        .to_owned()
    }

    #[cfg(windows)]
    fn poll(&mut self, out: &mut SensorSnapshot) {
        let at = Instant::now();
        let mut put = |k: &str, value: f32, unit| {
            out.readings
                .insert(k.to_owned(), SensorReading { value, unit, at });
        };
        let (mut idle, mut kernel, mut user) = Default::default();
        // SAFETY: valid out pointers to plain structs.
        if unsafe { ffi::GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0 {
            let cur = (idle.as_u64(), kernel.as_u64() + user.as_u64());
            if let Some(load) = self.prev.and_then(|p| cpu_load(p, cur)) {
                put(keys::CPU_LOAD, load, SensorUnit::Percent);
            }
            self.prev = Some(cur);
        }
        let mut m: ffi::MemoryStatusEx = unsafe { std::mem::zeroed() };
        m.length = std::mem::size_of::<ffi::MemoryStatusEx>() as u32;
        // SAFETY: `length` is set as required.
        if unsafe { ffi::GlobalMemoryStatusEx(&mut m) } != 0 {
            put(keys::RAM_LOAD, m.memory_load as f32, SensorUnit::Percent);
            put(
                keys::RAM_USED_MB,
                (m.total_phys.saturating_sub(m.avail_phys) / (1024 * 1024)) as f32,
                SensorUnit::Megabytes,
            );
        }
    }

    #[cfg(not(windows))]
    fn poll(&mut self, _out: &mut SensorSnapshot) {
        let _ = (
            Instant::now(),
            SensorReading {
                value: 0.0,
                unit: SensorUnit::Percent,
                at: Instant::now(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_math() {
        assert_eq!(cpu_load((0, 0), (50, 100)), Some(50.0));
        assert_eq!(cpu_load((10, 10), (10, 10)), None);
        assert_eq!(cpu_load((100, 100), (50, 50)), None);
    }
}
