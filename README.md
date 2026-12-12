<div align="center">
  <img src="apps/zerorgb/logo.svg" alt="zerorgb logo" width="88" height="88" />
  <h1>zerorgb</h1>
  <p>
    Lightweight, open-source RGB lighting, fan curve, and LCD display control for Windows — written in Rust.
  </p>
  <p>
    <strong>English</strong> | <a href="README.zh-CN.md">简体中文</a> | <a href="README.zh-TW.md">繁體中文</a>
  </p>
  <p>
    <a href="https://github.com/sao-coding/zerorgb/actions/workflows/ci.yml"><img src="https://github.com/sao-coding/zerorgb/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/sao-coding/zerorgb/releases"><img src="https://img.shields.io/github/v/release/sao-coding/zerorgb?include_prereleases" alt="Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg" alt="License" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6.svg" alt="Platform" />
  </p>
</div>

---

An open-source alternative to heavy vendor suites (Armoury Crate, L-Connect 3) with a **~5 MB idle tray footprint** and a **sandboxed Luau plugin system**, so the community can add hardware support without rebuilding the app.

> **Status: v0.1 (Active Development).** All bundled hardware plugins below have been tested on real hardware, alongside built-in RAM SMBus lighting (opt-in via PawnIO) and virtual demo devices for running the full stack without hardware.

---

## Screenshots

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/images/ui-lighting.png" alt="Lighting control" />
      <br /><sub><b>Lighting</b> — Per-device &amp; synced effects</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/images/ui-displays.png" alt="Live LCD gauge preview" />
      <br /><sub><b>Live LCD Displays</b> — 360° vector sensor gauges &amp; panels</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/images/ui-fans.png" alt="Fan control" />
      <br /><sub><b>Fan Control</b> — Curves, fail-safes &amp; live RPM</sub>
    </td>
  </tr>
</table>

---

## Design Principles

- **Platform, not drivers.** Core Rust crates contain no vendor-specific code. Every device is driven by a `plugin.toml` + sandboxed Luau script. Bundled plugins live in [`plugins/`](plugins) next to the executable; user plugins in `%APPDATA%\zerorgb\plugins` override bundled ones with the same ID. See [`docs/plugin-api.md`](docs/plugin-api.md).
- **Tiny when idle.** Closing the window destroys the WebView; the background tray process stays at roughly **5 MB**.
- **One control plane, many front-ends.** The desktop UI, `zerorgb` CLI (`\\.\pipe\zerorgb`), [HTTP + WebSocket API](docs/api.md), [MQTT device adapter](docs/mqtt.md), [OpenRGB SDK server](docs/openrgb.md), and [Home Assistant integration](integrations/home-assistant/README.md) share the exact same commands and events.
- **Safety in the host.** Fan curves, minimum duty-cycle clamps, and stale-sensor fail-safes are enforced by `zerorgb-engine` regardless of which plugin or front-end issued a command.
- **No kernel drivers by default.** USB HID, WinUSB bulk, NVIDIA GPU I2C (`NvAPI`), and system sensors (Win32 CPU/RAM, NVML GPU, HWiNFO shared memory) run completely in user mode with no admin rights.
- **Sleep / resume self-healing.** Listens to Windows `WM_POWERBROADCAST` to cleanly release USB/HID handles before S3/S4 sleep and automatically re-enumerate and restore lighting, fan curves, and LCD screens on wake.

---

## Supported Hardware

| Plugin / Module | Hardware | Capabilities |
|---|---|---|
| [`plugins/lianli-wireless`](plugins/lianli-wireless) | Lian Li Wireless TX/RX dongles, TL V2 / SL V3 LCD fans | RGB lighting, fan speed, RPM readout, 400×400 LCD |
| [`plugins/lianli-universal-screen`](plugins/lianli-universal-screen) | Lian Li Universal Screen 8.8" (`1cbe:a088` / `0416:8050`) | 480×1920 wide LCD + 60-LED light ring |
| [`plugins/asus-aura`](plugins/asus-aura) | ASUS Aura USB motherboards | Multi-zone RGB lighting (clean-room spec) |
| [`plugins/asus-ene-gpu`](plugins/asus-ene-gpu) | ASUS graphics cards (ENE over NVIDIA GPU I2C) | GPU RGB lighting (clean-room spec) |
| [`plugins/asus-tuf-lc3-lcd`](plugins/asus-tuf-lc3-lcd) | ASUS TUF GAMING LC III 360 ARGB LCD (`0b05:1c7b`) | 320×320 HID LCD display |
| Built-in `zerorgb-ram` | DDR4 / DDR5 RAM over SMBus (ENE / Kingston / Corsair) | RGB lighting (requires [PawnIO](docs/pawnio-and-ram.md)) |
| [`examples/plugins`](examples/plugins) | Virtual demo strip, fan &amp; dual LCDs | Full-stack testing without hardware (`ZERORGB_DEMO=1`) |

---

## Installation & Quick Start

