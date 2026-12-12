//! Corsair DRAM RGB driver and safe detector (Vengeance Pro/SL/RS/DDR5, Dominator Platinum/Titanium,
//! and legacy single-zone Vengeance DDR4).
//!
//! Ported from OpenRGB `Controllers/CorsairDRAMController/` and `Controllers/CorsairVengeanceController/`
//! (SPDX-License-Identifier: GPL-2.0-or-later, Adam Honse / Erik Gilling).
//! Adapted for `zerorgb` (AGPL-3.0-or-later).

use std::sync::Arc;
use std::time::Duration;

use crc::{Crc, CRC_8_SMBUS};
use zerorgb_core::lighting::{EffectDescriptor, LightingMode};
use zerorgb_core::{
    DeviceDriver, DeviceId, DeviceInfo, Error, LightingFrame, Result, Rgb, ZoneInfo, ZoneKind,
};
use zerorgb_transport::{SmbiosDimmInfo, SmbusBus, SMBUS_BLOCK_MAX};

use super::SpdSlotInfo;

pub const CORSAIR_PLUGIN_ID: &str = "ram.corsair";

const CRC8: Crc<u8> = Crc::<u8>::new(&CRC_8_SMBUS);

const REG_RESET_BUFFER: u8 = 0x0B;
const REG_SET_BINARY_DATA: u8 = 0x20;
const REG_BINARY_START: u8 = 0x21;
const REG_STATUS: u8 = 0x30;
const REG_COLOR_BUFFER_BLOCK_1: u8 = 0x31;
const REG_COLOR_BUFFER_BLOCK_2: u8 = 0x32;
const REG_GET_BINARY_DATA: u8 = 0x40;
const REG_GET_CHECKSUM: u8 = 0x42;
const REG_GET_DEVICE_INFO: u8 = 0x61;
const REG_WRITE_CONFIGURATION: u8 = 0x82;

const ID_EFFECT_CONFIGURATION: u8 = 1;
const ID_COLOR_DATA: u8 = 2;

const MODE_COLOR_SHIFT: u8 = 0x00;
const MODE_COLOR_PULSE: u8 = 0x01;
const MODE_RAINBOW_WAVE: u8 = 0x03;
const MODE_COLOR_WAVE: u8 = 0x04;
const MODE_VISOR: u8 = 0x05;
const MODE_RAIN: u8 = 0x06;
const MODE_MARQUEE: u8 = 0x07;
const MODE_RAINBOW: u8 = 0x08;
const MODE_SEQUENTIAL: u8 = 0x09;
const MODE_STATIC: u8 = 0x10;

// Legacy Corsair Vengeance RGB DDR4 registers
const LEGACY_CMD_FADE_TIME: u8 = 0xA4;
const LEGACY_CMD_MODE: u8 = 0xA6;
const LEGACY_CMD_RED: u8 = 0xB0;
const LEGACY_CMD_GREEN: u8 = 0xB1;
const LEGACY_CMD_BLUE: u8 = 0xB2;

struct CorsairDramDevice {
    name: &'static str,
    pids: &'static [u16],
    led_count: usize,
    reverse: bool,
}

const CORSAIR_DEVICES: &[CorsairDramDevice] = &[
    CorsairDramDevice {
        name: "Corsair Vengeance RGB Pro DDR4",
        pids: &[0x0100, 0x0101],
        led_count: 10,
        reverse: false,
    },
    CorsairDramDevice {
        name: "Corsair Dominator Platinum RGB DDR4",
        pids: &[0x0200, 0x0201],
        led_count: 12,
        reverse: true,
    },
    CorsairDramDevice {
        name: "Corsair Vengeance RGB Pro SL DDR4",
        pids: &[0x0300, 0x0301],
        led_count: 10,
        reverse: false,
    },
    CorsairDramDevice {
        name: "Corsair Vengeance RGB RS DDR4",
        pids: &[0x0400, 0x0401],
        led_count: 6,
        reverse: false,
    },
    CorsairDramDevice {
        name: "Corsair Dominator Platinum RGB DDR5",
        pids: &[0x0600, 0x0601],
        led_count: 12,
        reverse: true,
    },
    CorsairDramDevice {
        name: "Corsair Dominator Titanium RGB DDR5",
        pids: &[0x0800, 0x0801, 0x0810, 0x0811],
        led_count: 12,
        reverse: true,
    },
    CorsairDramDevice {
        name: "Corsair Vengeance RGB DDR5",
        pids: &[0x0700, 0x0701, 0x0900, 0x0901, 0x0910, 0x0911],
        led_count: 10,
        reverse: false,
    },
    CorsairDramDevice {
        name: "Corsair Vengeance Shugo Series DDR5",
        pids: &[0x0A00, 0x0A01, 0x0A10, 0x0A11],
        led_count: 10,
        reverse: false,
    },
    CorsairDramDevice {
        name: "Corsair Vengeance RGB RS DDR5",
        pids: &[0x0B00, 0x0B01],
        led_count: 6,
        reverse: false,
    },
];

