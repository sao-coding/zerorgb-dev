//! Bit-exactness of the Lian Li wireless effect renderers (`plugins/lianli-wireless/effects.luau`).
//!
//! The TL renderers are a port of sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109
//! (MIT), crates/lianli-media/src/rgb/tl. Upstream verifies its renderers against L-Connect with
//! FNV-1a hashes over parameter matrices; the same matrices and constants are reproduced here:
//! `native_tests.rs` hash_parameter_matrix (raw renderers), the `mod.rs` region_tests
//! deterministic matrix (palette preparation + renderer), `meteor_shower_tests.rs` and a few
//! frame-level upstream unit tests.
//! `FULL_PIPELINE` holds hashes of upstream's complete `tl::render` (both sides, palette, side
//! composition, interval) over speed 0..4 x brightness 0..4 x direction, dumped once from the
//! upstream sources with a throwaway harness.
//! The module is loaded through the plugin host itself (`require("effects")`).

use mlua::{Function, Lua, Table, Value};
use std::path::{Path, PathBuf};
use zerorgb_plugin_host::PluginFactory;

const COLORS: [[u8; 3]; 4] = [[255, 1, 127], [5, 200, 17], [90, 33, 240], [18, 77, 150]];
const FNV_OFFSET: u64 = 0xcbf29ce484222325;

fn plugin_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/lianli-wireless")
}

fn with_effects<R>(f: impl FnOnce(&Lua, Table) -> mlua::Result<R>) -> R {
    let factory = PluginFactory::from_dir(&plugin_dir()).expect("plugin loads");
    factory
        .with_script_vm("return require(\"effects\")", |lua, v| {
            let Value::Table(t) = v else {
                panic!("effects module must return a table")
            };
            f(lua, t)
        })
        .unwrap_or_else(|e| panic!("{e}"))
}

fn hb(h: u64, b: u8) -> u64 {
    (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
}

fn hbytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h = hb(h, b);
    }
    h
}

fn hu32(h: u64, v: u32) -> u64 {
    hbytes(h, &v.to_le_bytes())
}

fn effect(lua: &Lua, colors: &[[u8; 3]], brightness: u8, ccw: bool) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let list = lua.create_table()?;
    for c in colors {
        list.push(lua.create_sequence_from(c.iter().copied())?)?;
    }
    t.set("colors", list)?;
    t.set("brightness", brightness)?;
    t.set("ccw", ccw)?;
    Ok(t)
}

/// A Luau list of frame buffers -> one Vec<u8> per frame.
fn frames_of(t: Table) -> mlua::Result<Vec<Vec<u8>>> {
    t.sequence_values::<Value>()
        .map(|v| match v? {
            Value::Buffer(b) => Ok(b.to_vec()),
            other => Err(mlua::Error::runtime(format!(
                "frame is a {}",
                other.type_name()
            ))),
        })
        .collect()
}

fn raw(fx: &Table, name: &str) -> mlua::Result<Function> {
    fx.get::<Table>("_tl")?.get::<Function>(name)
}

// ---- tl/native_tests.rs ------------------------------------------------------------------

