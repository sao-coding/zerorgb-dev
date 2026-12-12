//! Kingston Fury DDR4/DDR5 DRAM RGB driver and safe detector.
//!
//! Ported from OpenRGB `Controllers/KingstonFuryDRAMController/`
//! (`KingstonFuryDRAMControllerDetect.cpp`, `KingstonFuryDRAMController.cpp`,
//! `RGBController_KingstonFuryDRAM.cpp`), SPDX-License-Identifier: GPL-2.0-or-later,
//! Geofrey Mon / Milan Cermak. Adapted for `zerorgb` (AGPL-3.0-or-later).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use zerorgb_core::lighting::{EffectDescriptor, LightingMode};
use zerorgb_core::{
    DeviceDriver, DeviceId, DeviceInfo, Error, LightingFrame, Result, Rgb, ZoneInfo, ZoneKind,
};
use zerorgb_transport::{SmbiosDimmInfo, SmbusBus};

use super::SpdSlotInfo;

pub const KINGSTON_PLUGIN_ID: &str = "ram.kingston_fury";

const BASE_ADDR_DDR4: u8 = 0x58;
const BASE_ADDR_DDR5: u8 = 0x60;
const FURY_DELAY: Duration = Duration::from_millis(10);

const LEDS_PER_DIMM_DDR4: u32 = 10;
const LEDS_PER_DIMM_DDR5: u32 = 12;

const REG_MODEL: u8 = 0x06;
const REG_APPLY: u8 = 0x08;
const REG_MODE: u8 = 0x09;
const REG_INDEX: u8 = 0x0B;
const REG_DIRECTION: u8 = 0x0C;
const REG_DELAY: u8 = 0x0D;
const REG_SPEED: u8 = 0x0E;
const REG_BRIGHTNESS: u8 = 0x20;
const REG_NUM_SLOTS: u8 = 0x27;
const REG_NUM_COLORS: u8 = 0x30;
const REG_MODE_BASE_RED: u8 = 0x31;
const REG_MODE_BASE_GREEN: u8 = 0x32;
const REG_MODE_BASE_BLUE: u8 = 0x33;
const REG_BASE_RED: u8 = 0x50;
const REG_BASE_GREEN: u8 = 0x51;
const REG_BASE_BLUE: u8 = 0x52;

const BEGIN_TRANSFER: u8 = 0x53;
const END_TRANSFER: u8 = 0x44;

const MODE_STATIC: u8 = 0x00;
const MODE_RAINBOW: u8 = 0x01;
const MODE_BREATH: u8 = 0x03;
const MODE_FLAME: u8 = 0x09;
const MODE_TWILIGHT: u8 = 0x0A;
const MODE_PRISM: u8 = 0x11;
const MODE_DIRECT: u8 = 0x10;

const DIR_BOTTOM_TO_TOP: u8 = 0x01;
const DIR_TOP_TO_BOTTOM: u8 = 0x02;

struct FuryHwDef {
    id: &'static str,
    name: &'static str,
    mode: u8,
    colors: u8,
    speed: bool,
    dir: bool,
}

const HW_EFFECTS: &[FuryHwDef] = &[
    FuryHwDef {
        id: "hw:rainbow",
        name: "Rainbow",
        mode: MODE_RAINBOW,
        colors: 0,
        speed: true,
        dir: true,
    },
    FuryHwDef {
        id: "hw:breath",
        name: "Breath",
        mode: MODE_BREATH,
        colors: 1,
        speed: true,
        dir: false,
    },
    FuryHwDef {
        id: "hw:flame",
        name: "Flame",
        mode: MODE_FLAME,
        colors: 0,
        speed: true,
        dir: true,
    },
    FuryHwDef {
        id: "hw:twilight",
        name: "Twilight",
        mode: MODE_TWILIGHT,
        colors: 0,
        speed: true,
        dir: false,
    },
    FuryHwDef {
        id: "hw:prism",
        name: "Prism",
        mode: MODE_PRISM,
        colors: 0,
        speed: true,
        dir: false,
    },
];

fn valid_ddr4_model(code: u8) -> bool {
    matches!(code, 0x21 | 0x23)
}

fn valid_ddr5_model(code: u8) -> bool {
    matches!(code, 0x10 | 0x11 | 0x12 | 0x15)
}

