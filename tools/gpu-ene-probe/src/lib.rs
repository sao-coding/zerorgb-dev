//! Read-only probe logic for the ENE RGB controller on ASUS NVIDIA GPUs.
//!
//! Written only from `docs/protocols/ene-smbus-gpu.md` (clean-room spec). The logic is generic
//! over [`I2cBus`] so it runs against the real NvAPI bus, the dry-run simulator and test fakes.
//!
//! Safety layers:
//! * [`gate`]: exact PCI four-way match (spec 3.1) before any bus object is even created.
//! * [`ReadOnlyGuard`]: refuses every write except the ENE address-select write
//!   (command 0x00, 2 bytes) and only for addresses in [`READABLE`]; refuses reads of any
//!   command byte other than those the spec's read procedure uses.
//! * [`probe`]: stops at the first failed gate or failed transaction.

use std::fmt::Write as _;

pub use zerorgb_nvapi_i2c::{Error, I2cBus, PciIds, Result};

/// A card this tool is allowed to touch (spec 3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetCard {
    pub vendor: u16,
    pub device: u16,
    pub subsys_vendor: u16,
    pub subsys_device: u16,
    pub name: &'static str,
    pub port: u8,
    pub address: u8,
}

pub const TARGETS: &[TargetCard] = &[TargetCard {
    vendor: 0x10DE,
    device: 0x2C05,
    subsys_vendor: 0x1043,
    subsys_device: 0x8A37,
    name: "ASUS TUF GeForce RTX 5070 Ti Gaming BTF White OC",
    port: 1,
    address: 0x67,
}];

/// Spec 3.1 gate: exact match on all four PCI ids. A GPU whose ids could not be read never matches.
pub fn gate(pci: Option<&PciIds>) -> Option<&'static TargetCard> {
    let p = pci?;
    TARGETS.iter().find(|t| {
        (t.vendor, t.device, t.subsys_vendor, t.subsys_device)
            == (p.vendor, p.device, p.subsys_vendor, p.subsys_device)
    })
}

// ---- ENE register access (spec 4.1) -------------------------------------------------------

pub const CMD_SELECT: u8 = 0x00;
pub const CMD_READ: u8 = 0x81;
pub const SIGNATURE_FIRST: u8 = 0xA0;
pub const SIGNATURE_LAST: u8 = 0xAF;

pub const REG_VERSION: u16 = 0x1000;
pub const REG_VENDOR: u16 = 0x1030;
pub const REG_CONFIG: u16 = 0x1C00;
pub const REG_DIRECT: u16 = 0x8020;
pub const REG_MODE: u16 = 0x8021;
pub const REG_SPEED: u16 = 0x8022;
pub const REG_DIRECTION: u16 = 0x8023;
pub const REG_DIRECT_COLORS: u16 = 0x8100;
pub const REG_EFFECT_COLORS: u16 = 0x8160;
pub const COLOR_BYTES: usize = 30;

/// ENE address ranges (start, length) this tool may select, all for reading (spec 4.2).
pub const READABLE: &[(u16, u16)] = &[
    (REG_VERSION, 16),
    (REG_VENDOR, 16),
    (REG_CONFIG, 64),
    (REG_DIRECT, 4),
    (REG_DIRECT_COLORS, COLOR_BYTES as u16),
    (REG_EFFECT_COLORS, COLOR_BYTES as u16),
];

pub fn is_readable(reg: u16) -> bool {
    READABLE
        .iter()
        .any(|&(start, len)| reg >= start && reg < start + len)
}

/// Wraps a bus and refuses anything but the reads and address-select writes of this probe.
/// A refused operation returns [`Error::Refused`] without touching the inner bus.
pub struct ReadOnlyGuard<B> {
    inner: B,
}

impl<B: I2cBus> ReadOnlyGuard<B> {
    pub fn new(inner: B) -> Self {
        Self { inner }
    }
    pub fn into_inner(self) -> B {
        self.inner
    }
    pub fn inner(&self) -> &B {
        &self.inner
    }
}

