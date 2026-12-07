# zerorgb-asus-ene-gpu

zerorgb plugin (host API 1, MIT) for the ENE RGB controller on ASUS NVIDIA graphics cards,
reached through the GPU's own I2C bus via NvAPI (permission `i2c`; no kernel driver, no admin).

## Provenance (clean-room)

Implemented solely from `docs/protocols/ene-smbus-gpu.md`. Section numbers in `main.luau`
refer to that spec.

## Supported hardware

| Card | PCI | Version string | LEDs | Status |
|---|---|---|---|---|
| ASUS TUF RTX 5070 Ti O16G Gaming BTF White | `10DE:2C05` sub `1043:8A37` | `AUMA0-E6K5-1107` | 4 | probe, static, `hw:rainbow` and software streaming (direct mode, 20 FPS, smooth) verified on hardware (2026-12-07) |

Other cards are added only after their subsystem ids and version string are confirmed with a
read-only probe (`plugin_run <dir> --real` without `--do` only selects and reads).

Reference config table (0x1C00) of the card above:
`04 01 01 04 00.. (0x13)=05 .. (0x23)=44 ff.. 00..`.

## Behaviour

* `probe`: presence, signature 0xA0..0xAF, Micron exclusion, known version string, LED count
  from config byte 0x03 (1..=10). Any failure declines the device without a single data write.
* `off` / `static` / `hw:*` effects run in the controller (mode, speed 0..4, direction).
* Software effects use direct mode (0x8020 = 1); only changed LEDs are written, 2 NvAPI calls
  each, `max_fps = 20`. `shutdown` leaves direct mode.
* Writes are limited to 0x8020..0x8023, 0x80A0 (value 0x01 only), 0x8100..0x811D,
  0x8160..0x817D. The plugin never writes 0xAA (save to flash) or 0x80F8 / 0x80F9.

Tests: `cargo test -p zerorgb-plugin-host --test asus_ene_gpu` (simulated controller).
