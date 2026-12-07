//! lcd-golden: expected-packet generator and log checker for the LCD screens of the zerorgb Lian
//! Li wireless plugin (TL V2 / SL V3 fan screens, the `lcd` companions of the TX dongle).
//!
//!   lcd-golden gen    <fixture.json>                       print the expected transcript
//!   lcd-golden check  <fixture.json> <expected.txt> <log>  compare a plugin_run log against it
//!   lcd-golden mkjpeg <width> <height> <r> <g> <b> <out>   write a solid-colour test JPEG
//!
//! A fixture is a zerorgb `plugin_run` fixture whose `golden` object has an `lcd` member:
//!   "lcd": { "<label>": [ {"image": "tests/data/x.jpg"} | {"brightness": 37}, ... ], ... }
//! `<label>` is the IO label plugin_run gives the screen: `lcd` when the plan has one screen,
//! `lcd#1`, `lcd#2`, ... (plan order = USB path order) when it has several. One step per
//! display action sent to that screen, in order (paths are relative to the plugin directory).
//! Every screen is checked on its own: its writes, in order, against its expected packets. The
//! first screen write must come after the TX video start (`main write ep=0x01 1101 00..`). `gen` builds the packets with the code copied from lian-li-linux
//! (`orig.rs`) and never reads the Luau plugin.
//!
//! Every command header carries a millisecond timestamp (and is DES encrypted), so the exact
//! bytes cannot be predicted. `check` decrypts each header of the plugin's output, takes its
//! timestamp, rebuilds the whole packet with the original code using that timestamp and
//! requires byte equality. Timestamps must be strictly increasing. The JPEG payload of a frame
//! is taken from the plugin's own packet (the host may re-encode the test image); if it differs
//! from the fixture JPEG a note is printed.

#![allow(dead_code)]
mod orig;

use cbc::Decryptor;
use des::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
use des::Des;
use orig::*;
use serde_json::Value;
use std::path::Path;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

fn plugin_dir(fixture: &str) -> std::path::PathBuf {
    Path::new(fixture).parent().unwrap().parent().unwrap().parent().unwrap().to_path_buf()
}

struct Rec {
    label: String,
    step: String,
    winusb: bool,
    cmd: u8,
    len: usize,
    params: Vec<u8>,
    payload_len: Option<usize>,
    payload_crc: Option<u32>,
}

impl Rec {
    fn line(&self) -> String {
        let mut s = format!(
            "{} step={} enc={} cmd=0x{:02x} len={} params={}",
            self.label,
            self.step,
            if self.winusb { "winusb" } else { "legacy" },
            self.cmd,
            self.len,
            hex(&self.params)
        );
        if let (Some(l), Some(c)) = (self.payload_len, self.payload_crc) {
            s += &format!(" payload_len={l} payload_crc32={c:08x}");
        }
        s
    }

    fn parse(line: &str) -> Rec {
        let kv = |k: &str| line.split(' ').find_map(|t| t.strip_prefix(&format!("{k}=")));
        Rec {
            label: line.split(' ').next().unwrap().to_string(),
            step: kv("step").unwrap().to_string(),
            winusb: kv("enc").unwrap() == "winusb",
            cmd: u8::from_str_radix(kv("cmd").unwrap().trim_start_matches("0x"), 16).unwrap(),
            len: kv("len").unwrap().parse().unwrap(),
            params: unhex(kv("params").unwrap_or("")),
            payload_len: kv("payload_len").map(|v| v.parse().unwrap()),
            payload_crc: kv("payload_crc32").map(|v| u32::from_str_radix(v, 16).unwrap()),
        }
    }
}

fn gen(fixture: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    let mut out = Vec::new();
    for (label, steps) in v["golden"]["lcd"].as_object().expect("golden.lcd") {
        out.extend(gen_screen(fixture, label, steps.as_array().expect("golden.lcd.<label> steps")));
    }
    out
}

