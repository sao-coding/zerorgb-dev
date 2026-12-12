//! ENE SMBus DRAM RGB driver and safe detector.
//!
//! Ported from OpenRGB `Controllers/ENESMBusController/` (`ENESMBusControllerDetect.cpp`,
//! `ENESMBusController.cpp`, `ENESMBusInterface/ENESMBusInterface_i2c_smbus.cpp`,
//! `RGBController_ENESMBus.cpp`), SPDX-License-Identifier: GPL-2.0-or-later, Adam Honse.
//! Adapted for `zerorgb` (AGPL-3.0-or-later).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use zerorgb_core::lighting::{EffectDescriptor, LightingMode};
use zerorgb_core::{
    DeviceDriver, DeviceId, DeviceInfo, Error, LightingFrame, Result, Rgb, ZoneInfo, ZoneKind,
};
use zerorgb_transport::SmbusBus;

pub const ENE_PLUGIN_ID: &str = "ram.ene";

const ENE_RAM_ADDRESSES: &[u8] = &[
    0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x4F, 0x66, 0x67, 0x39, 0x3A, 0x3B, 0x3C, 0x3D,
];

const CMD_SELECT: u8 = 0x00;
const CMD_WRITE: u8 = 0x01;
const CMD_BLOCK: u8 = 0x03;
const CMD_READ: u8 = 0x81;

const REG_DEVICE_NAME: u16 = 0x1000;
const REG_MICRON_CHECK: u16 = 0x1030;
const REG_CONFIG_TABLE: u16 = 0x1C00;

const REG_COLORS_DIRECT_V1: u16 = 0x8000;
const REG_COLORS_EFFECT_V1: u16 = 0x8010;
const REG_COLORS_DIRECT_V2: u16 = 0x8100;
const REG_COLORS_EFFECT_V2: u16 = 0x8160;

const REG_DIRECT: u16 = 0x8020;
const REG_MODE: u16 = 0x8021;
const REG_SPEED: u16 = 0x8022;
const REG_DIRECTION: u16 = 0x8023;
const REG_APPLY: u16 = 0x80A0;
const REG_SLOT_INDEX: u16 = 0x80F8;
const REG_I2C_ADDRESS: u16 = 0x80F9;

const APPLY_VAL: u8 = 0x01; // Never write 0xAA (save to flash) automatically.

const CHANNEL_DRAM: u8 = 0x8A;
const CHANNEL_DRAM_2: u8 = 0x05;
const CHANNEL_DRAM_3: u8 = 0x0E;

#[derive(Debug, Clone, Copy)]
struct VersionSpec {
    version: &'static str,
    direct_reg: u16,
    effect_reg: u16,
    channel_cfg: usize,
    max_leds: usize,
    check_mode_14: bool,
}

const KNOWN_DRAM_VERSIONS: &[VersionSpec] = &[
    // First generation DRAM (G.Skill Trident Z RGB / Neo / Royal)
    VersionSpec {
        version: "DIMM_LED-0102",
        direct_reg: REG_COLORS_DIRECT_V1,
        effect_reg: REG_COLORS_EFFECT_V1,
        channel_cfg: 0x13,
        max_leds: 5,
        check_mode_14: false,
    },
    // First generation DRAM (TeamGroup T-Force Delta RGB)
    VersionSpec {
        version: "DIMM_LED-0103",
        direct_reg: REG_COLORS_DIRECT_V1,
        effect_reg: REG_COLORS_EFFECT_V1,
        channel_cfg: 0x13,
        max_leds: 5,
        check_mode_14: false,
    },
    // Second generation DRAM (GeIL Super Luce / TeamGroup DDR5 UD5-6000)
    VersionSpec {
        version: "AUDA0-E6K5-0101",
        direct_reg: REG_COLORS_DIRECT_V2,
        effect_reg: REG_COLORS_EFFECT_V2,
        channel_cfg: 0x13,
        max_leds: 10,
        check_mode_14: true,
    },
];

