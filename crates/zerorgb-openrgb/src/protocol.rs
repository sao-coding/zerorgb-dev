//! OpenRGB SDK network protocol: packet framing and controller serialization (versions 0..=4).
//!
//! Byte layouts ported from OpenRGB (`NetworkProtocol.h`, `NetworkServer.cpp`,
//! `RGBController/RGBController.cpp`, `RGBController/RGBControllerInterface.h`),
//! Copyright (C) Adam Honse and the OpenRGB contributors, licensed GPL-2.0-or-later.
//! This port is distributed under AGPL-3.0-or-later (GPL-2.0-or-later code may be combined).
//!
//! Everything is little-endian. Strings are `u16 len` (including the trailing NUL) followed by
//! the bytes and a NUL. Colors are `u32` `0x00BBGGRR` (red in the lowest byte).

use std::fmt;

pub const MAGIC: &[u8; 4] = b"ORGB";
pub const HEADER_LEN: usize = 16;
/// Largest packet OpenRGB accepts (8 MiB).
pub const MAX_PACKET_SIZE: u32 = 8 * 1024 * 1024;
/// Highest protocol version this server serializes. OpenRGB master is at 6; 5 and 6 change the
/// controller layout (zone flags, LED alternate names, per-zone modes, ids, acks) and are not
/// implemented. Clients negotiate down: `min(client, 4)`.
pub const MAX_PROTOCOL_VERSION: u32 = 4;
pub const DEFAULT_PORT: u16 = 6742;

/// Packet ids (`NetworkProtocol.h`).
pub mod id {
    pub const REQUEST_CONTROLLER_COUNT: u32 = 0;
    pub const REQUEST_CONTROLLER_DATA: u32 = 1;
    pub const ACK: u32 = 10;
    pub const REQUEST_PROTOCOL_VERSION: u32 = 40;
    pub const SET_CLIENT_NAME: u32 = 50;
    pub const SET_SERVER_NAME: u32 = 51;
    pub const SET_CLIENT_FLAGS: u32 = 52;
    pub const SET_SERVER_FLAGS: u32 = 53;
    pub const SET_CLIENT_HOSTNAME: u32 = 54;
    pub const SET_SERVER_HOSTNAME: u32 = 55;
    pub const DEVICE_LIST_UPDATED: u32 = 100;
    pub const REQUEST_RESCAN_DEVICES: u32 = 140;
    pub const PROFILEMANAGER_GET_PROFILE_LIST: u32 = 150;
    pub const PROFILEMANAGER_SAVE_PROFILE: u32 = 151;
    pub const PROFILEMANAGER_LOAD_PROFILE: u32 = 152;
    pub const PROFILEMANAGER_DELETE_PROFILE: u32 = 153;
    pub const PLUGINMANAGER_GET_PLUGIN_LIST: u32 = 200;
    pub const PLUGINMANAGER_PLUGIN_SPECIFIC: u32 = 201;
    pub const RGBCONTROLLER_RESIZEZONE: u32 = 1000;
    pub const RGBCONTROLLER_UPDATELEDS: u32 = 1050;
    pub const RGBCONTROLLER_UPDATEZONELEDS: u32 = 1051;
    pub const RGBCONTROLLER_UPDATESINGLELED: u32 = 1052;
    pub const RGBCONTROLLER_SETCUSTOMMODE: u32 = 1100;
    pub const RGBCONTROLLER_UPDATEMODE: u32 = 1101;
    pub const RGBCONTROLLER_SAVEMODE: u32 = 1102;
}

/// `device_type` enum values (`RGBControllerInterface.h`). Only the ones we emit.
pub mod device_type {
    pub const MOTHERBOARD: u32 = 0;
    pub const DRAM: u32 = 1;
    pub const GPU: u32 = 2;
    pub const COOLER: u32 = 3;
    pub const LEDSTRIP: u32 = 4;
    pub const KEYBOARD: u32 = 5;
    pub const MOUSE: u32 = 6;
    pub const LIGHT: u32 = 11;
    /// `DEVICE_TYPE_UNKNOWN` is the last enumerator; its value grew over releases (19 in 0.9,
    /// 21 now). Older clients reject values they do not know, so unknown devices are reported
    /// as accessories (17, present since 0.8) instead.
    pub const UNKNOWN_COMPAT: u32 = 17;
}