/// Expected packets of one screen: lazy init before its first command, then one packet per step.
fn gen_screen(fixture: &str, label: &str, steps: &[Value]) -> Vec<String> {
    let dir = plugin_dir(fixture);
    let mut out = Vec::new();
    let mut b = PacketBuilder::new(0);
    let mut inited = false;
    let emit = |b: &mut PacketBuilder, step: &str, packets: &[Vec<u8>], payload: Option<&[u8]>, out: &mut Vec<String>| {
        let built = std::mem::take(&mut b.log);
        assert_eq!(built.len(), packets.len());
        for (bt, p) in built.iter().zip(packets) {
            let rec = Rec {
                label: label.to_string(),
                step: step.to_string(),
                winusb: bt.winusb,
                cmd: bt.command,
                len: p.len(),
                params: bt.params.clone(),
                payload_len: payload.filter(|_| p.len() > 512).map(|x| x.len()),
                payload_crc: payload.filter(|_| p.len() > 512).map(crc32fast::hash),
            };
            out.push(rec.line());
        }
    };
    for step in steps {
        if !inited {
            let p = init_packets(&mut b);
            emit(&mut b, "init", &p, None, &mut out);
            inited = true;
        }
        if let Some(path) = step.get("image") {
            let jpeg = std::fs::read(dir.join(path.as_str().unwrap())).unwrap();
            let p = frame_packet(&mut b, &jpeg).unwrap();
            emit(&mut b, "image", &[p], Some(&jpeg), &mut out);
        } else if let Some(pct) = step.get("brightness") {
            let p = brightness_packet(&mut b, pct.as_u64().unwrap() as u8);
            emit(&mut b, "brightness", &[p], None, &mut out);
        } else {
            panic!("unknown golden step {step}");
        }
    }
    out
}

/// Hex payloads of the `<label> write ep=0x01 <hex>` lines of a plugin_run log, in order.
fn writes(log: &str, label: &str) -> Vec<Vec<u8>> {
    let prefix = format!("{label} write ep=0x01 ");
    log.lines()
        .filter_map(|l| l.strip_prefix(prefix.as_str()))
        .map(|h| unhex(h.trim()))
        .collect()
}

/// Decrypt the plaintext of a 512-byte header. Legacy: 512 encrypted bytes (504 + 8 PKCS7).
/// WinUSB: 504 encrypted bytes (500 + 4 PKCS7), zeros, trailer a1 1a.
fn decrypt_header(h: &[u8], winusb: bool) -> Result<Vec<u8>, String> {
    let n = if winusb { 504 } else { 512 };
    let mut buf = h[..n].to_vec();
    let dec = Decryptor::<Des>::new_from_slices(&DES_KEY, &DES_KEY).unwrap();
    dec.decrypt_padded_mut::<NoPadding>(&mut buf).map_err(|e| format!("decrypt: {e}"))?;
    Ok(buf)
}

fn check(fixture: &str, expected: &str, log: &str) -> bool {
    let _ = fixture;
    let all: Vec<Rec> = std::fs::read_to_string(expected).unwrap().lines().filter(|l| !l.is_empty()).map(Rec::parse).collect();
    let log = std::fs::read_to_string(log).unwrap();
    let mut labels: Vec<String> = all.iter().map(|r| r.label.clone()).collect();
    labels.dedup();
    let mut ok = true;
    let mut total = 0;
    for label in &labels {
        let recs: Vec<&Rec> = all.iter().filter(|r| &r.label == label).collect();
        let actual = writes(&log, label);
        total += actual.len();
        ok &= check_screen(label, &recs, &actual);
    }
    // The TX video mode sequence (11 01 00.., ref: controller.rs ensure_video_mode) must precede
    // the first write to any screen.
    let video = log.lines().position(|l| {
        l.strip_prefix("main write ep=0x01 ").is_some_and(|h| {
            let b = unhex(h.trim());
            b.len() == 64 && b[0] == 0x11 && b[1] == 0x01 && b[2..].iter().all(|&x| x == 0)
        })
    });
    let first_screen = log.lines().position(|l| l.starts_with("lcd") && l.contains(" write "));
    if let Some(first) = first_screen {
        if video.is_none_or(|v| v > first) {
            println!("FAIL: a screen was written before the TX video start (11 01)");
            ok = false;
        }
    }
    // A screen without expected packets must stay silent.
    for l in log.lines() {
        if let Some((label, _)) = l.split_once(" write ") {
            if label.starts_with("lcd") && !labels.iter().any(|x| x == label) {
                println!("FAIL: unexpected write to {label}");
                ok = false;
                break;
            }
        }
    }
    if ok {
        println!("OK ({total} writes on {} screen(s))", labels.len());
    }
    ok
}

