//! Read-only USB inventory: lists every USB device with its driver, interfaces and
//! endpoints. Never claims interfaces or sends data. Usage: `list_usb [vid_hex ...]`.
use nusb::MaybeFuture;

fn main() {
    let filter: Vec<u16> = std::env::args()
        .skip(1)
        .filter_map(|a| u16::from_str_radix(a.trim_start_matches("0x"), 16).ok())
        .collect();
    let devices = match nusb::list_devices().wait() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("enumeration failed: {e}");
            std::process::exit(1);
        }
    };
    for dev in devices {
        if !filter.is_empty() && !filter.contains(&dev.vendor_id()) {
            continue;
        }
        println!(
            "{:04x}:{:04x} {:?} {:?} serial={:?} driver={:?} port_chain={:?}",
            dev.vendor_id(),
            dev.product_id(),
            dev.manufacturer_string().unwrap_or(""),
            dev.product_string().unwrap_or(""),
            dev.serial_number(),
            dev.driver(),
            dev.port_chain(),
        );
        for i in dev.interfaces() {
            println!(
                "  if#{} class={:02x}/{:02x}/{:02x} {:?}",
                i.interface_number(),
                i.class(),
                i.subclass(),
                i.protocol(),
                i.interface_string().unwrap_or("")
            );
        }
        match dev.open().wait() {
            Ok(d) => {
                for cfg in d.configurations() {
                    for alt in cfg.interface_alt_settings() {
                        println!(
                            "  cfg{} if#{} alt{}:",
                            cfg.configuration_value(),
                            alt.interface_number(),
                            alt.alternate_setting()
                        );
                        for ep in alt.endpoints() {
                            println!(
                                "    ep 0x{:02x} {:?} {:?} max_packet={}",
                                ep.address(),
                                ep.transfer_type(),
                                ep.direction(),
                                ep.max_packet_size()
                            );
                        }
                    }
                }
            }
            Err(e) => println!("  (open failed: {e})"),
        }
    }
}