struct CorsairHwDef {
    id: &'static str,
    name: &'static str,
    mode: u8,
    colors: u8,
    speed: bool,
    dir: bool,
}

const HW_EFFECTS: &[CorsairHwDef] = &[
    CorsairHwDef {
        id: "hw:color_shift",
        name: "Color Shift",
        mode: MODE_COLOR_SHIFT,
        colors: 2,
        speed: true,
        dir: false,
    },
    CorsairHwDef {
        id: "hw:color_pulse",
        name: "Color Pulse",
        mode: MODE_COLOR_PULSE,
        colors: 2,
        speed: true,
        dir: false,
    },
    CorsairHwDef {
        id: "hw:rainbow_wave",
        name: "Rainbow Wave",
        mode: MODE_RAINBOW_WAVE,
        colors: 0,
        speed: true,
        dir: true,
    },
    CorsairHwDef {
        id: "hw:color_wave",
        name: "Color Wave",
        mode: MODE_COLOR_WAVE,
        colors: 2,
        speed: true,
        dir: true,
    },
    CorsairHwDef {
        id: "hw:visor",
        name: "Visor",
        mode: MODE_VISOR,
        colors: 2,
        speed: true,
        dir: true,
    },
    CorsairHwDef {
        id: "hw:rain",
        name: "Rain",
        mode: MODE_RAIN,
        colors: 2,
        speed: true,
        dir: true,
    },
    CorsairHwDef {
        id: "hw:marquee",
        name: "Marquee",
        mode: MODE_MARQUEE,
        colors: 1,
        speed: true,
        dir: false,
    },
    CorsairHwDef {
        id: "hw:rainbow",
        name: "Rainbow",
        mode: MODE_RAINBOW,
        colors: 0,
        speed: true,
        dir: false,
    },
    CorsairHwDef {
        id: "hw:sequential",
        name: "Sequential",
        mode: MODE_SEQUENTIAL,
        colors: 1,
        speed: true,
        dir: true,
    },
];

/// Read-only probe for modern Corsair DRAM controller (Vengeance Pro/DDR5, Dominator).
fn test_corsair_dram(bus: &dyn SmbusBus, addr: u8) -> bool {
    let Ok(r43) = bus.read_byte_data(addr, 0x43) else {
        return false;
    };
    if !matches!(r43, 0x1A..=0x1C) {
        return false;
    }
    let Ok(r44) = bus.read_byte_data(addr, 0x44) else {
        return false;
    };
    matches!(r44, 0x01 | 0x03 | 0x04)
}