pub mod mode_flag {
    pub const HAS_SPEED: u32 = 1 << 0;
    pub const HAS_DIRECTION_LR: u32 = 1 << 1;
    pub const HAS_BRIGHTNESS: u32 = 1 << 4;
    pub const HAS_PER_LED_COLOR: u32 = 1 << 5;
    pub const HAS_MODE_SPECIFIC_COLOR: u32 = 1 << 6;
    pub const MANUAL_SAVE: u32 = 1 << 8;
}

pub mod color_mode {
    pub const NONE: u32 = 0;
    pub const PER_LED: u32 = 1;
    pub const MODE_SPECIFIC: u32 = 2;
}

pub mod zone_type {
    pub const SINGLE: u32 = 0;
    pub const LINEAR: u32 = 1;
    pub const MATRIX: u32 = 2;
}

pub const DIRECTION_LEFT: u32 = 0;
pub const DIRECTION_RIGHT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    BadMagic,
    TooLarge(u32),
    Truncated,
    Invalid(&'static str),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "bad packet magic"),
            Self::TooLarge(n) => write!(f, "packet of {n} bytes exceeds the limit"),
            Self::Truncated => write!(f, "truncated packet"),
            Self::Invalid(what) => write!(f, "invalid {what}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub dev_idx: u32,
    pub pkt_id: u32,
    pub size: u32,
}

pub fn parse_header(buf: &[u8; HEADER_LEN]) -> Result<Header, ProtocolError> {
    if &buf[0..4] != MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    let u = |o: usize| u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
    let h = Header {
        dev_idx: u(4),
        pkt_id: u(8),
        size: u(12),
    };
    if h.size > MAX_PACKET_SIZE {
        return Err(ProtocolError::TooLarge(h.size));
    }
    Ok(h)
}

/// A complete packet: header followed by `payload`.
pub fn encode_packet(dev_idx: u32, pkt_id: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER_LEN + payload.len());
    v.extend_from_slice(MAGIC);
    v.extend_from_slice(&dev_idx.to_le_bytes());
    v.extend_from_slice(&pkt_id.to_le_bytes());
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

/// Cursor over a packet payload.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.remaining() < n {
            return Err(ProtocolError::Truncated);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub fn u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    pub fn u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn i32(&mut self) -> Result<i32, ProtocolError> {
        self.u32().map(|v| v as i32)
    }
    /// `u16 len` + bytes (the trailing NUL, if any, is dropped).
    pub fn string(&mut self) -> Result<String, ProtocolError> {
        let len = self.u16()? as usize;
        let b = self.take(len)?;
        Ok(trim_nul(b))
    }
}

