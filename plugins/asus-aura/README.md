# zerorgb-asus-aura

zerorgb plugin (host API 1, MIT) for ASUS Aura USB motherboard lighting controllers.

## Provenance (clean-room)

This plugin was implemented **solely from the specification**
`docs/protocols/asus-aura-usb.md`, written by a separate person. The implementer never read,
searched or fetched OpenRGB (or any other Aura implementation, wiki or forum quoting one).
Where the spec was silent the plugin takes the conservative choice and lists it below.
The manifest says `protocol_provenance = "cleanroom-spec:docs/protocols/asus-aura-usb.md"`.

## Supported hardware

Mainboard-class controllers (vendor `0x0B05`): `0x19AF` (matched on HID usage page `0xFF72`),
`0x18F3`, `0x1939`, `0x1AA6`, `0x1BED` (VID/PID only) and the ROG Strix LC III pump head
`0x1B29` (the spec says it uses the same protocol). Only `0x19AF` was exercised against real
data (read-only queries); everything else is spec-derived and untested.

Not implemented: the older addressable-only class (`0x1867`, `0x1872`, `0x18A3`, `0x18A5`,
`0x1889`, different effect packet) and the TUF LC III LCD (`0x1C7B`, not documented).

### The reference board (0b05:19AF)

Captured replies: firmware `AULA3-AR32-0309`; config table with `table[0x02] = 3`,
`table[0x1B] = 0`, `table[0x1D] = 3`. Derivation per spec 3.3:

* 3 addressable (ARGB) headers -> zones `argb0`, `argb1`, `argb2`.
* No fixed "mainboard" zone: the total fixed LED count is 0. The 12 V header count (3) is
  larger than that total, so the spec says to treat it as 0. (If the board really has 12 V
  headers or on-board LEDs, this spec/table reading does not expose them. See open questions.)
* Firmware is `AULA3-AR32`, so header i uses effect channel i (direct channel i as well).

## What works

* `probe`: firmware and config queries, zones from the table (a fixed zone only if the table
  has one, plus one linear zone per ARGB header).
* `init`: sends the extra init packet `ec 52 53 00 01`.
* `apply_mode`: Off, Static and these hardware effects (`hw:` ids): breathing, flashing,
  spectrum_cycle, rainbow, spectrum_breathing, chase_fade, spectrum_chase_fade, chase,
  spectrum_chase, spectrum_wave, chase_rainbow_pulse, random_flicker, gentle_transition,
  wave_propagation, wave_propagation_pause, red_pulse. The protocol has no speed, brightness or
  direction field, so these are not honoured by hardware effects. Modes that take a colour use the
  first palette colour (white if none); others send black. In effect mode the device applies one
  colour per header (it cannot colour individual ARGB LEDs).
* `render`: Direct mode (switch packet once, then 20-LED chunks with the apply flag on the last
  chunk, 0x10 flag/offset wrap past 255 LEDs), `max_fps = 30`.
* `shutdown`: zones that were streaming are handed back to their last hardware mode (Off,
  Static or an effect); if none was ever applied, Rainbow. Zones not streaming are untouched.

## LED counts of ARGB headers

The device does not report how many LEDs are plugged in, so every detected header declares a
host setting `argb<i>_leds` (integer 1..=500, default 60; `i` is the 0-based header number, like
the zone id `argb<i>`). Change it in the zerorgb UI (device page, "裝置設定") or with
`zerorgb settings <device> set argb0_leds=120`; zerorgb then re-initializes the device and the
zone is resized. Data sent beyond the real strip length is simply ignored by the strip, so a
too-large value is harmless; a too-small one leaves LEDs unlit. With `plugin_run`, pass
`--setting argb0_leds=120`.

## No flash writes, ever

The spec describes a commit packet (`ec 3f 55`) and a "shutdown effect" flag that persist state
in device storage. To avoid flash wear this plugin **never sends the commit packet and never
sets the shutdown flag**, neither on mode changes nor on shutdown. Hardware effects are
therefore volatile: after the PC is powered off the board falls back to whatever it has saved
(for example via Armoury Crate).

## Notes

* Armoury Crate / Aura services use the same device and may overwrite state; stop them first.
* The device is a shared HID endpoint; no exclusive binding is needed.

## Tests

`PLUGIN_RUN=/path/to/plugin_run tools/run_all.sh check`; see `tests/README.md` for how the
expected IO logs were verified by hand against the spec.

## Open questions for real-hardware testing

1. Fixed zone: the real table reads `table[0x1B] = 0` yet `table[0x1D] = 3`; does the board
   have on-board / 12 V RGB LEDs that need a different reading? Currently none are exposed.
2. The semantics of the init packet and whether any byte carries speed/brightness are unknown.
3. Whether the firmware times out of Direct mode after the host stops, and what frame rate it
   tolerates (30 fps with 3 packets per 60-LED header is assumed safe).
4. Whether effect colours are honoured the way the spec says for each mode (e.g. which modes
   actually use the colour), and that Off really is mode 0 with black.
5. Non-19AF PIDs and 0x1B29 match on VID/PID only, so other HID interfaces may be probed; probe
   rejects interfaces that do not answer the Aura queries.
6. Slot numbering when a fixed zone has more LEDs than 16 (effect mask width) is unsupported.
