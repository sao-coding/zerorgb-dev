//! Standalone RAM RGB probe and color control tool over PawnIO SMBus.
//!
//! Usage:
//!   ram_probe.exe --probe-only
//!   ram_probe.exe --color ff0000 --hold-secs 60
//!   ram_probe.exe --demo --hold-secs 60

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Parser;
use zerorgb_api::{Command, ControlPlane, Origin, Query, Response, Target};
use zerorgb_core::lighting::{EffectParams, LightingMode};
use zerorgb_core::Rgb;
use zerorgb_ram::{detect_ram_drivers, probe_spd_slots_readonly};
use zerorgb_runtime::{Runtime, RuntimeConfig};
use zerorgb_transport::{read_smbios_dimms, PawnioSmbusBackend, SmbusBackend, SmbusBus};

#[derive(Parser)]
#[command(
    name = "ram_probe",
    about = "Probe and control DDR4/DDR5 RAM RGB via PawnIO SMBus"
)]
struct Args {
    /// Only probe SMBIOS, SMBus controllers, SPD (read-only), and RAM RGB controllers; do not write colors.
    #[arg(long)]
    probe_only: bool,
    /// Set a single static hex color (e.g. ff0000) and hold for --hold-secs.
    #[arg(long)]
    color: Option<String>,
    /// Cycle Red -> Green -> Blue, holding each color for --hold-secs (default 60s each).
    #[arg(long)]
    demo: bool,
    /// Run through the full zerorgb Runtime (detect + SetLighting + shutdown).
    #[arg(long)]
    runtime_demo: bool,
    /// Seconds to hold each color for visual inspection.
    #[arg(long, default_value_t = 60)]
    hold_secs: u64,
    /// Hardware effect to leave on the DIMMs when exiting (e.g. hw:rainbow or off).
    #[arg(long, default_value = "hw:rainbow")]
    restore: String,
    /// Optional path to append flushed timestamped log lines.
    #[arg(long)]
    log_file: Option<PathBuf>,
    /// Run SMBus ENE read/write diagnostic on 0x71 and 0x73 (compares block vs byte writes and delays).
    #[arg(long)]
    diag: bool,
}

static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn init_log_file(path: Option<&PathBuf>) {
    if let Some(p) = path {
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(p)
            .unwrap_or_else(|e| panic!("failed to open log file {}: {e}", p.display()));
        *LOG_FILE.lock().unwrap() = Some(f);
    }
}

fn utc_now_iso() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Howard Hinnant civil-from-days (days since 1970-01-01)
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

fn log_line(msg: &str) {
    let line = format!("[{}] {msg}", utc_now_iso());
    println!("{line}");
    let _ = std::io::stdout().flush();
    if let Ok(mut guard) = LOG_FILE.lock() {
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }
}

fn ene_read_reg(bus: &dyn SmbusBus, addr: u8, reg: u16) -> zerorgb_core::Result<u8> {
    bus.write_word_data(addr, 0x00, reg.swap_bytes())?;
    bus.read_byte_data(addr, 0x81)
}

fn verify_ene_readback(bus: &dyn SmbusBus, addr: u8, expected: Rgb) {
    let direct = ene_read_reg(bus, addr, 0x8020);
    let mode = ene_read_reg(bus, addr, 0x8021);
    let r = ene_read_reg(bus, addr, 0x8160);
    let b = ene_read_reg(bus, addr, 0x8161);
    let g = ene_read_reg(bus, addr, 0x8162);
    match (direct, mode, r, b, g) {
        (Ok(d), Ok(m), Ok(rv), Ok(bv), Ok(gv)) => {
            let ok = d == 0 && m == 1 && rv == expected.r && gv == expected.g && bv == expected.b;
            let status = if ok { "OK" } else { "MISMATCH" };
            log_line(&format!(
                "  readback 0x{addr:02X}: {status} (direct={d}, mode={m}, rgb=#{rv:02x}{gv:02x}{bv:02x}, expected=#{:02x}{:02x}{:02x})",
                expected.r, expected.g, expected.b
            ));
        }
        (d, m, rv, bv, gv) => {
            log_line(&format!(
                "  readback 0x{addr:02X}: ERROR (direct={d:?}, mode={m:?}, r={rv:?}, b={bv:?}, g={gv:?})"
            ));
        }
    }
}

