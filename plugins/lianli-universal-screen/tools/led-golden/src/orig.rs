//! Verbatim copy of the packet building of `WinUsbLedDevice::send_frame` from
//! sgtaziz/lian-li-linux (MIT, Copyright (c) 2026 sgtaziz),
//! crates/lianli-devices/src/winusb/led.rs at ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109.
//! Only the USB write was replaced by pushing the packet into a Vec.

pub const LEDS_PER_CHUNK: usize = 20;
pub const PACKET_SIZE: usize = 64;
pub const CMD_SET_LEDS: u8 = 0x11;
/// `WinUsbLedDriver::open` passes 60 as the LED count.
pub const LED_COUNT: usize = 60;

pub fn build_frame_packets(colors: &[[u8; 3]]) -> Vec<[u8; PACKET_SIZE]> {
    let total = LED_COUNT;
    let chunks = total.div_ceil(LEDS_PER_CHUNK);
    let mut padded: Vec<[u8; 3]> = colors.iter().copied().take(total).collect();
    padded.resize(total, [0, 0, 0]);

    let mut out = Vec::new();
    for chunk in 0..chunks {
        let mut packet = [0u8; PACKET_SIZE];
        packet[0] = CMD_SET_LEDS;
        packet[1] = (chunk * LEDS_PER_CHUNK) as u8;
        let start = chunk * LEDS_PER_CHUNK;
        let end = (start + LEDS_PER_CHUNK).min(total);
        for (i, c) in padded[start..end].iter().enumerate() {
            let off = 4 + i * 3;
            packet[off] = c[0];
            packet[off + 1] = c[1];
            packet[off + 2] = c[2];
        }
        out.push(packet);
    }
    out
}