impl<B: I2cBus> I2cBus for ReadOnlyGuard<B> {
    fn i2c_write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
        match (reg, data) {
            (Some(CMD_SELECT), &[hi, lo]) if is_readable(u16::from_be_bytes([hi, lo])) => {
                self.inner.i2c_write(reg, data)
            }
            _ => Err(Error::Refused(format!(
                "write cmd={} data=[{}] is not an allowed ENE address select",
                fmt_reg(reg),
                hex(data)
            ))),
        }
    }

    fn i2c_read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
        let ok = buf.len() == 1
            && match reg {
                None => true,
                Some(c) => {
                    c == CMD_SELECT
                        || c == CMD_READ
                        || (SIGNATURE_FIRST..=SIGNATURE_LAST).contains(&c)
                }
            };
        if !ok {
            return Err(Error::Refused(format!(
                "read cmd={} len={} not allowed",
                fmt_reg(reg),
                buf.len()
            )));
        }
        self.inner.i2c_read(reg, buf)
    }
}

/// Select an ENE register: SMBus write-word to command 0x00 with the byte-swapped address,
/// so the wire carries address high byte then low byte (spec 4.1).
pub fn ene_select<B: I2cBus>(bus: &mut B, reg: u16) -> Result<()> {
    bus.write_word_data(CMD_SELECT, reg.swap_bytes())
}

/// Read one ENE register: select, then read-byte-data from command 0x81 (two transactions).
pub fn ene_read_byte<B: I2cBus>(bus: &mut B, reg: u16) -> Result<u8> {
    ene_select(bus, reg)?;
    bus.read_byte_data(CMD_READ)
}

/// Read `out.len()` consecutive ENE registers, selecting each address explicitly
/// (no reliance on read auto-increment).
pub fn ene_read<B: I2cBus>(bus: &mut B, start: u16, out: &mut [u8]) -> Result<()> {
    for (i, b) in out.iter_mut().enumerate() {
        *b = ene_read_byte(bus, start + i as u16)?;
    }
    Ok(())
}

// ---- Transaction trace ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Txn {
    Read {
        reg: Option<u8>,
        len: usize,
        result: std::result::Result<Vec<u8>, String>,
    },
    Write {
        reg: Option<u8>,
        data: Vec<u8>,
        result: std::result::Result<(), String>,
    },
}

impl Txn {
    pub fn is_write(&self) -> bool {
        matches!(self, Txn::Write { .. })
    }
    pub fn is_ok(&self) -> bool {
        match self {
            Txn::Read { result, .. } => result.is_ok(),
            Txn::Write { result, .. } => result.is_ok(),
        }
    }
}

impl std::fmt::Display for Txn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Txn::Write { reg, data, result } => {
                write!(f, "WRITE cmd={} data=[{}]", fmt_reg(*reg), hex(data))?;
                if let (Some(CMD_SELECT), &[hi, lo]) = (reg, data.as_slice()) {
                    write!(f, "  (ENE select 0x{:04X})", u16::from_be_bytes([hi, lo]))?;
                }
                match result {
                    Ok(()) => write!(f, " -> ok"),
                    Err(e) => write!(f, " -> ERROR {e}"),
                }
            }
            Txn::Read { reg, len, result } => {
                write!(f, "READ  cmd={} len={len}", fmt_reg(*reg))?;
                match result {
                    Ok(d) => write!(f, " -> [{}]", hex(d)),
                    Err(e) => write!(f, " -> ERROR {e}"),
                }
            }
        }
    }
}

type TxnHook = Box<dyn FnMut(usize, &Txn)>;

/// Records every transaction that reaches the inner bus, optionally reporting each live.
pub struct Trace<B> {
    inner: B,
    pub log: Vec<Txn>,
    hook: Option<TxnHook>,
}

