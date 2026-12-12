//! DDR4/DDR5 RAM RGB detection and drivers over SMBus (PawnIO / Virtual).
//!
//! Safety invariants:
//! - Probing never writes to SPD EEPROM addresses (`0x50..=0x57`) or DDR4 page addresses (`0x36..=0x37`).
//! - DDR5 PMIC addresses (`0x48 + slot`) are reserved per bus and never read or written by any probe or remap.
//! - SMBIOS Type 17 is read from Windows firmware tables with zero SMBus traffic.
//! - Unknown or non-matching controllers are left untouched.

pub mod corsair;
pub mod ene;
pub mod kingston;

use std::sync::Arc;
use std::time::Instant;

use zerorgb_core::DeviceDriver;
use zerorgb_transport::{read_smbios_dimms, SmbiosDimmInfo, SmbusBus};

/// Read-only SPD presence & memory-type info discovered at `0x50..=0x57`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpdSlotInfo {
    pub spd_addr: u8,
    pub slot_index: u8,
    /// SPD byte 0x02 value when readable without switching pages (`12` = DDR4, `18` = DDR5).
    pub memory_type: Option<u8>,
}

/// Probe `0x50..=0x57` strictly read-only (zero writes, never touches MR11 or `0x36`/`0x37`).
pub fn probe_spd_slots_readonly(bus: &dyn SmbusBus) -> Vec<SpdSlotInfo> {
    let mut slots = Vec::new();
    if !bus.info().is_dram_smbus() {
        return slots;
    }
    for spd_addr in 0x50u8..=0x57 {
        // DDR5 SPD5118 hub: MR0=0x51, MR1 & 0xEF == 0x08; if MR11 (0x0B) == 0, SPD byte 2 is at reg 0x82.
        let r0 = bus.read_byte_data(spd_addr, 0x00);
        let r1 = bus.read_byte_data(spd_addr, 0x01);
        if let (Ok(magic), Ok(sensor)) = (r0, r1) {
            if magic == 0x51 && (sensor & 0xEF) == 0x08 {
                let mr11 = bus.read_byte_data(spd_addr, 0x0B).ok();
                let mem_type = if mr11 == Some(0x00) {
                    bus.read_byte_data(spd_addr, 0x82).ok()
                } else {
                    Some(18) // DDR5 SPD5118 hub confirmed by MR0/MR1
                };
                slots.push(SpdSlotInfo {
                    spd_addr,
                    slot_index: spd_addr - 0x50,
                    memory_type: mem_type,
                });
                continue;
            }
        }
        // DDR4 EE1004 / generic SPD: try reading byte 0x02 directly (read-only).
        if let Ok(b2) = bus.read_byte_data(spd_addr, 0x02) {
            if matches!(b2, 12 | 14 | 16 | 17 | 18 | 19) {
                slots.push(SpdSlotInfo {
                    spd_addr,
                    slot_index: spd_addr - 0x50,
                    memory_type: Some(b2),
                });
            }
        }
    }
    slots
}

/// Return the DDR5 PMIC addresses (`0x48 + slot_index`) to keep untouched on this bus.
///
/// Per JEDEC DDR5, a DIMM at SPD `0x50 + i` hosts its PMIC at `0x48 + i`. Any slot confirmed as
/// DDR5 (`memory_type == Some(18)`) reserves `0x48 + i`; if any SPD5118 hub on the bus could not
/// yield its memory type (`memory_type == None`), conservatively reserve `0x48 + i` for every
/// detected SPD slot on the bus.
fn reserved_pmic_addrs(spd_slots: &[SpdSlotInfo]) -> Vec<u8> {
    let has_uncertain_ddr5 = spd_slots.iter().any(|s| s.memory_type.is_none());
    let mut reserved = Vec::new();
    for s in spd_slots {
        if s.slot_index < 8 && (s.memory_type == Some(18) || has_uncertain_ddr5) {
            let pmic = 0x48 + s.slot_index;
            if !reserved.contains(&pmic) {
                reserved.push(pmic);
            }
        }
    }
    reserved
}

/// Detect all supported RAM RGB controllers across the enumerated SMBus buses.
pub fn detect_ram_drivers(buses: &[Arc<dyn SmbusBus>]) -> Vec<Box<dyn DeviceDriver>> {
    let smbios = read_smbios_dimms();
    detect_ram_drivers_with_smbios(buses, &smbios)
}

/// Detect RAM RGB controllers across `buses`, invoking `on_found` as soon as each DIMM is initialized.
pub fn detect_ram_drivers_streaming(
    buses: &[Arc<dyn SmbusBus>],
    on_found: &mut dyn FnMut(Box<dyn DeviceDriver>),
) {
    let smbios = read_smbios_dimms();
    detect_ram_drivers_streaming_with_smbios(buses, &smbios, on_found);
}

pub fn detect_ram_drivers_with_smbios(
    buses: &[Arc<dyn SmbusBus>],
    smbios: &[SmbiosDimmInfo],
) -> Vec<Box<dyn DeviceDriver>> {
    let mut drivers = Vec::new();
    detect_ram_drivers_streaming_with_smbios(buses, smbios, &mut |drv| drivers.push(drv));
    drivers
}

