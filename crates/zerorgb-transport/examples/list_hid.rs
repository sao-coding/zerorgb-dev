//! Phase-0 diagnostics: prints every HID interface visible to hidapi.
//! Run with `cargo run -p zerorgb-transport --example list_hid`.

use zerorgb_core::transport::HidBackend;
use zerorgb_transport::HidApiBackend;

fn main() -> zerorgb_core::Result<()> {
    let backend = HidApiBackend::new()?;
    let devices = backend.enumerate()?;
    println!("{} HID interface(s)", devices.len());
    for d in devices {
        println!(
            "{:04x}:{:04x}  usage_page=0x{:04x} usage=0x{:02x} interface={:>2}  product={:?}  path={}",
            d.vendor_id,
            d.product_id,
            d.usage_page,
            d.usage,
            d.interface_number,
            d.product.as_deref().unwrap_or("-"),
            d.path,
        );
    }
    Ok(())
}
