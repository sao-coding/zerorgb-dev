//! rf-golden: expected-packet generator and log checker for the zerorgb Lian Li wireless plugin.
//!
//!   rf-golden gen   <fixture.json>                      print the expected transcript
//!   rf-golden check <fixture.json> <expected.txt> <log> compare a plugin_run log against it
//!
//! Capture kinds (golden.capture): desc, getmac, getdev, rpm, rf:<opcode>, video (the TX video
//! mode sequence sent before the first LCD frame / brightness command).
//!
//! A fixture is a zerorgb `plugin_run` fixture (scripted virtual TX/RX dongles) with an extra
//! top-level `golden` object describing what the original lian-li-linux code would send.
//! Expected packets are built with the functions in `orig.rs`, which are copied from that
//! project; nothing in `gen` reads the Luau plugin.

use rf_golden::orig::*;
use rf_golden::tl::{self, types::{RgbDirection, RgbEffect, RgbMode, RgbRegionConfig, RgbScope}};
use rf_golden::tuz;
use serde_json::Value;
use std::collections::BTreeMap;

fn unhex(s: &str) -> Vec<u8> {
    let c: String = s.chars().filter(|c| !c.is_whitespace() && *c != ':').collect();
    (0..c.len() / 2).map(|i| u8::from_str_radix(&c[2 * i..2 * i + 2], 16).unwrap()).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn mac_of(s: &str) -> [u8; 6] {
    unhex(s).try_into().expect("mac must be 6 bytes")
}

struct Scenario {
    master_mac: [u8; 6],
    master_channel: u8,
    /// All device records the RX dongle reports (parsed with the original parser), by MAC.
    devices: BTreeMap<[u8; 6], DiscoveredDevice>,
    golden: Value,
}

fn load(path: &str) -> Scenario {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut master_mac = [0u8; 6];
    let mut devices = BTreeMap::new();
    for ep in v["endpoints"].as_array().unwrap() {
        // GetDev replies are scripted as several 64-byte packets; join them in order.
        let mut getdev: Vec<u8> = Vec::new();
        for r in ep["responses"].as_array().cloned().unwrap_or_default() {
            let reply = unhex(r["reply"].as_str().unwrap());
            if reply.first() == Some(&0x11) && valid_master_response(&reply) {
                master_mac.copy_from_slice(&reply[1..7]);
            } else if r["prefix"].as_str() == Some("1001") {
                getdev.extend(reply);
            }
        }
        if getdev.len() >= 4 {
            for i in 0..getdev[1] as usize {
                if let Some(d) = parse_device_record(&getdev[4 + i * 42..4 + (i + 1) * 42]) {
                    devices.insert(d.mac, d);
                }
            }
        }
    }
    let golden = v["golden"].clone();
    let master_channel = golden["master_channel"].as_u64().unwrap_or(8) as u8;
    Scenario { master_mac, master_channel, devices, golden }
}

impl Scenario {
    /// Devices the plugin should drive, in MAC order (= slot order).
    fn bound(&self) -> Vec<&DiscoveredDevice> {
        self.devices.values().filter(|d| d.master_mac == self.master_mac).collect()
    }

    fn slot_of(&self, mac: &[u8; 6]) -> u8 {
        self.bound().iter().position(|d| &d.mac == mac).unwrap() as u8 + 1
    }

    fn rf_line(&self, d: &DiscoveredDevice, rf: &[u8]) -> String {
        let ch = traffic_channel(d.channel, self.master_channel);
        let packets = usb_packets(ch, d.rx_type, rf);
        // all four packets share channel / rx header; the transcript shows it once
        format!("RF ch={} rx={} op={:02x} {}", packets[0][2], packets[0][3], rf[1], hex(rf))
    }
}

fn supported(d: &DiscoveredDevice) -> bool {
    !matches!(
        d.fan_type,
        WirelessFanType::WaterBlock
            | WirelessFanType::WaterBlock2
            | WirelessFanType::Strimer(_)
            | WirelessFanType::Lc217
            | WirelessFanType::Led88
            | WirelessFanType::V150
            | WirelessFanType::Unknown
    ) && d.fan_count >= 1
}

// ---------------------------------------------------------------- RGB effect mirror
// Expected animation of the plugin's `hw:` effects. Frames come from the lian-li-linux TL
// renderers (`tl/`, copied verbatim); the parameter mapping and the per-group composition
// mirror effects.luau `render` and main.luau `compose`:
//   * speed / brightness 0..100 -> TL 0..4 = min(4, v * 5 / 100); brightness 0 = off (black);
//   * colors: up to the effect's color count (static / breathing: up to one per fan), the
//     catalog defaults when none are given; reverse only for effects with a direction;
//   * all zones the same effect -> rendered once over the group; otherwise per fan, stitched
//     (longest frame count, shorter zones modulo, interval of the first animated zone);
//   * frames all equal -> one frame; static only -> one frame at 5 s.

/// (key, mode, color count, directional, default colors)
type CatalogEntry = (&'static str, RgbMode, usize, bool, &'static [[u8; 3]]);

/// The effects `src/tl` carries.
const CATALOG: &[CatalogEntry] = &[
    ("rainbow", RgbMode::Rainbow, 0, true, &[]),
    ("rainbow_morph", RgbMode::RainbowMorph, 0, false, &[]),
    ("static", RgbMode::Static, 1, false, &[[0x00, 0xfe, 0x00]]),
    ("breathing", RgbMode::Breathing, 1, false, &[[0xfe, 0x00, 0x00]]),
    ("meteor", RgbMode::Meteor, 4, true, &[[0xfe, 0x00, 0x00]]),
    ("runway", RgbMode::Runway, 2, false, &[[0xfe, 0x00, 0x00], [0x00, 0xfe, 0x00]]),
    ("color_cycle", RgbMode::ColorCycle, 3, true, &[[0x00, 0x00, 0xfe], [0xfe, 0x00, 0x00], [0xff, 0xff, 0x00]]),
];

fn level(v: u64) -> u8 {
    (v * 5 / 100).min(4) as u8
}

/// Rendered animation of one effect zone spec over `fans` fans, or None for brightness 0.
fn tl_anim(z: &Value, fans: usize) -> Option<(Vec<Vec<[u8; 3]>>, u32)> {
    let key = z["effect"].as_str().unwrap();
    let &(_, mode, count, directional, defaults) =
        CATALOG.iter().find(|e| e.0 == key).unwrap_or_else(|| panic!("effect {key} not mirrored"));
    let brightness = z["brightness"].as_u64().unwrap_or(100);
    if brightness == 0 {
        return None;
    }
    let given: Vec<[u8; 3]> = z["colors"]
        .as_array()
        .map(|a| a.iter().map(|c| [0, 1, 2].map(|i| c[i].as_u64().unwrap() as u8)).collect())
        .unwrap_or_default();
    let per_fan = matches!(mode, RgbMode::Static | RgbMode::Breathing);
    let mut colors: Vec<[u8; 3]> = if count == 0 || given.is_empty() {
        defaults.to_vec()
    } else {
        given.into_iter().take(if per_fan { 4 } else { count }).collect()
    };
    if per_fan && !colors.is_empty() {
        colors = (0..fans).map(|i| colors.get(i).copied().unwrap_or(colors[0])).collect();
    }
    let reverse = z["reverse"].as_bool().unwrap_or(false) && directional;
    let effect = RgbEffect {
        mode,
        colors,
        speed: level(z["speed"].as_u64().unwrap_or(50)),
        brightness: level(brightness),
        direction: if reverse { RgbDirection::CounterClockwise } else { RgbDirection::Clockwise },
        scope: RgbScope::All,
        disabled: false,
    };
    let anim = tl::render(&[RgbRegionConfig { effect, flip: false }], fans).unwrap();
    Some((anim.frames, anim.interval_hundredths))
}

fn same_effect(a: &Value, b: &Value) -> bool {
    a.get("effect").is_some() && b.get("effect").is_some() && a == b
}

fn rgb_lines(sc: &Scenario, spec: &Value) -> Vec<String> {
    let mac = mac_of(spec["mac"].as_str().unwrap());
    let d = &sc.devices[&mac];
    let leds = d.fan_type.leds_per_fan() as usize;
    let zones = spec["zones"].as_array().unwrap();
    let n = zones.len();
    assert_eq!(n, d.fan_count as usize);
    let uniform = zones.iter().all(|z| same_effect(z, &zones[0]));
    let mut interval: Option<u32> = None;
    let mut frames: Vec<Vec<[u8; 3]>>;
    if uniform && tl_anim(&zones[0], n).is_some() {
        assert_eq!(leds, 26, "effects are mirrored for TL fans only");
        let (f, iv) = tl_anim(&zones[0], n).unwrap();
        frames = f;
        interval = Some(iv);
    } else {
        let lists: Vec<Vec<Vec<[u8; 3]>>> = zones
            .iter()
            .map(|z| {
                if let Some(c) = z.get("static") {
                    let c = [0, 1, 2].map(|i| c[i].as_u64().unwrap() as u8);
                    return vec![vec![c; leds]];
                }
                assert_eq!(leds, 26, "effects are mirrored for TL fans only");
                match tl_anim(z, 1) {
                    Some((f, iv)) => {
                        interval = interval.or(Some(iv));
                        f
                    }
                    None => vec![vec![[0; 3]; leds]],
                }
            })
            .collect();
        let count = lists.iter().map(Vec::len).max().unwrap();
        frames = (0..count).map(|k| lists.iter().flat_map(|l| l[k % l.len()].clone()).collect()).collect();
    }
    if frames.iter().all(|f| *f == frames[0]) {
        frames.truncate(1);
    }
    let mut hundredths = interval.unwrap_or(5000 * 160);
    // ref: prepare_rgb_animation: right-attached SL-INF chains are sent with fans reversed.
    let reverse = (d.is_inf_right_attach
        && matches!(d.fan_type, WirelessFanType::SlInf | WirelessFanType::SlInfV3 { .. }))
    .then_some(d.fan_type.leds_per_fan() as usize);
    // Too large for the device: keep every other frame at twice the interval (main.luau fit_upload).
    let up = loop {
        match WirelessRgbUpload::with_tick_interval(&frames, hundredths, reverse) {
            Ok(up) => break up,
            Err(e) if e.contains("exceeds") && frames.len() > 1 => {
                frames = frames.into_iter().step_by(2).collect();
                hundredths *= 2;
            }
            Err(e) => panic!("{e}"),
        }
    };
    let mut lines = vec![];
    for index in 0..up.packet_count() {
        let rf = up.packet(&mac, &sc.master_mac, index);
        let repeats = if index == 0 { 4 } else { 1 }; // ref: daemon upload.rs send_rgb_upload(.., 4)
        for _ in 0..repeats {
            lines.push(sc.rf_line(d, &rf));
        }
    }
    lines
}

fn expected(sc: &Scenario) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in sc.golden["expect"].as_array().unwrap() {
        if e.get("descriptor").is_some() {
            // The host prints all zones first, then all fans; groups are ordered by MAC.
            let devs: Vec<&DiscoveredDevice> = sc.bound().into_iter().filter(|d| supported(d)).collect();
            for d in &devs {
                for z in 1..=d.fan_count {
                    out.push(format!("DESC zone {}-f{z} leds={}", hex(&d.mac), d.fan_type.leds_per_fan()));
                }
            }
            for d in &devs {
                out.push(format!("DESC fan g-{} min={}", hex(&d.mac), d.fan_type.min_duty_percent()));
            }
        } else if let Some(p) = e.get("pwm") {
            let mac = mac_of(p["mac"].as_str().unwrap());
            let d = &sc.devices[&mac];
            let raw = (p["percent"].as_f64().unwrap() * 255.0 / 100.0 + 0.5).floor() as u8;
            let pwm = prepare_pwm([raw; 4], d);
            let rf = build_pwm_packet(d, &sc.master_mac, sc.master_channel, sc.slot_of(&mac), pwm);
            out.push(sc.rf_line(d, &rf));
        } else if let Some(r) = e.get("rgb") {
            out.extend(rgb_lines(sc, r));
        } else if let Some(m) = e.get("mb_off") {
            let mac = mac_of(m["mac"].as_str().unwrap());
            let d = &sc.devices[&mac];
            let seq = next_target_sequence(None, d.cmd_seq);
            let slave = sc.bound().iter().position(|x| x.mac == mac).unwrap() as u8;
            let rf = mb_sync_frame(d, sc.master_mac, sc.master_channel, slave, seq, false);
            out.push(sc.rf_line(d, &rf));
        } else if e.get("clock").is_some() {
            let rf = master_clock_rf_data(&sc.master_mac, &[0u8; 220]);
            out.push(format!("RF ch={} rx=255 op=14 {}", sc.master_channel, hex(&rf)));
        } else if e.get("getmac").is_some() {
            out.push(format!("GETMAC ch={}", sc.master_channel));
        } else if e.get("video").is_some() {
            // Every record the RX reports counts (upstream discovered_devices), not only ours.
            for p in video_mode_packets(sc.devices.len(), sc.master_channel) {
                out.push(format!("VIDEO {}", hex(&p)));
            }
        } else if e.get("getdev").is_some() {
            out.push("GETDEV pages=1".into());
        } else if let Some(r) = e.get("rpm") {
            let mut kv: Vec<String> = r.as_object().unwrap().iter().map(|(k, v)| format!("{k}={}", v)).collect();
            kv.sort();
            out.push(format!("RPM {}", kv.join(" ")));
        } else {
            panic!("unknown expect entry {e}");
        }
    }
    out
}