fn test_fury_signature(bus: &dyn SmbusBus, slot_addr: u8, is_ddr5: bool) -> Option<bool> {
    // Read-only ACK check before issuing BEGIN_TRANSFER write.
    if bus.read_byte(slot_addr).is_err() {
        return None;
    }
    if bus
        .write_byte_data(slot_addr, REG_APPLY, BEGIN_TRANSFER)
        .is_err()
    {
        return None;
    }
    std::thread::sleep(FURY_DELAY);

    let mut pass = true;
    for (i, &expected) in b"FURY".iter().enumerate() {
        let mut word = None;
        for _ in 0..3 {
            if let Ok(w) = bus.read_word_data(slot_addr, (i + 1) as u8) {
                if w != 0xFFFF {
                    word = Some(w);
                    break;
                }
            }
            std::thread::sleep(FURY_DELAY);
        }
        let Some(w) = word else {
            pass = false;
            break;
        };
        if ((w >> 8) as u8) != expected {
            pass = false;
            break;
        }
    }

    if pass {
        if let Ok(w) = bus.read_word_data(slot_addr, REG_MODEL) {
            let model = (w >> 8) as u8;
            pass = if is_ddr5 {
                valid_ddr5_model(model)
            } else {
                valid_ddr4_model(model)
            };
        } else {
            pass = false;
        }
    }

    let _ = bus.write_byte_data(slot_addr, REG_APPLY, END_TRANSFER);
    std::thread::sleep(FURY_DELAY);
    Some(pass)
}

/// Detect Kingston Fury DDR4/DDR5 DRAM controllers. Gated on SMBIOS reporting Kingston/HyperX so
/// non-Kingston systems never receive `BEGIN_TRANSFER` writes on `0x58..=0x67`.
pub fn detect(
    bus: &Arc<dyn SmbusBus>,
    smbios: &[SmbiosDimmInfo],
    spd_slots: &[SpdSlotInfo],
    claimed_addrs: &mut Vec<u8>,
) -> Vec<Box<dyn DeviceDriver>> {
    let mut out: Vec<Box<dyn DeviceDriver>> = Vec::new();
    if !bus.info().is_dram_smbus() {
        return out;
    }
    let has_kingston = smbios.iter().any(|d| {
        let m = d.manufacturer.to_ascii_lowercase();
        m.contains("kingston") || m.contains("hyperx")
    });
    if !has_kingston {
        return out;
    }

    let has_ddr5 = smbios.iter().any(|d| d.memory_type == 0x22)
        || spd_slots.iter().any(|s| s.memory_type == Some(18));
    let has_ddr4 = smbios.iter().any(|d| d.memory_type == 0x1A)
        || spd_slots.iter().any(|s| s.memory_type == Some(12));

    let slot_indices: Vec<u8> = if !spd_slots.is_empty() {
        spd_slots.iter().map(|s| s.slot_index).collect()
    } else {
        (0..8).collect()
    };

    for (is_ddr5, base_addr, label) in [
        (false, BASE_ADDR_DDR4, "Kingston Fury DDR4 DRAM"),
        (true, BASE_ADDR_DDR5, "Kingston Fury DDR5 DRAM"),
    ] {
        if (is_ddr5 && !has_ddr5) || (!is_ddr5 && !has_ddr4) {
            continue;
        }
        let mut found_slots = Vec::new();
        for &slot in &slot_indices {
            let addr = base_addr + slot;
            if claimed_addrs.contains(&addr) {
                continue;
            }
            for _retry in 0..3 {
                match test_fury_signature(bus.as_ref(), addr, is_ddr5) {
                    Some(true) => {
                        claimed_addrs.push(addr);
                        found_slots.push(slot);
                        break;
                    }
                    Some(false) => break,
                    None => std::thread::sleep(FURY_DELAY),
                }
            }
        }
        if !found_slots.is_empty() {
            out.push(Box::new(KingstonFuryDriver::new(
                Arc::clone(bus),
                base_addr,
                found_slots,
                label,
            )));
        }
    }
    out
}