struct HwEffectDef {
    id: &'static str,
    name: &'static str,
    mode: u8,
    colors: u8,
    speed: bool,
    dir: bool,
}

const HW_EFFECTS: &[HwEffectDef] = &[
    HwEffectDef {
        id: "hw:breathing",
        name: "Breathing",
        mode: 2,
        colors: 1,
        speed: true,
        dir: false,
    },
    HwEffectDef {
        id: "hw:breathing_random",
        name: "Breathing (random)",
        mode: 6,
        colors: 0,
        speed: true,
        dir: false,
    },
    HwEffectDef {
        id: "hw:flashing",
        name: "Flashing",
        mode: 3,
        colors: 1,
        speed: true,
        dir: false,
    },
    HwEffectDef {
        id: "hw:spectrum",
        name: "Spectrum Cycle",
        mode: 4,
        colors: 0,
        speed: true,
        dir: false,
    },
    HwEffectDef {
        id: "hw:rainbow",
        name: "Rainbow",
        mode: 5,
        colors: 0,
        speed: true,
        dir: true,
    },
    HwEffectDef {
        id: "hw:chase_fade",
        name: "Chase Fade",
        mode: 7,
        colors: 1,
        speed: true,
        dir: true,
    },
    HwEffectDef {
        id: "hw:chase_fade_random",
        name: "Chase Fade (random)",
        mode: 8,
        colors: 0,
        speed: true,
        dir: true,
    },
    HwEffectDef {
        id: "hw:chase",
        name: "Chase",
        mode: 9,
        colors: 1,
        speed: true,
        dir: true,
    },
    HwEffectDef {
        id: "hw:chase_random",
        name: "Chase (random)",
        mode: 10,
        colors: 0,
        speed: true,
        dir: true,
    },
    HwEffectDef {
        id: "hw:random_flicker",
        name: "Random Flicker",
        mode: 13,
        colors: 0,
        speed: true,
        dir: false,
    },
];

const DOUBLE_FADE_EFFECT: HwEffectDef = HwEffectDef {
    id: "hw:double_fade",
    name: "Double Fade",
    mode: 14,
    colors: 0,
    speed: true,
    dir: false,
};

fn ene_select(bus: &dyn SmbusBus, addr: u8, reg: u16) -> Result<()> {
    bus.write_word_data(addr, CMD_SELECT, reg.swap_bytes())
}

fn ene_read_u8(bus: &dyn SmbusBus, addr: u8, reg: u16) -> Result<u8> {
    ene_select(bus, addr, reg)?;
    bus.read_byte_data(addr, CMD_READ)
}

fn ene_write_u8(bus: &dyn SmbusBus, addr: u8, reg: u16, val: u8) -> Result<()> {
    ene_select(bus, addr, reg)?;
    bus.write_byte_data(addr, CMD_WRITE, val)
}

fn ene_write_block3(
    bus: &dyn SmbusBus,
    addr: u8,
    reg: u16,
    bytes: &[u8],
    block_write_failed: &AtomicBool,
) -> Result<()> {
    ene_select(bus, addr, reg)?;
    if bytes.len() == 1 {
        return bus.write_byte_data(addr, CMD_WRITE, bytes[0]);
    }
    if !block_write_failed.load(Ordering::Relaxed) {
        match bus.write_block_data(addr, CMD_BLOCK, bytes) {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::debug!(
                    bus = %bus.info().path,
                    addr = format_args!("0x{addr:02X}"),
                    "ENE SMBus block write failed ({e}), using byte-write fallback for this bus"
                );
                block_write_failed.store(true, Ordering::Relaxed);
                // Re-select target register before falling back to sequential byte writes.
                ene_select(bus, addr, reg)?;
            }
        }
    }
    // Fallback to sequential single-byte writes (device auto-increments ENE address).
    for &b in bytes {
        bus.write_byte_data(addr, CMD_WRITE, b)?;
    }
    Ok(())
}