// ---------------------------------------------------------------- log -> transcript
fn transcript(sc: &Scenario, log: &str) -> Vec<String> {
    let want: Vec<String> = sc.golden["capture"]
        .as_array()
        .expect("golden.capture")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let dedupe: Vec<String> = sc.golden["dedupe"].as_array().cloned().unwrap_or_default().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let has = |k: &str| want.iter().any(|w| w == k);
    let mut out: Vec<String> = Vec::new();
    let mut chunks: Vec<[u8; 64]> = Vec::new();
    // After a video start, the following [0x10, idx, ch, 0xFF, 0...] packets are its prep
    // packets (idx counting up from 0), not RF chunks.
    let mut video_next: Option<u8> = None;
    for line in log.lines() {
        let line = line.trim_end();
        if let Some(rest) = line.strip_prefix("# zone ") {
            if has("desc") {
                let mut it = rest.split_whitespace();
                let id = it.next().unwrap();
                let leds = it.find(|t| t.starts_with("leds=")).unwrap();
                out.push(format!("DESC zone {id} {leds}"));
            }
        } else if let Some(rest) = line.strip_prefix("# fan ") {
            if has("desc") && !rest.contains(" set to ") {
                let mut it = rest.split_whitespace();
                let id = it.next().unwrap();
                let min = it.find(|t| t.starts_with("min=")).unwrap().trim_end_matches('%');
                out.push(format!("DESC fan {id} {min}"));
            }
        } else if let Some(rest) = line.strip_prefix("# rpm ") {
            if has("rpm") {
                let mut kv: Vec<&str> = rest.split_whitespace().collect();
                kv.sort();
                out.push(format!("RPM {}", kv.join(" ")));
            }
        } else if let Some(rest) = line.strip_prefix("main write ep=0x01 ") {
            let b = unhex(rest);
            if has("video") {
                let zero_tail = |from: usize| b.len() == 64 && b[from..].iter().all(|&x| x == 0);
                if b[0] == 0x11 && b[1] == 0x01 && zero_tail(2) {
                    out.push(format!("VIDEO {}", hex(&b)));
                    video_next = Some(0);
                    continue;
                }
                if b[0] == 0x10 && video_next == Some(b[1]) && b[3] == 0xFF && zero_tail(4) {
                    out.push(format!("VIDEO {}", hex(&b)));
                    video_next = Some(b[1] + 1);
                    continue;
                }
                video_next = None;
            }
            match b[0] {
                0x11 if has("getmac") => out.push(format!("GETMAC ch={}", b[1])),
                0x10 => {
                    let mut p = [0u8; 64];
                    p.copy_from_slice(&b[..64]);
                    if p[1] == 0 {
                        chunks.clear();
                    }
                    chunks.push(p);
                    if chunks.len() == 4 {
                        let ok = chunks.iter().enumerate().all(|(i, c)| c[1] == i as u8 && c[2] == chunks[0][2] && c[3] == chunks[0][3]);
                        assert!(ok, "malformed RF chunk sequence");
                        let rf: Vec<u8> = chunks.iter().flat_map(|c| c[4..64].to_vec()).collect();
                        let op = format!("rf:{:02x}", rf[1]);
                        if want.contains(&op) {
                            out.push(format!("RF ch={} rx={} op={:02x} {}", chunks[0][2], chunks[0][3], rf[1], hex(&rf)));
                        }
                        chunks.clear();
                    }
                }
                _ => {}
            }
        } else if let Some(rest) = line.strip_prefix("rx write ep=0x01 ") {
            let b = unhex(rest);
            if b[0] == 0x10 && has("getdev") {
                out.push(format!("GETDEV pages={}", b[1]));
            }
        }
    }
    // collapse consecutive repeats of the listed kinds (resends, keepalives, polls)
    let mut res: Vec<String> = Vec::new();
    for l in out {
        let kind = if l.starts_with("RF ") { format!("rf:{}", l.split_whitespace().nth(3).unwrap().trim_start_matches("op=")) } else { l.split_whitespace().next().unwrap().to_lowercase() };
        if dedupe.contains(&kind) && res.last() == Some(&l) {
            continue;
        }
        res.push(l);
    }
    res
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("gen") => {
            let sc = load(&args[2]);
            for l in expected(&sc) {
                println!("{l}");
            }
        }
        Some("check") => {
            let sc = load(&args[2]);
            let exp = std::fs::read_to_string(&args[3]).unwrap();
            let exp: Vec<&str> = exp.lines().collect();
            let got = transcript(&sc, &std::fs::read_to_string(&args[4]).unwrap());
            let mut bad = 0;
            for i in 0..exp.len().max(got.len()) {
                let (e, g) = (exp.get(i).copied(), got.get(i).map(String::as_str));
                if e != g {
                    bad += 1;
                    println!("line {}: MISMATCH\n  expected: {}\n  actual:   {}", i + 1, e.unwrap_or("<none>"), g.unwrap_or("<none>"));
                }
            }
            if bad == 0 {
                println!("OK ({} lines)", exp.len());
            } else {
                println!("FAILED ({bad} differing lines)");
                std::process::exit(1);
            }
        }
        Some("decode") => {
            // Debug aid: decode every RGB upload found in a transcript (`gen` output or the
            // transcript printed by `check`) and show the colors of the first two frames.
            let text = std::fs::read_to_string(&args[2]).unwrap();
            let mut cur: Vec<Vec<u8>> = Vec::new();
            let mut last_hdr: Option<Vec<u8>> = None;
            for line in text.lines().filter(|l| l.starts_with("RF ") && l.contains("op=20")) {
                let rf = unhex(line.split_whitespace().nth(4).unwrap());
                if rf[18] == 0 {
                    if last_hdr.as_deref() == Some(&rf[..]) {
                        continue; // header repeat
                    }
                    decode_upload(&cur);
                    cur.clear();
                    last_hdr = Some(rf.clone());
                }
                cur.push(rf);
            }
            decode_upload(&cur);
        }
        _ => {
            eprintln!("usage: rf-golden gen <fixture.json> | check <fixture.json> <expected.txt> <plugin_run log>");
            std::process::exit(2);
        }
    }
    let _ = tuz::WINDOW;
}

