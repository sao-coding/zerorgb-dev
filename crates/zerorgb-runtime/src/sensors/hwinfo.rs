//! HWiNFO Shared Memory v2 (`Global\HWiNFO_SENS_SM2`; enable "Shared Memory Support" in HWiNFO).
//! Plain `OpenFileMappingW` + `MapViewOfFile`, no admin rights. Silent while HWiNFO is not running.
//!
//! Keys: `hwinfo:<sensor>/<label>` for every reading, plus the alias `system:cpu.temp` for the
//! best CPU temperature (CPU Package > Tctl/Tdie > CPU Die > CPU (average)).

use std::collections::HashMap;
use std::time::Instant;
use zerorgb_core::sensor::{keys, SensorReading, SensorSnapshot, SensorSource, SensorUnit};

const SIGNATURE: u32 = 0x5369_5748; // "HWiS"
const HEADER_LEN: usize = 44;
const SENSOR_MIN: usize = 264;
const READING_MIN: usize = 284 + 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    None,
    Temp,
    Volt,
    Fan,
    Current,
    Power,
    Clock,
    Usage,
    Other,
}

impl Kind {
    fn from_u32(v: u32) -> Self {
        match v {
            1 => Kind::Temp,
            2 => Kind::Volt,
            3 => Kind::Fan,
            4 => Kind::Current,
            5 => Kind::Power,
            6 => Kind::Clock,
            7 => Kind::Usage,
            8 => Kind::Other,
            _ => Kind::None,
        }
    }
    fn unit(self) -> SensorUnit {
        match self {
            Kind::Temp => SensorUnit::Celsius,
            Kind::Fan => SensorUnit::Rpm,
            Kind::Power => SensorUnit::Watts,
            Kind::Clock => SensorUnit::Mhz,
            Kind::Usage => SensorUnit::Percent,
            _ => SensorUnit::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HwReading {
    pub sensor: String,
    pub label: String,
    pub unit: String,
    pub kind: Kind,
    pub value: f64,
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(o..o.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn f64_at(b: &[u8], o: usize) -> Option<f64> {
    Some(f64::from_le_bytes(
        b.get(o..o.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// NUL-terminated ANSI string (bytes >= 0x80 are taken as Latin-1, enough for `°`).
fn cstr(b: &[u8], o: usize, len: usize) -> Option<String> {
    let s = b.get(o..o.checked_add(len)?)?;
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    Some(
        s[..end]
            .iter()
            .map(|&c| char::from(c))
            .collect::<String>()
            .trim()
            .to_owned(),
    )
}

/// Parse a SM2 buffer. `None` for anything that is not a well-formed, in-bounds v2 block;
/// never panics.
pub(crate) fn parse(buf: &[u8]) -> Option<Vec<HwReading>> {
    if u32_at(buf, 0)? != SIGNATURE {
        return None;
    }
    let s_off = u32_at(buf, 20)? as usize;
    let s_size = u32_at(buf, 24)? as usize;
    let s_num = u32_at(buf, 28)? as usize;
    let r_off = u32_at(buf, 32)? as usize;
    let r_size = u32_at(buf, 36)? as usize;
    let r_num = u32_at(buf, 40)? as usize;
    if buf.len() < HEADER_LEN
        || s_size < SENSOR_MIN
        || r_size < READING_MIN
        || s_num > 4096
        || r_num > 65536
    {
        return None;
    }
    // Whole sections must lie inside the buffer.
    let end = |off: usize, size: usize, num: usize| off.checked_add(size.checked_mul(num)?);
    if end(s_off, s_size, s_num)? > buf.len() || end(r_off, r_size, r_num)? > buf.len() {
        return None;
    }
    let sensors: Vec<String> = (0..s_num)
        .map(|i| {
            let o = s_off + i * s_size;
            // Prefer the user-renamed label (offset 136), fall back to the original (8).
            cstr(buf, o + 136, 128)
                .filter(|s| !s.is_empty())
                .or_else(|| cstr(buf, o + 8, 128))
                .unwrap_or_default()
        })
        .collect();
    let mut out = Vec::with_capacity(r_num);
    for i in 0..r_num {
        let o = r_off + i * r_size;
        let kind = Kind::from_u32(u32_at(buf, o)?);
        let idx = u32_at(buf, o + 4)? as usize;
        let label = cstr(buf, o + 140, 128)
            .filter(|s| !s.is_empty())
            .or_else(|| cstr(buf, o + 12, 128))?;
        let unit = cstr(buf, o + 268, 16)?;
        let value = f64_at(buf, o + 284)?;
        let sensor = sensors.get(idx).cloned().unwrap_or_default();
        out.push(HwReading {
            sensor,
            label,
            unit,
            kind,
            value,
        });
    }
    Some(out)
}

/// Lower is better; `None` = not a CPU temperature.
fn cpu_temp_rank(r: &HwReading) -> Option<u8> {
    if r.kind != Kind::Temp {
        return None;
    }
    let l = r.label.to_ascii_lowercase();
    let s = r.sensor.to_ascii_lowercase();
    let cpu_sensor = s.contains("cpu")
        || s.contains("ryzen")
        || s.contains("core i")
        || s.contains("intel")
        || s.contains("amd");
    if l.contains("cpu package") {
        Some(0)
    } else if l.contains("tctl") || l.contains("tdie") {
        Some(1)
    } else if cpu_sensor && l.contains("cpu die") {
        Some(2)
    } else if l == "cpu (average)" || l == "cpu" {
        Some(3)
    } else if cpu_sensor && l.contains("core max") {
        Some(4)
    } else {
        None
    }
}

/// Convert readings to snapshot entries, plus the `system:cpu.temp` alias.
pub(crate) fn normalize(
    readings: &[HwReading],
    at: Instant,
    out: &mut SensorSnapshot,
    labels: &mut HashMap<String, String>,
) {
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut best: Option<(u8, f32, String)> = None;
    for r in readings {
        if !r.value.is_finite() || r.kind == Kind::None {
            continue;
        }
        let base = format!("hwinfo:{}/{}", r.sensor, r.label);
        let n = seen.entry(base.clone()).or_insert(0);
        *n += 1;
        let key = if *n == 1 { base } else { format!("{base}#{n}") };
        let value = r.value as f32;
        labels.insert(key.clone(), format!("{} / {}", r.sensor, r.label));
        if let Some(rank) = cpu_temp_rank(r) {
            if best.as_ref().is_none_or(|b| rank < b.0) {
                best = Some((rank, value, format!("{} / {}", r.sensor, r.label)));
            }
        }
        out.readings.insert(
            key,
            SensorReading {
                value,
                unit: r.kind.unit(),
                at,
            },
        );
    }
    if let Some((_, value, label)) = best {
        labels.insert(keys::CPU_TEMP.into(), format!("CPU temperature ({label})"));
        out.readings.insert(
            keys::CPU_TEMP.into(),
            SensorReading {
                value,
                unit: SensorUnit::Celsius,
                at,
            },
        );
    }
}

#[derive(Default)]
pub struct HwinfoSource {
    labels: HashMap<String, String>,
}

impl HwinfoSource {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SensorSource for HwinfoSource {
    fn id(&self) -> &str {
        "hwinfo"
    }

    fn label(&self, key: &str) -> String {
        self.labels
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }

    fn poll(&mut self, out: &mut SensorSnapshot) {
        self.labels.clear();
        if let Some(buf) = read_shared_memory() {
            if let Some(readings) = parse(&buf) {
                normalize(&readings, Instant::now(), out, &mut self.labels);
            }
        }
    }
}

#[cfg(windows)]
fn read_shared_memory() -> Option<Vec<u8>> {
    use std::ffi::c_void;
    #[repr(C)]
    struct MemInfo {
        base: *mut c_void,
        alloc_base: *mut c_void,
        alloc_protect: u32,
        #[cfg(target_pointer_width = "64")]
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn MapViewOfFile(h: *mut c_void, access: u32, hi: u32, lo: u32, len: usize) -> *mut c_void;
        fn UnmapViewOfFile(p: *const c_void) -> i32;
        fn VirtualQuery(p: *const c_void, info: *mut MemInfo, len: usize) -> usize;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    const FILE_MAP_READ: u32 = 4;
    let name: Vec<u16> = "Global\\HWiNFO_SENS_SM2"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: plain Win32 calls; the view is only read, bounded by VirtualQuery and the
    // header-declared size, and unmapped / closed before returning.
    unsafe {
        let h = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
        if h.is_null() {
            return None;
        }
        let view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
        let mut result = None;
        if !view.is_null() {
            let mut mi: MemInfo = std::mem::zeroed();
            let region = if VirtualQuery(view, &mut mi, std::mem::size_of::<MemInfo>()) != 0 {
                mi.region_size
            } else {
                0
            };
            if region >= HEADER_LEN {
                let p = view as *const u8;
                let head = std::slice::from_raw_parts(p, HEADER_LEN);
                if u32_at(head, 0) == Some(SIGNATURE) {
                    let sect = |off, size, num| {
                        (u32_at(head, off)? as usize).checked_add(
                            (u32_at(head, size)? as usize)
                                .checked_mul(u32_at(head, num)? as usize)?,
                        )
                    };
                    let need = sect(20, 24, 28)
                        .zip(sect(32, 36, 40))
                        .map(|(a, b)| a.max(b).max(HEADER_LEN));
                    if let Some(n) = need.filter(|&n| n <= region) {
                        result = Some(std::slice::from_raw_parts(p, n).to_vec());
                    }
                }
            }
            UnmapViewOfFile(view);
        }
        CloseHandle(h);
        result
    }
}

#[cfg(not(windows))]
fn read_shared_memory() -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_str(b: &mut [u8], o: usize, s: &str) {
        // HWiNFO writes ANSI: one byte per char (° = 0xB0).
        let bytes: Vec<u8> = s.chars().map(|c| c as u8).collect();
        b[o..o + bytes.len()].copy_from_slice(&bytes);
    }

    /// Build a SM2 block: sensors (name) and readings (sensor idx, kind, label, unit, value).
    fn build(sensors: &[&str], readings: &[(u32, u32, &str, &str, f64)]) -> Vec<u8> {
        let (s_size, r_size) = (264usize, 316usize);
        let s_off = HEADER_LEN;
        let r_off = s_off + s_size * sensors.len();
        let mut b = vec![0u8; r_off + r_size * readings.len()];
        let w32 = |b: &mut Vec<u8>, o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        w32(&mut b, 0, SIGNATURE);
        w32(&mut b, 4, 2);
        w32(&mut b, 20, s_off as u32);
        w32(&mut b, 24, s_size as u32);
        w32(&mut b, 28, sensors.len() as u32);
        w32(&mut b, 32, r_off as u32);
        w32(&mut b, 36, r_size as u32);
        w32(&mut b, 40, readings.len() as u32);
        for (i, s) in sensors.iter().enumerate() {
            put_str(&mut b, s_off + i * s_size + 8, s);
        }
        for (i, (idx, kind, label, unit, v)) in readings.iter().enumerate() {
            let o = r_off + i * r_size;
            w32(&mut b, o, *kind);
            w32(&mut b, o + 4, *idx);
            put_str(&mut b, o + 12, label);
            put_str(&mut b, o + 268, unit);
            b[o + 284..o + 292].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    fn sample() -> Vec<u8> {
        build(
            &["CPU [#0]: AMD Ryzen 7", "ASUS ROG STRIX (Nuvoton NCT6798D)"],
            &[
                (0, 1, "Core Max", "°C", 70.0),
                (0, 1, "CPU Package", "°C", 75.0),
                (0, 1, "CPU (Tctl/Tdie)", "°C", 73.0),
                (1, 3, "CPU Fan", "RPM", 1200.0),
                (1, 3, "Chassis1", "RPM", 800.0),
                (1, 1, "VRM", "°C", f64::NAN),
            ],
        )
    }

    #[test]
    fn parses_and_maps_cpu_temp() {
        let r = parse(&sample()).unwrap();
        assert_eq!(r.len(), 6);
        assert_eq!(
            (
                r[1].sensor.as_str(),
                r[1].label.as_str(),
                r[1].unit.as_str()
            ),
            ("CPU [#0]: AMD Ryzen 7", "CPU Package", "°C")
        );
        let (mut snap, mut labels) = (SensorSnapshot::default(), HashMap::new());
        normalize(&r, Instant::now(), &mut snap, &mut labels);
        assert_eq!(snap.readings[keys::CPU_TEMP].value, 75.0);
        assert_eq!(snap.readings[keys::CPU_TEMP].unit, SensorUnit::Celsius);
        let fan = &snap.readings["hwinfo:ASUS ROG STRIX (Nuvoton NCT6798D)/CPU Fan"];
        assert_eq!((fan.value, fan.unit), (1200.0, SensorUnit::Rpm));
        assert!(
            !snap
                .readings
                .contains_key("hwinfo:ASUS ROG STRIX (Nuvoton NCT6798D)/VRM"),
            "NaN dropped"
        );
        assert!(labels.contains_key("hwinfo:CPU [#0]: AMD Ryzen 7/CPU Package"));
    }

    #[test]
    fn tctl_used_when_no_package() {
        let b = build(&["CPU [#0]"], &[(0, 1, "CPU (Tctl/Tdie)", "°C", 61.5)]);
        let (mut snap, mut l) = (SensorSnapshot::default(), HashMap::new());
        normalize(&parse(&b).unwrap(), Instant::now(), &mut snap, &mut l);
        assert_eq!(snap.readings[keys::CPU_TEMP].value, 61.5);
    }

    #[test]
    fn duplicate_labels_get_suffix() {
        let b = build(
            &["S"],
            &[(0, 3, "Fan", "RPM", 1.0), (0, 3, "Fan", "RPM", 2.0)],
        );
        let (mut snap, mut l) = (SensorSnapshot::default(), HashMap::new());
        normalize(&parse(&b).unwrap(), Instant::now(), &mut snap, &mut l);
        assert_eq!(snap.readings["hwinfo:S/Fan"].value, 1.0);
        assert_eq!(snap.readings["hwinfo:S/Fan#2"].value, 2.0);
    }

    #[test]
    fn corrupt_input_never_panics() {
        let good = sample();
        assert!(parse(&[]).is_none());
        assert!(parse(&good[..10]).is_none());
        assert!(parse(&good[..HEADER_LEN]).is_none(), "sections cut off");
        assert!(
            parse(&good[..good.len() - 1]).is_none(),
            "last reading truncated"
        );
        let mut bad_sig = good.clone();
        bad_sig[0] ^= 0xFF;
        assert!(parse(&bad_sig).is_none());
        let mut huge = good.clone();
        huge[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse(&huge).is_none());
        let mut overflow = good.clone();
        overflow[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        overflow[36..40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse(&overflow).is_none());
        // Every possible truncation and a byte-flip sweep must be panic-free.
        for n in 0..good.len() {
            let _ = parse(&good[..n]);
        }
        for i in 0..good.len().min(400) {
            let mut c = good.clone();
            c[i] = 0xFF;
            let _ = parse(&c);
        }
    }
}