fn parse_rgb(s: &str) -> Rgb {
    Rgb::from_hex(s.trim()).unwrap_or_else(|| {
        eprintln!("invalid hex color {s:?} (expected rrggbb)");
        std::process::exit(2);
    })
}

fn main() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            "zerorgb_transport=debug,zerorgb_ram=debug,zerorgb_runtime=debug",
        )
    });
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();

    let args = Args::parse();
    init_log_file(args.log_file.as_ref());
    log_line("ram_probe started");

    println!("=== SMBIOS Type 17 (zero SMBus traffic) ===");
    let dimms = read_smbios_dimms();
    for (i, d) in dimms.iter().enumerate() {
        println!(
            "  DIMM #{i}: locator={:?} bank={:?} mfg={:?} part={:?} serial={:?} type={} {} MT/s {} MB",
            d.device_locator,
            d.bank_label,
            d.manufacturer,
            d.part_number,
            d.serial_number,
            d.memory_type_name(),
            d.speed_mts,
            d.size_mb
        );
    }

    if args.runtime_demo {
        run_runtime_demo(&args);
        return;
    }

    println!("\n=== PawnIO SMBus Enumeration ===");
    let backend = PawnioSmbusBackend::new();
    let buses = match backend.enumerate() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("PawnIO error: {e}");
            std::process::exit(1);
        }
    };
    for bus in &buses {
        let i = bus.info();
        println!(
            "  {} | ctrl={} port={} io=0x{:04X} pci={:04X}:{:04X} subsys={:04X}:{:04X} dram_smbus={}",
            i.path,
            i.controller,
            i.port,
            i.io_base,
            i.vendor_id,
            i.product_id,
            i.subsystem_vendor_id,
            i.subsystem_product_id,
            i.is_dram_smbus()
        );
        if i.is_dram_smbus() {
            let slots = probe_spd_slots_readonly(bus.as_ref());
            for s in &slots {
                println!(
                    "    SPD slot {} (0x{:02X}): mem_type={:?}",
                    s.slot_index, s.spd_addr, s.memory_type
                );
            }
        }
    }

    if args.runtime_demo {
        run_runtime_demo(&args);
        return;
    }

    if args.diag {
        run_diag(&buses);
        return;
    }

    println!("\n=== RAM RGB Controllers ===");
    let mut drivers = detect_ram_drivers(&buses);
    if drivers.is_empty() {
        println!("  (no supported RAM RGB controllers detected)");
        return;
    }
    for drv in &drivers {
        let info = drv.info();
        println!(
            "  {} | name={:?} vendor={} max_fps={}",
            info.id, info.name, info.vendor, info.max_fps
        );
        for z in &info.zones {
            let fx: Vec<&str> = z.hardware_effects.iter().map(|e| e.id.as_str()).collect();
            println!(
                "    zone {:?}: {} LEDs, hw_effects={:?}",
                z.id, z.led_count, fx
            );
        }
    }

    if args.probe_only {
        return;
    }

    let sequence: Vec<(&str, Rgb)> = if let Some(hex) = &args.color {
        vec![("custom", parse_rgb(hex))]
    } else if args.demo {
        vec![
            ("RED", Rgb::new(255, 0, 0)),
            ("GREEN", Rgb::new(0, 255, 0)),
            ("BLUE", Rgb::new(0, 0, 255)),
            ("WHITE", Rgb::new(255, 255, 255)),
        ]
    } else {
        println!("\nPass --color <rrggbb> or --demo (or --runtime-demo) to set colors.");
        return;
    };

    for (label, color) in sequence {
        log_line(&format!(
            ">>> Setting RAM color: {label} ({}) for {}s",
            color.to_hex(),
            args.hold_secs
        ));
        for drv in &mut drivers {
            let zone_ids: Vec<String> = drv.info().zones.iter().map(|z| z.id.clone()).collect();
            for z in zone_ids {
                if let Err(e) = drv.apply_hardware_mode(&z, &LightingMode::Static { color }) {
                    log_line(&format!("  {}#{z}: error: {e}", drv.info().id));
                } else {
                    log_line(&format!(
                        "  {}#{z}: applied {}",
                        drv.info().id,
                        color.to_hex()
                    ));
                }
            }
            if let Err(e) = drv.flush_lighting() {
                log_line(&format!("  {}: flush error: {e}", drv.info().id));
            }
        }
        for bus in &buses {
            if bus.info().is_dram_smbus() && !probe_spd_slots_readonly(bus.as_ref()).is_empty() {
                for drv in &drivers {
                    if let Some(hex_addr) = drv.info().id.as_str().rsplit('/').next() {
                        if let Ok(addr) = u8::from_str_radix(hex_addr.trim_start_matches("0x"), 16)
                        {
                            verify_ene_readback(bus.as_ref(), addr, color);
                        }
                    }
                }
                break;
            }
        }
        std::thread::sleep(Duration::from_secs(args.hold_secs));
    }

    let restore_mode = if args.restore.eq_ignore_ascii_case("off") {
        LightingMode::Off
    } else {
        LightingMode::Effect {
            effect: args.restore.clone(),
            params: EffectParams::default(),
        }
    };
    println!("\n>>> Restoring mode {:?}...", args.restore);
    for drv in &mut drivers {
        let zone_ids: Vec<String> = drv.info().zones.iter().map(|z| z.id.clone()).collect();
        for z in zone_ids {
            let _ = drv.apply_hardware_mode(&z, &restore_mode);
        }
        drv.shutdown();
    }
}

