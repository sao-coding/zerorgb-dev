//! Packet-building code copied from sgtaziz/lian-li-linux @ ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109
//! (MIT, Copyright (c) 2026 sgtaziz), crates/lianli-devices/src/wireless/*. The functions are
//! kept as close to verbatim as possible so the plugin's output can be compared against the
//! original implementation. Deviations are marked `DEVIATION`:
//!   * logging/anyhow/locks were removed and `DiscoveredDevice` is trimmed to the fields used;
//!   * the tinyuz C++ compressor is replaced by `crate::tuz::compress` (see tuz.rs).

#![allow(dead_code)]

pub const RF_SELECT: u8 = 0x12;
pub const RF_PWM_CMD: u8 = 0x10;
pub const RF_CLOCK_SYNC: u8 = 0x14;
pub const RF_SET_RGB: u8 = 0x20;
pub const RF_MB_LIGHT_SYNC: u8 = 0x27;
pub const USB_CMD_SEND_RF: u8 = 0x10;
pub const RF_DATA_SIZE: usize = 240;
pub const RF_CHUNK_SIZE: usize = 60;
pub const RF_CHUNKS: usize = RF_DATA_SIZE / RF_CHUNK_SIZE;
const CHUNK_BYTES: usize = 220;
const MAX_COMPRESSED_BYTES: usize = 12_288;

// ---- fan_type.rs -----------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WirelessFanType {
    Slv3Led,
    Slv3Lcd,
    Tlv2Lcd,
    Tlv2Led,
    SlInf,
    Clv1,
    SlInfV3 { lcd: bool },
    TlV3 { lcd: bool },
    SlV4,
    P28V2,
    ClV2 { reverse: bool },
    WaterBlock,
    WaterBlock2,
    Strimer(u8),
    Lc217,
    Led88,
    V150,
    Unknown,
}

impl WirelessFanType {
    pub fn min_duty_percent(self) -> u8 {
        match self {
            Self::Slv3Led | Self::Slv3Lcd | Self::SlV4 => 14,
            Self::Tlv2Lcd
            | Self::Clv1
            | Self::ClV2 { .. }
            | Self::SlInfV3 { .. }
            | Self::WaterBlock
            | Self::WaterBlock2
            | Self::V150 => 10,
            Self::Tlv2Led | Self::SlInf | Self::TlV3 { .. } => 11,
            Self::P28V2 => 8,
            Self::Strimer(_) | Self::Lc217 | Self::Led88 => 0,
            Self::Unknown => 10,
        }
    }

    pub fn leds_per_fan(self) -> u8 {
        match self {
            Self::Tlv2Lcd | Self::Tlv2Led | Self::TlV3 { .. } => 26,
            Self::Slv3Led | Self::Slv3Lcd => 40,
            Self::SlInf | Self::SlInfV3 { .. } => 44,
            Self::SlV4 => 52,
            Self::Clv1 | Self::ClV2 { .. } | Self::WaterBlock | Self::WaterBlock2 => 24,
            Self::P28V2 => 9,
            Self::Strimer(_) | Self::Lc217 | Self::Led88 | Self::V150 => 0,
            Self::Unknown => 20,
        }
    }

    pub fn is_aio(self) -> bool {
        matches!(self, Self::WaterBlock | Self::WaterBlock2)
    }

    pub fn from_fan_type_byte(b: u8) -> Self {
        match b {
            20..=22 => Self::Slv3Led,
            23..=26 => Self::Slv3Lcd,
            27 | 32..=35 => Self::Tlv2Lcd,
            28..=31 => Self::Tlv2Led,
            36..=39 => Self::SlInf,
            40..=42 => Self::Clv1,
            43..=50 => Self::SlInfV3 { lcd: matches!(b, 43 | 44 | 47 | 48) },
            51..=58 => Self::TlV3 { lcd: matches!(b, 51 | 52 | 55 | 56) },
            59..=62 => Self::SlV4,
            63 => Self::P28V2,
            126 => Self::ClV2 { reverse: false },
            127 => Self::ClV2 { reverse: true },
            _ => Self::Unknown,
        }
    }
}

// ---- discovery.rs ----------------------------------------------------------
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub mac: [u8; 6],
    pub master_mac: [u8; 6],
    pub channel: u8,
    pub rx_type: u8,
    pub device_type: u8,
    pub fan_count: u8,
    pub is_inf_right_attach: bool,
    pub fan_types: [u8; 4],
    pub fan_rpms: [u16; 4],
    pub current_pwm: [u8; 4],
    pub cmd_seq: u8,
    pub fan_type: WirelessFanType,
    pub effect_index: [u8; 4],
    pub is_sync_mb_light: bool,
}