fn cstr_trim(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Safe ENE SMBus presence and signature probe (`0xA0..=0xAF == 0x00..=0x0F`, `0x1030 != "Micron"`).
pub fn test_for_ene_controller(bus: &dyn SmbusBus, addr: u8) -> bool {
    let present = bus.read_byte(addr).is_ok() || bus.read_byte_data(addr, 0x00).is_ok();
    if !present {
        return false;
    }
    for i in 0u8..16 {
        match bus.read_byte_data(addr, 0xA0 + i) {
            Ok(v) if v == i => {}
            _ => return false,
        }
    }
    let mut micron_buf = [0u8; 16];
    for (i, slot) in micron_buf.iter_mut().enumerate() {
        let Ok(v) = ene_read_u8(bus, addr, REG_MICRON_CHECK + i as u16) else {
            return false;
        };
        *slot = v;
    }
    if cstr_trim(&micron_buf) == "Micron" {
        tracing::debug!("ENE probe 0x{addr:02X}: Micron DRAM part, skipping");
        return false;
    }
    true
}

/// Detect and initialize ENE SMBus DRAM controllers on `bus`.
pub fn detect(bus: &Arc<dyn SmbusBus>, claimed_addrs: &mut Vec<u8>) -> Vec<Box<dyn DeviceDriver>> {
    let mut out = Vec::new();
    detect_streaming(bus, claimed_addrs, &mut |drv| out.push(drv));
    out
}

/// Detect and initialize ENE SMBus DRAM controllers on `bus`, emitting each DIMM as soon as it is ready.
pub fn detect_streaming(
    bus: &Arc<dyn SmbusBus>,
    claimed_addrs: &mut Vec<u8>,
    on_found: &mut dyn FnMut(Box<dyn DeviceDriver>),
) {
    if !bus.info().is_dram_smbus() {
        return;
    }
    let block_write_failed = Arc::new(AtomicBool::new(false));

    // Remap un-assigned ENE DIMMs sitting at default address 0x77 ONLY if 0x77 passes the ENE
    // signature check (prevents ever writing 0x80F8/0x80F9 to a non-ENE device).
    let mut next_addr_idx = 0usize;
    for slot in 0u8..8 {
        if claimed_addrs.contains(&0x77) || !test_for_ene_controller(bus.as_ref(), 0x77) {
            break;
        }
        while next_addr_idx < ENE_RAM_ADDRESSES.len() {
            let cand = ENE_RAM_ADDRESSES[next_addr_idx];
            if cand != 0x77 && !claimed_addrs.contains(&cand) && bus.read_byte(cand).is_err() {
                break;
            }
            next_addr_idx += 1;
        }
        if next_addr_idx >= ENE_RAM_ADDRESSES.len() {
            break;
        }
        let target = ENE_RAM_ADDRESSES[next_addr_idx];
        tracing::info!("ENE DRAM: remapping slot {slot} from 0x77 -> 0x{target:02X}");
        if ene_write_u8(bus.as_ref(), 0x77, REG_SLOT_INDEX, slot).is_err()
            || ene_write_u8(bus.as_ref(), 0x77, REG_I2C_ADDRESS, target << 1).is_err()
        {
            break;
        }
        next_addr_idx += 1;
        std::thread::sleep(Duration::from_millis(1));
    }

    let detect_t0 = Instant::now();
    let detect_tx0 = bus.tx_count();
    let mut found_count = 0usize;
    for &addr in ENE_RAM_ADDRESSES {
        if claimed_addrs.contains(&addr) {
            continue;
        }
        let addr_t0 = Instant::now();
        let addr_tx0 = bus.tx_count();
        let is_ene = test_for_ene_controller(bus.as_ref(), addr);
        tracing::debug!(
            bus = %bus.info().path,
            addr = format_args!("0x{addr:02X}"),
            is_ene,
            tx = bus.tx_count().saturating_sub(addr_tx0),
            elapsed_ms = addr_t0.elapsed().as_secs_f64() * 1000.0,
            "ENE probe address"
        );
        if !is_ene {
            continue;
        }
        match init_controller(Arc::clone(bus), addr, Arc::clone(&block_write_failed)) {
            Ok(Some(drv)) => {
                claimed_addrs.push(addr);
                found_count += 1;
                on_found(drv);
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(
                    "ENE DRAM init at {}@0x{addr:02X} failed: {e}",
                    bus.info().path
                );
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    tracing::debug!(
        bus = %bus.info().path,
        found = found_count,
        tx = bus.tx_count().saturating_sub(detect_tx0),
        elapsed_ms = detect_t0.elapsed().as_secs_f64() * 1000.0,
        "ene::detect finished"
    );
}

fn init_controller(
    bus: Arc<dyn SmbusBus>,
    addr: u8,
    block_write_failed: Arc<AtomicBool>,
) -> Result<Option<Box<dyn DeviceDriver>>> {
    let init_t0 = Instant::now();
    let init_tx0 = bus.tx_count();
    let mut ver_raw = [0u8; 16];
    for (i, slot) in ver_raw.iter_mut().enumerate() {
        *slot = ene_read_u8(bus.as_ref(), addr, REG_DEVICE_NAME + i as u16)?;
    }
    ver_raw[15] = 0;
    let version = cstr_trim(&ver_raw);
    let Some(spec) = KNOWN_DRAM_VERSIONS.iter().find(|v| v.version == version) else {
        tracing::debug!(
            "ENE controller at 0x{addr:02X} has non-DRAM/unknown version {version:?}, skipping"
        );
        return Ok(None);
    };

    let mut cfg = [0u8; 64];
    for (i, slot) in cfg.iter_mut().enumerate() {
        *slot = ene_read_u8(bus.as_ref(), addr, REG_CONFIG_TABLE + i as u16)?;
    }

    let led_count = usize::from(cfg[0x02]);
    if led_count == 0 || led_count > spec.max_leds {
        tracing::warn!(
            "ENE DRAM at 0x{addr:02X} ({version}) reported implausible led_count={led_count} (max {}), skipping",
            spec.max_leds
        );
        return Ok(None);
    }

    let supports_mode_14 = spec.check_mode_14
        && (0..8).any(|z| cfg.get(spec.channel_cfg + z).copied() == Some(CHANNEL_DRAM_3));

    // Check channel table contains DRAM (or keep it informative in name).
    let has_dram_channel = (0..8).any(|z| {
        matches!(
            cfg.get(spec.channel_cfg + z).copied(),
            Some(CHANNEL_DRAM | CHANNEL_DRAM_2 | CHANNEL_DRAM_3)
        )
    });
    tracing::info!(
        "detected ENE DRAM at {}@0x{addr:02X}: version={version} leds={led_count} dram_ch={has_dram_channel} mode14={supports_mode_14}",
        bus.info().path
    );
    tracing::debug!(
        bus = %bus.info().path,
        addr = format_args!("0x{addr:02X}"),
        tx = bus.tx_count().saturating_sub(init_tx0),
        elapsed_ms = init_t0.elapsed().as_secs_f64() * 1000.0,
        "ENE init_controller finished"
    );

    let mut hardware_effects: Vec<EffectDescriptor> = HW_EFFECTS
        .iter()
        .map(|e| EffectDescriptor {
            id: e.id.to_owned(),
            name: e.name.to_owned(),
            color_count: e.colors,
            uses_speed: e.speed,
        })
        .collect();
    if supports_mode_14 {
        hardware_effects.push(EffectDescriptor {
            id: DOUBLE_FADE_EFFECT.id.to_owned(),
            name: DOUBLE_FADE_EFFECT.name.to_owned(),
            color_count: DOUBLE_FADE_EFFECT.colors,
            uses_speed: DOUBLE_FADE_EFFECT.speed,
        });
    }

    let info = DeviceInfo {
        id: DeviceId::new(ENE_PLUGIN_ID, &format!("{}/0x{addr:02x}", bus.info().path)),
        name: format!("ENE Aura DRAM ({version}) @ 0x{addr:02X}"),
        vendor: "ENE".into(),
        plugin_id: ENE_PLUGIN_ID.into(),
        zones: vec![ZoneInfo {
            id: "dram".into(),
            name: "DRAM".into(),
            led_count: led_count as u32,
            kind: ZoneKind::Linear,
            hardware_effects,
            animation_upload: None,
        }],
        fans: Vec::new(),
        sensors: Vec::new(),
        displays: Vec::new(),
        settings: Vec::new(),
        max_fps: 15,
    };

    Ok(Some(Box::new(EneDramDriver {
        info,
        bus,
        addr,
        spec: *spec,
        led_count,
        supports_mode_14,
        block_write_failed,
        direct: false,
        last_direct: vec![None; led_count],
        last_hw: None,
    })))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HwApplyCache {
    mode: u8,
    speed: u8,
    direction: u8,
    colors: Option<Vec<Rgb>>,
}

pub struct EneDramDriver {
    info: DeviceInfo,
    bus: Arc<dyn SmbusBus>,
    addr: u8,
    spec: VersionSpec,
    led_count: usize,
    supports_mode_14: bool,
    block_write_failed: Arc<AtomicBool>,
    direct: bool,
    last_direct: Vec<Option<Rgb>>,
    last_hw: Option<HwApplyCache>,
}

impl EneDramDriver {
    fn set_direct(&mut self, on: bool) -> Result<()> {
        ene_write_u8(self.bus.as_ref(), self.addr, REG_DIRECT, u8::from(on))?;
        ene_write_u8(self.bus.as_ref(), self.addr, REG_APPLY, APPLY_VAL)?;
        self.direct = on;
        self.last_direct.fill(None);
        if on {
            self.last_hw = None;
        }
        Ok(())
    }

    fn apply_hw(
        &mut self,
        mode: u8,
        speed: u8,
        direction: u8,
        colors: Option<Vec<Rgb>>,
    ) -> Result<()> {
        let next = HwApplyCache {
            mode,
            speed,
            direction,
            colors,
        };
        if !self.direct && self.last_hw.as_ref() == Some(&next) {
            return Ok(());
        }
        if self.direct {
            self.set_direct(false)?;
        }
        if let Some(cols) = &next.colors {
            for (n, c) in cols.iter().take(self.led_count).enumerate() {
                // ENE wire order is R, B, G.
                ene_write_block3(
                    self.bus.as_ref(),
                    self.addr,
                    self.spec.effect_reg + (3 * n) as u16,
                    &[c.r, c.b, c.g],
                    &self.block_write_failed,
                )?;
            }
            ene_write_u8(self.bus.as_ref(), self.addr, REG_APPLY, APPLY_VAL)?;
        }
        ene_write_u8(self.bus.as_ref(), self.addr, REG_MODE, next.mode)?;
        ene_write_u8(self.bus.as_ref(), self.addr, REG_SPEED, next.speed)?;
        ene_write_u8(self.bus.as_ref(), self.addr, REG_DIRECTION, next.direction)?;
        ene_write_u8(self.bus.as_ref(), self.addr, REG_APPLY, APPLY_VAL)?;
        self.last_hw = Some(next);
        Ok(())
    }
}

fn ene_speed(speed: u8) -> u8 {
    // 0..=100 -> 4 (slowest) ..= 0 (fastest)
    4u8.saturating_sub((speed.min(100) / 20).min(4))
}

fn scale_rgb(c: Rgb, brightness: u8) -> Rgb {
    let k = u16::from(brightness.min(100));
    Rgb::new(
        ((u16::from(c.r) * k) / 100) as u8,
        ((u16::from(c.g) * k) / 100) as u8,
        ((u16::from(c.b) * k) / 100) as u8,
    )
}

impl DeviceDriver for EneDramDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn apply_hardware_mode(&mut self, zone: &str, mode: &LightingMode) -> Result<bool> {
        let t0 = Instant::now();
        let tx0 = self.bus.tx_count();
        if zone != "dram" {
            return Err(Error::NotFound(format!("zone {zone:?}")));
        }
        let res = match mode {
            LightingMode::Off => {
                self.apply_hw(0, 0, 0, None)?;
                Ok(true)
            }
            LightingMode::Static { color } => {
                let cols = vec![*color; self.led_count];
                self.apply_hw(1, 0, 0, Some(cols))?;
                Ok(true)
            }
            LightingMode::Effect { effect, params } => {
                let def = HW_EFFECTS.iter().find(|e| e.id == effect).or_else(|| {
                    (self.supports_mode_14 && effect == DOUBLE_FADE_EFFECT.id)
                        .then_some(&DOUBLE_FADE_EFFECT)
                });
                let Some(def) = def else {
                    return Ok(false);
                };
                let cols = (def.colors > 0).then(|| {
                    let palette = if params.colors.is_empty() {
                        vec![Rgb::new(255, 0, 0)]
                    } else {
                        params.colors.clone()
                    };
                    (0..self.led_count)
                        .map(|i| scale_rgb(palette[i % palette.len()], params.brightness))
                        .collect::<Vec<_>>()
                });
                let speed = if def.speed {
                    ene_speed(params.speed)
                } else {
                    0
                };
                let dir = if def.dir && params.reverse { 1 } else { 0 };
                self.apply_hw(def.mode, speed, dir, cols)?;
                Ok(true)
            }
            LightingMode::Direct { .. } => Ok(false),
        };
        tracing::debug!(
            addr = format_args!("0x{:02X}", self.addr),
            tx = self.bus.tx_count().saturating_sub(tx0),
            elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0,
            "ENE apply_hardware_mode"
        );
        res
    }

    fn render(&mut self, frame: &LightingFrame) -> Result<()> {
        let t0 = Instant::now();
        let tx0 = self.bus.tx_count();
        let Some(colors) = frame.zones.get("dram") else {
            return Ok(());
        };
        if colors.len() != self.led_count {
            return Err(Error::InvalidArgument(format!(
                "ENE DRAM expects {} LEDs, got {}",
                self.led_count,
                colors.len()
            )));
        }
        if !self.direct {
            self.set_direct(true)?;
        }
        for (n, &c) in colors.iter().enumerate() {
            if self.last_direct[n] != Some(c) {
                ene_write_block3(
                    self.bus.as_ref(),
                    self.addr,
                    self.spec.direct_reg + (3 * n) as u16,
                    &[c.r, c.b, c.g],
                    &self.block_write_failed,
                )?;
                self.last_direct[n] = Some(c);
            }
        }
        tracing::debug!(
            addr = format_args!("0x{:02X}", self.addr),
            tx = self.bus.tx_count().saturating_sub(tx0),
            elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0,
            "ENE render"
        );
        Ok(())
    }

    fn shutdown(&mut self) {
        if self.direct {
            let _ = self.set_direct(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zerorgb_transport::{SmbusBusInfo, SmbusSlave, VirtualSmbusBus};

    struct FakeEneDram {
        addr: u8,
        cur_reg: u16,
        regs: HashMap<u16, u8>,
    }

    impl FakeEneDram {
        fn new(addr: u8, version: &str, leds: u8) -> Self {
            let mut regs = HashMap::new();
            for (i, b) in version.as_bytes().iter().enumerate() {
                regs.insert(REG_DEVICE_NAME + i as u16, *b);
            }
            regs.insert(REG_DEVICE_NAME + version.len() as u16, 0);
            regs.insert(REG_CONFIG_TABLE + 0x02, leds);
            regs.insert(REG_CONFIG_TABLE + 0x13, CHANNEL_DRAM);
            Self {
                addr,
                cur_reg: 0,
                regs,
            }
        }
    }

    impl SmbusSlave for FakeEneDram {
        fn read_byte(&mut self, addr: u8) -> Result<u8> {
            if addr == self.addr {
                Ok(0)
            } else {
                Err(Error::Transport("nak".into()))
            }
        }
        fn read_byte_data(&mut self, addr: u8, cmd: u8) -> Result<u8> {
            if addr != self.addr {
                return Err(Error::Transport("nak".into()));
            }
            if (0xA0..=0xAF).contains(&cmd) {
                return Ok(cmd - 0xA0);
            }
            if cmd == CMD_READ {
                return Ok(self.regs.get(&self.cur_reg).copied().unwrap_or(0));
            }
            Ok(0)
        }
        fn write_word_data(&mut self, addr: u8, cmd: u8, val: u16) -> Result<()> {
            if addr == self.addr && cmd == CMD_SELECT {
                self.cur_reg = val.swap_bytes();
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }
        fn write_byte_data(&mut self, addr: u8, cmd: u8, val: u8) -> Result<()> {
            if addr == self.addr && cmd == CMD_WRITE {
                self.regs.insert(self.cur_reg, val);
                self.cur_reg = self.cur_reg.wrapping_add(1);
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }
        fn write_block_data(&mut self, addr: u8, cmd: u8, data: &[u8]) -> Result<()> {
            if addr == self.addr && cmd == CMD_BLOCK {
                for &b in data {
                    self.regs.insert(self.cur_reg, b);
                    self.cur_reg = self.cur_reg.wrapping_add(1);
                }
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }
    }

    fn amd_bus_info() -> SmbusBusInfo {
        SmbusBusInfo {
            path: "virtual:piix4_0".into(),
            adapter: "virtual".into(),
            controller: "PIIX4".into(),
            port: 0,
            io_base: 0x0B00,
            vendor_id: 0x1022,
            product_id: 0x790B,
            subsystem_vendor_id: 0x1043,
            subsystem_product_id: 0x8877,
            name: "Virtual PIIX4".into(),
        }
    }

    #[test]
    fn detects_auda0_and_sets_static_and_direct_rbg_order() {
        let bus: Arc<dyn SmbusBus> = VirtualSmbusBus::new(
            amd_bus_info(),
            Box::new(FakeEneDram::new(0x71, "AUDA0-E6K5-0101", 8)),
        );
        let mut claimed = Vec::new();
        let mut drivers = detect(&bus, &mut claimed);
        assert_eq!(drivers.len(), 1);
        assert_eq!(claimed, vec![0x71]);
        assert_eq!(drivers[0].info().zones[0].led_count, 8);

        assert!(drivers[0]
            .apply_hardware_mode(
                "dram",
                &LightingMode::Static {
                    color: Rgb::new(10, 20, 30)
                }
            )
            .unwrap());
        // Verify R, B, G wire order in v2 effect register 0x8160.
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_EFFECT_V2).unwrap(),
            10
        );
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_EFFECT_V2 + 1).unwrap(),
            30
        );
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_EFFECT_V2 + 2).unwrap(),
            20
        );
        assert_eq!(ene_read_u8(bus.as_ref(), 0x71, REG_MODE).unwrap(), 1);
        assert_eq!(ene_read_u8(bus.as_ref(), 0x71, REG_DIRECT).unwrap(), 0);

        let mut frame = LightingFrame::default();
        frame
            .zones
            .insert("dram".into(), vec![Rgb::new(1, 2, 3); 8]);
        drivers[0].render(&frame).unwrap();
        assert_eq!(ene_read_u8(bus.as_ref(), 0x71, REG_DIRECT).unwrap(), 1);
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_DIRECT_V2).unwrap(),
            1
        );
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_DIRECT_V2 + 1).unwrap(),
            3
        );
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_DIRECT_V2 + 2).unwrap(),
            2
        );

        drivers[0].shutdown();
        assert_eq!(ene_read_u8(bus.as_ref(), 0x71, REG_DIRECT).unwrap(), 0);
    }

    struct BlockFailEneDram {
        inner: FakeEneDram,
        block_attempts: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl SmbusSlave for BlockFailEneDram {
        fn read_byte(&mut self, addr: u8) -> Result<u8> {
            self.inner.read_byte(addr)
        }
        fn read_byte_data(&mut self, addr: u8, cmd: u8) -> Result<u8> {
            self.inner.read_byte_data(addr, cmd)
        }
        fn write_word_data(&mut self, addr: u8, cmd: u8, val: u16) -> Result<()> {
            self.inner.write_word_data(addr, cmd, val)
        }
        fn write_byte_data(&mut self, addr: u8, cmd: u8, val: u8) -> Result<()> {
            self.inner.write_byte_data(addr, cmd, val)
        }
        fn write_block_data(&mut self, _addr: u8, _cmd: u8, _data: &[u8]) -> Result<()> {
            self.block_attempts.fetch_add(1, Ordering::Relaxed);
            Err(Error::Transport("block write unsupported".into()))
        }
    }

    #[test]
    fn block_write_fallback_is_remembered_per_bus() {
        let block_attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slave = BlockFailEneDram {
            inner: FakeEneDram::new(0x71, "AUDA0-E6K5-0101", 8),
            block_attempts: Arc::clone(&block_attempts),
        };
        let bus: Arc<dyn SmbusBus> = VirtualSmbusBus::new(amd_bus_info(), Box::new(slave));
        let mut claimed = Vec::new();
        let mut drivers = detect(&bus, &mut claimed);
        assert_eq!(drivers.len(), 1);

        // First apply: LED 0 tries block write once, fails, and switches bus to byte fallback.
        drivers[0]
            .apply_hardware_mode(
                "dram",
                &LightingMode::Static {
                    color: Rgb::new(10, 20, 30),
                },
            )
            .unwrap();
        assert_eq!(block_attempts.load(Ordering::Relaxed), 1);
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_EFFECT_V2).unwrap(),
            10
        );
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_EFFECT_V2 + 1).unwrap(),
            30
        );
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_EFFECT_V2 + 2).unwrap(),
            20
        );

        // Second apply with a different color must NOT retry block_write_data.
        drivers[0]
            .apply_hardware_mode(
                "dram",
                &LightingMode::Static {
                    color: Rgb::new(40, 50, 60),
                },
            )
            .unwrap();
        assert_eq!(block_attempts.load(Ordering::Relaxed), 1);
        assert_eq!(
            ene_read_u8(bus.as_ref(), 0x71, REG_COLORS_EFFECT_V2 + 21).unwrap(),
            40
        );
    }

    #[test]
    fn redundant_static_and_mode_writes_are_skipped() {
        let bus: Arc<dyn SmbusBus> = VirtualSmbusBus::new(
            amd_bus_info(),
            Box::new(FakeEneDram::new(0x71, "AUDA0-E6K5-0101", 8)),
        );
        let mut claimed = Vec::new();
        let mut drivers = detect(&bus, &mut claimed);
        assert_eq!(drivers.len(), 1);

        let before_first = bus.tx_count();
        drivers[0]
            .apply_hardware_mode(
                "dram",
                &LightingMode::Static {
                    color: Rgb::new(255, 0, 0),
                },
            )
            .unwrap();
        assert!(bus.tx_count() > before_first);

        // Identical static apply must emit zero SMBus operations.
        let before_repeat = bus.tx_count();
        drivers[0]
            .apply_hardware_mode(
                "dram",
                &LightingMode::Static {
                    color: Rgb::new(255, 0, 0),
                },
            )
            .unwrap();
        assert_eq!(bus.tx_count(), before_repeat);

        // Switching to Direct clears the hw cache, so returning to the same static color re-applies.
        let mut frame = LightingFrame::default();
        frame
            .zones
            .insert("dram".into(), vec![Rgb::new(1, 2, 3); 8]);
        drivers[0].render(&frame).unwrap();
        let before_reapply = bus.tx_count();
        drivers[0]
            .apply_hardware_mode(
                "dram",
                &LightingMode::Static {
                    color: Rgb::new(255, 0, 0),
                },
            )
            .unwrap();
        assert!(bus.tx_count() > before_reapply);
        assert_eq!(ene_read_u8(bus.as_ref(), 0x71, REG_DIRECT).unwrap(), 0);
    }
}