fn check_screen(label: &str, recs: &[&Rec], actual: &[Vec<u8>]) -> bool {
    let mut ok = true;
    let mut fail = |msg: String| {
        println!("FAIL: {msg}");
        ok = false;
    };
    if actual.len() != recs.len() {
        fail(format!("{label}: expected {} writes, plugin wrote {}", recs.len(), actual.len()));
    }
    let mut prev_ts: u64 = 0;
    for (i, (r, a)) in recs.iter().zip(actual).enumerate() {
        let tag = format!("{label} write #{i} ({} cmd 0x{:02x})", r.step, r.cmd);
        if a.len() != r.len {
            fail(format!("{tag}: length {} != {}", a.len(), r.len));
            continue;
        }
        let plain = match decrypt_header(a, r.winusb) {
            Ok(p) => p,
            Err(e) => {
                fail(format!("{tag}: {e}"));
                continue;
            }
        };
        if r.winusb && !(a[504..510].iter().all(|&x| x == 0) && a[510] == 0xa1 && a[511] == 0x1a) {
            fail(format!("{tag}: WinUSB header trailer (zeros + a1 1a) is wrong"));
        }
        let ts = u32::from_le_bytes(plain[4..8].try_into().unwrap());
        if u64::from(ts) <= prev_ts {
            fail(format!("{tag}: timestamp {ts} is not greater than the previous {prev_ts}"));
        }
        prev_ts = u64::from(ts);
        let mut b = PacketBuilder::new(ts);
        let want: Vec<u8> = if r.len > 512 {
            let size = u32::from_be_bytes(plain[8..12].try_into().unwrap()) as usize;
            if 512 + size > a.len() {
                fail(format!("{tag}: header size {size} exceeds the packet"));
                continue;
            }
            let payload = &a[512..512 + size];
            if r.payload_crc.is_some_and(|c| c != crc32fast::hash(payload)) || r.payload_len != Some(size) {
                println!("NOTE: {tag}: payload ({size} bytes) differs from the fixture JPEG (host re-encoded?)");
            }
            match frame_packet(&mut b, payload) {
                Ok(p) => p,
                Err(e) => {
                    fail(format!("{tag}: {e}"));
                    continue;
                }
            }
        } else if r.winusb {
            b.build_winusb(r.cmd, &r.params)
        } else {
            b.build(r.cmd, &r.params)
        };
        if &want != a {
            let at = want.iter().zip(a.iter()).position(|(x, y)| x != y).unwrap_or(0);
            fail(format!("{tag}: bytes differ from the original builder (first difference at offset {at}, ts {ts})"));
        }
    }
    ok
}

fn mkjpeg(a: &[String]) {
    let (w, h): (u16, u16) = (a[0].parse().unwrap(), a[1].parse().unwrap());
    let rgb: Vec<u8> = (0..3).map(|i| a[2 + i].parse().unwrap()).collect();
    // Solid colour with a lighter diagonal stripe so a re-encode/rotation is visible in the output.
    let mut data = Vec::with_capacity(w as usize * h as usize * 3);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let stripe = (x + y) % 128 < 8;
            for c in &rgb {
                data.push(if stripe { c.saturating_add(60) } else { *c });
            }
        }
    }
    let enc = jpeg_encoder::Encoder::new_file(&a[5], 90).unwrap();
    enc.encode(&data, w, h, jpeg_encoder::ColorType::Rgb).unwrap();
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("gen") if a.len() == 3 => {
            for l in gen(&a[2]) {
                println!("{l}");
            }
        }
        Some("check") if a.len() == 5 => {
            if !check(&a[2], &a[3], &a[4]) {
                std::process::exit(1);
            }
        }
        Some("mkjpeg") if a.len() == 8 => mkjpeg(&a[2..]),
        _ => {
            eprintln!("usage: lcd-golden gen <fixture> | check <fixture> <expected> <log> | mkjpeg <w> <h> <r> <g> <b> <out>");
            std::process::exit(2);
        }
    }
}