pub fn parse_device_record(data: &[u8]) -> Option<DiscoveredDevice> {
    if data.len() < 42 {
        return None;
    }
    if data[41] != 0x1C {
        return None;
    }
    let device_type = data[18];
    if device_type == 0xFF {
        return None;
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&data[0..6]);
    let channel = data[12];
    let rx_type = data[13];
    if mac == [0u8; 6] {
        return None;
    }
    let mut master_mac = [0u8; 6];
    master_mac.copy_from_slice(&data[6..12]);
    let raw_fan_count = data[19];
    let (fan_count, is_inf_right_attach) = if raw_fan_count >= 10 {
        (raw_fan_count.saturating_sub(10).min(4), true)
    } else {
        (raw_fan_count.min(4), false)
    };
    let mut fan_types = [0u8; 4];
    fan_types.copy_from_slice(&data[24..28]);
    let status_byte = data[28];
    let is_sync_mb_light = (status_byte & 0x40) != 0;
    let fan_rpms = [
        u16::from_be_bytes([data[28] & 0x0F, data[29]]),
        u16::from_be_bytes([data[30] & 0x0F, data[31]]),
        u16::from_be_bytes([data[32] & 0x0F, data[33]]),
        u16::from_be_bytes([data[34] & 0x0F, data[35]]),
    ];
    let mut current_pwm = [0u8; 4];
    current_pwm.copy_from_slice(&data[36..40]);
    let cmd_seq = data[40];
    let fan_type = match device_type {
        10 => WirelessFanType::WaterBlock,
        11 => WirelessFanType::WaterBlock2,
        1..=9 => WirelessFanType::Strimer(device_type),
        65 => WirelessFanType::Lc217,
        66 => WirelessFanType::V150,
        88 => WirelessFanType::Led88,
        _ => fan_types
            .iter()
            .find(|&&b| b != 0)
            .map(|&b| WirelessFanType::from_fan_type_byte(b))
            .unwrap_or(WirelessFanType::Unknown),
    };
    let mut effect_index = [0u8; 4];
    effect_index.copy_from_slice(&data[20..24]);
    Some(DiscoveredDevice {
        mac,
        master_mac,
        channel,
        rx_type,
        device_type,
        fan_count,
        is_inf_right_attach,
        fan_types,
        fan_rpms,
        current_pwm,
        cmd_seq,
        fan_type,
        effect_index,
        is_sync_mb_light,
    })
}

pub fn is_valid_channel(channel: u8) -> bool {
    (1..=39).contains(&channel)
}

pub fn traffic_channel(published: u8, master: u8) -> u8 {
    if is_valid_channel(published) {
        published
    } else {
        master
    }
}

// ---- fan_speed.rs ----------------------------------------------------------
pub fn apply_pwm_constraints(pwm: &mut [u8; 4], device: &DiscoveredDevice) {
    let min_pwm = ((device.fan_type.min_duty_percent() as f32 / 100.0) * 255.0) as u8;

    for (i, val) in pwm.iter_mut().enumerate() {
        let is_pump_slot = i == 3 && device.fan_type.is_aio();
        if i as u8 >= device.fan_count && !is_pump_slot {
            *val = 0;
            continue;
        }

        if *val > 0 && *val < min_pwm {
            *val = min_pwm;
        }

        if matches!(device.fan_type, WirelessFanType::Clv1 | WirelessFanType::ClV2 { .. }) {
            match *val {
                153 | 154 => *val = 152,
                155 => *val = 156,
                _ => {}
            }
        }
    }
}

pub fn reverse_fan_order<T: Copy>(slots: &mut [T; 4], fan_count: usize) {
    let n = fan_count.min(4);
    if n > 1 {
        slots[..n].reverse();
    }
}

pub fn build_pwm_packet(
    device: &DiscoveredDevice,
    master_mac: &[u8; 6],
    channel: u8,
    slot: u8,
    pwm: [u8; 4],
) -> Vec<u8> {
    let mut data = vec![0; RF_DATA_SIZE];
    data[0] = RF_SELECT;
    data[1] = RF_PWM_CMD;
    data[2..8].copy_from_slice(&device.mac);
    data[8..14].copy_from_slice(master_mac);
    data[14] = device.rx_type;
    data[15] = channel;
    data[16] = slot;
    data[17..21].copy_from_slice(&pwm);
    data
}

pub fn prepare_pwm(fan_pwm: [u8; 4], device: &DiscoveredDevice) -> [u8; 4] {
    let mut pwm = fan_pwm;
    apply_pwm_constraints(&mut pwm, device);
    if device.is_inf_right_attach {
        reverse_fan_order(&mut pwm, device.fan_count as usize);
    }
    pwm
}

