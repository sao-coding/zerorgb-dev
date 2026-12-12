# MQTT Devices (`mqtt_light`)

zerorgb can connect to an MQTT broker to control external RGB lights (Zigbee2MQTT bulbs/strips, WLED controllers, Tasmota RGB lights, and custom MQTT LED devices) alongside your PC hardware. Each configured light appears in zerorgb as a single-zone RGB device (`plugin_id = "mqtt_light"`), so lighting modes, **Apply to all**, color correction, software effects, and scene profiles all drive it automatically.

## Architecture

- **`crates/zerorgb-mqtt`** depends only on `zerorgb-api` and `zerorgb-core` (no dependency on `zerorgb-runtime` or `tauri`).
- Each configured light implements `zerorgb_core::DeviceDriver` (`plugin_id = "mqtt_light"`) and is registered directly with `zerorgb-runtime` via `Runtime::add_driver` / `Runtime::remove_driver` rather than `zerorgb-plugin-host` (which runs sandboxed Luau scripts over local HID/USB/I2C endpoints without network access).
- Connection uses `rumqttc` (MQTT 3.1.1 over TCP or TLS via `rustls`) with exponential reconnect backoff (1s up to 30s). A down or unreachable broker never blocks or crashes zerorgb.
- Broker settings are persisted in `%APPDATA%\zerorgb\config.json`; the broker password is stored in Windows Credential Manager (`zerorgb` / `mqtt_password`) via the `keyring` crate (falling back to `config.json` only if Credential Manager is unavailable).

## Settings Structure (Three Cards)

Settings -> MQTT Devices is organized into three independent cards:

1. **Built-in MQTT Server** (`builtin.enabled`) — dedicated on/off switch (**Run built-in server**), port, LAN toggle (+ warning), generated username/password (copy/regenerate), live status (`listening` / port-in-use error), and exact connected-clients list. Runs independently of the client connection below, so devices can stay connected to the built-in server even if zerorgb's own client connects to an external broker.
2. **MQTT Connection** (`enabled` + `mode`) — explicit **Connect** switch and **Connect to: Built-in server / External server** selector (the built-in option is disabled while card 1 is off). Always shows the live status (`Disconnected` / `Connecting` / `Connected` / `Invalid username or password` / `Cannot reach <host>`). External mode configures host, port, credentials, Client ID, and TLS; discovery prefixes (`zigbee2mqtt`, `wled`, `homeassistant`) are configured here too.
3. **MQTT Lights** (`lights[]`) — **Scan for lights** (auto-connects and scans retained discovery + mDNS), **Discovered lights** list with **Add**, and **Added lights** each with its own **Enable** switch (`light.enabled`), preset, rate limit (`max_hz`), topics, and remove button. Light controls are disabled with a hint while the MQTT client is disconnected.

Legacy `config.json` files without `version: 2` are migrated automatically on load: if the legacy config had `enabled: true` and `mode: "built_in"`, `builtin.enabled` is set to `true`, and existing lights default to `enabled: true` without losing any port, LAN, credential, or topic settings.

### Built-in broker

| Field | Default | Description |
| --- | --- | --- |
| Run built-in server | `false` | Starts or stops the embedded broker independently of the client connection |
| Port | `1883` | TCP port the broker listens on. If it is taken (for example by Mosquitto) the card shows "Port 1883 is already in use…" and the broker is not started |
| Allow devices on the local network | **on** | Listen on `0.0.0.0` so ESP32/Tasmota/WLED devices on your LAN can connect. Off = loopback only (`127.0.0.1`) |
| Username | `zerorgb` | Required by every client |
| Password | generated | 20 random characters, created the first time the built-in broker is enabled, stored in Windows Credential Manager (`zerorgb` / `mqtt_builtin_password`). Copy it from the settings page; the refresh button generates a new one (devices must then be re-flashed) |

The page also lists the **connected devices** — exact client id, remote address and the time each connected — and updates live as devices connect or drop.

#### How it runs

