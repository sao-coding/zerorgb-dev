# Lian Li Wireless (TX/RX dongle) - zerorgb plugin

Controls RGB, fan speed and RPM of Lian Li UNI FAN wireless fans through the TX/RX RF
dongle pair, and the 400x400 LCD screens of wireless LCD fans (TL V2 LCD, SL V3 LCD). The
dongles, every fan and every screen show up as one device.

Protocol provenance: `permissive:sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109`
(MIT, see `NOTICE`). Protocol description: `docs/protocol.md`.

## Supported hardware

* TX dongle `0416:8040` (SLV3TX_V1.6) or `1A86:E304` (V2), WinUSB interface 0.
* RX dongle `0416:8041` (SLV3RX_V1.6) or `1A86:E305` (V2). **Required**: it is declared as a
  required companion. Without it the plugin cannot see the fans.
* LCD screens: `1CBE:0006` (TL V2 LCD fan) and `1CBE:0005` (SL V3 LCD fan), WinUSB interface 0,
  one USB device per fan screen. Optional companions (`role = "lcd"`, `multiple = true`): any
  number, including none.
* Target fans: UNI FAN TL V2 LCD (26 LEDs per fan, minimum 10 % duty). Other wireless
  fan types (SL V3, SL-INF, CL, TL V3, SL V4, P28 V2) are mapped from the protocol tables but
  were not available for testing.

## What works

* Discovery of every device bound to the master: one fan and one zone per fan, named
  "Group <n> Fan <k>" per bound wireless group.
* Fan speed (percent, clamped to the fan's minimum, zero is rejected) with ack by RX
  and automatic retry; PWM keepalive.
* RPM read-back per fan.
* RGB: static colours and per-zone colours, 1-frame uploads.
* Hardware effects (looped by the device after upload): the 18 L-Connect TL effects listed
  under "Effects".
* Software effects and `render()` frames are turned into a short looping upload or a
  1-frame upload (see limitations).
* Turning off the "follow motherboard RGB" mode when an upload would otherwise be ignored.
* LCD screens: one display per screen (400x400, round, JPEG), frames and brightness. See
  "LCD screens".

## Lighting model

The wireless protocol has no streaming mode. Each RGB command uploads a compressed, looping
animation (at most 12288 bytes compressed) that the device plays by itself.

* Off and static colours are 1-frame uploads.
* `hw:` effects are rendered by this plugin (`effects.luau`) as a loop and uploaded; the
  device then loops them without further traffic.
* A frame delivered through `render()` becomes a 1-frame upload. Do not use it for
  animation: every frame is a full upload of several RF frames.


### Upside-down groups

Each RF group has a device setting `flip_<group mac>` ("群組 n 倒裝", default off). When on, the two
13-LED halves of every fan in the group swap places in every uploaded frame (ref: lian-li-linux
`tl/mod.rs` `render_region` flip), and the group's screens are declared with `rotation = 180` so
the host turns their frames upright. Screens are only rotated when they are linked to the group
(see "LCD screens").

Screen to fan order: on a group's USB hub the screen on the highest port belongs to fan 1 (the
hub ports run opposite to the RF fan index; verified on hardware 2026-12-06), so screens are
named "群組 n 風扇 k 螢幕" to match the zone "群組 n 風扇 k".

## Effects

`effects.luau` holds the renderers (pure Luau, no I/O); `main.luau` loads it with
`require("effects")`. Ids are `hw:<key>`; names are shown in zh-TW as in L-Connect.

| # | id | Name | Colors | Direction | Source |
|---|---|---|---|---|---|
| 1 | `hw:rainbow` | 彩虹 | - | yes | lian-li-linux `tl/rainbow.rs` |
| 2 | `hw:rainbow_morph` | 漸變彩虹 | - | - | `tl/morph.rs` |
| 3 | `hw:static` | 單色 | 1 (or 1 per fan) | - | `tl/solid.rs` |
| 4 | `hw:breathing` | 呼吸 | 1 (or 1 per fan) | - | `tl/breathing.rs` |
| 5 | `hw:meteor` | 流星 | 4 | yes | `tl/meteor.rs`, `effects/chase.rs` |
| 6 | `hw:runway` | 跑道 | 2 | - | `tl/runway.rs`, `effects/chase.rs` |
| 7 | `hw:twinkle` | 星空 | - | - | `tl/twinkle.rs` |
| 8 | `hw:color_cycle` | 顏色循環 | 3 | yes | `tl/cycle.rs` |
| 9 | `hw:cover_cycle` | 覆蓋循環 | 4 | yes | `tl/cover_cycle.rs` |
| 10 | `hw:wave` | 波浪 | 4 | - | `tl/wave.rs` |
| 11 | `hw:meteor_shower` | 流星雨 | - | yes | `tl/meteor_shower.rs` |
| 12 | `hw:disco` | 迪斯可 | 4 | yes | asus-hub `wireless.py` |
| 13 | `hw:blow_up` | 爆破 | 2 | yes | asus-hub |
| 14 | `hw:heartbeat` | 心跳 | 2 | yes | asus-hub |
| 15 | `hw:warning` | 警示 | 2 | yes | asus-hub |
| 16 | `hw:ocean` | 海洋 | 2 | yes | asus-hub |
| 17 | `hw:ripple` | 漣漪 | 4 | - | `tl/ripple.rs` |
| 18 | `hw:echo` | 迴音 | 2 | yes | asus-hub |