impl<B: I2cBus> Trace<B> {
    pub fn new(inner: B) -> Self {
        Self {
            inner,
            log: Vec::new(),
            hook: None,
        }
    }
    pub fn with_hook(inner: B, hook: impl FnMut(usize, &Txn) + 'static) -> Self {
        Self {
            inner,
            log: Vec::new(),
            hook: Some(Box::new(hook)),
        }
    }
    pub fn inner(&self) -> &B {
        &self.inner
    }
    fn push(&mut self, t: Txn) {
        if let Some(h) = self.hook.as_mut() {
            h(self.log.len() + 1, &t);
        }
        self.log.push(t);
    }
}

impl<B: I2cBus> I2cBus for Trace<B> {
    fn i2c_write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
        let r = self.inner.i2c_write(reg, data);
        self.push(Txn::Write {
            reg,
            data: data.to_vec(),
            result: r.as_ref().map(|_| ()).map_err(|e| e.to_string()),
        });
        r
    }
    fn i2c_read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
        let r = self.inner.i2c_read(reg, buf);
        let result = match &r {
            Ok(()) => Ok(buf.to_vec()),
            Err(e) => Err(e.to_string()),
        };
        self.push(Txn::Read {
            reg,
            len: buf.len(),
            result,
        });
        r
    }
}

// ---- Known versions (spec 4.5) -------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownVersion {
    pub version: &'static str,
    pub seen_on: &'static str,
    /// Offset of the 8-entry channel id table inside the config table.
    pub channel_offset: usize,
}

/// LED count offset inside the config table for every GPU version (spec 4.4/4.5).
pub const LED_COUNT_OFFSET: usize = 0x03;

pub const KNOWN_GPU_VERSIONS: &[KnownVersion] = &[
    KnownVersion {
        version: "AUMA0-E6K5-0107",
        seen_on: "first-gen GPU string",
        channel_offset: 0x1B,
    },
    KnownVersion {
        version: "AUMA0-E6K5-1107",
        seen_on: "TUF 4070 Ti OC",
        channel_offset: 0x1B,
    },
    KnownVersion {
        version: "AUMA0-E6K5-1110",
        seen_on: "ROG Strix 4080 OC",
        channel_offset: 0x1B,
    },
    KnownVersion {
        version: "AUMA0-E6K5-1111",
        seen_on: "ROG Strix 4090 OC EVA-02",
        channel_offset: 0x1B,
    },
    KnownVersion {
        version: "AUMA0-E6K5-0008",
        seen_on: "Strix 4070 Super OC",
        channel_offset: 0x13,
    },
    KnownVersion {
        version: "AUMA0-E6K5-1113",
        seen_on: "ROG Astral 5080 OC",
        channel_offset: 0x1B,
    },
    KnownVersion {
        version: "AUMA0-E6K5-1114",
        seen_on: "ROG Matrix Platinum 5090",
        channel_offset: 0x1B,
    },
];

/// Motherboard / DRAM strings: an ENE controller, but not this device (spec 4.5).
pub fn is_non_gpu_version(v: &str) -> bool {
    matches!(
        v,
        "AUMA0-E6K5-0104"
            | "AUMA0-E6K5-0105"
            | "AUMA0-E6K5-0106"
            | "AUMA0-E8K4-0101"
            | "AUDA0-E6K5-0101"
            | "LED-0116"
    ) || v.starts_with("DIMM_LED-")
}

pub fn known_version(v: &str) -> Option<&'static KnownVersion> {
    KNOWN_GPU_VERSIONS.iter().find(|k| k.version == v)
}

/// Text of a 16-byte ENE string up to the first NUL (byte 15 forced to NUL, spec 3.2 step 4).
pub fn ene_string(raw: &[u8; 16]) -> String {
    let mut b = *raw;
    b[15] = 0;
    let end = b.iter().position(|&c| c == 0).unwrap_or(15);
    String::from_utf8_lossy(&b[..end]).into_owned()
}