pub fn detect_ram_drivers_streaming_with_smbios(
    buses: &[Arc<dyn SmbusBus>],
    smbios: &[SmbiosDimmInfo],
    on_found: &mut dyn FnMut(Box<dyn DeviceDriver>),
) {
    let total_t0 = Instant::now();
    let dram_buses: Vec<&Arc<dyn SmbusBus>> =
        buses.iter().filter(|b| b.info().is_dram_smbus()).collect();
    if dram_buses.is_empty() {
        return;
    }

    // Probe SPD (strictly read-only) on each DRAM SMBus first. Physically a DIMM's RGB MCU shares
    // the DIMM's SMBus lines with its SPD EEPROM, so if another bus already found the DIMMs,
    // empty secondary ports (e.g. AMD PIIX4 aux port 1) do not need to be probed.
    let per_bus_spd: Vec<(&Arc<dyn SmbusBus>, Vec<SpdSlotInfo>)> = dram_buses
        .into_iter()
        .map(|b| {
            let spd_t0 = Instant::now();
            let tx0 = b.tx_count();
            let slots = probe_spd_slots_readonly(b.as_ref());
            tracing::debug!(
                bus = %b.info().path,
                slots = slots.len(),
                tx = b.tx_count().saturating_sub(tx0),
                elapsed_ms = spd_t0.elapsed().as_secs_f64() * 1000.0,
                "SPD readonly probe"
            );
            (b, slots)
        })
        .collect();
    let any_spd_found = per_bus_spd.iter().any(|(_, slots)| !slots.is_empty());

    let mut found_total = 0usize;
    for (bus, spd_slots) in per_bus_spd {
        if any_spd_found && spd_slots.is_empty() {
            tracing::debug!(
                "skipping DRAM RGB probe on {} (no SPD slots on this port)",
                bus.info().path
            );
            continue;
        }
        let mut claimed_addrs = reserved_pmic_addrs(&spd_slots);
        let reserved_fmt: Vec<String> =
            claimed_addrs.iter().map(|a| format!("0x{a:02X}")).collect();
        tracing::debug!(
            bus = %bus.info().path,
            reserved = ?reserved_fmt,
            "DDR5 PMIC reserved addresses"
        );
        ene::detect_streaming(bus, &mut claimed_addrs, &mut |drv| {
            found_total += 1;
            on_found(drv);
        });
        let c_t0 = Instant::now();
        let c_tx0 = bus.tx_count();
        let corsair_drvs = corsair::detect(bus, smbios, &spd_slots, &mut claimed_addrs);
        tracing::debug!(
            bus = %bus.info().path,
            found = corsair_drvs.len(),
            tx = bus.tx_count().saturating_sub(c_tx0),
            elapsed_ms = c_t0.elapsed().as_secs_f64() * 1000.0,
            "corsair::detect"
        );
        for drv in corsair_drvs {
            found_total += 1;
            on_found(drv);
        }
        let k_t0 = Instant::now();
        let k_tx0 = bus.tx_count();
        let kingston_drvs = kingston::detect(bus, smbios, &spd_slots, &mut claimed_addrs);
        tracing::debug!(
            bus = %bus.info().path,
            found = kingston_drvs.len(),
            tx = bus.tx_count().saturating_sub(k_tx0),
            elapsed_ms = k_t0.elapsed().as_secs_f64() * 1000.0,
            "kingston::detect"
        );
        for drv in kingston_drvs {
            found_total += 1;
            on_found(drv);
        }
    }
    tracing::debug!(
        drivers = found_total,
        elapsed_ms = total_t0.elapsed().as_secs_f64() * 1000.0,
        "detect_ram_drivers_with_smbios finished"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zerorgb_core::{Error, Result};
    use zerorgb_transport::{SmbusBusInfo, SmbusSlave, SmbusTransfer, VirtualSmbusBus};

    fn transfer_addr(t: &SmbusTransfer) -> u8 {
        match *t {
            SmbusTransfer::WriteQuick { addr, .. }
            | SmbusTransfer::ReadByte { addr }
            | SmbusTransfer::WriteByte { addr, .. }
            | SmbusTransfer::ReadByteData { addr, .. }
            | SmbusTransfer::WriteByteData { addr, .. }
            | SmbusTransfer::ReadWordData { addr, .. }
            | SmbusTransfer::WriteWordData { addr, .. }
            | SmbusTransfer::ReadBlockData { addr, .. }
            | SmbusTransfer::WriteBlockData { addr, .. } => addr,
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

    struct MockDdr5BusSlave {
        spd_addr: u8,
        spd_byte2: Option<u8>,
        ene_addr: u8,
        ene_cur_reg: u16,
        ene_regs: HashMap<u16, u8>,
        occupied_addrs: Vec<u8>,
        trap_0x4f: bool,
    }

    impl MockDdr5BusSlave {
        fn new(spd_addr: u8, spd_byte2: Option<u8>, ene_addr: u8) -> Self {
            let mut ene_regs = HashMap::new();
            for (i, b) in b"AUDA0-E6K5-0101\0".iter().enumerate() {
                ene_regs.insert(0x1000 + i as u16, *b);
            }
            ene_regs.insert(0x1C02, 8);
            ene_regs.insert(0x1C13, 0x8A);
            Self {
                spd_addr,
                spd_byte2,
                ene_addr,
                ene_cur_reg: 0,
                ene_regs,
                occupied_addrs: Vec::new(),
                trap_0x4f: true,
            }
        }
    }

    impl SmbusSlave for MockDdr5BusSlave {
        fn read_byte(&mut self, addr: u8) -> Result<u8> {
            if addr == self.ene_addr
                || self.occupied_addrs.contains(&addr)
                || (self.trap_0x4f && addr == 0x4F)
            {
                Ok(0)
            } else {
                Err(Error::Transport("nak".into()))
            }
        }

        fn read_byte_data(&mut self, addr: u8, cmd: u8) -> Result<u8> {
            if addr == self.spd_addr {
                return match cmd {
                    0x00 => Ok(0x51),
                    0x01 => Ok(0x08),
                    0x0B => Ok(0x00),
                    0x82 => self.spd_byte2.ok_or_else(|| Error::Transport("nak".into())),
                    _ => Err(Error::Transport("nak".into())),
                };
            }
            if addr == self.ene_addr || (self.trap_0x4f && addr == 0x4F) {
                if (0xA0..=0xAF).contains(&cmd) {
                    return Ok(cmd - 0xA0);
                }
                if cmd == 0x81 {
                    return Ok(self.ene_regs.get(&self.ene_cur_reg).copied().unwrap_or(0));
                }
                return Ok(0);
            }
            Err(Error::Transport("nak".into()))
        }

        fn write_word_data(&mut self, addr: u8, cmd: u8, val: u16) -> Result<()> {
            if addr == self.ene_addr && cmd == 0x00 {
                self.ene_cur_reg = val.swap_bytes();
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }

        fn write_byte_data(&mut self, addr: u8, cmd: u8, val: u8) -> Result<()> {
            if addr == self.ene_addr && cmd == 0x01 {
                if self.ene_cur_reg == 0x80F9 {
                    self.ene_addr = val >> 1;
                } else {
                    self.ene_regs.insert(self.ene_cur_reg, val);
                }
                self.ene_cur_reg = self.ene_cur_reg.wrapping_add(1);
                return Ok(());
            }
            Err(Error::Transport("nak".into()))
        }
    }

    #[test]
    fn ddr5_spd_0x57_blocks_0x4f_in_ene_probe() {
        let slave = MockDdr5BusSlave::new(0x57, Some(18), 0x71);
        let vbus = VirtualSmbusBus::new(amd_bus_info(), Box::new(slave));
        let bus: Arc<dyn SmbusBus> = vbus.clone();

        let drivers = detect_ram_drivers_with_smbios(&[bus], &[]);
        assert_eq!(drivers.len(), 1);
        assert!(drivers[0].info().id.as_str().ends_with("/0x71"));

        let transfers = vbus.transfers();
        assert!(
            !transfers.iter().any(|t| transfer_addr(t) == 0x4F),
            "ENE probe must never issue any transaction to DDR5 PMIC 0x4F"
        );
    }

    #[test]
    fn ddr5_spd_0x57_prevents_ene_remap_from_selecting_0x4f() {
        let mut slave = MockDdr5BusSlave::new(0x57, Some(18), 0x77);
        // Occupy 0x70..=0x76 so remap reaches 0x4F in ENE_RAM_ADDRESSES and must skip it for 0x66.
        slave.occupied_addrs = (0x70..=0x76).collect();
        slave.trap_0x4f = false;
        let vbus = VirtualSmbusBus::new(amd_bus_info(), Box::new(slave));
        let bus: Arc<dyn SmbusBus> = vbus.clone();

        let drivers = detect_ram_drivers_with_smbios(&[bus], &[]);
        assert_eq!(drivers.len(), 1);
        assert!(
            drivers[0].info().id.as_str().ends_with("/0x66"),
            "expected remap from 0x77 to skip 0x4F and pick 0x66, got {}",
            drivers[0].info().id
        );

        let transfers = vbus.transfers();
        assert!(
            !transfers.iter().any(|t| transfer_addr(t) == 0x4F),
            "ENE remap must never probe or target DDR5 PMIC 0x4F"
        );
    }

    #[test]
    fn uncertain_ddr5_spd_conservatively_reserves_pmic() {
        let slave = MockDdr5BusSlave::new(0x57, None, 0x71);
        let vbus = VirtualSmbusBus::new(amd_bus_info(), Box::new(slave));
        let bus: Arc<dyn SmbusBus> = vbus.clone();

        let drivers = detect_ram_drivers_with_smbios(&[bus], &[]);
        assert_eq!(drivers.len(), 1);

        let transfers = vbus.transfers();
        assert!(
            !transfers.iter().any(|t| transfer_addr(t) == 0x4F),
            "uncertain DDR5 SPD5118 hub must still reserve PMIC 0x4F"
        );
    }
}