The old ids `hw:rainbow`, `hw:breathing`, `hw:color_cycle` keep working, and the software
effects `rainbow_wave`, `breathing` and `color_cycle` map to them. Default colors come from the
asus-hub catalog (`effects.py`); effects with no color slots ignore the given colors.

Parameters: speed and brightness 0..100 map to the TL levels 0..4 as `min(4, v * 5 / 100)`;
brightness 0 turns the zone off. For TL effects brightness 1..19 is TL level 0, which upstream
scales to black as well (TL levels are 0, 64, 128, 192, 255 of 255); the asus-hub effects scale
colors by brightness / 100.
`reverse` selects the counter-clockwise direction for effects that have one. Frame interval:
`(7 - speed) * 11` RF ticks (0.625 ms each) for TL effects, `round(60 * (7 - speed) / 5)` ms
for the asus-hub effects. Fans with another LED count than 26 get the TL frame resampled to
their LEDs.

Group composition (one upload per wireless group):

* Every zone runs the same effect with the same parameters: rendered once over all fans, so
  meteors and waves travel across the group.
* Otherwise each fan is rendered as a 1-fan group and the fans are stitched frame by frame:
  the loop has the longest frame count, shorter loops repeat (frame index modulo their own
  count), static zones repeat their colour, and the interval is that of the first animated
  zone.
* An animation whose frames are all equal is sent as one frame (static: one frame at 5 s).
* If the compressed loop exceeds 12288 bytes, every other frame is dropped and the interval
  doubled until it fits (logged). Seen in practice for `hw:ocean` on 3 or more fans and for
  mixed groups with `hw:twinkle`.

## LCD screens

`lcd.luau` holds the screen protocol (port of upstream `slv3_lcd.rs` / `crypto.rs`), `main.luau`
the display mapping and the TX video mode.

* **Display ids**: `lcd-<USB serial>` (the USB path if the serial is missing or not unique).
  The id is stable across replugging and reboots.
* **Names** (zh-TW): screens are grouped by their USB hub (the port chain without its last
  port) and ordered by port. A hub is named after wireless group `n` only when exactly one
  bound group with the same LCD product id has as many fans as the hub has screens, and that
  group fits no other hub: `群組 <n> 螢幕 <k>`. Otherwise the screens are `螢幕 <k>`. The mapping
  is logged at probe.

  This is a **heuristic for names only**. Upstream links a screen hub to a wireless group via
  the `1A86:2107` HID controller on the same hub (`v2_hid.rs` `query_v2_hid_macs`, `sync.rs`
  `find_wireless_group_mac`, `lcd_group_recovery.rs`), and only to a *group*, never to a fan
  index. zerorgb HID endpoints carry no hub position, so that link is not available here, and
  the order of screens within a hub is the USB port order, which need not match the fan order.
  Ids therefore do not depend on the guess.
* **Video mode**: before the first screen command after probe, the TX dongle is switched to
  video mode exactly as upstream `ensure_video_mode` (`controller.rs`) does: `11 01 00..` (64
  bytes), 2 ms, then for each discovered device (at least 1) `10 <idx> <master channel> ff 00..`
  followed by 1 ms. It goes through the same RF pacing as the other frames and is sent once per
  driver (upstream resets it only when its controller restarts; here a new driver, e.g. after a
  re-probe or a companion change, sends it again).
* **Lazy screen init** (per screen, before its first frame or brightness): revision query
  (`0x80`, WinUSB header), frame rate 120 (`0x0F`), GetVer (`0x0A`). Replies are only logged.
* **Frames**: one 102400-byte write (512-byte DES header + JPEG + zero padding), JPEG at most
  101888 bytes. Still images are sent once; the screens keep the last frame (no keepalive,
  upstream `needs_keepalive = false`).
* **Brightness**: upstream 5-point LUT (0, 25, 50, 75, 100 % -> 0, 10, 30, 40, 100).
  Shutdown sends nothing to the screens; the host sends brightness 0 to switch them off.
