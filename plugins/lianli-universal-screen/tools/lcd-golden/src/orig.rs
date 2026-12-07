//! Verbatim copies (marked "copy") of lian-li-linux code, MIT, Copyright (c) 2026 sgtaziz,
//! commit ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109:
//!   crates/lianli-devices/src/crypto.rs     PacketBuilder::{build, build_winusb, header, ...}
//!   crates/lianli-devices/src/winusb/lcd/{slv3,core}.rs   init sequence, send_frame, set_brightness
//!
//! Deviations from the originals, all for testing:
//!   * the timestamp is injected (`forced_ts`) instead of read from `Instant`;
//!   * every built header is also recorded (`log`) so `gen` can print what was built;
//!   * the USB transfers are replaced by returning the packets.

use cbc::Encryptor;
use des::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use des::Des;

pub const DES_KEY: [u8; 8] = *b"slv3tuzx";

type DesCbc = Encryptor<Des>;

pub const CMD_GET_VER: u8 = 0x0A;
pub const CMD_BRIGHTNESS: u8 = 0x0E;
pub const CMD_FRAME_RATE: u8 = 0x0F;
pub const CMD_PUSH_JPG: u8 = 0x65;

/// What a header was built from (the plaintext fields).
#[derive(Clone, Debug)]
pub struct Built {
    pub command: u8,
    pub winusb: bool,
    pub params: Vec<u8>,
}

pub struct PacketBuilder {
    pub forced_ts: u32,
    pub log: Vec<Built>,
}

impl PacketBuilder {
    pub fn new(ts: u32) -> Self {
        Self { forced_ts: ts, log: Vec::new() }
    }

    // copy: PacketBuilder::build (timestamp injected)
    pub fn build(&mut self, command: u8, params: &[u8]) -> Vec<u8> {
        self.log.push(Built { command, winusb: false, params: params.to_vec() });
        let mut buf = vec![0u8; 504 + 8];
        buf[0] = command;
        buf[2] = 0x1A;
        buf[3] = 0x6D;

        let ts = self.forced_ts;
        buf[4..8].copy_from_slice(&ts.to_le_bytes());

        let copy_len = params.len().min(496);
        buf[8..8 + copy_len].copy_from_slice(&params[..copy_len]);

        let cipher = DesCbc::new_from_slices(&DES_KEY, &DES_KEY)
            .expect("DES key and IV must both be 8 bytes");
        cipher
            .encrypt_padded_mut::<Pkcs7>(&mut buf, 504)
            .expect("padding")
            .to_vec()
    }

    // copy: PacketBuilder::build_winusb (timestamp injected)
    pub fn build_winusb(&mut self, command: u8, params: &[u8]) -> Vec<u8> {
        self.log.push(Built { command, winusb: true, params: params.to_vec() });
        let mut buf = vec![0u8; 508];
        buf[0] = command;
        buf[2] = 0x1A;
        buf[3] = 0x6D;

        let ts = self.forced_ts;
        buf[4..8].copy_from_slice(&ts.to_le_bytes());

        let copy_len = params.len().min(492);
        buf[8..8 + copy_len].copy_from_slice(&params[..copy_len]);

        let cipher = DesCbc::new_from_slices(&DES_KEY, &DES_KEY)
            .expect("DES key and IV must both be 8 bytes");
        let encrypted = cipher
            .encrypt_padded_mut::<Pkcs7>(&mut buf, 500)
            .expect("padding")
            .to_vec();

        let mut out = vec![0u8; 512];
        out[..504].copy_from_slice(&encrypted);
        out[510] = 0xa1;
        out[511] = 0x1a;
        out
    }

}

/// `max_payload` of ScreenInfo::UNIVERSAL_SCREEN (lianli-shared/src/screen.rs).
pub const MAX_PAYLOAD: usize = 512_000;

// copy: PacketBuilder::{get_ver_header_winusb, frame_rate_header_winusb, get_h264_block_header_winusb,
// stop_clock_header_winusb, stop_play_header_winusb, query_buffer_level_header_winusb,
// jpeg_header_winusb, brightness_header_winusb}
impl PacketBuilder {
    pub fn get_ver_header_winusb(&mut self) -> Vec<u8> {
        self.build_winusb(CMD_GET_VER, &[])
    }
    pub fn frame_rate_header_winusb(&mut self, fps: u8) -> Vec<u8> {
        self.build_winusb(CMD_FRAME_RATE, &[fps])
    }
    pub fn get_h264_block_header_winusb(&mut self) -> Vec<u8> {
        self.build_winusb(0x11, &[])
    }
    pub fn stop_clock_header_winusb(&mut self) -> Vec<u8> {
        self.build_winusb(0x34, &[0])
    }
    pub fn stop_play_header_winusb(&mut self) -> Vec<u8> {
        self.build_winusb(0x7B, &[])
    }
    pub fn query_buffer_level_header_winusb(&mut self) -> Vec<u8> {
        self.build_winusb(0x7A, &[])
    }
    pub fn jpeg_header_winusb(&mut self, jpeg_size: usize) -> Vec<u8> {
        self.build_winusb(CMD_PUSH_JPG, &(jpeg_size as u32).to_be_bytes())
    }
    pub fn brightness_header_winusb(&mut self, brightness: u8) -> Vec<u8> {
        self.build_winusb(CMD_BRIGHTNESS, &[brightness.min(100)])
    }
}

/// The writes of `Slv3WinUsbLcd::do_init` (non-flex) that the plugin sends, in order:
/// stop_playback (StopPlay), read_firmware (GetVer), set_frame_rate(120), query_h264_block,
/// StopClock. Not ported on purpose: SyncClock (needs the wall clock) and clear_layers.
pub fn init_packets(builder: &mut PacketBuilder) -> Vec<Vec<u8>> {
    let stop_play = builder.stop_play_header_winusb();
    let ver = builder.get_ver_header_winusb();
    let fps = builder.frame_rate_header_winusb(120);
    let block = builder.get_h264_block_header_winusb();
    let stop_clock = builder.stop_clock_header_winusb();
    vec![stop_play, ver, fps, block, stop_clock]
}

/// `WinUsbLcdCore::send_frame` (non-PNG screen): header + frame, no padding.
pub fn frame_packet(builder: &mut PacketBuilder, frame: &[u8]) -> Result<Vec<u8>, String> {
    if frame.len() > MAX_PAYLOAD {
        return Err(format!("frame payload {} exceeds LCD limit {}", frame.len(), MAX_PAYLOAD));
    }
    let header = builder.jpeg_header_winusb(frame.len());
    let total = 512 + frame.len();
    let mut packet = vec![0u8; total];
    packet[..512].copy_from_slice(&header);
    packet[512..total].copy_from_slice(frame);
    Ok(packet)
}

/// `WinUsbLcdCore::set_brightness_val`.
pub fn brightness_packet(builder: &mut PacketBuilder, brightness: u8) -> Vec<u8> {
    builder.brightness_header_winusb(brightness)
}

/// `WinUsbLcdCore::query_buffer_level` (one poll of `wait_buffer`).
pub fn poll_packet(builder: &mut PacketBuilder) -> Vec<u8> {
    builder.query_buffer_level_header_winusb()
}
