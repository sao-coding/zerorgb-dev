# Universal Screen 8.8" protocol, as implemented

One plugin, two USB devices of the same screen: the LCD (`1cbe:a088`, primary) and the LED ring (`0416:8050`, optional companion role `led`, only taken when it is on the LCD's hub). Source for both: `sgtaziz/lian-li-linux` at `ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109` (MIT).

# Part 1: LCD


Source: `sgtaziz/lian-li-linux` at `ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109` (MIT):
`crates/lianli-devices/src/winusb/lcd/{mod,slv3,core}.rs`, `crypto.rs`,
`lianli-shared/src/screen.rs` (`ScreenInfo::UNIVERSAL_SCREEN`).
Scope: show JPEG frames and set brightness. Never sent: H.264 streaming, PNG layers,
startup-image upload, desktop-mode switch (`0x96`), reboot (`0x0B`), clock set (`0x33`).

## 1. Transport

USB `1cbe:a088` ("8.8\" Universal Screen-1.5"), WinUSB interface 0, bulk EP 0x01 OUT /
0x81 IN. Native panel size 480 x 1920 (portrait), frame payload limit 512000 bytes. The LED
ring of the same screen is the separate USB device `0416:8050`.

## 2. Command header (512 bytes, WinUSB variant)

500 bytes of plaintext:

| Offset | Content |
|---|---|
| 0 | command |
| 1 | 0 |
| 2..3 | `0x1A 0x6D` |
| 4..7 | millisecond timestamp, u32 little endian, strictly increasing (a reading <= the last one becomes last + 1; upstream starts at 0) |
| 8.. | parameters (at most 492 bytes), zero padded |

Encrypted with DES-CBC, PKCS#7 padded, key = IV = `"slv3tuzx"`: 500 bytes become 504. They
are placed in a 512-byte frame, zeros up to offset 510, trailer `0xA1 0x1A` at 510 and 511.

Commands used:

| Command | Parameters |
|---|---|
| `0x7B` StopPlay | none |
| `0x0A` GetVer | none |
| `0x0F` frame rate | 1 byte, 120 |
| `0x11` GetH264Block | none (the reply only matters for H.264) |
| `0x34` StopClock | 1 byte, 0 |
| `0x65` push JPEG | u32 big endian payload size |
| `0x0E` brightness | 1 byte, percentage 0..100, as is |
| `0x7A` QueryBlock | none, answers the buffer level |

## 3. Exchange

Every command is `write the whole packet; read up to 512 bytes (2 s upstream, 300 ms here);
drain the pipe` (`read_flush`: reads with a 5 ms timeout until one comes back empty). A missing
reply is not an error.

## 4. Init (at open)

Upstream's `Slv3WinUsbLcd::do_init` (non-flex panel), minus two steps:

1. StopPlay, then a 150 ms pause (`WAKE_STEP`);
2. GetVer: the firmware string is at offset 8 up to the first NUL (or offset 40);
3. frame rate 120;
4. GetH264Block;
5. StopClock;
(6. SyncClock with the current local time is not sent: the sandbox has no wall clock, and the
clock is stopped immediately afterwards; 7. `clear_layers` (a transparent 480x1920 PNG and a
black JPEG) is not sent: the first frame replaces the picture.)

## 5. Frame

One write of `512 + n` bytes, where `n` is the JPEG size: the header (`0x65`, size at offset
8..11) immediately followed by the JPEG, no padding. Then one exchange read. The reply's byte
8 is the device buffer level: when it is above 3, upstream polls QueryBlock every 50 ms
until the level is 2 or lower (cap 600 polls / 30 s upstream, 8 polls here; stops as soon as a
poll goes unanswered).

## 6. Brightness

`0x0E` with the percentage, clamped to 100, then an exchange read. No lookup table on this
panel (the wireless LCD fans have one).

# Part 2: LED ring


Source: `sgtaziz/lian-li-linux` at `ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109` (MIT),
`crates/lianli-devices/src/winusb/led.rs` and its registration in `registry.rs`.

## Transport

USB `0416:8050` ("8.8\" LED-1.0"), WinUSB interface 0, bulk EP 0x01 OUT / 0x81 IN, 64-byte
packets. The LED MCU is a separate USB device from the 1CBE:A088 LCD of the same screen
(on the reference machine they sit on sibling hub ports, `[14,3,3]` and `[14,3,2]`; the plugin requires the ring to be on the LCD's hub, `same_hub`).

Upstream only ever writes to EP 0x01. It never reads EP 0x81, and neither does this plugin.

## Frame

A frame is the colour of all 60 LEDs, sent as 3 consecutive 64-byte packets, one per chunk of
20 LEDs:

| Byte | Meaning |
|---|---|
| 0 | `0x11` (set LED chunk) |
| 1 | index of the first LED of this chunk: `0`, `20`, `40` |
| 2..3 | `0` |
| 4..63 | 20 x R, G, B (60 bytes) |

The LED count is hard coded upstream (`WinUsbLedDriver::open` passes 60 and rounds the packet
count up to whole chunks of 20). There is no init, no keep-alive, no acknowledgement and no
built-in effect: the ring keeps showing the last frame.

## How the daemon drives it

* `Off`: a frame of black.
* `Static`: a frame of the first colour (white if none was given).
* `Direct` and software effects: the host renders frames and calls `set_software_frames`
  (`RgbFrameDelivery::Streaming`, single full frame per call). The daemon skips frames that
  are identical to the previous one. It sets no explicit frame-rate cap for this device.

## Mapping to the plugin API

| Upstream | zerorgb plugin |
|---|---|
| single zone "Ring", 60 LEDs | zone `ring`, 60 LEDs, `linear` |
| `Off`, `Static` | `apply_mode` sends a solid frame and returns `true` (no streaming) |
| streamed frames | `render(frame.ring)` sends the 3 packets; `max_fps = 30` |
| no device effects | no `hardware_effects` |