/// Bytes up to the first NUL, lossily decoded.
pub fn trim_nul(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    /// `u16 len` (with NUL) + bytes + NUL. Over-long strings are cut at a char boundary.
    pub fn string(&mut self, s: &str) {
        let mut end = s.len().min(u16::MAX as usize - 1);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u16((end + 1) as u16);
        self.0.extend_from_slice(&s.as_bytes()[..end]);
        self.0.push(0);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Led {
    pub name: String,
    pub value: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixMap {
    pub height: u32,
    pub width: u32,
    pub map: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    pub name: String,
    pub kind: u32,
    pub leds_min: u32,
    pub leds_max: u32,
    pub leds_count: u32,
    pub matrix: Option<MatrixMap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mode {
    pub name: String,
    pub value: u32,
    pub flags: u32,
    pub speed_min: u32,
    pub speed_max: u32,
    pub brightness_min: u32,
    pub brightness_max: u32,
    pub colors_min: u32,
    pub colors_max: u32,
    pub speed: u32,
    pub brightness: u32,
    pub direction: u32,
    pub color_mode: u32,
    pub colors: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Controller {
    pub kind: u32,
    pub name: String,
    pub vendor: String,
    pub description: String,
    pub version: String,
    pub serial: String,
    pub location: String,
    pub active_mode: i32,
    pub modes: Vec<Mode>,
    pub zones: Vec<Zone>,
    pub leds: Vec<Led>,
    pub colors: Vec<u32>,
}

/// `GetModeDescriptionData`. Fields `< 3` / `>= 3` follow the protocol version.
pub fn write_mode(w: &mut Writer, m: &Mode, version: u32) {
    w.string(&m.name);
    w.u32(m.value);
    w.u32(m.flags);
    w.u32(m.speed_min);
    w.u32(m.speed_max);
    if version >= 3 {
        w.u32(m.brightness_min);
        w.u32(m.brightness_max);
    }
    w.u32(m.colors_min);
    w.u32(m.colors_max);
    w.u32(m.speed);
    if version >= 3 {
        w.u32(m.brightness);
    }
    w.u32(m.direction);
    w.u32(m.color_mode);
    w.u16(m.colors.len() as u16);
    for c in &m.colors {
        w.u32(*c);
    }
}

/// `SetModeDescription`. Without brightness fields (version < 3) the brightness bounds stay 0.
pub fn read_mode(r: &mut Reader<'_>, version: u32) -> Result<Mode, ProtocolError> {
    let mut m = Mode {
        name: r.string()?,
        value: r.u32()?,
        flags: r.u32()?,
        ..Default::default()
    };
    m.speed_min = r.u32()?;
    m.speed_max = r.u32()?;
    if version >= 3 {
        m.brightness_min = r.u32()?;
        m.brightness_max = r.u32()?;
    }
    m.colors_min = r.u32()?;
    m.colors_max = r.u32()?;
    m.speed = r.u32()?;
    if version >= 3 {
        m.brightness = r.u32()?;
    }
    m.direction = r.u32()?;
    m.color_mode = r.u32()?;
    let n = r.u16()? as usize;
    // A hostile count cannot allocate more than the packet holds.
    if r.remaining() < n * 4 {
        return Err(ProtocolError::Truncated);
    }
    m.colors = (0..n).map(|_| r.u32()).collect::<Result<_, _>>()?;
    Ok(m)
}

fn write_zone(w: &mut Writer, z: &Zone, version: u32) {
    w.string(&z.name);
    w.u32(z.kind);
    w.u32(z.leds_min);
    w.u32(z.leds_max);
    w.u32(z.leds_count);
    match &z.matrix {
        Some(m) => {
            w.u16((8 + m.map.len() * 4) as u16);
            w.u32(m.height);
            w.u32(m.width);
            for v in &m.map {
                w.u32(*v);
            }
        }
        None => w.u16(0),
    }
    if version >= 4 {
        w.u16(0); // segments: not modelled
    }
}

fn read_zone(r: &mut Reader<'_>, version: u32) -> Result<Zone, ProtocolError> {
    let name = r.string()?;
    let kind = r.u32()?;
    let (leds_min, leds_max, leds_count) = (r.u32()?, r.u32()?, r.u32()?);
    let mlen = r.u16()? as usize;
    let matrix = if mlen > 0 {
        let (height, width) = (r.u32()?, r.u32()?);
        let cells = (height as usize)
            .checked_mul(width as usize)
            .ok_or(ProtocolError::Invalid("matrix"))?;
        if mlen != 8 + cells * 4 {
            return Err(ProtocolError::Invalid("matrix size"));
        }
        let map = (0..cells).map(|_| r.u32()).collect::<Result<_, _>>()?;
        Some(MatrixMap { height, width, map })
    } else {
        None
    };
    if version >= 4 {
        let nseg = r.u16()?;
        if nseg != 0 {
            return Err(ProtocolError::Invalid("segments are not supported"));
        }
    }
    Ok(Zone {
        name,
        kind,
        leds_min,
        leds_max,
        leds_count,
        matrix,
    })
}

/// The `REQUEST_CONTROLLER_DATA` reply payload: `u32 total size` + `GetDeviceDescriptionData`.
pub fn serialize_controller(c: &Controller, version: u32) -> Vec<u8> {
    let version = version.min(MAX_PROTOCOL_VERSION);
    let mut w = Writer::default();
    w.u32(0); // size, patched below
    w.u32(c.kind);
    w.string(&c.name);
    if version >= 1 {
        w.string(&c.vendor);
    }
    w.string(&c.description);
    w.string(&c.version);
    w.string(&c.serial);
    w.string(&c.location);
    w.u16(c.modes.len() as u16);
    w.i32(c.active_mode);
    for m in &c.modes {
        write_mode(&mut w, m, version);
    }
    w.u16(c.zones.len() as u16);
    for z in &c.zones {
        write_zone(&mut w, z, version);
    }
    w.u16(c.leds.len() as u16);
    for l in &c.leds {
        w.string(&l.name);
        w.u32(l.value);
    }
    w.u16(c.colors.len() as u16);
    for col in &c.colors {
        w.u32(*col);
    }
    let total = w.0.len() as u32;
    w.0[0..4].copy_from_slice(&total.to_le_bytes());
    w.0
}

/// Inverse of [`serialize_controller`] (used by tests and the bundled test client).
pub fn parse_controller(buf: &[u8], version: u32) -> Result<Controller, ProtocolError> {
    let mut r = Reader::new(buf);
    let size = r.u32()?;
    if size as usize != buf.len() {
        return Err(ProtocolError::Invalid("controller size"));
    }
    let kind = r.u32()?;
    let name = r.string()?;
    let vendor = if version >= 1 {
        r.string()?
    } else {
        String::new()
    };
    let description = r.string()?;
    let ver = r.string()?;
    let serial = r.string()?;
    let location = r.string()?;
    let nmodes = r.u16()? as usize;
    let active_mode = r.i32()?;
    let modes = (0..nmodes)
        .map(|_| read_mode(&mut r, version))
        .collect::<Result<_, _>>()?;
    let nzones = r.u16()? as usize;
    let zones = (0..nzones)
        .map(|_| read_zone(&mut r, version))
        .collect::<Result<_, _>>()?;
    let nleds = r.u16()? as usize;
    let leds = (0..nleds)
        .map(|_| {
            Ok(Led {
                name: r.string()?,
                value: r.u32()?,
            })
        })
        .collect::<Result<_, ProtocolError>>()?;
    let ncolors = r.u16()? as usize;
    let colors = (0..ncolors).map(|_| r.u32()).collect::<Result<_, _>>()?;
    Ok(Controller {
        kind,
        name,
        vendor,
        description,
        version: ver,
        serial,
        location,
        active_mode,
        modes,
        zones,
        leds,
        colors,
    })
}

pub fn rgb_to_u32(c: zerorgb_core::Rgb) -> u32 {
    u32::from(c.r) | u32::from(c.g) << 8 | u32::from(c.b) << 16
}

pub fn u32_to_rgb(v: u32) -> zerorgb_core::Rgb {
    zerorgb_core::Rgb::new(v as u8, (v >> 8) as u8, (v >> 16) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Controller {
        Controller {
            kind: device_type::LEDSTRIP,
            name: "Strip".into(),
            vendor: "ACME".into(),
            description: "d".into(),
            version: "v".into(),
            serial: "s".into(),
            location: "l".into(),
            active_mode: 0,
            modes: vec![Mode {
                name: "Direct".into(),
                value: 0,
                flags: mode_flag::HAS_PER_LED_COLOR,
                color_mode: color_mode::PER_LED,
                speed_max: 0,
                ..Default::default()
            }],
            zones: vec![Zone {
                name: "z".into(),
                kind: zone_type::LINEAR,
                leds_min: 2,
                leds_max: 2,
                leds_count: 2,
                matrix: None,
            }],
            leds: vec![
                Led {
                    name: "a".into(),
                    value: 0,
                },
                Led {
                    name: "b".into(),
                    value: 1,
                },
            ],
            colors: vec![0x0000_00ff, 0x00ff_0000],
        }
    }

    #[test]
    fn header_round_trip_and_checks() {
        let pkt = encode_packet(3, id::RGBCONTROLLER_UPDATELEDS, &[1, 2, 3]);
        assert_eq!(&pkt[..4], b"ORGB");
        assert_eq!(&pkt[4..16], &[3, 0, 0, 0, 0x1a, 0x04, 0, 0, 3, 0, 0, 0]);
        let h = parse_header(pkt[..16].try_into().unwrap()).unwrap();
        assert_eq!(
            h,
            Header {
                dev_idx: 3,
                pkt_id: 1050,
                size: 3
            }
        );
        let mut bad = pkt[..16].to_vec();
        bad[0] = b'X';
        assert_eq!(
            parse_header(bad[..].try_into().unwrap()),
            Err(ProtocolError::BadMagic)
        );
        let big = encode_packet(0, 0, &[]);
        let mut big: [u8; 16] = big.try_into().unwrap();
        big[12..16].copy_from_slice(&(MAX_PACKET_SIZE + 1).to_le_bytes());
        assert!(matches!(
            parse_header(&big),
            Err(ProtocolError::TooLarge(_))
        ));
    }

    /// Byte fixture derived by hand from `GetDeviceDescriptionData` (version 0, no vendor, no
    /// brightness, no segments) for a one-LED controller.
    #[test]
    fn controller_v0_fixture() {
        let c = Controller {
            kind: 4,
            name: "A".into(),
            vendor: "ignored".into(),
            description: "".into(),
            version: "".into(),
            serial: "".into(),
            location: "".into(),
            active_mode: 0,
            modes: vec![Mode {
                name: "D".into(),
                flags: 0x20,
                color_mode: 1,
                ..Default::default()
            }],
            zones: vec![Zone {
                name: "Z".into(),
                kind: 1,
                leds_min: 1,
                leds_max: 1,
                leds_count: 1,
                matrix: None,
            }],
            leds: vec![Led {
                name: "L".into(),
                value: 7,
            }],
            colors: vec![0x0003_0201],
        };
        let b = serialize_controller(&c, 0);
        #[rustfmt::skip]
        let mut expect: Vec<u8> = vec![
            0, 0, 0, 0,                 // total size (patched)
            4, 0, 0, 0,                 // type
            2, 0, b'A', 0,              // name
            1, 0, 0,                    // description ""
            1, 0, 0,                    // version ""
            1, 0, 0,                    // serial ""
            1, 0, 0,                    // location ""
            1, 0,                       // num modes
            0, 0, 0, 0,                 // active mode
            2, 0, b'D', 0,              // mode name
            0, 0, 0, 0,                 // value
            0x20, 0, 0, 0,              // flags
            0, 0, 0, 0,  0, 0, 0, 0,    // speed min/max
            0, 0, 0, 0,  0, 0, 0, 0,    // colors min/max
            0, 0, 0, 0,                 // speed
            0, 0, 0, 0,                 // direction
            1, 0, 0, 0,                 // color mode
            0, 0,                       // mode colors
            1, 0,                       // num zones
            2, 0, b'Z', 0,              // zone name
            1, 0, 0, 0,                 // zone type
            1, 0, 0, 0,  1, 0, 0, 0,  1, 0, 0, 0, // min/max/count
            0, 0,                       // matrix map size
            1, 0,                       // num leds
            2, 0, b'L', 0,  7, 0, 0, 0, // led
            1, 0,                       // num colors
            1, 2, 3, 0,                 // color
        ];
        let n = expect.len() as u32;
        expect[0..4].copy_from_slice(&n.to_le_bytes());
        assert_eq!(b, expect);
        let back = parse_controller(&b, 0).unwrap();
        assert_eq!(back.vendor, "");
        assert_eq!(back.leds, c.leds);
        assert_eq!(back.modes[0].flags, 0x20);
    }

    #[test]
    fn version_differences() {
        let c = sample();
        let sizes: Vec<usize> = (0..=4).map(|v| serialize_controller(&c, v).len()).collect();
        // v1 adds the vendor string ("ACME" = 2 + 5 bytes), v3 adds 3 mode fields, v4 one u16
        // segment count per zone.
        assert_eq!(sizes[1] - sizes[0], 2 + 5);
        assert_eq!(sizes[2], sizes[1]);
        assert_eq!(sizes[3] - sizes[2], 12);
        assert_eq!(sizes[4] - sizes[3], 2);
        for v in 0..=4 {
            let b = serialize_controller(&c, v);
            let back = parse_controller(&b, v).unwrap();
            let mut expect = c.clone();
            if v < 1 {
                expect.vendor.clear();
            }
            if v < 3 {
                expect.modes[0].brightness_min = 0;
            }
            assert_eq!(back, expect, "version {v}");
        }
        // versions above the maximum serialize as the maximum
        assert_eq!(serialize_controller(&c, 6), serialize_controller(&c, 4));
    }

    #[test]
    fn matrix_zone_round_trip() {
        let mut c = sample();
        c.zones[0].kind = zone_type::MATRIX;
        c.zones[0].matrix = Some(MatrixMap {
            height: 1,
            width: 2,
            map: vec![0, 1],
        });
        let b = serialize_controller(&c, 4);
        assert_eq!(
            parse_controller(&b, 4).unwrap().zones[0].matrix,
            c.zones[0].matrix
        );
    }

    #[test]
    fn mode_with_colors_round_trip() {
        let m = Mode {
            name: "Breathing".into(),
            value: 3,
            flags: mode_flag::HAS_SPEED
                | mode_flag::HAS_BRIGHTNESS
                | mode_flag::HAS_MODE_SPECIFIC_COLOR,
            speed_min: 0,
            speed_max: 100,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 50,
            brightness: 80,
            direction: DIRECTION_RIGHT,
            color_mode: color_mode::MODE_SPECIFIC,
            colors: vec![0x0011_2233],
        };
        for v in [0u32, 2, 3, 4] {
            let mut w = Writer::default();
            write_mode(&mut w, &m, v);
            let got = read_mode(&mut Reader::new(&w.0), v).unwrap();
            if v >= 3 {
                assert_eq!(got, m);
            } else {
                assert_eq!(
                    (got.speed, got.colors.clone(), got.brightness),
                    (50, vec![0x0011_2233], 0)
                );
            }
        }
    }

    #[test]
    fn truncated_and_hostile_input() {
        let mut w = Writer::default();
        write_mode(
            &mut w,
            &Mode {
                name: "x".into(),
                colors: vec![1],
                ..Default::default()
            },
            4,
        );
        for cut in 0..w.0.len() {
            assert!(
                read_mode(&mut Reader::new(&w.0[..cut]), 4).is_err(),
                "cut {cut}"
            );
        }
        // claims 65535 colors but carries none
        let mut b = w.0.clone();
        let n = b.len();
        b[n - 6..n - 4].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(read_mode(&mut Reader::new(&b[..n - 4]), 4).is_err());
    }

    #[test]
    fn color_order_is_bgr_in_u32() {
        assert_eq!(rgb_to_u32(zerorgb_core::Rgb::new(1, 2, 3)), 0x0003_0201);
        assert_eq!(u32_to_rgb(0x0003_0201), zerorgb_core::Rgb::new(1, 2, 3));
    }

    #[test]
    fn strings_cut_on_char_boundary() {
        let mut w = Writer::default();
        w.string(&"é".repeat(40_000));
        let mut r = Reader::new(&w.0);
        let s = r.string().unwrap();
        assert!(s.len() < u16::MAX as usize && s.chars().all(|c| c == 'é'));
    }
}