// ---- Probe ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateName {
    Presence,
    Signature,
    VendorExclusion,
    Version,
}

impl GateName {
    pub fn label(self) -> &'static str {
        match self {
            GateName::Presence => "presence (spec 3.2.1)",
            GateName::Signature => "signature 0xA0-0xAF (spec 3.2.2)",
            GateName::VendorExclusion => "vendor exclusion @0x1030 (spec 3.2.3)",
            GateName::Version => "version string @0x1000 (spec 3.2.4)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateOutcome {
    pub gate: GateName,
    pub pass: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EneState {
    pub direct: u8,
    pub mode: u8,
    pub speed: u8,
    pub direction: u8,
    pub direct_colors: [u8; COLOR_BYTES],
    pub effect_colors: [u8; COLOR_BYTES],
}

#[derive(Debug, Clone, Default)]
pub struct ProbeOptions {
    /// Stop after presence + signature: pure reads, zero writes.
    pub signature_only: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ProbeReport {
    pub gates: Vec<GateOutcome>,
    pub signature: Vec<u8>,
    pub vendor_raw: Option<[u8; 16]>,
    pub version_raw: Option<[u8; 16]>,
    pub version: Option<String>,
    pub known: Option<&'static KnownVersion>,
    pub config: Option<[u8; 64]>,
    pub state: Option<EneState>,
    /// Why the probe stopped early (failed gate or I/O error), if it did.
    pub stopped: Option<String>,
    /// Probe ended early on request (`--signature-only`), not because of a failure.
    pub stopped_by_request: bool,
}

impl ProbeReport {
    /// True when every gate ran and passed and all reads completed.
    pub fn passed(&self) -> bool {
        self.stopped.is_none() && self.gates.iter().all(|g| g.pass)
    }
    fn gate(&mut self, gate: GateName, pass: bool, detail: impl Into<String>) -> bool {
        let detail = detail.into();
        if !pass {
            self.stopped = Some(format!("gate FAILED: {}: {detail}", gate.label()));
        }
        self.gates.push(GateOutcome { gate, pass, detail });
        pass
    }
}

/// Run the read-only probe of spec 3.2 (+ config table 4.4 and state registers 4.2).
/// Stops at the first failed gate or failed transaction; issues no I/O after that.
pub fn probe<B: I2cBus>(bus: &mut B, opts: &ProbeOptions) -> ProbeReport {
    let mut r = ProbeReport::default();

    // 1. Presence: bare read-byte, fallback read-byte-data(0x00).
    match bus.read_byte() {
        Ok(v) => r.gate(GateName::Presence, true, format!("read-byte -> 0x{v:02X}")),
        Err(e1) => match bus.read_byte_data(CMD_SELECT) {
            Ok(v) => r.gate(
                GateName::Presence,
                true,
                format!("read-byte failed ({e1}); read-byte-data(0x00) -> 0x{v:02X}"),
            ),
            Err(e2) => r.gate(
                GateName::Presence,
                false,
                format!("no answer: read-byte: {e1}; read-byte-data(0x00): {e2}"),
            ),
        },
    };
    if r.stopped.is_some() {
        return r;
    }

    // 2. Signature: commands 0xA0..=0xAF must read back 0x00..=0x0F.
    for (i, cmd) in (SIGNATURE_FIRST..=SIGNATURE_LAST).enumerate() {
        match bus.read_byte_data(cmd) {
            Ok(v) => {
                r.signature.push(v);
                if v != i as u8 {
                    r.gate(
                        GateName::Signature,
                        false,
                        format!(
                            "0x{cmd:02X} -> 0x{v:02X}, expected 0x{i:02X}: not an ENE controller"
                        ),
                    );
                    return r;
                }
            }
            Err(e) => {
                r.gate(
                    GateName::Signature,
                    false,
                    format!("read of 0x{cmd:02X} failed: {e}"),
                );
                return r;
            }
        }
    }
    r.gate(
        GateName::Signature,
        true,
        format!("[{}]", hex(&r.signature)),
    );
    if opts.signature_only {
        r.stopped_by_request = true;
        return r;
    }

    // 3. Vendor exclusion: 16 bytes at 0x1030 must not spell "Micron".
    let mut vendor = [0u8; 16];
    if let Err(e) = ene_read(bus, REG_VENDOR, &mut vendor) {
        r.gate(
            GateName::VendorExclusion,
            false,
            format!("read failed: {e}"),
        );
        return r;
    }
    r.vendor_raw = Some(vendor);
    let vendor_text = ene_string(&vendor);
    if !r.gate(
        GateName::VendorExclusion,
        vendor_text != "Micron",
        format!("{vendor_text:?}"),
    ) {
        return r;
    }

    // 4. Version string at 0x1000 must be a known GPU version.
    let mut version = [0u8; 16];
    if let Err(e) = ene_read(bus, REG_VERSION, &mut version) {
        r.gate(GateName::Version, false, format!("read failed: {e}"));
        return r;
    }
    r.version_raw = Some(version);
    let v = ene_string(&version);
    r.version = Some(v.clone());
    r.known = known_version(&v);
    let detail = match r.known {
        Some(k) => format!("{v:?} known (seen on {})", k.seen_on),
        None if is_non_gpu_version(&v) => {
            format!("{v:?} is a motherboard/DRAM controller, not this device")
        }
        None => format!("{v:?} unknown: controller must not be used"),
    };
    if !r.gate(GateName::Version, r.known.is_some(), detail) {
        return r;
    }

    // 5. Config table (64 bytes at 0x1C00).
    let mut config = [0u8; 64];
    if let Err(e) = ene_read(bus, REG_CONFIG, &mut config) {
        r.stopped = Some(format!("config table read failed: {e}"));
        return r;
    }
    r.config = Some(config);

    // 6. Current state registers (reads only).
    let state = (|| -> Result<EneState> {
        let mut s = EneState {
            direct: ene_read_byte(bus, REG_DIRECT)?,
            mode: ene_read_byte(bus, REG_MODE)?,
            speed: ene_read_byte(bus, REG_SPEED)?,
            direction: ene_read_byte(bus, REG_DIRECTION)?,
            direct_colors: [0; COLOR_BYTES],
            effect_colors: [0; COLOR_BYTES],
        };
        ene_read(bus, REG_DIRECT_COLORS, &mut s.direct_colors)?;
        ene_read(bus, REG_EFFECT_COLORS, &mut s.effect_colors)?;
        Ok(s)
    })();
    match state {
        Ok(s) => r.state = Some(s),
        Err(e) => r.stopped = Some(format!("state register read failed: {e}")),
    }
    r
}

// ---- Decoding ------------------------------------------------------------------------------

pub fn mode_name(id: u8) -> &'static str {
    match id {
        0 => "Off",
        1 => "Static",
        2 => "Breathing",
        3 => "Flashing",
        4 => "Spectrum cycle",
        5 => "Rainbow",
        6 => "Breathing (random colours)",
        7 => "Chase with fade",
        8 => "Chase with fade (random colours)",
        9 => "Chase",
        10 => "Chase (random colours)",
        11 => "Wave",
        12 => "Chase with rainbow pulse",
        13 => "Random flicker",
        14 => "Double fade",
        _ => "unknown",
    }
}

pub fn speed_name(v: u8) -> &'static str {
    match v {
        0 => "fastest",
        1 => "fast",
        2 => "normal",
        3 => "slow",
        4 => "slowest",
        _ => "unknown",
    }
}

pub fn direction_name(v: u8) -> &'static str {
    match v {
        0 => "forward",
        1 => "reverse",
        _ => "unknown",
    }
}

