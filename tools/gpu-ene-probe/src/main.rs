//! gpu-ene-probe: read-only probe of the ENE RGB controller on an allow-listed ASUS NVIDIA GPU.
//! See `docs/hardware/gpu-ene-probe.md`.

use clap::Parser;
use gpu_ene_probe::{
    gate, probe, render_report, ProbeOptions, ReadOnlyGuard, SimEne, Trace, Txn,
    FULL_PROBE_TRANSACTIONS,
};
use zerorgb_nvapi_i2c::{I2cBus, NvApi, PciIds};

#[derive(Parser)]
#[command(
    version,
    about = "Read-only probe for the ENE RGB controller on ASUS NVIDIA GPUs (NvAPI I2C)"
)]
struct Args {
    /// Do not call NvAPI: print every call and bus transaction the probe would issue,
    /// against a simulated controller (placeholder values).
    #[arg(long)]
    dry_run: bool,
    /// Print every I2C transaction as it happens (always on with --dry-run).
    #[arg(long)]
    trace: bool,
    /// Stop after the presence + signature reads: no writes of any kind.
    #[arg(long)]
    signature_only: bool,
}

const EXIT_PASS: i32 = 0;
const EXIT_GATE_FAIL: i32 = 1;
const EXIT_ENV_FAIL: i32 = 2;

fn main() {
    let args = Args::parse();
    println!("gpu-ene-probe {} (READ-ONLY)", env!("CARGO_PKG_VERSION"));
    println!(
        "Mode: {}{}",
        if args.dry_run {
            "DRY RUN (no NvAPI calls)"
        } else {
            "LIVE (NvAPI)"
        },
        if args.signature_only {
            ", --signature-only (zero writes)"
        } else {
            ""
        }
    );
    let opts = ProbeOptions {
        signature_only: args.signature_only,
    };
    let code = if args.dry_run {
        dry_run(&opts)
    } else {
        live(&args, &opts)
    };
    std::process::exit(code);
}

fn print_gate(
    index: usize,
    pci: Option<&PciIds>,
    err: Option<String>,
) -> Option<&'static gpu_ene_probe::TargetCard> {
    match (pci, err) {
        (Some(p), _) => {
            println!("  GPU #{index}: PCI {p}");
            match gate(Some(p)) {
                Some(t) => {
                    println!(
                        "    [PASS] PCI gate (spec 3.1): {} -> port {}, address 0x{:02X}",
                        t.name, t.port, t.address
                    );
                    Some(t)
                }
                None => {
                    println!("    [FAIL] PCI gate (spec 3.1): not allow-listed -> not touched");
                    None
                }
            }
        }
        (None, e) => {
            println!(
                "  GPU #{index}: PCI identifiers unavailable ({})",
                e.unwrap_or_default()
            );
            println!("    [FAIL] PCI gate (spec 3.1): no PCI ids -> not touched");
            None
        }
    }
}

fn run_probe<B: I2cBus>(bus: B, live_trace: bool, opts: &ProbeOptions) -> i32 {
    let hook = move |n: usize, t: &Txn| {
        if live_trace {
            println!("    #{n:03} {t}");
        }
    };
    let mut bus = ReadOnlyGuard::new(Trace::with_hook(bus, hook));
    let report = probe(&mut bus, opts);
    let log = &bus.inner().log;
    let writes = log.iter().filter(|t| t.is_write()).count();
    println!(
        "  Bus transactions: {} total, {} read(s), {} write(s) (every write = ENE address select, cmd 0x00); full probe = {}",
        log.len(),
        log.len() - writes,
        writes,
        FULL_PROBE_TRANSACTIONS
    );
    if !live_trace {
        if let Some(last) = log.last().filter(|t| !t.is_ok()) {
            println!("  Last transaction: #{:03} {last}", log.len());
        }
    }
    print!("{}", render_report(&report));
    if report.passed() {
        EXIT_PASS
    } else {
        EXIT_GATE_FAIL
    }
}

fn live(args: &Args, opts: &ProbeOptions) -> i32 {
    let api = match NvApi::load() {
        Ok(a) => a,
        Err(e) => {
            println!("[FAIL] NvAPI load/initialise: {e}");
            return EXIT_ENV_FAIL;
        }
    };
    println!("[PASS] NvAPI loaded and initialised");
    let gpus = match api.gpus() {
        Ok(g) => g,
        Err(e) => {
            println!("[FAIL] GPU enumeration: {e}");
            return EXIT_ENV_FAIL;
        }
    };
    println!("NVIDIA GPUs: {}", gpus.len());
    let mut targets = Vec::new();
    for g in &gpus {
        if let Some(t) = print_gate(
            g.index,
            g.pci.as_ref().ok(),
            g.pci.err().map(|e| e.to_string()),
        ) {
            targets.push((*g, t));
        }
    }
    if targets.is_empty() {
        println!("RESULT: FAIL: no allow-listed GPU; no I2C traffic issued");
        return EXIT_GATE_FAIL;
    }
    let mut code = EXIT_PASS;
    for (g, t) in targets {
        println!(
            "Probing GPU #{}: port {}, 7-bit address 0x{:02X} (8-bit 0x{:02X})",
            g.index,
            t.port,
            t.address,
            t.address << 1
        );
        let dev = match api.device(&g, t.port, t.address) {
            Ok(d) => d,
            Err(e) => {
                println!("  [FAIL] cannot bind I2C device: {e}");
                code = EXIT_ENV_FAIL;
                continue;
            }
        };
        code = code.max(run_probe(dev, args.trace, opts));
    }
    code
}

fn dry_run(opts: &ProbeOptions) -> i32 {
    println!("Would load nvapi64.dll and resolve via nvapi_QueryInterface:");
    for (id, name) in [
        (0x0150_E828u32, "NvAPI_Initialize"),
        (0xD22B_DD7E, "NvAPI_Unload"),
        (0xE5AC_921F, "NvAPI_EnumPhysicalGPUs"),
        (0x2DDF_B66E, "NvAPI_GPU_GetPCIIdentifiers"),
        (0x4D7B_0709, "NvAPI_I2CReadEx"),
        (0x283A_C65A, "NvAPI_I2CWriteEx"),
    ] {
        println!("  0x{id:08X} {name}");
    }
    println!("Would call NvAPI_Initialize, NvAPI_EnumPhysicalGPUs, then NvAPI_GPU_GetPCIIdentifiers per GPU.");
    println!("Simulating one GPU with the allow-listed ids:");
    let pci = PciIds::from_raw(0x2C05_10DE, 0x8A37_1043, 0xA1);
    let Some(t) = print_gate(0, Some(&pci), None) else {
        return EXIT_GATE_FAIL;
    };
    println!(
        "Each transaction below = one NvAPI_I2CReadEx/WriteEx call: NV_I2C_INFO_V3 version 0x00030040, \
         port {} (port-id-set 1), is-DDC 0, display mask 0, device address 0x{:02X}, speed 0xFFFF / default.",
        t.port,
        t.address << 1
    );
    println!("SIMULATED controller (placeholder version AUMA0-E6K5-0107, zeroed registers; NOT real data):");
    run_probe(SimEne::new("AUMA0-E6K5-0107"), true, opts)
}
