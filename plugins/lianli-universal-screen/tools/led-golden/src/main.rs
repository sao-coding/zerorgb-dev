//! led-golden: expected-packet generator and log checker for the zerorgb Lian Li Universal
//! Screen LED ring plugin.
//!
//!   led-golden gen   <fixture.json>                      print the expected transcript
//!   led-golden check <fixture.json> <expected.txt> <log> compare a plugin_run log against it
//!
//! A fixture is a zerorgb `plugin_run` fixture with an extra top-level `golden` object:
//!   { "steps": [ {"static":[r,g,b]} | {"off":true} | {"frame_from_log":true} ] }
//! one step per action in the matching `.actions` file. `gen` builds the packets with the
//! packet builder copied from lian-li-linux (`orig.rs`) and never reads the Luau plugin.
//! A `frame_from_log` step is for software effects whose colours come from the host: the
//! expected file only records a marker, and `check` recovers the 60-LED frame from the
//! plugin's own packets, rebuilds the packets with the original code and requires equality
//! (this verifies framing, offsets and padding, not the colour values).

mod orig;

use orig::*;
use serde_json::Value;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

fn write_line(p: &[u8; PACKET_SIZE]) -> String {
    format!("led write ep=0x01 {}", hex(p))
}

fn solid(c: [u8; 3]) -> Vec<[u8; 3]> {
    vec![c; LED_COUNT]
}

fn gen(fixture: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    let mut out = Vec::new();
    for step in v["golden"]["steps"].as_array().expect("golden.steps") {
        if let Some(c) = step.get("static") {
            let c = [c[0].as_u64().unwrap() as u8, c[1].as_u64().unwrap() as u8, c[2].as_u64().unwrap() as u8];
            out.extend(build_frame_packets(&solid(c)).iter().map(write_line));
        } else if step.get("off").is_some() {
            out.extend(build_frame_packets(&solid([0, 0, 0])).iter().map(write_line));
        } else if let Some(z) = step.get("no_zone") {
            out.push(format!("@no-zone {}", z.as_str().unwrap()));
        } else if step.get("frame_from_log").is_some() {
            out.push("@frame-from-log".to_string());
        } else {
            panic!("unknown golden step {step}");
        }
    }
    out
}

/// The `led write ep=0x01 ...` lines of a plugin_run log, in order.
fn writes(log: &str) -> Vec<String> {
    log.lines().filter(|l| l.starts_with("led write ep=0x01 ")).map(|l| l.trim_end().to_string()).collect()
}

fn check(fixture: &str, expected: &str, log: &str) -> bool {
    let _ = fixture;
    let exp: Vec<String> = std::fs::read_to_string(expected).unwrap().lines().map(str::to_string).collect();
    let log_text = std::fs::read_to_string(log).unwrap();
    let actual = writes(&log_text);
    let mut ai = 0usize;
    let mut ok = true;
    for e in &exp {
        if let Some(z) = e.strip_prefix("@no-zone ") {
            // The device must not expose this zone (companion absent / on another hub).
            let prefix = format!("# zone {z} ");
            if log_text.lines().any(|l| l.starts_with(&prefix)) {
                println!("FAIL: device unexpectedly has zone {z}");
                ok = false;
            }
        } else if e == "@frame-from-log" {
            if ai + 3 > actual.len() {
                println!("FAIL: frame step needs 3 writes, only {} left", actual.len().saturating_sub(ai));
                return false;
            }
            // Recover the colours with the inverse of the original layout, rebuild, compare.
            let mut frame = vec![[0u8; 3]; LED_COUNT];
            let chunk_lines = &actual[ai..ai + 3];
            for (n, l) in chunk_lines.iter().enumerate() {
                let p = unhex(l.rsplit(' ').next().unwrap());
                if p.len() != PACKET_SIZE {
                    println!("FAIL: packet has {} bytes", p.len());
                    return false;
                }
                for i in 0..LEDS_PER_CHUNK {
                    let led = n * LEDS_PER_CHUNK + i;
                    if led < LED_COUNT {
                        frame[led] = [p[4 + i * 3], p[5 + i * 3], p[6 + i * 3]];
                    }
                }
            }
            let want: Vec<String> = build_frame_packets(&frame).iter().map(write_line).collect();
            if want != chunk_lines {
                println!("FAIL: frame packets differ from the original layout");
                for (w, g) in want.iter().zip(chunk_lines) {
                    if w != g {
                        println!("  want {w}\n  got  {g}");
                    }
                }
                ok = false;
            }
            let distinct = frame.iter().collect::<std::collections::BTreeSet<_>>().len();
            println!("frame step: {distinct} distinct LED colours");
            ai += 3;
        } else {
            match actual.get(ai) {
                Some(a) if a == e => {}
                Some(a) => {
                    println!("FAIL: write #{ai} differs\n  want {e}\n  got  {a}");
                    ok = false;
                }
                None => {
                    println!("FAIL: missing write #{ai}: {e}");
                    ok = false;
                }
            }
            ai += 1;
        }
    }
    if ai < actual.len() {
        println!("FAIL: {} unexpected extra write(s) from the plugin", actual.len().saturating_sub(ai));
        ok = false;
    }
    if ok {
        println!("OK ({} writes)", actual.len());
    }
    ok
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
        _ => {
            eprintln!("usage: led-golden gen <fixture> | check <fixture> <expected> <log>");
            std::process::exit(2);
        }
    }
}