Download the latest Windows x64 build from [Releases](https://github.com/sao-coding/zerorgb/releases):
- **Installer (`zerorgb-*-setup.exe`)**: Standard NSIS installer.
- **Portable (`zerorgb-*-windows-x64-portable.zip`)**: Extract anywhere and run `zerorgb.exe` (includes `zerorgb-cli.exe` and bundled `plugins/`).

### Note on PawnIO & Administrator Privileges (RAM RGB Only)
- **USB / HID / GPU devices** require **no PawnIO** and **no administrator privileges**.
- **Motherboard RAM RGB** uses [PawnIO](https://pawnio.eu/) over SMBus, which currently requires **PawnIO installed** and **`zerorgb` launched as Administrator**. See [`docs/pawnio-and-ram.md`](docs/pawnio-and-ram.md) for setup details, UAC-free Task Scheduler autostart, and how to disable SMBus probing (`ZERORGB_SMBUS_RAM=0`).

---

## CLI Quick Reference

`zerorgb-cli` (`zerorgb`) talks to the running tray app over `\\.\pipe\zerorgb`:

```powershell
zerorgb devices
zerorgb sensors
zerorgb light set all --effect rainbow_wave --speed 70
zerorgb display <TARGET> image path\to\image.png --fit contain --brightness 80
zerorgb display <TARGET> gauge --sensor gpu0:temp --style ring --label GPU --accent ff66ff
zerorgb display <TARGET> panel --layout dashboard --sensors gpu0:temp,gpu0:load,system:cpu.load,system:ram.load
zerorgb display <TARGET> off
```

---

## Repository Layout

| Path | Purpose |
|---|---|
| `crates/zerorgb-core` | Device/capability model, transport &amp; driver contracts (no IO) |
| `crates/zerorgb-api` | Control plane: commands, queries, events, wire format |
| `crates/zerorgb-display` | Screen rendering &amp; encoding (`tiny-skia` + `ab_glyph` 360° gauges &amp; panels, SIMD `jpeg-encoder`) |
| `crates/zerorgb-engine` | Lighting effects and fan-curve evaluation with fail-safes |
| `crates/zerorgb-transport` | HID (`hidapi`), USB bulk (`nusb`), GPU I2C (`NvAPI`), SMBus (`PawnIO`), and virtual backends |
| `crates/zerorgb-ram` | Built-in RAM RGB drivers over SMBus (ENE / Kingston / Corsair) |
| `crates/zerorgb-plugin-host` | Sandboxed Luau plugin loader &amp; `plugin_run` test harness |
| `crates/zerorgb-runtime` | Device registry, `SensorHub` (Win32 / NVML / HWiNFO SM2), display playback, sleep/resume lifecycle |
| `crates/zerorgb-pipe` | Named-pipe server (`\\.\pipe\zerorgb`) |
| `crates/zerorgb-http` | Native HTTP + WebSocket API server (`zerorgb-http`) |
| `crates/zerorgb-mqtt` | External MQTT broker device adapter (`mqtt_light`) |
| `crates/zerorgb-openrgb` | OpenRGB-compatible SDK server |
| `crates/zerorgb-nvapi-i2c` | NvAPI GPU I2C wrapper |
| `apps/zerorgb` | Tauri v2 desktop app (tray, `WM_POWERBROADCAST`, React + shadcn UI with live LCD preview) |
| `apps/zerorgb-cli` | `zerorgb` CLI client |
| `integrations/home-assistant` | Home Assistant HACS custom integration |
| `plugins/` | Official bundled hardware plugins |
| `examples/plugins/` | Virtual demo plugins |

---

## Documentation

- [Plugin API Reference](docs/plugin-api.md) — writing, sandboxing, and testing Luau hardware plugins
- [System Sensors &amp; Live LCD Displays](docs/sensors-and-displays.md) — `SensorHub`, `Gauge` / `Panel` rendering, sleep/resume self-healing
- [Native HTTP + WebSocket API](docs/api.md) — REST endpoints, WebSocket events &amp; OpenAPI
- [MQTT Devices](docs/mqtt.md) — external MQTT broker &amp; `mqtt_light` presets
- [OpenRGB Compatible Server](docs/openrgb.md) — OpenRGB SDK server &amp; client compatibility
- [Home Assistant Integration](integrations/home-assistant/README.md) — HACS custom component setup
- [PawnIO &amp; RAM RGB Privileges](docs/pawnio-and-ram.md) — when PawnIO/admin is needed, workarounds, and anti-cheat notes
- [Internationalization (i18n)](docs/i18n.md) — UI &amp; plugin localization
- [Hardware &amp; Protocol Notes](docs/protocols) — clean-room protocol reverse-engineering docs
- [Contributing &amp; Release Flow](CONTRIBUTING.md) — dev setup, tests, and Knope/changeset workflow

---

## Development

Requirements: **Rust (stable 1.85+)**, **Node.js 20+**, **WebView2 runtime** (preinstalled on Windows 10/11).

```powershell
# Run without hardware using virtual demo devices
$env:ZERORGB_DEMO = "1"
$env:ZERORGB_PLUGIN_DIRS = "$PWD\examples\plugins"
cd apps/zerorgb; npm install; npx tauri dev

# In another terminal
cargo run -p zerorgb-cli -- devices
cargo run -p zerorgb-cli -- sensors
cargo run -p zerorgb-cli -- light set all --effect rainbow_wave --speed 70
```

Run tests &amp; plugin golden packet verification:

```powershell
cargo test --workspace --lib --bins
bash tools/check-plugins.sh
```

---

## License

`zerorgb` is licensed under the [GNU Affero General Public License v3.0 or later](LICENSE) (`AGPL-3.0-or-later`).

Because the project is GPL-compatible, code and protocol knowledge from GPL-2.0-or-later projects (such as OpenRGB) may be ported with original copyright notices and provenance recorded in the component's `NOTICE` / `protocol_provenance`. GPL-2.0-only code is **not** compatible with AGPL-3.0 and must not be copied. Bundled plugins retain their own permissive licenses (`MIT`) where their sources allow it.