#[test]
fn native_parameter_matrices_match_upstream() {
    // (renderer, upstream test constants for fans 1..4)
    let cases: [(&str, [u64; 4]); 9] = [
        (
            "rainbow",
            [
                0xb1749008d25bd8e5,
                0xc74dba525466d18d,
                0x2867dcb5aa98fbc1,
                0xfcf8820fa895eb4d,
            ],
        ),
        (
            "solid",
            [
                0xac70fe6531190965,
                0xf4d3168cfeff8245,
                0x481da718d95087a5,
                0x03f6f296c9916e15,
            ],
        ),
        (
            "morph",
            [
                0xd6a231754491c799,
                0x6b842e8a930eec05,
                0x3496b5010950b759,
                0xccee13b8e55f6485,
            ],
        ),
        (
            "breathing",
            [
                0xf031a5e75df4f985,
                0xe0eefff2f33ffd59,
                0x3a98d074b864a081,
                0x17d2f03e867dd115,
            ],
        ),
        (
            "runway",
            [
                0x41da1c1f8441d525,
                0x02cbb9556c6fef25,
                0x3c62b5900100d205,
                0x86f604db38e66265,
            ],
        ),
        (
            "meteor",
            [
                0xf300d3123d5553f5,
                0x70df8616c84c355d,
                0x643b985a533f5245,
                0x1c9e380f1a6e8bc9,
            ],
        ),
        (
            "cycle",
            [
                0xfdc9d57701eea8c9,
                0x3fb7cf0390278035,
                0x36df582c17b4ced9,
                0x67e609255cb018a5,
            ],
        ),
        (
            "twinkle",
            [
                0xd3eaf554e0ab9b95,
                0x84cbfc8054f10ab1,
                0x21642b2028ae06f1,
                0xf36bf2334394bc15,
            ],
        ),
        (
            "ripple",
            [
                0x2c641f5e1a135675,
                0xc597cf1b7e69d925,
                0x2f83ed8e2a5c1121,
                0x8fb2480f267a5359,
            ],
        ),
    ];
    let mismatches = with_effects(|lua, fx| {
        let mut bad = Vec::new();
        for (name, expected) in cases {
            let render = raw(&fx, name)?;
            for fans in 1..=4usize {
                let mut h = FNV_OFFSET;
                for brightness in 0..=4u8 {
                    for ccw in [false, true] {
                        for bottom in [false, true] {
                            let frames = frames_of(render.call((
                                effect(lua, &COLORS, brightness, ccw)?,
                                fans,
                                bottom,
                            ))?)?;
                            h = hu32(h, frames.len() as u32);
                            for f in &frames {
                                h = hbytes(h, f);
                            }
                        }
                    }
                }
                if h != expected[fans - 1] {
                    bad.push(format!(
                        "{name} fans={fans}: {h:#018x} != {:#018x}",
                        expected[fans - 1]
                    ));
                }
            }
        }
        Ok(bad)
    });
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

// ---- tl/mod.rs region_tests (palette preparation + renderer) -----------------------------

#[test]
fn region_matrix_matches_upstream() {
    fn hash_i32(h: u64, v: usize) -> u64 {
        hu32(h, v as u32)
    }
    let cases = [
        ("ripple", 0x2003ea78672683adu64),
        ("cover_cycle", 0xa55f1a1008a187c9),
        ("wave", 0x02ba5a0adc6b1a86),
    ];
    let mismatches = with_effects(|lua, fx| {
        let region: Function = fx.get("_tl_region")?;
        let mut bad = Vec::new();
        for (key, expected) in cases {
            let mut h = FNV_OFFSET;
            for fans in 1..=4usize {
                for brightness in 1..=4u8 {
                    for direction in 0..=1usize {
                        for source_scope in 0..=1usize {
                            let e = effect(lua, &COLORS, brightness, direction == 1)?;
                            let frames =
                                frames_of(region.call((key, e, fans, source_scope == 0))?)?;
                            h = hash_i32(h, fans);
                            h = hash_i32(h, brightness as usize);
                            h = hash_i32(h, direction);
                            h = hash_i32(h, source_scope);
                            h = hash_i32(h, frames.len());
                            for f in &frames {
                                h = hbytes(h, f);
                            }
                        }
                    }
                }
            }
            if h != expected {
                bad.push(format!("{key}: {h:#018x} != {expected:#018x}"));
            }
        }
        Ok(bad)
    });
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

// ---- tl/meteor_shower_tests.rs -----------------------------------------------------------

#[test]
fn seeded_meteor_shower_matches_upstream() {
    #[rustfmt::skip]
    let fixtures: &[(u8, usize, u8, usize, u64)] = &[
        (0, 1, 0, 76, 0x2f8f7ff69b0a2845), (0, 1, 1, 76, 0x00dd8fbfd16610f2), (0, 1, 2, 76, 0xbdff5f9435ce7f72),
        (0, 1, 3, 76, 0x0b5a87a912462bf2), (0, 1, 4, 76, 0x7ba009fc422cdb81), (0, 2, 0, 164, 0x879df3e7228901e5),
        (0, 2, 1, 164, 0x6883d893fd952b6a), (0, 2, 2, 164, 0xf9fc7f0ae3211d8a), (0, 2, 3, 164, 0x805d9e975a36ae2a),
        (0, 2, 4, 164, 0xbb93a718d5ea8f30), (0, 3, 0, 237, 0x10faef051a99e06d), (0, 3, 1, 237, 0x7ec24cbddb5a72dd),
        (0, 3, 2, 237, 0x14ccfbb7f7fbcbdd), (0, 3, 3, 237, 0x74ddf36447091bdd), (0, 3, 4, 237, 0x8850bfa2c0fe2ac9),
        (0, 4, 0, 332, 0x517fe6b873304fa5), (0, 4, 1, 332, 0x5c4903b1cc47cae3), (0, 4, 2, 332, 0x3dcd2978d3741ce3),
        (0, 4, 3, 332, 0xbb82caf984d12063), (0, 4, 4, 332, 0xf71baa11d787a2b5), (1, 1, 0, 76, 0x2f8f7ff69b0a2845),
        (1, 1, 1, 76, 0xaad1bc111c0d0100), (1, 1, 2, 76, 0x4bf10d6b1af27bc0), (1, 1, 3, 76, 0x5759fb8f041abd80),
        (1, 1, 4, 76, 0xb558c534cf7aa561), (1, 2, 0, 164, 0x879df3e7228901e5), (1, 2, 1, 164, 0x58c1e91239084f46),
        (1, 2, 2, 164, 0xc860fc4c8cec8146), (1, 2, 3, 164, 0x38d1363f49fdd9c6), (1, 2, 4, 164, 0x8ed3fc17915b09d7),
        (1, 3, 0, 237, 0x10faef051a99e06d), (1, 3, 1, 237, 0x510ac20c2d59a82a), (1, 3, 2, 237, 0xf342bba9dcc53f4a),
        (1, 3, 3, 237, 0x1de39761f9f783ea), (1, 3, 4, 237, 0xac37edb84c370f2a), (1, 4, 0, 332, 0x517fe6b873304fa5),
        (1, 4, 1, 332, 0x8154333f85a4b9a1), (1, 4, 2, 332, 0x464c481fd6500fc1), (1, 4, 3, 332, 0x743ddd1bd05ece61),
        (1, 4, 4, 332, 0x64d2733b212e60d8),
    ];
    let mismatches = with_effects(|lua, fx| {
        let render = raw(&fx, "meteor_shower")?;
        let mut bad = Vec::new();
        for &(direction, fans, brightness, count, expected) in fixtures {
            // upstream uses RgbEffect::default() colors ([255, 255, 255]); the effect ignores them
            let e = effect(lua, &[[255, 255, 255]], brightness, direction == 1)?;
            let top = frames_of(render.call((e.clone(), fans, false))?)?;
            let bottom = frames_of(render.call((e, fans, true))?)?;
            let mut h = FNV_OFFSET;
            for (a, b) in top.iter().flatten().zip(bottom.iter().flatten()) {
                h = hb(h, a | b);
            }
            if top.len() != count || bottom.len() != count || h != expected {
                bad.push(format!(
                    "dir {direction} fans {fans} brightness {brightness}: {} frames, {h:#018x}",
                    top.len()
                ));
            }
        }
        Ok(bad)
    });
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

// ---- upstream frame-level unit tests -----------------------------------------------------

#[test]
fn upstream_frame_details() {
    with_effects(|lua, fx| {
        let px =
            |frames: &Vec<Vec<u8>>, f: usize, led: usize| frames[f][led * 3..led * 3 + 3].to_vec();
        // breathing_preserves_native_double_truncation
        let f =
            frames_of(raw(&fx, "breathing")?.call((effect(lua, &COLORS, 4, false)?, 1, false))?)?;
        assert_eq!(px(&f, 85, 0), [253, 0, 125]);
        // morph_discards_the_unpaired_last_source_frame
        let f = frames_of(raw(&fx, "morph")?.call((effect(lua, &COLORS, 4, false)?, 1, false))?)?;
        assert_eq!((f.len(), px(&f, 126, 0)), (127, vec![245, 0, 8]));
        // cycle_uses_distinct_top_and_bottom_patterns
        let top =
            frames_of(raw(&fx, "cycle")?.call((effect(lua, &COLORS, 4, true)?, 1, false))?)?;
        let bottom =
            frames_of(raw(&fx, "cycle")?.call((effect(lua, &COLORS, 4, true)?, 1, true))?)?;
        assert_eq!(px(&top, 0, 3), [4, 199, 16]);
        assert_eq!(px(&bottom, 0, 3), [0, 0, 0]);
        // cover_cycle: vendor background and frame count, counter-clockwise entry
        let rg = [[255, 0, 0], [0, 255, 0]];
        let f =
            frames_of(raw(&fx, "cover_cycle")?.call((effect(lua, &rg, 4, false)?, 1, false))?)?;
        assert_eq!(f.len(), 76);
        assert!((0..13).all(|i| px(&f, 0, i) == [0, 254, 0]));
        assert_eq!(
            (px(&f, 1, 0), px(&f, 1, 1)),
            (vec![254, 0, 0], vec![0, 254, 0])
        );
        assert!((13..26).all(|i| px(&f, 1, i) == [0, 0, 0]));
        let f =
            frames_of(raw(&fx, "cover_cycle")?.call((effect(lua, &rg, 4, true)?, 1, false))?)?;
        assert_eq!(
            (px(&f, 1, 11), px(&f, 1, 12)),
            (vec![0, 254, 0], vec![254, 0, 0])
        );
        // wave_uses_full_vendor_serpentine_path
        let orange = [[255, 64, 0]];
        let cw = frames_of(raw(&fx, "wave")?.call((effect(lua, &orange, 4, false)?, 1, false))?)?;
        let ccw = frames_of(raw(&fx, "wave")?.call((effect(lua, &orange, 4, true)?, 1, false))?)?;
        assert_eq!((cw.len(), ccw.len()), (41, 41));
        assert!(cw[0].iter().all(|&b| b == 0));
        assert_ne!(cw, ccw);
        assert!(cw.iter().all(|f| f[39..].iter().all(|&b| b == 0)));
        // palette: limits current with repeated rounding; unfilled slots keep side defaults;
        // an all-black palette falls back to the defaults (flipped_single_region test value 254)
        let region: Function = fx.get("_tl_region")?;
        let f = frames_of(region.call((
            "static",
            effect(lua, &[[255, 255, 255]], 4, false)?,
            1,
            false,
        ))?)?;
        assert_eq!(px(&f, 0, 0), [194, 194, 194]); // 195 * 255 >> 8
        let f =
            frames_of(region.call(("static", effect(lua, &[[0, 0, 0]], 4, false)?, 1, false))?)?;
        assert_eq!(px(&f, 0, 0), [254, 0, 0]);
        Ok(())
    });
}

// ---- complete tl::render pipeline --------------------------------------------------------

/// FNV-1a over speed 0..4 x brightness 0..4 x direction (counter-clockwise only for the
/// effects with a direction control) of: frame count (u32 LE), interval in hundredths of a
/// tick (u32 LE), frame bytes. Palette: `COLORS`. Dumped from upstream `tl::render`.
const FULL_PIPELINE: [(&str, bool, [u64; 4]); 12] = [
    (
        "rainbow",
        true,
        [
            0x35b581020350a81d,
            0xebf4f4dad98c375d,
            0x541fd90daf4631fd,
            0xd366ce8343ec29c5,
        ],
    ),
    (
        "rainbow_morph",
        false,
        [
            0x477c0b84090ee3a5,
            0x16ba965a82e59b91,
            0xcccebe2a501f6e45,
            0x3047d233abd1a241,
        ],
    ),
    (
        "static",
        false,
        [
            0x4114e37d80a31659,
            0x63a0a2cea5498f71,
            0xb33feb48982bd3e9,
            0xb8cf80ad37e09dd1,
        ],
    ),
    (
        "breathing",
        false,
        [
            0xcf66a204e3b2b131,
            0xda0cbc014f38f4b1,
            0xde5139380643b81d,
            0xf41fbc061a441a51,
        ],
    ),
    (
        "meteor",
        true,
        [
            0xab777f68c550c125,
            0x344f1645a135673d,
            0x319298d7ae52a44d,
            0xd322e700ad7f2cf9,
        ],
    ),
    (
        "runway",
        false,
        [
            0x071c87bd6d2cfd45,
            0xf73aeb5be152a689,
            0x1067bcaa55cfe2bd,
            0x20a5a3228a7e6759,
        ],
    ),
    (
        "twinkle",
        false,
        [
            0x1a29fe837020c3c9,
            0xb558a84ec2422ad1,
            0x16200450a0da88a9,
            0xd295406460ef00d9,
        ],
    ),
    (
        "color_cycle",
        true,
        [
            0xbe065962a90289dd,
            0x9ab73de515979ed9,
            0x318acef01bc08815,
            0x0420a149efe17bc5,
        ],
    ),
    (
        "cover_cycle",
        true,
        [
            0x13292b34beb99995,
            0xe239abbe9dc53ac5,
            0xfae139fb5759597d,
            0xf6006d66e80d03ad,
        ],
    ),
    (
        "wave",
        false,
        [
            0x3d846b8095f13129,
            0x7547942bc20f67f1,
            0xdba9659d4e2b0245,
            0xadea6de5d2786cfd,
        ],
    ),
    (
        "meteor_shower",
        true,
        [
            0x0627ec38ef79e1eb,
            0x67d46cbf255e7b72,
            0xc444cc7ff96a9e7d,
            0x37c6953a8e5e1d3e,
        ],
    ),
    (
        "ripple",
        false,
        [
            0x67c3409eb178e985,
            0xac380b890c18d2c5,
            0xf3d58fa62676ab2d,
            0xafd68c1b390a5a8d,
        ],
    ),
];

#[test]
fn full_tl_pipeline_matches_upstream_render() {
    let mismatches = with_effects(|lua, fx| {
        let render: Function = fx.get("_tl_render")?;
        let mut bad = Vec::new();
        for (key, directional, expected) in FULL_PIPELINE {
            for fans in 1..=4usize {
                // Frames do not depend on speed: render each (brightness, direction) once.
                let mut cache = std::collections::HashMap::new();
                let mut h = FNV_OFFSET;
                for speed in 0..=4u8 {
                    for brightness in 0..=4u8 {
                        for dir in 0..=1 {
                            let ccw = dir == 1 && directional;
                            if let std::collections::hash_map::Entry::Vacant(slot) =
                                cache.entry((brightness, ccw))
                            {
                                let e = effect(lua, &COLORS, brightness, ccw)?;
                                e.set("mode", key)?;
                                let (frames, _): (Table, u32) = render.call((e, fans, 2))?;
                                slot.insert(frames_of(frames)?);
                            }
                            let frames = &cache[&(brightness, ccw)];
                            h = hu32(h, frames.len() as u32);
                            h = hu32(h, u32::from(7 - speed) * 11 * 100);
                            for f in frames {
                                h = hbytes(h, f);
                            }
                        }
                    }
                }
                if h != expected[fans - 1] {
                    bad.push(format!(
                        "{key} fans={fans}: {h:#018x} != {:#018x}",
                        expected[fans - 1]
                    ));
                }
            }
        }
        // the interval itself comes from the same function
        let e = effect(lua, &COLORS, 4, false)?;
        e.set("mode", "rainbow")?;
        for speed in 0..=4u32 {
            let (_, hundredths): (Table, u32) = render.call((e.clone(), 1, speed))?;
            assert_eq!(hundredths, (7 - speed) * 11 * 100);
        }
        Ok(bad)
    });
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

// ---- public render(): catalog, parameter mapping, generated effects ----------------------

#[test]
fn catalog_and_render_parameters() {
    with_effects(|lua, fx| {
        let list: Table = fx.get("list")?;
        let keys: Vec<String> = list
            .sequence_values::<Table>()
            .map(|e| e?.get::<String>("key"))
            .collect::<mlua::Result<_>>()?;
        assert_eq!(
            keys,
            [
                "rainbow",
                "rainbow_morph",
                "static",
                "breathing",
                "meteor",
                "runway",
                "twinkle",
                "color_cycle",
                "cover_cycle",
                "wave",
                "meteor_shower",
                "disco",
                "blow_up",
                "heartbeat",
                "warning",
                "ocean",
                "ripple",
                "echo"
            ]
        );
        let render: Function = fx.get("render")?;
        let opts = |fans: usize, speed: u8, brightness: u8, reverse: bool| -> mlua::Result<Table> {
            let t = lua.create_table()?;
            t.set("fans", fans)?;
            t.set("speed", speed)?;
            t.set("brightness", brightness)?;
            t.set("reverse", reverse)?;
            Ok(t)
        };
        for key in &keys {
            for fans in 1..=4usize {
                let r: Table = render.call((key.as_str(), opts(fans, 50, 100, false)?))?;
                let (frames, leds, hundredths): (usize, usize, u32) = (
                    r.get("frames")?,
                    r.get("leds")?,
                    r.get("interval_hundredths")?,
                );
                let data: mlua::Buffer = r.get("data")?;
                assert_eq!(leds, fans * 26, "{key}");
                assert_eq!(data.len(), frames * leds * 3, "{key}");
                assert!(frames >= 1 && hundredths >= 100, "{key}");
            }
        }
        // speed 0..100 -> TL speed 0..4 -> (7 - s) * 11 ticks; asus effects 84..36 ms
        for (speed, tl, asus_ms) in [
            (0u8, 0u32, 84u32),
            (19, 0, 84),
            (20, 1, 72),
            (50, 2, 60),
            (79, 3, 48),
            (80, 4, 36),
            (100, 4, 36),
        ] {
            let r: Table = render.call(("rainbow", opts(1, speed, 100, false)?))?;
            assert_eq!(r.get::<u32>("interval_hundredths")?, (7 - tl) * 11 * 100);
            let r: Table = render.call(("echo", opts(1, speed, 100, false)?))?;
            assert_eq!(r.get::<u32>("interval_hundredths")?, asus_ms * 160);
        }
        // warning, 1 fan, defaults (#ffff00 / #00ffff): 6-LED lanes, frame 0 bright
        let r: Table = render.call(("warning", opts(1, 50, 100, false)?))?;
        let data = r.get::<mlua::Buffer>("data")?.to_vec();
        assert_eq!(r.get::<usize>("frames")?, 48);
        assert_eq!(&data[0..3], &[255, 255, 0]);
        assert_eq!(&data[6 * 3..6 * 3 + 3], &[0, 255, 255]);
        // frame 3 is dimmed to 22 %: round(255 * 0.22) = 56
        assert_eq!(&data[3 * 78..3 * 78 + 3], &[56, 56, 0]);
        // reverse mirrors the lanes around LED 0: LED 1 now falls into the accent lane
        let r: Table = render.call(("warning", opts(1, 50, 100, true)?))?;
        let data = r.get::<mlua::Buffer>("data")?.to_vec();
        assert_eq!(
            (&data[0..3], &data[3..6]),
            (&[255u8, 255, 0][..], &[0u8, 255, 255][..])
        );
        // static: one color for every fan, or one per fan
        let o = opts(3, 50, 100, false)?;
        let colors = lua.create_table()?;
        colors.push(lua.create_sequence_from([10u8, 20, 30])?)?;
        o.set("colors", colors.clone())?;
        let r: Table = render.call(("static", o.clone()))?;
        let data = r.get::<mlua::Buffer>("data")?.to_vec();
        assert_eq!(&data[2 * 78..2 * 78 + 3], &[9, 19, 29]); // brightness 4 = * 255 >> 8
        colors.push(lua.create_sequence_from([200u8, 0, 0])?)?;
        let r: Table = render.call(("static", o))?;
        let data = r.get::<mlua::Buffer>("data")?.to_vec();
        assert_eq!(
            (&data[26 * 3..26 * 3 + 3], &data[2 * 78..2 * 78 + 3]),
            (&[199u8, 0, 0][..], &[9u8, 19, 29][..])
        );
        Ok(())
    });
}
