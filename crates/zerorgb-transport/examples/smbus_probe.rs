//! Read-only SMBus & RAM probe using PawnIO and SMBIOS Type 17.
//! Never writes to SPD EEPROM addresses (0x50..=0x57) or unknown devices.

use zerorgb_transport::{read_smbios_dimms, PawnioSmbusBackend, SmbusBackend, SmbusBus};

fn main() {
    println!("=== SMBIOS Type 17 (DIMMs, zero SMBus traffic) ===");
    let dimms = read_smbios_dimms();
    if dimms.is_empty() {
        println!("  (none)");
    } else {
        for (i, d) in dimms.iter().enumerate() {
            println!(
                "  DIMM #{i}: locator={:?} bank={:?} mfg={:?} part={:?} serial={:?} type={} (0x{:02X}) {} MT/s {} MB",
                d.device_locator,
                d.bank_label,
                d.manufacturer,
                d.part_number,
                d.serial_number,
                d.memory_type_name(),
                d.memory_type,
                d.speed_mts,
                d.size_mb
            );
        }
    }

    println!("\n=== PawnIO SMBus Controllers ===");
    let backend = PawnioSmbusBackend::new();
    let buses = match backend.enumerate() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("PawnIO enumerate failed: {e}");
            std::process::exit(1);
        }
    };
    if buses.is_empty() {
        println!("  (no SMBus controllers detected)");
        return;
    }
    for (i, bus) in buses.iter().enumerate() {
        let info = bus.info();
        println!(
            "  Bus #{i}: path={} name={:?} ctrl={} port={} io=0x{:04X} pci={:04X}:{:04X} subsys={:04X}:{:04X} dram_smbus={}",
            info.path,
            info.name,
            info.controller,
            info.port,
            info.io_base,
            info.vendor_id,
            info.product_id,
            info.subsystem_vendor_id,
            info.subsystem_product_id,
            info.is_dram_smbus()
        );
        if info.is_dram_smbus() {
            probe_bus_readonly(bus.as_ref());
        }
    }
}

fn probe_bus_readonly(bus: &dyn SmbusBus) {
    println!("    [SPD 0x50..=0x57 (read-only)]");
    for addr in 0x50u8..=0x57 {
        let r0 = bus.read_byte_data(addr, 0x00);
        let r1 = bus.read_byte_data(addr, 0x01);
        let r2 = bus.read_byte_data(addr, 0x02);
        let mr11 = bus.read_byte_data(addr, 0x0B);
        let ddr5_t = bus.read_byte_data(addr, 0x82);
        if r0.is_ok() || r1.is_ok() || r2.is_ok() {
            println!(
                "      0x{addr:02X}: reg00={:?} reg01={:?} reg02={:?} mr11={:?} reg82={:?}",
                fmt_byte(r0),
                fmt_byte(r1),
                fmt_byte(r2),
                fmt_byte(mr11),
                fmt_byte(ddr5_t)
            );
        }
    }

    println!("    [ENE candidate addresses (read-only signature check)]");
    const ENE_ADDRS: &[u8] = &[
        0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x4F, 0x66, 0x67, 0x39, 0x3A, 0x3B, 0x3C,
        0x3D,
    ];
    for &addr in ENE_ADDRS {
        let present = bus.read_byte(addr).is_ok() || bus.read_byte_data(addr, 0x00).is_ok();
        if !present {
            continue;
        }
        let mut sig_ok = true;
        let mut sig = [0u8; 16];
        for i in 0u8..16 {
            match bus.read_byte_data(addr, 0xA0 + i) {
                Ok(v) => {
                    sig[i as usize] = v;
                    if v != i {
                        sig_ok = false;
                    }
                }
                Err(_) => {
                    sig_ok = false;
                    break;
                }
            }
        }
        if sig_ok {
            let ver = ene_read_str(bus, addr, 0x1000);
            let mfg = ene_read_str(bus, addr, 0x1030);
            let cfg_led_v1 = ene_read_u8(bus, addr, 0x1C02);
            let cfg_led_v2 = ene_read_u8(bus, addr, 0x1C03);
            println!(
                "      0x{addr:02X}: ENE_SIG_OK version={ver:?} reg1030={mfg:?} cfg[02]={cfg_led_v1:?} cfg[03]={cfg_led_v2:?}"
            );
        } else {
            // Also check TForce Xtreem signature 0x90..=0xA0 == 0x10..=0x20 (read-only)
            let mut xtreem_ok = true;
            for i in 0u8..=16 {
                match bus.read_byte_data(addr, 0x90 + i) {
                    Ok(v) if v == 0x10 + i => {}
                    _ => {
                        xtreem_ok = false;
                        break;
                    }
                }
            }
            println!(
                "      0x{addr:02X}: ACK (not ENE: a0..a3={:02X?}, xtreem={xtreem_ok})",
                &sig[..4]
            );
        }
    }

    println!("    [Corsair candidate addresses 0x58..=0x5F, 0x18..=0x1F (read-only)]");
    for addr in (0x58u8..=0x5F).chain(0x18u8..=0x1F) {
        if let (Ok(r43), Ok(r44)) = (
            bus.read_byte_data(addr, 0x43),
            bus.read_byte_data(addr, 0x44),
        ) {
            println!("      0x{addr:02X}: reg43=0x{r43:02X} reg44=0x{r44:02X}");
        }
    }
}

fn fmt_byte(r: zerorgb_core::Result<u8>) -> String {
    match r {
        Ok(b) => format!("0x{b:02X}"),
        Err(_) => "NAK".into(),
    }
}

fn ene_read_u8(bus: &dyn SmbusBus, addr: u8, reg: u16) -> Option<u8> {
    bus.write_word_data(addr, 0x00, reg.swap_bytes()).ok()?;
    bus.read_byte_data(addr, 0x81).ok()
}

fn ene_read_str(bus: &dyn SmbusBus, addr: u8, base: u16) -> String {
    let mut bytes = Vec::with_capacity(16);
    for i in 0..16u16 {
        match ene_read_u8(bus, addr, base + i) {
            Some(0) | None => break,
            Some(b) => bytes.push(b),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
