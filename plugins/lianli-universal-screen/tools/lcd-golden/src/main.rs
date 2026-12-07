//! lcd-golden: expected-packet generator and log checker for the zerorgb Lian Li wireless LCD
//! plugin (Universal Screen 8.8" LCD, 1cbe:a088).
//!
//!   lcd-golden gen    <fixture.json>                       print the expected transcript
//!   lcd-golden check  <fixture.json> <expected.txt> <log>  compare a plugin_run log against it
//!   lcd-golden mkjpeg <width> <height> <r> <g> <b> <out>   write a solid-colour test JPEG
//!
//! A fixture is a zerorgb `plugin_run` fixture with an extra top-level `golden` object:
//!   { "steps": [ {"image": "tests/data/x.jpg", "polls": 0} | {"brightness": 37} ] }
//! (`polls` = number of QueryBlock polls the plugin makes after the frame because the scripted
//! reply reports a full buffer, see MAX_BUFFER_POLLS in main.luau).
//! one step per display action in the matching `.actions` file (paths are relative to the
//! plugin directory). `gen` builds the packets with the code copied from lian-li-linux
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
            "step={} enc={} cmd=0x{:02x} len={} params={}",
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
    let dir = plugin_dir(fixture);
    let mut out = Vec::new();
    let mut b = PacketBuilder::new(0);
    let mut emit = |b: &mut PacketBuilder, step: &str, packets: &[Vec<u8>], payload: Option<&[u8]>, out: &mut Vec<String>| {
        let built = std::mem::take(&mut b.log);
        assert_eq!(built.len(), packets.len());
        for (bt, p) in built.iter().zip(packets) {
            let rec = Rec {
                step: step.to_string(),
                winusb: bt.winusb,
                cmd: bt.command,
                len: p.len(),
                params: bt.params.clone(),
                payload_len: payload.map(|x| x.len()),
                payload_crc: payload.map(crc32fast::hash),
            };
            out.push(rec.line());
        }
    };
    // The plugin initialises the screen in `init`, right after opening, as upstream does.
    let p = init_packets(&mut b);
    emit(&mut b, "init", &p, None, &mut out);
    // ref: core.rs clear_layers(): transparent PNG (command 0x66) right after the init sequence.
    let png = std::fs::read(dir.join("tests/data/clear480x1920.png")).unwrap();
    let mut clear = b.build_winusb(0x66, &(png.len() as u32).to_be_bytes());
    clear.extend_from_slice(&png);
    emit(&mut b, "clear", &[clear], Some(&png), &mut out);
    for step in v["golden"]["steps"].as_array().expect("golden.steps") {
        if let Some(path) = step.get("image") {
            let jpeg = std::fs::read(dir.join(path.as_str().unwrap())).unwrap();
            let p = frame_packet(&mut b, &jpeg).unwrap();
            emit(&mut b, "image", &[p], Some(&jpeg), &mut out);
            for _ in 0..step.get("polls").and_then(Value::as_u64).unwrap_or(0) {
                let q = poll_packet(&mut b);
                emit(&mut b, "poll", &[q], None, &mut out);
            }
        } else if let Some(pct) = step.get("brightness") {
            let p = brightness_packet(&mut b, pct.as_u64().unwrap() as u8);
            emit(&mut b, "brightness", &[p], None, &mut out);
        } else {
            panic!("unknown golden step {step}");
        }
    }
    out
}

/// Hex payloads of the `main write ep=0x01 <hex>` lines of a plugin_run log, in order.
fn writes(log: &str) -> Vec<Vec<u8>> {
    log.lines()
        .filter_map(|l| l.strip_prefix("main write ep=0x01 "))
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
    let recs: Vec<Rec> = std::fs::read_to_string(expected).unwrap().lines().filter(|l| !l.is_empty()).map(Rec::parse).collect();
    let actual = writes(&std::fs::read_to_string(log).unwrap());
    let mut ok = true;
    let mut fail = |msg: String| {
        println!("FAIL: {msg}");
        ok = false;
    };
    if actual.len() != recs.len() {
        fail(format!("expected {} writes, plugin wrote {}", recs.len(), actual.len()));
    }
    let mut prev_ts: u64 = 0;
    for (i, (r, a)) in recs.iter().zip(&actual).enumerate() {
        let tag = format!("write #{i} ({} cmd 0x{:02x})", r.step, r.cmd);
        if r.step != "image" && a.len() != r.len {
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
        let want: Vec<u8> = if r.step == "clear" {
            let png = std::fs::read(plugin_dir(fixture).join("tests/data/clear480x1920.png")).unwrap();
            let mut p = b.build_winusb(0x66, &(png.len() as u32).to_be_bytes());
            p.extend_from_slice(&png);
            p
        } else if r.step == "image" {
            if a.len() < 512 {
                fail(format!("{tag}: frame packet shorter than its header"));
                continue;
            }
            let size = u32::from_be_bytes(plain[8..12].try_into().unwrap()) as usize;
            if 512 + size != a.len() {
                fail(format!("{tag}: header size {size} does not match the packet ({} bytes after the header)", a.len() - 512));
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
        } else {
            assert!(r.winusb, "every command of this device uses the WinUSB header");
            b.build_winusb(r.cmd, &r.params)
        };
        if &want != a {
            let at = want.iter().zip(a.iter()).position(|(x, y)| x != y).unwrap_or(0);
            fail(format!("{tag}: bytes differ from the original builder (first difference at offset {at}, ts {ts})"));
        }
    }
    if ok {
        println!("OK ({} writes)", actual.len());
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
