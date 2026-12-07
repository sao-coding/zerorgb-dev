//! Verbatim copies (marked "copy") of lian-li-linux code, MIT, Copyright (c) 2026 sgtaziz,
//! commit ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109:
//!   crates/lianli-devices/src/crypto.rs     PacketBuilder::{build, build_winusb, header, ...}
//!   crates/lianli-devices/src/slv3_lcd.rs   init sequence, send_frame, set_brightness, LUT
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

    // copy: PacketBuilder::header
    pub fn header(&mut self, payload_size: usize, command: u8, include_size: bool) -> Vec<u8> {
        if include_size {
            self.build(command, &(payload_size as u32).to_be_bytes())
        } else {
            self.build(command, &[])
        }
    }

    // copy: PacketBuilder::lcd_revision_header
    pub fn lcd_revision_header(&mut self) -> Vec<u8> {
        self.build_winusb(0x80, &[])
    }

    // copy: PacketBuilder::brightness_header
    pub fn brightness_header(&mut self, brightness: u8) -> Vec<u8> {
        self.build(CMD_BRIGHTNESS, &[brightness.min(100)])
    }

    // copy: PacketBuilder::frame_rate_header
    pub fn frame_rate_header(&mut self, fps: u8) -> Vec<u8> {
        self.build(CMD_FRAME_RATE, &[fps])
    }
}

/// `MAX_PAYLOAD` of ScreenInfo::WIRELESS_LCD (lianli-shared/src/screen.rs).
pub const MAX_PAYLOAD: usize = 102_400 - 512;

/// The three packets of `Slv3LcdDevice::send_init` (writes only), in order.
/// copy of the write order in slv3_lcd.rs send_init: revision, frame rate 120, GetVer.
pub fn init_packets(builder: &mut PacketBuilder) -> Vec<Vec<u8>> {
    let check = builder.lcd_revision_header();
    let fps = builder.frame_rate_header(120);
    let ver = builder.header(0, 0x0A, false);
    vec![check, fps, ver]
}

/// `Slv3LcdDevice::send_frame` (after init): one 102400-byte write.
pub fn frame_packet(builder: &mut PacketBuilder, frame: &[u8]) -> Result<Vec<u8>, String> {
    if frame.len() > MAX_PAYLOAD {
        return Err(format!("frame payload {} exceeds LCD payload limit {}", frame.len(), MAX_PAYLOAD));
    }
    let header = builder.header(frame.len(), 0x65, true);
    let mut packet = vec![0u8; 102_400];
    packet[..512].copy_from_slice(&header);
    packet[512..512 + frame.len()].copy_from_slice(frame);
    Ok(packet)
}

/// `Slv3LcdDevice::set_brightness` (after init): one 512-byte write.
pub fn brightness_packet(builder: &mut PacketBuilder, brightness: u8) -> Vec<u8> {
    let mapped = slv3_brightness_lut(brightness);
    builder.brightness_header(mapped)
}

// copy: slv3_brightness_lut
pub fn slv3_brightness_lut(value: u8) -> u8 {
    const ANCHORS: &[(u8, u8)] = &[(0, 0), (25, 10), (50, 30), (75, 40), (100, 100)];
    let v = value.min(100);
    if let Ok(idx) = ANCHORS.binary_search_by_key(&v, |&(in_v, _)| in_v) {
        return ANCHORS[idx].1;
    }
    let pos = ANCHORS
        .iter()
        .position(|&(in_v, _)| in_v > v)
        .unwrap_or(ANCHORS.len());
    let (lo_in, lo_out) = ANCHORS[pos - 1];
    let (hi_in, hi_out) = ANCHORS[pos];
    let span = (hi_in - lo_in) as u32;
    if span == 0 {
        return lo_out;
    }
    let num = (v - lo_in) as u32;
    let step_lo = (hi_out as u32).saturating_sub(lo_out as u32);
    lo_out.saturating_add(((num * step_lo + span / 2) / span) as u8)
}