pub struct KingstonFuryDriver {
    info: DeviceInfo,
    bus: Arc<dyn SmbusBus>,
    base_addr: u8,
    slots: Vec<u8>,
    leds_per_dimm: u32,
    reg_cache: Vec<HashMap<u8, u8>>,
    active_mode: Option<u8>,
}

impl KingstonFuryDriver {
    fn new(bus: Arc<dyn SmbusBus>, base_addr: u8, slots: Vec<u8>, name: &str) -> Self {
        let leds_per_dimm = if base_addr == BASE_ADDR_DDR4 {
            LEDS_PER_DIMM_DDR4
        } else {
            LEDS_PER_DIMM_DDR5
        };
        let hardware_effects: Vec<EffectDescriptor> = HW_EFFECTS
            .iter()
            .map(|e| EffectDescriptor {
                id: e.id.to_owned(),
                name: e.name.to_owned(),
                color_count: e.colors,
                uses_speed: e.speed,
            })
            .collect();
        let zones = slots
            .iter()
            .enumerate()
            .map(|(i, _)| ZoneInfo {
                id: format!("slot{}", i + 1),
                name: format!("Fury Slot {}", i + 1),
                led_count: leds_per_dimm,
                kind: ZoneKind::Linear,
                hardware_effects: hardware_effects.clone(),
                animation_upload: None,
            })
            .collect();
        let reg_cache = vec![HashMap::new(); slots.len()];
        let info = DeviceInfo {
            id: DeviceId::new(
                KINGSTON_PLUGIN_ID,
                &format!("{}/0x{base_addr:02x}", bus.info().path),
            ),
            name: name.to_owned(),
            vendor: "Kingston".into(),
            plugin_id: KINGSTON_PLUGIN_ID.into(),
            zones,
            fans: Vec::new(),
            sensors: Vec::new(),
            displays: Vec::new(),
            settings: Vec::new(),
            max_fps: 15,
        };
        Self {
            info,
            bus,
            base_addr,
            slots,
            leds_per_dimm,
            reg_cache,
            active_mode: None,
        }
    }

    fn smbus_write(&self, slot_idx: usize, reg: u8, val: u8) -> Result<()> {
        let addr = self.base_addr + self.slots[slot_idx];
        let mut last_err = None;
        for retry in 1..=5u32 {
            match self.bus.write_byte_data(addr, reg, val) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(FURY_DELAY * (3 * retry));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| Error::Transport("Kingston Fury SMBus write failed".into())))
    }

    fn cached_write(&mut self, slot_idx: usize, reg: u8, val: u8) -> Result<bool> {
        if self.reg_cache[slot_idx].get(&reg).copied() == Some(val) {
            return Ok(false);
        }
        self.smbus_write(slot_idx, reg, val)?;
        self.reg_cache[slot_idx].insert(reg, val);
        Ok(true)
    }

    fn set_register_all(&mut self, reg: u8, val: u8) -> Result<()> {
        let mut wrote = false;
        for idx in 0..self.slots.len() {
            wrote |= self.cached_write(idx, reg, val)?;
        }
        if wrote {
            std::thread::sleep(FURY_DELAY);
        }
        Ok(())
    }

    fn send_begin(&self) -> Result<()> {
        for idx in 0..self.slots.len() {
            self.smbus_write(idx, REG_APPLY, BEGIN_TRANSFER)?;
        }
        std::thread::sleep(FURY_DELAY);
        Ok(())
    }

    fn send_apply(&self) -> Result<()> {
        for idx in 0..self.slots.len() {
            self.smbus_write(idx, REG_APPLY, END_TRANSFER)?;
        }
        std::thread::sleep(FURY_DELAY);
        Ok(())
    }

    fn send_preamble(&self) -> Result<()> {
        self.send_begin()?;
        for idx in 0..self.slots.len() {
            self.smbus_write(idx, REG_INDEX, 0)?;
        }
        std::thread::sleep(FURY_DELAY);
        self.send_apply()
    }

    fn ensure_mode(&mut self, mode: u8) -> Result<()> {
        if self.active_mode != Some(mode) {
            self.send_preamble()?;
            self.active_mode = Some(mode);
        }
        Ok(())
    }
}