pub fn channel_name(id: u8) -> &'static str {
    match id {
        0x82 | 0x83 => "center",
        0x84 => "audio",
        0x85 => "back I/O",
        0x86 | 0x87 | 0x91 => "RGB header",
        0x88 => "backplate",
        0x8A => "DRAM",
        0x8B => "PCIe",
        _ => "Unknown",
    }
}

/// Decode a colour block (R,B,G per LED on the wire, spec 4.3) into (r, g, b) triples.
pub fn decode_colors(raw: &[u8]) -> Vec<(u8, u8, u8)> {
    (0..raw.len() / 3)
        .map(|i| (raw[3 * i], raw[3 * i + 2], raw[3 * i + 1]))
        .collect()
}

pub fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn fmt_reg(reg: Option<u8>) -> String {
    reg.map_or_else(|| "--".to_string(), |r| format!("0x{r:02X}"))
}

fn hexdump(out: &mut String, base: u16, data: &[u8]) {
    for (row, chunk) in data.chunks(16).enumerate() {
        let _ = writeln!(
            out,
            "    0x{:04X}: {}",
            base as usize + row * 16,
            hex(chunk)
        );
    }
}

/// Human-readable report: gate results, hex dumps and decoded summary.
pub fn render_report(r: &ProbeReport) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "  Gates:");
    for g in &r.gates {
        let _ = writeln!(
            o,
            "    [{}] {}: {}",
            if g.pass { "PASS" } else { "FAIL" },
            g.gate.label(),
            g.detail
        );
    }
    if let Some(v) = &r.vendor_raw {
        let _ = writeln!(o, "  ENE 0x1030 (vendor string), raw:");
        hexdump(&mut o, REG_VENDOR, v);
    }
    if let Some(v) = &r.version_raw {
        let _ = writeln!(o, "  ENE 0x1000 (version string), raw:");
        hexdump(&mut o, REG_VERSION, v);
    }
    if let Some(c) = &r.config {
        let _ = writeln!(o, "  ENE 0x1C00 (config table), raw:");
        hexdump(&mut o, REG_CONFIG, c);
        let leds = c[LED_COUNT_OFFSET];
        let _ = writeln!(
            o,
            "  Decoded config: total LEDs (cfg 0x03) = {leds}{}",
            if leds > 10 {
                "  WARNING: exceeds the 10-LED v2 colour block"
            } else {
                ""
            }
        );
        if let Some(k) = r.known {
            let off = k.channel_offset;
            let _ = writeln!(o, "    channel ids (cfg 0x{:02X}..0x{:02X}):", off, off + 7);
            for (i, &id) in c[off..off + 8].iter().enumerate() {
                let _ = writeln!(o, "      [{i}] 0x{id:02X} {}", channel_name(id));
            }
        }
        let _ = writeln!(
            o,
            "    per-zone LED counts (cfg 0x03..0x0A, overlaps total; see spec open question 6): [{}]",
            hex(&c[0x03..=0x0A])
        );
    }
    if let Some(s) = &r.state {
        let _ = writeln!(o, "  Current state (reads only):");
        let _ = writeln!(
            o,
            "    0x8020 direct mode = 0x{:02X} ({})",
            s.direct,
            match s.direct {
                0 => "off",
                1 => "on",
                _ => "unknown",
            }
        );
        let _ = writeln!(
            o,
            "    0x8021 mode        = 0x{:02X} ({})",
            s.mode,
            mode_name(s.mode)
        );
        let _ = writeln!(
            o,
            "    0x8022 speed       = 0x{:02X} ({})",
            s.speed,
            speed_name(s.speed)
        );
        let _ = writeln!(
            o,
            "    0x8023 direction   = 0x{:02X} ({})",
            s.direction,
            direction_name(s.direction)
        );
        let leds = r
            .config
            .map_or(10, |c| (c[LED_COUNT_OFFSET] as usize).min(10));
        for (name, base, raw) in [
            ("direct", REG_DIRECT_COLORS, &s.direct_colors),
            ("effect", REG_EFFECT_COLORS, &s.effect_colors),
        ] {
            let _ = writeln!(o, "    0x{base:04X} {name} colours, raw (R,B,G per LED):");
            hexdump(&mut o, base, raw);
            let cols: Vec<String> = decode_colors(raw)
                .iter()
                .take(leds)
                .map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}"))
                .collect();
            let _ = writeln!(
                o,
                "      first {leds} LED(s) as #RRGGBB: {}",
                cols.join(" ")
            );
        }
    }
    match &r.stopped {
        Some(s) => {
            let _ = writeln!(o, "  RESULT: FAIL / STOPPED: {s}");
        }
        None => {
            if r.stopped_by_request {
                let _ = writeln!(
                    o,
                    "  RESULT: PASS (presence + signature only, by request; no writes issued)"
                );
            } else {
                let _ = writeln!(o, "  RESULT: PASS (all gates passed, all reads completed)");
            }
        }
    }
    o
}

