# zerorgb

Lightweight, open-source RGB lighting and fan control for Windows, written in Rust.
An alternative to vendor suites (Armoury Crate, L-Connect 3) with a small background footprint
and a plugin system so the community can add hardware without rebuilding the app.

> Status: **v0.1 — early development.** Bundled plugins: Lian Li wireless, ASUS Aura (both tested on real hardware); a virtual demo device
> lets you run the whole stack without hardware.

## Design principles

- **Platform, not drivers.** The Rust crates contain no vendor-specific code. Every device is
  supported by a plugin (`plugin.toml` + a sandboxed Luau script). Official plugins live in
  [`plugins/`](plugins) and ship next to the executable; anyone can publish a plugin in their
  own repository and drop it into `%APPDATA%\zerorgb\plugins` (same id overrides the bundled
  one). See [`docs/plugin-api.md`](docs/plugin-api.md).
- **Small when idle.** Closing the window destroys the WebView; the tray process stays at
  roughly 5 MB (measured, see [`docs/research`](docs/research/2026-12-research-report.md) §3.2).
- **One control plane, many front-ends.** The UI, the `zerorgb` CLI (named pipe), and future
  REST / MQTT (Home Assistant) / OpenRGB SDK adapters all use the same commands and events.
- **Safety in the host.** Fan curves, minimum speeds and sensor fail-safes are enforced by the
  engine regardless of which plugin or front-end issued a command.
- **No kernel drivers by default.** USB HID and GPU I2C (NVIDIA NvAPI) need no admin rights.
  RAM (SMBus) support will be an opt-in, separate helper (planned).

## Repository layout

| Path | Purpose |
|---|---|
| `crates/zerorgb-core` | Device/capability model, transport and driver contracts (no IO) |
| `crates/zerorgb-api` | Control plane: commands, queries, events, wire format |
| `crates/zerorgb-display` | Image pipeline for device screens: decode PNG/JPEG/GIF, rotate, fit, resize, encode (JPEG / raw RGB) |
| `crates/zerorgb-engine` | Lighting effects and fan-curve evaluation with fail-safes |
| `crates/zerorgb-transport` | HID (hidapi), USB bulk (nusb) and GPU I2C (NvAPI) backends, plus scriptable virtual ones (tests/demo) |
| `crates/zerorgb-plugin-host` | Loads plugins and runs them in sandboxed Luau VMs; `plugin_run` example = plugin test harness |
| `crates/zerorgb-runtime` | Device registry, worker threads, state layers, persistence |
| `crates/zerorgb-pipe` | Named-pipe adapter (`\\.\pipe\zerorgb`) |
| `apps/zerorgb` | Tauri v2 desktop app (tray + React/shadcn UI) |
| `apps/zerorgb-cli` | `zerorgb` command-line client |
| `plugins/lianli-wireless` | Lian Li wireless TX/RX dongles, e.g. UNI FAN TL V2 (lighting, fan speed, RPM) |
| `plugins/asus-aura` | ASUS Aura USB motherboard lighting (clean-room; spec in its `docs/protocols`) |
| `plugins/asus-ene-gpu` | ASUS graphics card lighting: ENE controller over NVIDIA GPU I2C (clean-room; `docs/protocols/ene-smbus-gpu.md`) |
| `crates/zerorgb-nvapi-i2c` | NvAPI GPU I2C wrapper (used by the transport's `i2c` backend) |
| `examples/plugins` | Example plugins (virtual demo devices) |
| `docs/research` | Research report and roadmap |
| `tools/tauri-mem-probe` | WebView2 memory measurement tool |

## Development

Requirements: Rust (stable), Node.js 20+, WebView2 runtime (preinstalled on Windows 10/11).

```powershell
# run without hardware: virtual demo device + example plugins
$env:ZERORGB_DEMO = "1"
$env:ZERORGB_PLUGIN_DIRS = "$PWD\examples\plugins"
cd apps/zerorgb; npm install; npx tauri dev

# in another terminal
cargo run -p zerorgb-cli -- devices
cargo run -p zerorgb-cli -- light set all --effect rainbow_wave --speed 70

# per-device settings and screens (the demo strip has both)
cargo run -p zerorgb-cli -- settings example.virtual-strip
cargo run -p zerorgb-cli -- settings example.virtual-strip set leds=90
cargo run -p zerorgb-cli -- display example.virtual-strip#lcd image examplespluginszerorgb-demo-stripsample.png --fit contain --rotate 90 --brightness 70
cargo run -p zerorgb-cli -- display example.virtual-strip#lcd color ff0080
cargo run -p zerorgb-cli -- display example.virtual-strip#lcd off
```

Tests: `cargo test --workspace`, plus the plugins' golden packet tests: `bash tools/check-plugins.sh`.

Plugin development without the GUI: `cargo run -p zerorgb-plugin-host --example plugin_run -- <plugin_dir> --fixture <file.json> --do ...`
(or `--real` for real hardware); see [`docs/plugin-api.md`](docs/plugin-api.md).

## License

zerorgb is licensed under the [GNU Affero General Public License v3.0 or later](LICENSE)
(`AGPL-3.0-or-later`).

Because the project is GPL-compatible, code and protocol knowledge from GPL-2.0-or-later projects
(e.g. OpenRGB) may be ported directly; keep the original copyright notices and record the
source and commit in the component's NOTICE / `protocol_provenance`. GPL-2.0-only code is
*not* compatible with AGPL-3.0 and must not be copied. Bundled plugins keep their own
permissive licenses (MIT) where their sources allow it.