fn decode_upload(pk: &[Vec<u8>]) {
    if pk.is_empty() {
        return;
    }
    let hdr = &pk[0];
    let len = u32::from_be_bytes(hdr[20..24].try_into().unwrap()) as usize;
    let frames = u16::from_be_bytes(hdr[25..27].try_into().unwrap()) as usize;
    let leds = hdr[27] as usize;
    let mut comp: Vec<u8> = pk.iter().skip(1).flat_map(|d| d[20..240].to_vec()).collect();
    comp.truncate(len);
    println!("upload index={} frames={frames} leds={leds} compressed={len}B interval_ticks={}", hex(&hdr[14..18]), u16::from_be_bytes([hdr[32], hdr[33]]));
    let raw = match tuz::decompress(&comp, frames * leds * 3) {
        Ok(r) => r,
        Err(e) => {
            println!("  DECODE ERROR {e}");
            return;
        }
    };
    for f in 0..frames.min(2) {
        let fr = &raw[f * leds * 3..(f + 1) * leds * 3];
        let mut runs: Vec<(String, usize)> = Vec::new();
        for c in fr.chunks(3) {
            let h = hex(c);
            match runs.last_mut() {
                Some((l, n)) if *l == h => *n += 1,
                _ => runs.push((h, 1)),
            }
        }
        println!("  frame {f}: {}", runs.iter().map(|(c, n)| format!("{c}x{n}")).collect::<Vec<_>>().join(" "));
    }
}