// ---- controller.rs ---------------------------------------------------------
pub fn master_clock_rf_data(master_mac: &[u8; 6], payload: &[u8; 220]) -> Vec<u8> {
    let mut rf_data = vec![0u8; RF_DATA_SIZE];
    rf_data[0] = RF_SELECT;
    rf_data[1] = RF_CLOCK_SYNC;
    rf_data[8..14].copy_from_slice(master_mac);
    rf_data[14..64].fill(0x14);
    rf_data[64..234].copy_from_slice(&payload[50..220]);
    rf_data
}

/// The USB packets of `send_rf_packet_addressed`.
pub fn usb_packets(channel: u8, rx_target: u8, rf_data: &[u8]) -> Vec<[u8; 64]> {
    assert_eq!(rf_data.len(), RF_DATA_SIZE);
    let mut out = Vec::new();
    for chunk_idx in 0..RF_CHUNKS as u8 {
        let mut packet = [0u8; 64];
        packet[0] = USB_CMD_SEND_RF;
        packet[1] = chunk_idx;
        packet[2] = channel;
        packet[3] = rx_target;
        let start = chunk_idx as usize * RF_CHUNK_SIZE;
        let end = start + RF_CHUNK_SIZE;
        packet[4..64].copy_from_slice(&rf_data[start..end]);
        out.push(packet);
    }
    out
}

pub fn valid_master_response(response: &[u8]) -> bool {
    response.len() >= 13
        && response[0] == 0x11
        && response[1..7].iter().any(|&b| b != 0)
        && u32::from_be_bytes(response[7..11].try_into().unwrap()) > 1
}

// ---- convergence.rs --------------------------------------------------------
pub fn next_target_sequence(previous: Option<u8>, observed: u8) -> u8 {
    match previous.unwrap_or(observed) {
        value @ 0..=253 => value + 1,
        _ => 1,
    }
}

// ---- mb_sync.rs (request_mb_rgb_sync, frame construction only) --------------
pub fn mb_sync_frame(
    device: &DiscoveredDevice,
    master_mac: [u8; 6],
    master_ch: u8,
    slave_index: u8,
    target_cmd_seq: u8,
    enabled: bool,
) -> Vec<u8> {
    let mut rf_data = vec![0u8; RF_DATA_SIZE];
    rf_data[0] = RF_SELECT;
    rf_data[1] = RF_MB_LIGHT_SYNC;
    rf_data[2..8].copy_from_slice(&device.mac);
    rf_data[8..14].copy_from_slice(&master_mac);
    rf_data[14] = device.rx_type;
    rf_data[15] = master_ch;
    rf_data[16] = slave_index;
    rf_data[17] = target_cmd_seq;
    rf_data[20] = if enabled { 1 } else { 0 };
    rf_data
}

// ---- rgb.rs ----------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WirelessRgbUpload {
    pub compressed: Vec<u8>,
    pub led_count: u8,
    pub frame_count: u16,
    pub interval_ticks: u16,
    pub interval_fraction: u8,
    pub effect_index: [u8; 4],
}

impl WirelessRgbUpload {
    /// ref: `WirelessRgbUpload::new` -> `with_tick_interval` -> `with_timing` (default timing:
    /// no secondary region). DEVIATION: compression goes through `crate::tuz`.
    pub fn new(
        frames: &[Vec<[u8; 3]>],
        interval_ms: u16,
        reverse_fan_leds: Option<usize>,
    ) -> Result<Self, String> {
        if !(1..=40_959).contains(&interval_ms) {
            return Err("RGB interval must be 1..=40959 ms".into());
        }
        Self::with_tick_interval(frames, u32::from(interval_ms) * 160, reverse_fan_leds)
    }