impl DeviceDriver for KingstonFuryDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn apply_hardware_mode(&mut self, _zone: &str, mode: &LightingMode) -> Result<bool> {
        match mode {
            LightingMode::Off => {
                self.ensure_mode(MODE_STATIC)?;
                self.send_begin()?;
                self.set_register_all(REG_MODE, MODE_STATIC)?;
                self.set_register_all(REG_BRIGHTNESS, 0)?;
                self.set_register_all(REG_NUM_SLOTS, self.slots.len().min(4) as u8)?;
                self.send_apply()?;
                Ok(true)
            }
            LightingMode::Static { color } => {
                self.ensure_mode(MODE_STATIC)?;
                self.send_begin()?;
                self.set_register_all(REG_MODE, MODE_STATIC)?;
                self.set_register_all(REG_DIRECTION, DIR_BOTTOM_TO_TOP)?;
                self.set_register_all(REG_DELAY, 0)?;
                self.set_register_all(REG_SPEED, 0)?;
                self.set_register_all(REG_NUM_COLORS, 1)?;
                self.set_register_all(REG_MODE_BASE_RED, color.r)?;
                self.set_register_all(REG_MODE_BASE_GREEN, color.g)?;
                self.set_register_all(REG_MODE_BASE_BLUE, color.b)?;
                self.set_register_all(REG_BRIGHTNESS, 100)?;
                self.set_register_all(REG_NUM_SLOTS, self.slots.len().min(4) as u8)?;
                self.send_apply()?;
                Ok(true)
            }
            LightingMode::Effect { effect, params } => {
                let Some(def) = HW_EFFECTS.iter().find(|e| e.id == effect) else {
                    return Ok(false);
                };
                self.ensure_mode(def.mode)?;
                self.send_begin()?;
                self.set_register_all(REG_MODE, def.mode)?;
                if def.dir {
                    let d = if params.reverse {
                        DIR_TOP_TO_BOTTOM
                    } else {
                        DIR_BOTTOM_TO_TOP
                    };
                    self.set_register_all(REG_DIRECTION, d)?;
                }
                if def.speed {
                    let speed = ((100u16.saturating_sub(u16::from(params.speed.min(100)))) * 60
                        / 100) as u8;
                    self.set_register_all(REG_SPEED, speed)?;
                }
                if def.colors > 0 {
                    let c = params
                        .colors
                        .first()
                        .copied()
                        .unwrap_or(Rgb::new(255, 0, 0));
                    self.set_register_all(REG_NUM_COLORS, 1)?;
                    self.set_register_all(REG_MODE_BASE_RED, c.r)?;
                    self.set_register_all(REG_MODE_BASE_GREEN, c.g)?;
                    self.set_register_all(REG_MODE_BASE_BLUE, c.b)?;
                }
                self.set_register_all(REG_BRIGHTNESS, params.brightness.min(100))?;
                self.set_register_all(REG_NUM_SLOTS, self.slots.len().min(4) as u8)?;
                self.send_apply()?;
                Ok(true)
            }
            LightingMode::Direct { .. } => Ok(false),
        }
    }

    fn render(&mut self, frame: &LightingFrame) -> Result<()> {
        self.ensure_mode(MODE_DIRECT)?;
        self.send_begin()?;
        self.set_register_all(REG_MODE, MODE_DIRECT)?;
        for (slot_idx, zone) in self.info.zones.clone().iter().enumerate() {
            let Some(colors) = frame.zones.get(&zone.id) else {
                continue;
            };
            if colors.len() != self.leds_per_dimm as usize {
                return Err(Error::InvalidArgument(format!(
                    "Kingston Fury zone {} expects {} LEDs, got {}",
                    zone.id,
                    self.leds_per_dimm,
                    colors.len()
                )));
            }
            for (led_idx, c) in colors.iter().enumerate() {
                let off = (3 * led_idx) as u8;
                let _ = self.cached_write(slot_idx, REG_BASE_RED + off, c.r)?;
                let _ = self.cached_write(slot_idx, REG_BASE_BLUE + off, c.b)?;
                let _ = self.cached_write(slot_idx, REG_BASE_GREEN + off, c.g)?;
            }
        }
        self.set_register_all(REG_BRIGHTNESS, 100)?;
        self.set_register_all(REG_NUM_SLOTS, self.slots.len().min(4) as u8)?;
        self.send_apply()
    }
}