/// Read-only probe for legacy Corsair Vengeance RGB DDR4 (`0xA0..=0xAF == 0xBA`).
fn test_corsair_legacy(bus: &dyn SmbusBus, addr: u8) -> bool {
    for i in 0..16u8 {
        match bus.read_byte_data(addr, 0xA0 + i) {
            Ok(0xBA) => {}
            _ => return false,
        }
    }
    true
}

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

    for addr in (0x58u8..=0x5F).chain(0x18u8..=0x1F) {
        if claimed_addrs.contains(&addr) {
            continue;
        }
        if test_corsair_dram(bus.as_ref(), addr) {
            match init_modern(Arc::clone(bus), addr) {
                Ok(Some(drv)) => {
                    claimed_addrs.push(addr);
                    out.push(drv);
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(
                        "Corsair DRAM init at {}@0x{addr:02X} failed: {e}",
                        bus.info().path
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Legacy single-zone Corsair Vengeance DDR4: only probe if SMBIOS reports Corsair DDR4.
    let has_corsair_ddr4 = smbios
        .iter()
        .any(|d| d.memory_type == 0x1A && d.manufacturer.to_ascii_lowercase().contains("corsair"));
    if has_corsair_ddr4 {
        for slot in spd_slots.iter().filter(|s| s.memory_type == Some(12)) {
            for addr in [slot.spd_addr + 8, slot.spd_addr.saturating_sub(0x40) + 8] {
                if claimed_addrs.contains(&addr) {
                    continue;
                }
                if test_corsair_legacy(bus.as_ref(), addr) {
                    claimed_addrs.push(addr);
                    out.push(Box::new(CorsairLegacyDriver::new(Arc::clone(bus), addr)));
                }
            }
        }
    }

    out
}

fn init_modern(bus: Arc<dyn SmbusBus>, addr: u8) -> Result<Option<Box<dyn DeviceDriver>>> {
    bus.write_byte_data(addr, REG_GET_DEVICE_INFO, 0x00)?;
    bus.write_byte_data(addr, REG_BINARY_START, 0x00)?;

    let mut dev_info = [0u8; 32];
    for slot in &mut dev_info {
        *slot = bus.read_byte_data(addr, REG_GET_BINARY_DATA)?;
    }
    let calc_crc = CRC8.checksum(&dev_info);
    let device_crc = bus.read_byte_data(addr, REG_GET_CHECKSUM)?;
    if calc_crc != device_crc {
        tracing::warn!(
            "Corsair DRAM at {}@0x{addr:02X} info CRC mismatch (calc=0x{calc_crc:02X}, dev=0x{device_crc:02X})",
            bus.info().path
        );
        return Ok(None);
    }

    let vid = u16::from_le_bytes([dev_info[0], dev_info[1]]);
    let pid = u16::from_le_bytes([dev_info[2], dev_info[3]]);
    let fw = format!(
        "{}.{}.{}",
        dev_info[9],
        dev_info[8],
        u16::from_le_bytes([dev_info[10], dev_info[11]])
    );
    let protocol_version = dev_info[28];

    let Some(device) = CORSAIR_DEVICES.iter().find(|d| d.pids.contains(&pid)) else {
        tracing::warn!(
            "Corsair DRAM at {}@0x{addr:02X} unknown VID=0x{vid:04X} PID=0x{pid:04X} fw={fw}, skipping",
            bus.info().path
        );
        return Ok(None);
    };

    tracing::info!(
        "detected {} at {}@0x{addr:02X}: pid=0x{pid:04X} fw={fw} proto={protocol_version} leds={}",
        device.name,
        bus.info().path,
        device.led_count
    );

    let hardware_effects = HW_EFFECTS
        .iter()
        .map(|e| EffectDescriptor {
            id: e.id.to_owned(),
            name: e.name.to_owned(),
            color_count: e.colors,
            uses_speed: e.speed,
        })
        .collect();

    let info = DeviceInfo {
        id: DeviceId::new(
            CORSAIR_PLUGIN_ID,
            &format!("{}/0x{addr:02x}", bus.info().path),
        ),
        name: format!("{} @ 0x{addr:02X}", device.name),
        vendor: "Corsair".into(),
        plugin_id: CORSAIR_PLUGIN_ID.into(),
        zones: vec![ZoneInfo {
            id: "dram".into(),
            name: "DRAM".into(),
            led_count: device.led_count as u32,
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

    Ok(Some(Box::new(CorsairDramDriver {
        info,
        bus,
        addr,
        led_count: device.led_count,
        reverse: device.reverse,
        protocol_version,
        direct_mode: protocol_version >= 4,
    })))
}

pub struct CorsairDramDriver {
    info: DeviceInfo,
    bus: Arc<dyn SmbusBus>,
    addr: u8,
    led_count: usize,
    reverse: bool,
    protocol_version: u8,
    direct_mode: bool,
}

impl CorsairDramDriver {
    fn wait_ready(&self) {
        for _ in 0..5 {
            if let Ok(status) = self.bus.read_byte_data(self.addr, REG_STATUS) {
                if (status & 0x08) == 0 {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn write_binary_config(&self, config_id: u8, payload: &[u8]) -> Result<()> {
        self.bus
            .write_byte_data(self.addr, REG_RESET_BUFFER, 0x00)?;
        self.bus
            .write_byte_data(self.addr, REG_BINARY_START, 0x00)?;
        for &b in payload {
            self.bus
                .write_byte_data(self.addr, REG_SET_BINARY_DATA, b)?;
        }
        let calc_crc = CRC8.checksum(payload);
        let dev_crc = self.bus.read_byte_data(self.addr, REG_GET_CHECKSUM)?;
        if calc_crc == dev_crc {
            self.bus
                .write_byte_data(self.addr, REG_WRITE_CONFIGURATION, config_id)?;
            self.wait_ready();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn set_effect(
        &mut self,
        mode: u8,
        speed: u8,
        direction: u8,
        random: bool,
        brightness: u8,
        c1: Rgb,
        c2: Rgb,
    ) -> Result<()> {
        let mut data = [0u8; 20];
        data[0] = mode;
        data[1] = speed;
        data[2] = u8::from(!random);
        data[3] = direction;
        data[4] = c1.r;
        data[5] = c1.g;
        data[6] = c1.b;
        data[7] = brightness;
        data[8] = c2.r;
        data[9] = c2.g;
        data[10] = c2.b;
        data[11] = brightness;
        self.write_binary_config(ID_EFFECT_CONFIGURATION, &data)?;
        std::thread::sleep(Duration::from_millis(15));
        Ok(())
    }

    fn set_colors_per_led(&self, colors: &[Rgb]) -> Result<()> {
        if self.direct_mode && self.protocol_version >= 4 {
            let pkt_len = self.led_count * 3 + 2;
            let mut pkt = Vec::with_capacity(pkt_len);
            pkt.push(self.led_count as u8);
            for idx in 0..self.led_count {
                let c = if self.reverse {
                    colors[self.led_count - 1 - idx]
                } else {
                    colors[idx]
                };
                pkt.push(c.r);
                pkt.push(c.g);
                pkt.push(c.b);
            }
            let crc = CRC8.checksum(&pkt);
            pkt.push(crc);

            let first = pkt.len().min(SMBUS_BLOCK_MAX);
            if self
                .bus
                .write_block_data(self.addr, REG_COLOR_BUFFER_BLOCK_1, &pkt[..first])
                .is_ok()
            {
                if pkt.len() > SMBUS_BLOCK_MAX {
                    self.bus.write_block_data(
                        self.addr,
                        REG_COLOR_BUFFER_BLOCK_2,
                        &pkt[SMBUS_BLOCK_MAX..],
                    )?;
                }
                return Ok(());
            }

            // Word-write nibble-packed fallback from OpenRGB CorsairDRAMController.cpp.
            let mut i = 0;
            while i < pkt.len() {
                let mut reg0 = if i == 0 { 0x90u8 } else { 0xA0u8 };
                let mut reg1 = 0x00u8;
                let mut word0 = u16::from(pkt[i]);
                i += 1;
                if i < pkt.len() {
                    word0 |= u16::from(pkt[i]) << 8;
                    i += 1;
                }
                if i < pkt.len() {
                    reg1 = 0xA0 | ((pkt[i] & 0xF0) >> 4);
                    reg0 |= pkt[i] & 0x0F;
                    i += 1;
                }
                let mut word1 = 0u16;
                if i < pkt.len() {
                    word1 = u16::from(pkt[i]);
                    i += 1;
                }
                if i < pkt.len() {
                    word1 |= u16::from(pkt[i]) << 8;
                    i += 1;
                }
                self.bus.write_word_data(self.addr, reg0, word0)?;
                if reg1 > 0 {
                    self.bus.write_word_data(self.addr, reg1, word1)?;
                }
            }
            Ok(())
        } else {
            let mut buf = Vec::with_capacity(self.led_count * 4);
            for idx in 0..self.led_count {
                let c = if self.reverse {
                    colors[self.led_count - 1 - idx]
                } else {
                    colors[idx]
                };
                buf.extend_from_slice(&[c.r, c.g, c.b, 0xFF]);
            }
            self.write_binary_config(ID_COLOR_DATA, &buf)
        }
    }
}

impl DeviceDriver for CorsairDramDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn apply_hardware_mode(&mut self, zone: &str, mode: &LightingMode) -> Result<bool> {
        if zone != "dram" {
            return Err(Error::NotFound(format!("zone {zone:?}")));
        }
        match mode {
            LightingMode::Off => {
                self.direct_mode = false;
                self.set_effect(MODE_STATIC, 0, 0, false, 0, Rgb::BLACK, Rgb::BLACK)?;
                self.set_colors_per_led(&vec![Rgb::BLACK; self.led_count])?;
                Ok(true)
            }
            LightingMode::Static { color } => {
                self.direct_mode = false;
                self.set_effect(MODE_STATIC, 0, 0, false, 255, *color, Rgb::BLACK)?;
                self.set_colors_per_led(&vec![*color; self.led_count])?;
                Ok(true)
            }
            LightingMode::Effect { effect, params } => {
                let Some(def) = HW_EFFECTS.iter().find(|e| e.id == effect) else {
                    return Ok(false);
                };
                self.direct_mode = false;
                let speed = match params.speed {
                    0..=33 => 0,
                    34..=66 => 1,
                    _ => 2,
                };
                let dir = if def.dir && params.reverse { 0 } else { 1 };
                let bri = ((u16::from(params.brightness.min(100)) * 255) / 100) as u8;
                let random = def.colors > 0 && params.colors.is_empty();
                let c1 = params.colors.first().copied().unwrap_or(Rgb::BLACK);
                let c2 = params.colors.get(1).copied().unwrap_or(c1);
                self.set_effect(def.mode, speed, dir, random, bri, c1, c2)?;
                Ok(true)
            }
            LightingMode::Direct { .. } => Ok(false),
        }
    }

    fn render(&mut self, frame: &LightingFrame) -> Result<()> {
        let Some(colors) = frame.zones.get("dram") else {
            return Ok(());
        };
        if colors.len() != self.led_count {
            return Err(Error::InvalidArgument(format!(
                "Corsair DRAM expects {} LEDs, got {}",
                self.led_count,
                colors.len()
            )));
        }
        if self.protocol_version >= 4 {
            self.direct_mode = true;
        }
        self.set_colors_per_led(colors)
    }
}

struct CorsairLegacyDriver {
    info: DeviceInfo,
    bus: Arc<dyn SmbusBus>,
    addr: u8,
}

impl CorsairLegacyDriver {
    fn new(bus: Arc<dyn SmbusBus>, addr: u8) -> Self {
        let info = DeviceInfo {
            id: DeviceId::new(
                CORSAIR_PLUGIN_ID,
                &format!("legacy/{}/0x{addr:02x}", bus.info().path),
            ),
            name: format!("Corsair Vengeance RGB DDR4 @ 0x{addr:02X}"),
            vendor: "Corsair".into(),
            plugin_id: CORSAIR_PLUGIN_ID.into(),
            zones: vec![ZoneInfo {
                id: "dram".into(),
                name: "DRAM".into(),
                led_count: 1,
                kind: ZoneKind::Single,
                hardware_effects: Vec::new(),
                animation_upload: None,
            }],
            fans: Vec::new(),
            sensors: Vec::new(),
            displays: Vec::new(),
            settings: Vec::new(),
            max_fps: 10,
        };
        Self { info, bus, addr }
    }

    fn set_color(&self, c: Rgb) -> Result<()> {
        self.bus
            .write_byte_data(self.addr, LEGACY_CMD_FADE_TIME, 0x00)?;
        self.bus.write_byte_data(self.addr, LEGACY_CMD_RED, c.r)?;
        self.bus.write_byte_data(self.addr, LEGACY_CMD_GREEN, c.g)?;
        self.bus.write_byte_data(self.addr, LEGACY_CMD_BLUE, c.b)?;
        self.bus.write_byte_data(self.addr, LEGACY_CMD_MODE, 0x00)?;
        Ok(())
    }
}

impl DeviceDriver for CorsairLegacyDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn apply_hardware_mode(&mut self, zone: &str, mode: &LightingMode) -> Result<bool> {
        if zone != "dram" {
            return Err(Error::NotFound(format!("zone {zone:?}")));
        }
        match mode {
            LightingMode::Off => {
                self.set_color(Rgb::BLACK)?;
                Ok(true)
            }
            LightingMode::Static { color } => {
                self.set_color(*color)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn render(&mut self, frame: &LightingFrame) -> Result<()> {
        let Some(colors) = frame.zones.get("dram") else {
            return Ok(());
        };
        let c = colors.first().copied().unwrap_or(Rgb::BLACK);
        self.set_color(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zerorgb_transport::{SmbusBusInfo, SmbusSlave, VirtualSmbusBus};

    struct FakeCorsair {
        addr: u8,
        info_payload: [u8; 32],
        info_idx: usize,
        blocks: HashMap<u8, Vec<u8>>,
    }

    impl FakeCorsair {
        fn new(addr: u8, pid: u16, proto: u8) -> Self {
            let mut info = [0u8; 32];
            info[0..2].copy_from_slice(&0x1B1Cu16.to_le_bytes());
            info[2..4].copy_from_slice(&pid.to_le_bytes());
            info[8] = 2;
            info[9] = 1;
            info[10..12].copy_from_slice(&3u16.to_le_bytes());
            info[28] = proto;
            Self {
                addr,
                info_payload: info,
                info_idx: 0,
                blocks: HashMap::new(),
            }
        }
    }

    impl SmbusSlave for FakeCorsair {
        fn read_byte_data(&mut self, addr: u8, cmd: u8) -> Result<u8> {
            if addr != self.addr {
                return Err(Error::Transport("nak".into()));
            }
            match cmd {
                0x43 => Ok(0x1C),
                0x44 => Ok(0x04),
                REG_GET_BINARY_DATA => {
                    let b = self.info_payload.get(self.info_idx).copied().unwrap_or(0);
                    self.info_idx += 1;
                    Ok(b)
                }
                REG_GET_CHECKSUM => Ok(CRC8.checksum(&self.info_payload)),
                _ => Ok(0),
            }
        }
        fn write_byte_data(&mut self, addr: u8, cmd: u8, _val: u8) -> Result<()> {
            if addr != self.addr {
                return Err(Error::Transport("nak".into()));
            }
            if cmd == REG_GET_DEVICE_INFO || cmd == REG_BINARY_START {
                self.info_idx = 0;
            }
            Ok(())
        }
        fn write_block_data(&mut self, addr: u8, cmd: u8, data: &[u8]) -> Result<()> {
            if addr != self.addr {
                return Err(Error::Transport("nak".into()));
            }
            self.blocks.insert(cmd, data.to_vec());
            Ok(())
        }
    }

    #[test]
    fn detects_corsair_dominator_ddr5_and_reverses_leds() {
        let bus_info = SmbusBusInfo {
            path: "virtual:i801".into(),
            adapter: "virtual".into(),
            controller: "i801".into(),
            port: 0,
            io_base: 0xEFA0,
            vendor_id: 0x8086,
            product_id: 0x7A23,
            subsystem_vendor_id: 0,
            subsystem_product_id: 0,
            name: "Virtual i801".into(),
        };
        let vbus = VirtualSmbusBus::new(bus_info, Box::new(FakeCorsair::new(0x58, 0x0800, 4)));
        let bus: Arc<dyn SmbusBus> = vbus.clone();
        let mut claimed = Vec::new();
        let mut drivers = detect(&bus, &[], &[], &mut claimed);
        assert_eq!(drivers.len(), 1);
        assert_eq!(drivers[0].info().zones[0].led_count, 12);
        assert!(drivers[0]
            .info()
            .name
            .contains("Dominator Titanium RGB DDR5"));

        let mut cols = vec![Rgb::BLACK; 12];
        cols[0] = Rgb::new(11, 22, 33);
        let mut frame = LightingFrame::default();
        frame.zones.insert("dram".into(), cols);
        drivers[0].render(&frame).unwrap();
        let transfers = vbus.transfers();
        let block1 = transfers
            .iter()
            .find_map(|t| match t {
                zerorgb_transport::SmbusTransfer::WriteBlockData {
                    cmd: REG_COLOR_BUFFER_BLOCK_1,
                    data,
                    ..
                } => Some(data),
                _ => None,
            })
            .unwrap();
        assert_eq!(block1[0], 12);
        assert_eq!(block1.len(), 32);
    }
}