The broker is [`rumqttd`](https://crates.io/crates/rumqttd), but not inside the app process: zerorgb starts a hidden child process of its own executable (`zerorgb-app.exe --mqtt-broker`; no console window, `CREATE_NO_WINDOW`). This is what makes it fully controllable:

- **Applies immediately.** Turning **Run built-in server** off, or changing the port / LAN option / password, stops the child (the OS frees the port at once) and, if needed, starts a new one. No zerorgb restart. Saving unchanged settings keeps the running broker and its connections.
- **Exact client list.** `rumqttd` 0.20 reports no connect/disconnect events, so the child fronts it with a thin TCP layer that reads each client's CONNECT packet and the broker's CONNACK and reports exact events to zerorgb. Only clients the broker actually accepted are listed; wrong-password attempts never appear.
- **Dies with zerorgb.** The child is placed in a Windows job object (`KILL_ON_JOB_CLOSE`) and also exits when its stdin pipe closes, so it cannot outlive zerorgb, even after a crash.
- **Self-healing.** If the child crashes it is restarted automatically (1 s, doubling to 15 s) and the settings page shows the last error meanwhile.

Limitations:

- The broker is MQTT 3.1.1 over plain TCP (no TLS), username/password only. With the LAN option on, anyone on your network who knows the password can connect — never forward this port to the internet.
- Devices connected to the built-in broker are **not visible to Home Assistant** (there is no bridge to an external broker). Use the zerorgb Home Assistant integration (see `integrations/`) if you want zerorgb's lights in HA.
- Restarting the broker (port, LAN or password change) disconnects its devices; they reconnect on their own.

#### Pointing a device at the built-in broker

Use the PC's LAN IP address (`ipconfig`), the port, and the username/password shown in zerorgb. Allow the port through the Windows firewall when prompted.

- **ESP32 / ESPHome / custom firmware** — set the MQTT broker host to the PC's IP, port `1883`, username `zerorgb`, and the generated password. Firmware that publishes Home Assistant discovery (`homeassistant/light/<id>/config`, retained) shows up under *Discovered lights* automatically.
- **Tasmota** — *Configuration → Configure MQTT*: Host = PC IP, Port = `1883`, User = `zerorgb`, Password = generated password, Topic as you like. Run `SetOption19 0` (native discovery) so it publishes `tasmota/discovery/<mac>/config`.
- **WLED** — *Config → Sync Interfaces → MQTT*: enable, Broker = PC IP, Port = `1883`, Username/Password as above, Device Topic `wled/<name>`.

## Configuration (External broker)

Open **Settings -> MQTT Devices**:

| Field | Default | Description |
| --- | --- | --- |
| Connect | `false` | Connects or disconnects zerorgb's MQTT client (`enabled` lights are registered while connected) |
| Broker host | — | Hostname or IP of your MQTT broker (e.g. Mosquitto) |
| Port | `1883` | Broker TCP port (`8883` is typical for TLS) |
| Username / Password | optional | Broker credentials (password saved in Windows Credential Manager) |
| Client ID | `zerorgb_<hostname>` | MQTT client identifier |
| Use TLS | `false` | Connect over TLS using system root certificates |
| Allow self-signed certificates | `false` | Skip TLS certificate chain verification for local/self-signed brokers |
| Zigbee2MQTT base topic | `zigbee2mqtt` | Base topic used to discover `<base>/bridge/devices` |
| WLED topic prefix | `wled` | Prefix used when suggesting WLED topics from `<prefix>/+/status` and mDNS |
| MQTT discovery prefix | `homeassistant` | Prefix used to listen for device-published `<prefix>/light/<object_id>/config` and `<prefix>/light/<node_id>/<object_id>/config` payloads |

Use **Test connection** to verify broker reachability (5-second timeout) before saving.

## Protocol Presets

Each external light is configured with a **Name**, **Protocol preset**, **Command topic**, optional **State topic**, and **Max Hz** (`1..=60`, default `10`).

### 1. MQTT JSON (`ha_json`, covers Zigbee2MQTT)

- **Command payload**:
  - On: `{"state":"ON","brightness":255,"color":{"r":255,"g":128,"b":0}}` (brightness normalized from max RGB channel so both simple RGB and Zigbee2MQTT XY lights dim accurately)
  - Off: `{"state":"OFF"}`
- **State topic**: reads back JSON (`state`, `brightness`, `color.{r,g,b}`) or `"ON"`/`"OFF"`.
- Typical Zigbee2MQTT topics:
  - Command: `zigbee2mqtt/<friendly_name>/set`
  - State: `zigbee2mqtt/<friendly_name>`

### 2. WLED JSON (`wled`)

- **Command topic**: `wled/<device_id>/api`
- **Command payload**:
  - On: `{"on":true,"bri":255,"seg":[{"col":[[255,128,0]]}]}`
  - Off: `{"on":false}`
- **State topic** (optional): decodes WLED JSON (`on`, `bri`, `seg[0].col[0]`), hex `#rrggbb`, `"ON"`/`"OFF"`, or `0..=255` brightness.

### 3. Tasmota (`tasmota`)

- **Command topic**: `cmnd/<topic>/Color` (the prefix `cmnd/<topic>` is derived automatically if `/Color`, `/Dimmer`, or `/Power` is present).
- **Command payloads**:
  - Turning on from off sends `cmnd/<topic>/Power` = `ON` followed by `cmnd/<topic>/Color` = `#rrggbb`.
  - Color updates send `cmnd/<topic>/Color` = `#rrggbb`.
  - Turning off sends `cmnd/<topic>/Power` = `OFF`.
- **State topic**: `stat/<topic>/RESULT` (parses `{"POWER":"ON","Dimmer":80,"Color":"FF8000"}`, `{"POWER":"OFF"}`, or plain `ON`/`OFF`/`#rrggbb`).

### 4. Generic Template (`generic_template`)

- **Default template**: `{"r":{r},"g":{g},"b":{b},"brightness":{brightness}}`
- **Supported placeholders**:
  - `{r}`, `{g}`, `{b}` — 0..255 channel values (`0` when Off)
  - `{brightness}` — 0..255 (`max(r, g, b)`, `0` when Off)
  - `{brightness_pct}` — 0..100
  - `{hex}` — `#rrggbb`
  - `{state}` — `ON` or `OFF`
- **State topic** (optional): parses JSON (`state`/`on`, `r`/`g`/`b` or `color.{r,g,b}`, `brightness`), `#rrggbb`, or `ON`/`OFF`.

## Rate Limiting and State Read-Back

- **Rate limiting**: Animated software effects can render 30+ FPS, which would saturate Zigbee or Wi-Fi MQTT bulbs. Each light enforces `max_hz` (default **10 Hz**) and **only publishes when the color/on-state changes**. Frames inside the rate-limit window are coalesced so the latest frame is flushed as soon as the interval expires.
- **State read-back**: When `state_topic` receives a change that did not originate from a recent zerorgb command (for example, toggled via a wall switch or another app), zerorgb updates the device's lighting state via `ControlPlane::execute(..., Origin::Mqtt)` without echoing the command back out.

## Native Device Discovery (No Home Assistant Required)

zerorgb scans for compatible lights directly from your broker and LAN without requiring Home Assistant. Found lights appear under **Discovered lights** and are **never added automatically** — click **Add** on the ones you want to control.

| Source | Mechanism | Notes |
| --- | --- | --- |
| **Zigbee2MQTT** | Subscribes to `<zigbee2mqtt_base>/bridge/devices` | Detects lights exposing `color_xy` / `color_hs` |
| **Tasmota** | Subscribes to `tasmota/discovery/+/config` (`SetOption19 0`) | Detects devices with RGB capability (`lt_st >= 3`) |
| **WLED (MQTT)** | Subscribes to `<wled_prefix>/+/status` | Suggests `<wled_prefix>/<id>/api`; edit the topic if customized |
| **WLED (mDNS)** | Part of **Scan for lights** (`_wled._tcp.local.`) | Finds WLED controllers on the LAN and lets you adjust the MQTT topic before adding |
| **MQTT discovery** | Subscribes to `<discovery_prefix>/light/+/config` **and** `<discovery_prefix>/light/+/+/config` | Picks up RGB JSON-schema lights published directly by device firmware (e.g. ESPHome, ESP32) |

### Scanning

Fill in the broker (or choose *Built-in broker*) and press **Scan for lights**. The button does everything in one step: it validates the entered settings, **turns MQTT on and saves them**, connects, re-subscribes (the broker re-delivers retained discovery messages) and scans mDNS. Nothing needs to be enabled or saved first.

- The **status panel** at the top of the MQTT section shows *connecting / connected / error* for `host:port`, with a plain-language reason (wrong username or password, connection refused, timeout, host unreachable) and the raw last error.
- After about 6 seconds the result line shows **Found N light(s)**. If there are none, the page says **No lights found** and lists the topic filters zerorgb is subscribed to (for example `homeassistant/light/+/config`), or that it is not connected.
- Diagnostics: connection state changes, the subscribed topics and every discovery decision are written at `info` level to `%APPDATA%\zerorgb\logs\zerorgb.log.<date>` (the default log filter covers every `zerorgb_*` crate; override with `RUST_LOG`).

### MQTT discovery details

Home Assistant's topic format is `<prefix>/<component>/[<node_id>/]<object_id>/config` — the `node_id` level is optional, so both `homeassistant/light/AABBCC/config` and `homeassistant/light/node/AABBCC/config` are accepted. Supported:

- Abbreviated keys: `cmd_t`, `stat_t`, `uniq_id`, `dev`, `sup_clrm`, `fx_list`, `bri_scl`, `rgb_cmd_t` and the `~` base-topic expansion (leading or trailing).
- Only `schema: "json"` lights are used (the HA `default`/`template` schemas need per-attribute topics and are rejected), and `supported_color_modes` must include an RGB-capable mode (`rgb`, `rgbw`, `rgbww`, `xy`, `hs`).
- `brightness_scale` is honored both ways (commands and state read-back).
- An empty retained payload (device removed) drops the entry from *Discovered lights*.
- **Device effects**: `effect_list` is stored with the light and exposed as hardware effects `hw:<name>` (e.g. `hw:場景 1`), so they can be chosen like any other device-side effect; zerorgb sends `{"state":"ON","effect":"<name>"}` to the command topic. Only available for JSON-schema (`ha_json`) lights.
- Every discovery topic seen is logged at `info` level with the reason it was accepted or rejected (`MQTT discovery <topic>: rejected: ...`), which is the first thing to check when a device does not show up.
