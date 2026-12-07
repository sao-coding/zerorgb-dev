# Lian Li Universal Screen 8.8" - zerorgb plugin (LCD + LED ring)

One plugin for the whole screen. The 480x1920 LCD (USB `1cbe:a088`, "8.8\" Universal Screen-1.5")
is the primary device; the LED ring around it (USB `0416:8050`, "8.8\" LED-1.0") is an optional
companion (`role = "led"`, `required = false`, `same_hub = true`): it is only taken when it sits
on the LCD's own hub (same `port_chain` except the last element), so several screens on one
machine do not get mixed up. Without a matching ring the device is a plain LCD with no `ring`
zone. Code: `main.luau` (LCD + glue), `led.luau` (ring packets, module `led`).

Protocol provenance: `permissive:sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109`
(MIT, see `NOTICE`). Protocol description: `docs/protocol.md`.

Close L-Connect (or any other program holding the interfaces) first, WinUSB access is exclusive.

# LCD

## What works

* Display API (host API 1): `displays = { lcd }`, 480x1920 (the panel's native portrait
  orientation, so the host has to rotate landscape content), shape `rect`, format `jpeg`,
  `max_fps = 30`, `max_bytes = 512000`, brightness supported.
* `M.init`: StopPlay, GetVer, device frame rate 120, GetH264Block, StopClock (the upstream
  init without SyncClock and the layer clearing).
* `M.display`: one write of header + JPEG, an acknowledgement read, and, when the reply
  reports a busy buffer (level > 3), up to 8 QueryBlock polls 50 ms apart.
* `M.set_display_brightness`: the percentage as is.
* `M.shutdown` sends nothing (the screen keeps its last frame and brightness).

Never sent: H.264 streaming, PNG layers, startup image upload, desktop-mode switch, reboot,
clock set. The header is encrypted with the host's `zrgb.des_cbc_encrypt`.

## Limitations

* Not ported on purpose: SyncClock (no wall clock in the sandbox) and the black-JPEG half of
  `clear_layers` (the next frame replaces the picture anyway). The transparent-PNG half is
  ported: init pushes `tests/data/clear480x1920.png` (embedded as hex) with command 0x66, which
  removes the clock / sensor widgets L-Connect leaves on the screen (verified 2026-12-06).
* The panel is a landscape bar; frames are declared with `rotation = 90` so the host turns
  them upright (verified on hardware 2026-12-06).
* The polling cap (8 polls) is shorter than upstream's (600 polls / 30 s) so a render call
  cannot stall; the budget is `call_budget_ms = 2000`.
* The buffer level in the frame reply (byte 8) is only known for H.264; whether it means the
  same for JPEG frames is untested.

## Open questions for real hardware

1. Does the frame acknowledgement report a buffer level for JPEG frames, and is 8 polls enough?
2. Does StopPlay (with its 150 ms pause) at open disturb a video that L-Connect left playing
   from the device's own storage (that is what it is for)?
3. Is `max_fps = 30` reachable with 500 KB frames, and is `call_budget_ms = 2000` sufficient?

(Verified on hardware 2026-12-06: the screen shows the JPEG frames after this init, the
transparent-PNG overlay clear works, and `rotation = 90` gives the upright orientation.)

# LED ring

## Hardware

* `0416:8050`, WinUSB interface 0, bulk 0x01 OUT / 0x81 IN.

## What works

* Zone `ring`, 60 LEDs: per-LED frames streamed by the host (software effects, direct),
  static colours and off. The device has no built-in effects, so there are no `hw:` effects.
* `apply_mode` handles `off` and `static` by sending one solid frame (the ring keeps it, no
  streaming needed). Everything else returns `false` and is rendered in software.

## Limitations

* The LED count (60) is a constant in the upstream driver; it is not read from the device.
* `max_fps = 30` is a conservative guess, upstream applies no cap. Each frame is 3 bulk
  packets.
* No shutdown action: the ring keeps its last frame.

## Open questions for real hardware

Verified on hardware 2026-12-06 (firmware "8.8\" LED-1.0"): the whole ring lights with 60 LEDs, and a
static colour persists after the plugin stops sending (no keepalive needed).

1. How fast can frames be streamed without the MCU dropping packets (raise `max_fps`)?
2. Does the MCU ever write anything on EP 0x81 that has to be drained?

# Tests

All cases run from one script; case names are prefixed `lcd_` / `led_`.

`tests/fixtures/*.json` are `plugin_run` fixtures, `.actions` hold the harness actions.
`tests/expected/*.txt` are the golden transcripts, generated independently by the Rust oracles
`tools/lcd-golden` and `tools/led-golden` (copies of the lian-li-linux packet builders).

* `lcd_*`: a virtual `1cbe:a088` (no LED endpoint) answering every packet with a canned reply
  whose byte 8 is the buffer level. Headers are encrypted and carry a timestamp, so `check`
  decrypts every header of the plugin's output, takes its timestamp, rebuilds the whole packet
  with the original code and requires byte equality (and strictly increasing timestamps). The
  JPEG inside a frame is taken from the plugin's own packet because the host re-encodes the
  test image; a note is printed if it differs. Cases: `lcd_frames_idle`, `lcd_frames_busy`
  (buffer level 5 -> 8 QueryBlock polls), `lcd_brightness`, `lcd_no_reply`.
* `led_*`: the LCD (primary, port chain `[14,3,2]`, canned replies) plus the LED endpoint
  (companion, `[14,3,3]`). plugin_run labels the ring's writes `led write ep=0x01 ...`; the LED
  checker compares only those and ignores the LCD init writes. `led_effect_frame` can only check
  the framing (the colours come from the host): the frame is recovered from the plugin's
  packets and rebuilt with the original code. `led_other_hub` puts the ring on `[14,4,3]` and
  asserts the device has no `ring` zone.

```
export PLUGIN_RUN=/path/to/plugin_run
tools/run_all.sh check     # compare plugin output with tests/expected
tools/run_all.sh gen       # regenerate expected files from the Rust oracles
node tools/gen_fixtures.mjs   # regenerate the fixtures
lcd-golden mkjpeg 480 1920 20 120 220 tests/data/solid480x1920.jpg   # how the test JPEGs were made
```

**Harness actions.** The lcd cases use `image:<display>:<jpeg path>` and
`brightness:<display>:<percent>`. If `plugin_run` does not know them, `run_all.sh` reports
the cases as `PENDING` (not a failure). `EMULATE_DISPLAY=1 tools/run_all.sh check` runs a
patched copy of the plugin (`tools/emulate_display.mjs`: a fake 1-LED zone whose `render` calls
`M.display` with the JPEG, a fake fan whose `set_fan` calls `M.set_display_brightness`), which
exercises the same code and sends the JPEG file unchanged. Relative image paths are resolved
against the plugin directory.