// ---- Simulator (dry run and tests) ---------------------------------------------------------

/// A simulated ENE controller answering per the spec. Values are placeholders, not real data.
pub struct SimEne {
    pub mem: Vec<u8>,
    pub pointer: u16,
    pub signature: [u8; 16],
    pub present: bool,
    pub bare_read_fails: bool,
    /// Fail the n-th transaction (1-based) with NVAPI_ERROR.
    pub fail_at: Option<usize>,
    pub transactions: usize,
    /// Writes other than address-select that reached the simulator.
    pub other_writes: usize,
}

impl SimEne {
    pub fn new(version: &str) -> Self {
        let mut mem = vec![0u8; 0x10000];
        for (i, b) in version.bytes().take(15).enumerate() {
            mem[REG_VERSION as usize + i] = b;
        }
        let mut signature = [0u8; 16];
        for (i, s) in signature.iter_mut().enumerate() {
            *s = i as u8;
        }
        Self {
            mem,
            pointer: 0,
            signature,
            present: true,
            bare_read_fails: false,
            fail_at: None,
            transactions: 0,
            other_writes: 0,
        }
    }

    pub fn set(&mut self, reg: u16, bytes: &[u8]) {
        let s = reg as usize;
        self.mem[s..s + bytes.len()].copy_from_slice(bytes);
    }