fn run_runtime_demo(args: &Args) {
    println!("\n=== Full zerorgb Runtime Demo ===");
    let mut cfg = RuntimeConfig::from_env();
    cfg.enable_hidapi = false;
    cfg.enable_usb = false;
    cfg.enable_gpu_i2c = false;
    cfg.enable_smbus_ram = true;
    cfg.plugin_dirs.clear();
    cfg.state_path = std::env::temp_dir().join("zerorgb-ram-probe-state.json");

    let rt = Runtime::start(cfg).expect("Runtime::start");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut devs = Vec::new();
    while std::time::Instant::now() < deadline {
        if let Ok(Response::Devices(list)) = rt.query(Query::Devices) {
            if !list.is_empty() {
                devs = list;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    log_line(&format!("Runtime detected {} RAM device(s):", devs.len()));
    for d in &devs {
        log_line(&format!("  {} ({})", d.info.id, d.info.name));
    }
    if devs.is_empty() {
        rt.shutdown();
        return;
    }

    let ene_addrs: Vec<u8> = devs
        .iter()
        .filter_map(|d| d.info.id.as_str().rsplit('/').next())
        .filter_map(|s| u8::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .collect();
    let readback_backend = PawnioSmbusBackend::new();
    let readback_buses = readback_backend.enumerate().unwrap_or_default();
    let dram_bus = readback_buses
        .iter()
        .find(|b| b.info().is_dram_smbus() && !probe_spd_slots_readonly(b.as_ref()).is_empty());

    let colors = if let Some(hex) = &args.color {
        vec![("custom", parse_rgb(hex))]
    } else {
        vec![
            ("RED", Rgb::new(255, 0, 0)),
            ("GREEN", Rgb::new(0, 255, 0)),
            ("BLUE", Rgb::new(0, 0, 255)),
            ("WHITE", Rgb::new(255, 255, 255)),
        ]
    };
    for (label, c) in colors {
        log_line(&format!(
            ">>> Runtime SetLighting: {label} ({}) for {}s",
            c.to_hex(),
            args.hold_secs
        ));
        match rt.execute(
            Command::SetLighting {
                target: Target::All,
                mode: LightingMode::Static { color: c },
                ttl_secs: Some(args.hold_secs + 10),
            },
            Origin::Cli,
        ) {
            Ok(_) => log_line(&format!("  SetLighting {label}: OK")),
            Err(e) => log_line(&format!("  SetLighting {label}: ERROR: {e}")),
        }
        // Runtime SetLighting is asynchronous across per-DIMM worker threads (~1.85s for 2 DIMMs).
        // Wait for both workers to finish before reading back ENE registers on the same SMBus.
        std::thread::sleep(Duration::from_millis(2500));
        if let Some(bus) = dram_bus {
            for &addr in &ene_addrs {
                verify_ene_readback(bus.as_ref(), addr, c);
            }
        }
        std::thread::sleep(Duration::from_secs(args.hold_secs));
    }

    let restore = if args.restore.eq_ignore_ascii_case("off") {
        LightingMode::Off
    } else {
        LightingMode::Effect {
            effect: args.restore.clone(),
            params: EffectParams::default(),
        }
    };
    let _ = rt.execute(
        Command::SetLighting {
            target: Target::All,
            mode: restore,
            ttl_secs: None,
        },
        Origin::Cli,
    );
    log_line(&format!(">>> Restored mode {:?}", args.restore));
    std::thread::sleep(Duration::from_millis(500));
    rt.shutdown();
    let _ = std::fs::remove_file(std::env::temp_dir().join("zerorgb-ram-probe-state.json"));
}

fn run_diag(buses: &[std::sync::Arc<dyn SmbusBus>]) {
    let Some(bus) = buses
        .iter()
        .find(|b| b.info().is_dram_smbus() && !probe_spd_slots_readonly(b.as_ref()).is_empty())
    else {
        println!("No DRAM SMBus with SPD found");
        return;
    };
    let bus = bus.as_ref();
    for &addr in &[0x71u8, 0x73u8] {
        println!("\n=== Diag addr 0x{addr:02X} ===");
        let mut name = [0u8; 16];
        for (i, b) in name.iter_mut().enumerate() {
            *b = ene_read_reg(bus, addr, 0x1000 + i as u16).unwrap_or(0xFF);
        }
        println!(
            "device_name (no delay): {:?}",
            String::from_utf8_lossy(&name)
        );

        // Test 1: write_block_data (0x03) without delay
        for led in 0..8u16 {
            let reg = 0x8160 + led * 3;
            let _ = bus.write_word_data(addr, 0x00, reg.swap_bytes());
            let r = bus.write_block_data(addr, 0x03, &[0xAA, 0xBB, 0xCC]);
            if r.is_err() {
                println!("  block write led {led} err: {r:?}");
            }
        }
        let mut buf1 = [0u8; 24];
        for (i, b) in buf1.iter_mut().enumerate() {
            *b = ene_read_reg(bus, addr, 0x8160 + i as u16).unwrap_or(0xEE);
        }
        println!("after block_write (0ms delay): {:02X?}", &buf1[..]);

        // Test 2: byte writes (0x01) with 1ms delay after each ENE op
        for led in 0..8u16 {
            let reg = 0x8160 + led * 3;
            let _ = bus.write_word_data(addr, 0x00, reg.swap_bytes());
            std::thread::sleep(Duration::from_millis(1));
            let _ = bus.write_byte_data(addr, 0x01, 0x11);
            std::thread::sleep(Duration::from_millis(1));
            let _ = bus.write_byte_data(addr, 0x01, 0x22);
            std::thread::sleep(Duration::from_millis(1));
            let _ = bus.write_byte_data(addr, 0x01, 0x33);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut buf2 = [0u8; 24];
        for (i, b) in buf2.iter_mut().enumerate() {
            *b = ene_read_reg(bus, addr, 0x8160 + i as u16).unwrap_or(0xEE);
        }
        println!("after byte_write (1ms delay):  {:02X?}", &buf2[..]);

        // Test 3: single 24-byte read or individual reads with 1ms delay
        let mut buf3 = [0u8; 24];
        for (i, b) in buf3.iter_mut().enumerate() {
            let _ = bus.write_word_data(addr, 0x00, (0x8160 + i as u16).swap_bytes());
            std::thread::sleep(Duration::from_millis(1));
            *b = bus.read_byte_data(addr, 0x81).unwrap_or(0xEE);
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("re-read with 1ms delay:        {:02X?}", &buf3[..]);
    }
}