* A screen that fails (unplugged, timeout) raises an ordinary plugin error for that display
  only; the fans and lighting keep running. Screens plugged in or removed later are picked up
  by the runtime, which recreates the device in place (see `docs/plugin-api.md`, "Companion
  hot-plug").

### Budgets

* `call_budget_ms = 1500` (`FAST_CALL_MS` in `main.luau`). The slowest calls: a PWM change
  waiting for the RX ack (up to 10 retries 100 ms apart), an RGB upload of several paced RF
  frames, and the first frame of a screen: video mode (about 20 ms), three init writes with
  10 + 300 + 300 ms reply waits, a 100 KiB write (400 ms timeout) and a 150 ms reply wait, about
  1.2 s in the worst case. Display calls get the same 1500 ms.
* Displays declare `max_fps = 15`. Upstream allows 30; 15 keeps 5 screens at 75 frames/s
  (about 7.5 MB/s of USB writes worst case, each screen on its own device) while the single
  device worker still serves fan and RGB calls between frames: the host hands at most one
  frame per display per worker loop. Most screen content (images, sensor gauges) is far below
  that.

## Not implemented

Screen startup images, clock, rotation in hardware, H.264, binding/pairing, firmware, reboot, AIO, motherboard sync (apart from switching it off),
Strimer/Lancool specifics, video. These commands are never sent.

## Limitations

* Keepalive and clock sync are driven by the host's `read_fans` / `set_fan` calls; the host
  should call one of them about once a second.
* Zones that were never set start black.
* Several quick `apply_mode` calls cause several uploads; in a mixed group all animated zones
  play at the interval of the first animated zone.
* The asus-hub effects (disco, blow_up, heartbeat, warning, ocean, echo) are a port of a Python
  implementation and are only cross-checked against an independent JavaScript transcription,
  not against the Python code itself.
* The group list is fixed at probe time (devices bound later need a re-probe).
* Screen names guess the screen-to-group link (see "LCD screens"); the fan order within a
  hub is not known.
* `set_fan` does not allow 0 %; shutdown sends nothing, so fans fall back to firmware default.
* `GetMac` on channel 8 may switch the TX channel (behaviour kept from upstream).

## Tests

`tests/fixtures/*.json` are `plugin_run` fixtures (simulated dongles and screens) with the
actions in the matching `.actions` file. `tests/expected/<case>.txt` are the golden RF
transcripts, generated independently by `tools/rf-golden` (a Rust program that embeds the
original lian-li-linux packet builders, including `ensure_video_mode`). The plugin must produce
exactly the same RF frames. `tests/expected/<case>.lcd.txt` are the golden screen packets
(decrypted headers, payload length and CRC) from `tools/lcd-golden`, which embeds upstream's
`PacketBuilder`; it also checks that no screen is written before the TX video start. In the
transcripts several screens are labelled `lcd#1`, `lcd#2`, ... in USB path order.

```
export PLUGIN_RUN=/path/to/plugin_run
tools/run_all.sh check     # compare plugin output with tests/expected
tools/run_all.sh gen       # regenerate expected files from the Rust oracle
node tools/gen_fixtures.mjs   # regenerate the fixtures
```

Cases: PWM, static RGB, RGB effects, one effect over the whole group, SL-INF right attach,
motherboard-sync disable, mixed bus, V2 dongle ids, `render()` frame; screens: frames
(`lcd_image_frames`), brightness LUT, a screen that never replies, SL V3 product id, video
mode paced between PWM frames with two screens (`lcd_video_mode`), five screens on two hubs
(`lcd_five_screens`). `mb_sync_disable` makes `plugin_run` exit non-zero on purpose
(an expected failure path) and still compares equal.

Not covered by the golden tests: pacing delays, keepalive and clock-sync timing.

`cargo test -p zerorgb-plugin-host --test lianli_wireless_lcd` runs the plugin on the
`lcd_five_screens` fixture and checks display ids and names, that a display drives only its own
USB device, that video mode is sent once, and that an unplugged screen is not a device loss.

The renderers in `effects.luau` are checked bit for bit against lian-li-linux's own hash
fixtures (FNV-1a over parameter matrices) and against hashes of the full TL pipeline dumped
from an unmodified copy of upstream: `cargo test -p zerorgb-plugin-host --test lianli_effects`
from the repository root. The RGB effects goldens are generated by `tools/rf-golden`, which
carries verbatim copies of the upstream TL renderers it needs (`tools/rf-golden/src/tl/`).

## Open questions for real hardware

1. Is any RX initialisation sequence needed beyond polling `GetDev`?
2. Does the "follow motherboard sync" state fight the plugin (re-enable after a disable)?
3. How often does the host really call `read_fans` / `set_fan` (keepalive cadence)?
4. Are the 4 header repeats and the 10 ms / 5 ms gaps adequate on the Windows WinUSB path?
5. Does the device accept the greedy tinyuz output for large multi-frame loops (the
   upstream encoder is not byte identical)?
6. Do the TL V2 LCD fans play the fastest TL interval (speed 4: 33 ticks, 20.6 ms) smoothly?
7. Does the 1 s clock-sync broadcast (without sensor payload) suffice to keep animation loops in step?
8. Do the screens show frames after the video-mode sequence as sent here (`11 01`, then one
   `10 <idx> <ch> ff` per discovered device)? Do they need it again after a TX replug or after
   L-Connect ran?
9. Do the screen names match reality: are the 3 screens of group `b8c85d6232e1` on one hub
   and the 2 of `ef10dc6232e1` on another, and does port order equal fan order?
10. Does the `1A86:2107` HID controller report a serial (it would allow a real group link if the
    host exposed HID hub positions)?
11. Are 15 fps per screen sustainable with 5 screens and fans/RGB active (worker latency)?