    fn fail() -> Error {
        Error::Nv {
            call: "sim",
            status: zerorgb_nvapi_i2c::NvStatus(-1),
        }
    }

    fn tick(&mut self) -> Result<()> {
        self.transactions += 1;
        if self.fail_at == Some(self.transactions) || !self.present {
            return Err(Self::fail());
        }
        Ok(())
    }
}

impl I2cBus for SimEne {
    fn i2c_write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
        self.tick()?;
        match (reg, data) {
            (Some(CMD_SELECT), &[hi, lo]) => self.pointer = u16::from_be_bytes([hi, lo]),
            _ => self.other_writes += 1,
        }
        Ok(())
    }

    fn i2c_read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
        self.tick()?;
        let v = match reg {
            None if self.bare_read_fails => return Err(Self::fail()),
            None | Some(CMD_SELECT) => 0x00,
            Some(c @ SIGNATURE_FIRST..=SIGNATURE_LAST) => {
                self.signature[(c - SIGNATURE_FIRST) as usize]
            }
            Some(CMD_READ) => self.mem[self.pointer as usize],
            Some(_) => return Err(Self::fail()),
        };
        buf.fill(v);
        Ok(())
    }
}

/// Number of transactions a fully successful probe issues (presence read-byte succeeding).
pub const FULL_PROBE_TRANSACTIONS: usize = 1 + 16 + 2 * (16 + 16 + 64 + 4 + 2 * COLOR_BYTES);

#[cfg(test)]
mod tests;
