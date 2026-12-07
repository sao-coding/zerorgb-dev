# zerorgb-asus-tuf-lc3-lcd

zerorgb plugin (host API 1, MIT) for the screen of the **ASUS TUF GAMING LC III 360 ARGB LCD**
pump head (USB `0b05:1c7b`). LCD only; the pump-head ARGB lighting is not covered by the spec
and not implemented.

## Provenance (clean-room)

This plugin was implemented **solely from the specification**
`docs/protocols/asus-tuf-lc3-lcd.md` (in the zerorgb main repository, not in this directory),
written by a separate person. The implementer did not read, fetch or search any other
implementation of this device, the vendor software, or the source repositories the spec was
derived from. Where the spec was silent or inconsistent, the plugin takes the conservative choice
and exposes it as a setting (below). The manifest says
`protocol_provenance = "cleanroom-spec:docs/protocols/asus-tuf-lc3-lcd.md"`.

## Hardware model

| Role | USB interface | Report | Used for |
|---|---|---|---|
| primary (`[[match]]`) | 0 (usage page 0xFF06, OUT 0x01 / IN 0x82) | 440 bytes | control commands |
| companion `data` (required) | 1 (OUT 0x03 / IN 0x84) | 1024 bytes | frame data |

Both are written with a leading `0x00` report-id byte (441 / 1025 bytes through `dev:write`); the
spec warns that omitting it can wedge the device until re-plug. Nothing is ever read. The device
id comes from the HID serial.

## What works (by the spec; nothing here has been verified on hardware yet)

* One display `lcd`: 320x320, `rect`, JPEG, `max_fps = 10`, `max_bytes = 260100` (255 packets x
  1020 bytes), `brightness = true`. The host re-encodes the user's image; its JPEG is baseline
  4:4:4, which is what the spec describes (spec quality 95/80 is not controllable from a plugin).
* Rotation: the plugin declares no rotation offset, so 0 degrees is the panel's own orientation.
  How the pump head is mounted differs per machine (the spec's author: 180; the reference machine:
  turned 90 degrees left, which needs 270), so set it with the screen's rotation in the zerorgb UI
  (or `...:cover:<deg>` with `plugin_run`).
* Control refresh: the panel returns to its built-in screen about 5 s after the last control
  command, even while frames keep arriving (hardware, 2026-12-07). The plugin re-sends the control
  sequence at most every `control_refresh_ms` (default 1000) before a frame, and still images are
  re-sent every `keepalive_ms` (default 1000) so the refresh keeps running.
* `display`: sends the pre-frame control sequence on interface 0 (`10 01 00 80 <power on>`,
  `12 01 00 80 <brightness>`, `1f 01 00 80 <screen type>`), then the frame on interface 1 as
  1020-byte chunks in 1024-byte reports: `08 <count|index> <flags LE: 00 80 on packet 0, 00 00
  otherwise> <data>`. Last chunk zero padded. No delays unless `control_delay_ms` is set. A write
  error sends the abort report `ff 01` and re-raises the error.
* `set_display_brightness`: sends only `12 01 00 80 <level>` (0..100 % mapped per
  `brightness_scale`). Until the host sets one, frames use the spec's default argument 100.
* A screen the user never configured is left alone: `init` sends nothing.
* `shutdown`: does nothing on purpose. The spec has no release command and does not say the
  commands are non-persistent, so the panel keeps its last frame / brightness.
* Refuses frames needing more than 255 packets (the count is one byte; wrap-around is untested).

Never sent: firmware / boot-mode commands, the `30 01 00 80` size command, data command `0x09`,
raw RGB565 frames, any other opcode.

## Settings (device settings in the UI, or `--setting key=value` with `plugin_run`)

| Key | Default | Meaning |
|---|---|---|
| `screen_type` | `1` | argument of `1f`: 1 (final code path) or 2 (vendor analysis) |
| `screen_type_timing` | `before` | `before` / `after` / `both` / `never`: where `1f` goes relative to the frame data |
| `power_on_value` | `0` | argument of `10` that means "on" (0 per code and tests; 1 per one probe sequence); off is the opposite |
| `resend_controls_each_frame` | `true` | `false` sends the control sequence only before the first frame after start |
| `brightness_scale` | `percent` | `percent`: argument 0..100; `byte`: 0..255 (the spec's assumed range) |
| `brightness_zero_powers_off` | `false` | host brightness 0 additionally sends power off (and the next brightness > 0 power on); while "off", frames are sent without controls |
| `control_delay_ms` | `0` | sleep after each control report (0..120 ms) |
| `keepalive_ms` | `0` (off) | re-send the current frame every N ms (100..60000); resets per driver start |

Out-of-range or unknown values fall back to the defaults.

## Uncertainties (see also the spec section 12)

1. Screen type value (1 or 2) and whether it must come before or after the data.
2. Power polarity.
3. Brightness range (0..100 vs 0..255) and whether 0 turns the panel off.
4. Whether the control sequence is needed per frame, and whether delays are needed.
5. Whether the panel holds the last frame or reverts to its built-in animation when the host stops
   sending (hence `keepalive_ms`, off by default).
6. Frame sizes above 255 packets are rejected rather than tried.
7. Whether the host-side JPEG (quality, any chroma subsampling choice) is accepted for every
   frame; the spec only reports quality 95 / 80, 4:4:4, baseline, non-optimized Huffman.
8. The abort path (`ff 01` after a failed write) is unexercised: the fixture backend cannot fail
   a write.
9. Persistence: the spec does not say whether brightness / screen type are stored by the firmware.

## Trying it on real hardware

```
plugin_run plugins/asus-tuf-lc3-lcd --real --do image:lcd:some.png:cover:180
plugin_run plugins/asus-tuf-lc3-lcd --real --setting screen_type=2 --setting screen_type_timing=after --do image:lcd:some.png:cover:180
plugin_run plugins/asus-tuf-lc3-lcd --real --setting power_on_value=1 --do image:lcd:some.png:cover:180
plugin_run plugins/asus-tuf-lc3-lcd --real --setting brightness_scale=byte --do brightness:lcd:100 --do brightness:lcd:20
```

Close the zerorgb app first. Tests: `tests/README.md`. License: MIT (`LICENSE`).