    /// ref: `WirelessRgbUpload::with_tick_interval` -> `with_timing`. Interval in hundredths of
    /// a 0.625 ms RF tick, matching the vendor header.
    pub fn with_tick_interval(
        frames: &[Vec<[u8; 3]>],
        interval_hundredths: u32,
        reverse_fan_leds: Option<usize>,
    ) -> Result<Self, String> {
        if !(100..=6_553_599).contains(&interval_hundredths) {
            return Err("RGB interval must be 1..=65535.99 RF ticks".into());
        }
        let max_frames = 4096;
        if frames.is_empty() || frames.len() > max_frames {
            return Err("frame count".into());
        }
        let led_count = frames[0].len();
        if !(1..=255).contains(&led_count) || !frames.iter().all(|f| f.len() == led_count) {
            return Err("led count".into());
        }
        if let Some(count) = reverse_fan_leds {
            if !(count > 0 && led_count % count == 0) {
                return Err("invalid RGB fan layout".into());
            }
        }
        let mut raw = Vec::with_capacity(frames.len() * led_count * 3);
        for frame in frames {
            if let Some(count) = reverse_fan_leds {
                for fan in frame.chunks_exact(count).rev() {
                    for color in fan {
                        raw.extend_from_slice(color);
                    }
                }
            } else {
                for color in frame {
                    raw.extend_from_slice(color);
                }
            }
        }
        let compressed = crate::tuz::compress(&raw);
        assert_eq!(crate::tuz::decompress(&compressed, raw.len()).unwrap(), raw, "tuz round trip");
        if compressed.len() > MAX_COMPRESSED_BYTES {
            return Err(format!("compressed RGB animation exceeds {MAX_COMPRESSED_BYTES} bytes"));
        }
        let interval_ticks = (interval_hundredths / 100) as u16;
        let interval_fraction = (interval_hundredths % 100) as u8;
        let frame_count = frames.len() as u16;
        let mut hash = 0x811c_9dc5u32;
        for byte in compressed
            .iter()
            .copied()
            .chain(interval_ticks.to_be_bytes())
            .chain([interval_fraction])
            .chain(frame_count.to_be_bytes())
            .chain([led_count as u8])
            .chain(0u16.to_be_bytes()) // secondary_interval_ticks
            .chain(0u16.to_be_bytes()) // secondary_frame_count
            .chain([0u8]) // outer_longest
        {
            hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
        }
        let mut effect_index = hash.to_be_bytes();
        effect_index[0] |= 0x80;
        Ok(Self {
            compressed,
            led_count: led_count as u8,
            frame_count,
            interval_ticks,
            interval_fraction,
            effect_index,
        })
    }

    pub fn packet(&self, mac: &[u8; 6], master: &[u8; 6], index: usize) -> [u8; RF_DATA_SIZE] {
        let mut packet = [0; RF_DATA_SIZE];
        packet[0] = RF_SELECT;
        packet[1] = RF_SET_RGB;
        packet[2..8].copy_from_slice(mac);
        packet[8..14].copy_from_slice(master);
        packet[14..18].copy_from_slice(&self.effect_index);
        packet[18] = index as u8;
        packet[19] = (self.compressed.len().div_ceil(CHUNK_BYTES) + 1) as u8;
        if index == 0 {
            packet[20..24].copy_from_slice(&(self.compressed.len() as u32).to_be_bytes());
            packet[25..27].copy_from_slice(&self.frame_count.to_be_bytes());
            packet[27] = self.led_count;
            packet[32..34].copy_from_slice(&self.interval_ticks.to_be_bytes());
            packet[34] = self.interval_fraction;
            packet[35..37].copy_from_slice(&0u16.to_be_bytes());
            packet[37] = 0;
            packet[38..40].copy_from_slice(&0u16.to_be_bytes());
        } else {
            let offset = (index - 1) * CHUNK_BYTES;
            let data = &self.compressed[offset..self.compressed.len().min(offset + CHUNK_BYTES)];
            packet[20..20 + data.len()].copy_from_slice(data);
        }
        packet
    }

    pub fn packet_count(&self) -> usize {
        self.compressed.len().div_ceil(CHUNK_BYTES) + 1
    }
}

// ---- mod.rs CMD_VIDEO_START / decode_command, controller.rs ensure_video_mode ----------------
// copy: decode_command (hex crate replaced by a local decoder)
pub fn decode_command(prefix: &str) -> Vec<u8> {
    let mut bytes: Vec<u8> =
        (0..prefix.len() / 2).map(|i| u8::from_str_radix(&prefix[2 * i..2 * i + 2], 16).unwrap()).collect();
    bytes.resize(64, 0u8);
    bytes
}

/// USB packets written to the TX dongle by `ensure_video_mode`, in order.
/// DEVIATION: the `tx_recover` / `paced_frame` / sleep wrappers are removed and the writes are
/// collected instead of sent; the packet contents and order are those of the original:
///
/// ```text
/// handle.write(&CMD_VIDEO_START, USB_TIMEOUT)            // CMD_VIDEO_START = decode_command("11010000")
/// thread::sleep(2 ms)
/// handle.paced_frame(&[0; RF_CHUNK_SIZE], || {
///     for device_idx in 0..device_count {                 // device_count = discovered.len().max(1)
///         cmd = [USB_CMD_SEND_RF, device_idx, master_ch, 0xFF, 0...] (64 bytes); write; sleep 1 ms
///     }
/// })
/// ```
pub fn video_mode_packets(discovered: usize, master_ch: u8) -> Vec<Vec<u8>> {
    let mut out = vec![decode_command("11010000")];
    let device_count = discovered.max(1);
    for device_idx in 0..device_count {
        let mut cmd = vec![0u8; 64];
        cmd[0] = USB_CMD_SEND_RF;
        cmd[1] = device_idx as u8;
        cmd[2] = master_ch;
        cmd[3] = 0xFF;
        out.push(cmd);
    }
    out
}
