# zerorgb plugin API (host API version 1)

zerorgb's core contains **no vendor code**. Every device is driven by a plugin: a directory
with a manifest (`plugin.toml`) and a [Luau](https://luau.org) script. Official plugins live in
`plugins/` of the zerorgb repo; third-party plugins can live anywhere. The host loads them from
plugin directories at startup (bundled `plugins/` next to the exe, then `%APPDATA%\zerorgb\plugins`,
then `ZERORGB_PLUGIN_DIRS`).

**Exception — DRAM lighting on the motherboard SMBus.** RAM RGB controllers share the SMBus with
SPD EEPROMs, DDR5 PMICs and temperature sensors, where a stray write can corrupt SPD data or
destabilise memory power. Their drivers (ENE, Corsair, Kingston) are therefore built in, in the
`zerorgb-ram` crate, and the `smbus` permission is not available to plugins. Detection runs in a
fixed order with shared address claims, SPD and PMIC addresses are never written, and the bus is
accessed through PawnIO.

Working examples are in `examples/plugins/`: `zerorgb-demo-strip` (HID; also shows per-device
settings and two screens) and `zerorgb-demo-usb` (USB bulk, a TX/RX companion pair, hardware
effects).

## Plugin layout

```
my-plugin/
  plugin.toml     manifest (required)
  main.luau       entry script (name set by `entry`)
  effects.luau    optional modules listed in `modules`, loaded with `require("effects")`
  README.md       document your protocol and its provenance
  LICENSE
```

The host scans every immediate subdirectory of each plugin directory for a `plugin.toml`.
If two plugins share an `id`, the one from the **later** directory replaces the earlier one
(so a user directory can override a bundled plugin). A plugin that fails validation is
reported with an error message and never crashes the host.

## `plugin.toml`

```toml
id = "example.virtual-strip"        # unique; ASCII letters, digits, '.', '_', '-'
name = "zerorgb demo strip"
version = "0.1.0"
api = "1"                           # must equal the host API version
license = "MIT"                     # SPDX id, informational
protocol_provenance = "own"         # how you learned the protocol, see below
entry = "main.luau"                 # optional, default "main.luau"; relative path inside the dir
# modules = ["effects"]             # optional, see "Modules"
permissions = ["hid", "usb"]        # required: "hid" and/or "usb" (at least one); this example uses both
# call_budget_ms = 400              # optional, 100..=2000, see "Sandbox and limits"

[[match]]                           # at least one rule
vid = 0x1209
pid = 0x0001
usage_page = 0xFF00                 # optional extra constraint (HID only)
interface = 0                       # optional extra constraint (HID interface number)

[[match]]                           # a USB device (see "USB transport")
transport = "usb"
vid = 0x0416
pid = 0x8040
interface = 0                       # USB interface to claim, default 0

[[companion]]                       # optional: more endpoints the driver needs (see "Companions")
role = "rx"                         # [a-z0-9_]+, never "main"
transport = "usb"
vid = 0x0416
pid = 0x8041
required = true                     # default true
```

A rule matches an endpoint of the rule's `transport` (`"hid"` is the default) when `vid` and `pid`
are equal and, for HID, `usage_page` and `interface` (the HID interface number) are equal as well
when given. For `transport = "usb"`, `interface` is the USB interface the host will **claim**
(default 0) and `usage_page` is invalid; the rule only matches devices that have that interface
(when the enumeration lists interfaces at all). A plugin matches when **any** `[[match]]` rule
matches. `matches` only looks at enumeration data; it never opens the device. Every rule's
transport must be covered by a permission (`"hid"` or `"usb"`).

Unknown permissions are an error. `protocol_provenance` is free text; recommended values:
`own` / `own-capture`, `permissive:<repo>@<commit>`, `cleanroom-spec:<doc>`.

## I2C transport

Permission `"i2c"` gives the plugin **one 7-bit slave on one bus** that a user-mode API exposes.
Today that is the RGB port (port 1) of NVIDIA GPUs through NvAPI (`nvapi64.dll`, installed with
the display driver; no kernel driver, no admin rights). Rules:

```toml
permissions = ["i2c"]
[[match]]
transport = "i2c"
vid = 0x10DE          # PCI vendor of the GPU
pid = 0x2C05          # PCI device
subsys_vid = 0x1043   # required: PCI subsystem vendor (board partner)
subsys_pid = 0x8A37   # required: PCI subsystem device (exact card)
port = 1              # optional: must equal the bus port
address = 0x67        # required: the only slave the driver may talk to (0x08..=0x77)
```

* The host enumerates **buses**, never addresses: there is no bus scan. A GPU's I2C bus also
  carries voltage regulators, so an I2C rule must name the exact board (all four PCI ids) and
  the handle is bound to `address`; the plugin cannot reach any other slave.
* `usage_page` / `interface` are invalid on I2C rules, and I2C cannot be used for companions.
* Every `dev:i2c_*` call is exactly one bus transaction, without retries. Verify the device
  (signature / version registers) in `probe` before writing anything, and decline on any doubt.
* Set `ZERORGB_GPU_I2C=0` to disable the NvAPI backend.

## USB transport

Permission `"usb"` gives the plugin raw bulk / interrupt endpoint access (`dev:write_ep`,
`dev:read_ep`) to the claimed interface of a USB device. Notes:

* The interface must be bound to **WinUSB** (or be a WinUSB child of a composite device).
  Vendor software such as L-Connect installs that binding; zerorgb installs nothing. A device
  whose interface uses another driver is listed but cannot be opened.
* WinUSB access is **exclusive**. While another program holds the interface, opening fails with
  *permission denied*; the runtime logs and raises an alert once per device, then retries with a
  growing backoff. Close the vendor software to let zerorgb take over.
* HID needs no binding and is shared, so a HID plugin never conflicts with other programs.

## Companions

Some products consist of several USB endpoints (for example a TX dongle and an RX dongle, or
V1 and V2 hardware ids). A `[[companion]]` table lists an additional endpoint a driver needs:

* `role`: name used as key in the `companions` table passed to `probe` / `init`. `"main"` is
  reserved for the primary endpoint (the one a `[[match]]` rule matched).
* `transport`, `vid`, `pid`, optional `interface` / `usage_page`: same meaning as in `[[match]]`.
* `required` (default `true`): a missing required role means the driver is not created (the host
  retries on the next scan); a missing optional role is simply absent from the table (`nil`).
* Several entries with the **same role** are alternatives; the first available one wins.
* `multiple` (default `false`): take **every** unclaimed matching endpoint instead of one. The
  plugin then sees `companions.<role>` as an array (possibly empty for an optional role),
  ordered by endpoint path. `required` then means "at least one". All entries of a role must
  agree on `multiple`. Example: the LCD screens of wireless fans, one USB device per fan.
* `same_hub` (default `false`, USB only): only consider endpoints on the same parent hub as the
  primary.

Planning (`DriverFactory::plan`) picks, per role, an endpoint that is not owned by another driver
and is not the primary, preferring one on the same parent hub as the primary (equal USB
`port_chain` except for the last element), otherwise the first listed. All endpoints of a driver
are opened together and released together; if one of them cannot be opened, none of them stays
claimed.

### Companion hot-plug

After every scan the runtime asks the factory of each running device for a plan again, over the
device's own endpoints plus every endpoint no other device owns. If the result differs from the
running plan, keeps every endpoint the device still holds, and the set of enumerated endpoints
has not changed for **2 s** (so a burst of devices enumerating, such as several screens on a
hub, leads to one restart), the runtime **recreates the driver in place**: `shutdown`, release
all endpoints, open the new plan, run `probe` / `init` again, and swap it in under the same
device id. Subscribers see one `StateChanged` with the new device info; persisted user state
(lighting, fans, displays) is reapplied. This covers:

* an optional or `multiple` companion that appears later (it is added);
* a companion that disappears: the driver is recreated without it when the plan allows that
  (optional / `multiple` role), otherwise the device is removed and comes back on a later scan
  as before. Losing the primary always removes the device.

If the new plan cannot be opened or created (for example another program holds a new endpoint),
the driver is brought back with its previous endpoints, an alert is raised, and that plan is not
retried for 30 s (doubling up to 5 minutes). A plugin therefore must not assume its companion
set is fixed for the lifetime of the *device*, only of the *driver*. Errors that concern a single
optional companion (for example one screen that stopped answering) should be raised as plain
error strings, not left as transport errors, so that the host does not treat the whole device as
disconnected.

## Execution model

For every matched primary endpoint (plus its companions) the host:

1. creates a **fresh Luau VM** (devices never share state),
2. runs the entry script, which must `return` a module table,
3. calls `probe(dev, companions, settings)`. Returning `nil` declines the device (the host treats it
   as "not supported" for this plugin),
4. calls `init(dev, companions, settings)` if present.

After that the host calls `render`, `set_fan`, `read_fans`, `read_sensors`, `display` and
`set_display_brightness` as needed, all from a single worker thread per device, and `shutdown`
before the device is released. Whenever a zone's
lighting mode changes, the host first offers it to `apply_mode` (see below).

`companions` is a table `role -> dev`; it is empty when the manifest has no companions. The same
`dev` objects stay valid for the lifetime of the driver, so keep the ones you need in upvalues.
`settings` is the table of the user's persisted [device settings](#device-settings) (see below);
it is empty until the user changes something, so always fall back to your own defaults. Plugins
that ignore the extra parameters keep working.

The device id is `<plugin id>/<serial number of the primary, or its path if there is no serial>`
(for USB the path is `usb:<bus>-<port chain>`).

## The module table

```lua
local M = {}

function M.probe(dev, companions, settings)  -- required
  return {
    name = "My Device", vendor = "Acme", max_fps = 30,       -- max_fps: 1..=240, default 30
    zones = {
      { id = "strip", name = "Strip", leds = 60, kind = "linear",
        -- kind: "linear" (default) | "single" | "matrix" (also needs width, height; width*height == leds)
        hardware_effects = {                                  -- optional, see "Hardware effects"
          { id = "hw:rainbow", name = "Rainbow", colors = 0, speed = true },
        } },
    },
    fans = {
      { id = "fan1", name = "Fan 1", rpm = true, pump = false, min_percent = 20, allow_zero = false },
    },
    sensors = {
      { id = "coolant", name = "Coolant", unit = "celsius" },   -- celsius | rpm | percent
    },
    displays = { ... },                                       -- optional, see "Displays"
    settings = { ... },                                       -- optional, see "Device settings"
  }
end

function M.init(dev, companions, settings) end    -- optional
function M.render(dev, frame) end                   -- required when probe declared zones
function M.apply_mode(dev, zone_id, mode) return false end  -- optional, see "Hardware modes"
function M.set_fan(dev, channel_id, percent) end    -- optional, percent 0..=100
function M.read_fans(dev) return { fan1 = 1200 } end        -- optional: channel id -> rpm
function M.read_sensors(dev) return { coolant = 31.5 } end  -- optional: sensor id -> value
function M.display(dev, display_id, image) end      -- required when probe declared displays
function M.set_display_brightness(dev, display_id, percent) end  -- required when a display has brightness
function M.shutdown(dev) end                        -- optional

return M
```

Rules:

* Ids (zone / fan / sensor) must be non-empty and unique within their list. `name` defaults to
  the id. `leds` is 1..=65536. `min_percent` is 0..=100.
* The descriptor is fixed at probe time; the host never re-probes.
* `read_fans` / `read_sensors` results are filtered to declared channels (fans must have
  `rpm = true`); unknown keys are ignored.
* The engine clamps and safety-checks fan duty before calling `set_fan`; raise an error if the
  hardware rejects the command.
* A plugin without `set_fan` makes `set_fan` fail with "unsupported"; a missing `read_*` just
  reports nothing.

### Device settings

Some hardware cannot report everything the driver needs to know (for example how many LEDs are
plugged into an ARGB header). A plugin declares such values as **settings**; zerorgb shows them in
the UI ("裝置設定"), edits them with `zerorgb settings <device> set key=value`, stores them per
device id (`state.json`), and passes them to `probe` and `init`. Changing a setting
**recreates the driver**: `shutdown`, endpoints released and reopened, a fresh VM, `probe` and
`init` run again with the new values. Lighting, fan and screen state is kept and re-applied.

```lua
function M.probe(dev, companions, settings)
  local leds = settings.argb0_leds or 60             -- nil until the user changed it
  return {
    zones = { { id = "argb0", leds = leds } },
    settings = {
      { key = "argb0_leds", name = "ARGB header 1 LED count", description = "optional help text",
        type = "int", min = 1, max = 500, default = 60 },
      { key = "swap_rg", name = "Swap red and green", type = "bool", default = false },
      { key = "side", name = "Mounting side", type = "choice", default = "left",
        options = { { value = "left", name = "Left" }, { value = "right", name = "Right" } } },
    },
  }
end
```

* `settings` (the parameter) maps `key` to a boolean, a whole number or a string. **Apply your own
  defaults and clamp**: the host passes stored values through (a value stored by an older plugin
  version may no longer fit the descriptor).
* Descriptor fields: `key` (`[a-z0-9_]+`, unique), `name` (defaults to the key), optional
  `description`, `type` = `"bool"` (default `false`) / `"int"` (needs whole-number `min`, `max`
  and `default`) / `"choice"` (needs `options = { { value = "..", name = ".." } }`, unique values,
  and a `default` that is one of them). The default must satisfy the descriptor. Integral Luau
  numbers are accepted for `int`; `60.5` is an error.
* The descriptors may depend on what the device reported (an ASUS board declares one setting per
  ARGB header it has). They are fixed per driver instance; a setting change re-probes anyway.
* Setting values are only validated by the runtime when the user changes them (against the
  *current* descriptors); the plugin is the last line of defence.

### Displays

A plugin may declare **screens** (LCD fans, pump heads, ...) in the probe result. The plugin never
decodes media: the **runtime** loads the user's image / animated GIF, rotates it, fits it to the
panel (`cover`, `contain`, `stretch`), resizes and encodes it in the format the panel wants
(JPEG with quality lowered until `max_bytes` fits, raw RGB888, raw RGB565 little endian), then calls
`display` with the finished bytes. Animated GIFs are decoded once, every frame is cached
(encoded), and the frames loop with their own delays capped to `max_fps` (an animation that would
need more than 64 MB falls back to its first frame and raises an alert). Decoding and encoding run
on a helper thread, never on the device worker.

```lua
displays = {
  { id = "lcd", name = "LCD", width = 400, height = 400,   -- 1..=4096 each
    shape = "circle",          -- "rect" (default) | "circle" (informational: pixels outside the circle are not visible)
    format = "jpeg",           -- "jpeg" (default, baseline) | "rgb888" | "rgb565le"
    max_fps = 20,              -- 1..=60, default 20: the runtime never sends faster
    max_bytes = 60000,         -- optional: largest encoded frame the device takes
    brightness = true,         -- optional: the screen has a backlight you implement below
    keepalive_ms = 1000 },     -- optional, 100..=60000: re-send the current frame this often
},
```

* `M.display(dev, display_id, image)` receives the frame as a Luau `buffer` whose length is the
  exact encoded size (RGB formats: `width * height * 3` / `* 2`, row-major, no padding). It is
  called when the picture changes (once for a still image, at the animation rate for a GIF, and every
  `keepalive_ms` if declared). Budget: `max(1000 ms, the usual fast budget)`, since a frame can be
  ~100 KB. If a frame cannot be delivered in time the runtime drops it and sends the next one.
* `M.set_display_brightness(dev, display_id, percent)` (0..=100) is required when a display declares
  `brightness = true`; it uses the fast budget. The runtime sends brightness 0 for "off" and the
  user's value otherwise.
* A screen the user never configured is left alone: nothing is sent until they pick something. After
  the driver is recreated (settings change, replug) the persisted screen state is sent again.
* A plugin that declares displays must define `display`.

### Hardware effects and `apply_mode`

A zone may declare `hardware_effects`: effects the device runs by itself without host streaming.
Each entry has an `id` that **must start with `hw:`** (unique within the zone), an optional `name`
(defaults to the id without the prefix), `colors` (palette size, default 0) and `speed` (does it
honor `params.speed`, default false). The runtime exposes them in the device snapshot
(`zones[].hardware_effects`), the CLI (`zerorgb effects`, `light set --effect hw:rainbow`) and the
UI ("裝置內建" group of the effect list), and validates `hw:` ids against the zone's list.

`apply_mode(dev, zone_id, mode) -> boolean` is called on **every effective mode change** of a zone
(including at startup and when an override expires), before any software rendering:

```lua
{ mode = "off" }
{ mode = "static", color = { r = 255, g = 0, b = 0 } }
{ mode = "effect", effect = "hw:rainbow",       -- or a software effect id such as "breathing"
  params = { speed = 50, brightness = 100, reverse = false,
             colors = { { r = 255, g = 0, b = 0 }, { r = 0, g = 0, b = 255 } } } }
```

* Return `true` if the device now runs the mode by itself: the host stops streaming frames to
  that zone. Return `false` (or `nil`) to let the host render it in software via `render`.
* `Direct` (per-LED) modes are never offered.
* A plugin without `apply_mode` always gets software rendering. For a `hw:` id the plugin must
  accept it: declining (`false`) or having no `apply_mode` is reported as an error and the zone
  is turned off.
* `apply_mode` has the 5 s budget (it may need several round trips); `dev` is the primary
  endpoint, keep companions from `init` if you need them here.

### `render(dev, frame)`

`frame[zone_id]` is a Luau `buffer` holding the zone's colors as **RGB bytes**, 3 bytes per LED,
`buffer.len == 3 * leds`. Only zones that changed are present; absent zones are `nil`.

* The buffers (and the `frame` table) are **reused between calls**: read them during the call,
  never keep a reference.
* Use `buffer.copy`, `buffer.readu8`, `buffer.fill` etc. to build reports. There is no per-LED
  function call from the host side, so a frame costs a handful of Luau operations.
* Called at most `max_fps` times per second.

## `dev` (an opened endpoint)

`dev` and every entry of `companions` are the same kind of object. Calling a HID method on a USB
device (or the reverse) raises a clear Luau error.

| Member | Description |
|---|---|
| `dev.transport` | `"hid"` or `"usb"` |
| `dev.vid`, `dev.pid` | numbers |
| `dev.serial`, `dev.product` | string or `nil` |
| `dev.path` | backend-specific path (HID path, or `usb:<bus>-<port chain>`) |
| `dev.interface` | USB only: the claimed interface number (`nil` for HID) |
| `dev.port_chain` | USB only: array of hub port numbers from the root hub (`nil` for HID) |

### HID methods

| Member | Description |
|---|---|
| `dev:write(data)` | Output report. Returns bytes written. |
| `dev:send_feature(data)` | Feature report SET. |
| `dev:get_feature(report_id, len)` | Feature report GET; returns a `buffer` of the bytes actually read (byte 0 is the report id). `len` includes the id byte. |
| `dev:read(len, timeout_ms)` | Input report read; returns a `buffer` or `nil` on timeout. `timeout_ms = 0` is non-blocking. |

`data` may be a Luau `buffer`, a string, or an array of integers 0..=255. **Byte 0 is the
report ID** (hidapi semantics; use `0x00` for devices without numbered reports). Sizes are
capped at 65535 bytes. The OS layer (hidapi) zero-pads output and feature reports that are shorter
than the device's report length, so a plugin may send the short form; padding yourself is only
needed for devices that care about trailing bytes. IO errors (including device unplug) raise a
Luau error that the host turns back into a "disconnected" / transport error; do not swallow them
with `pcall` unless you handle them.

### USB methods

| Member | Description |
|---|---|
| `dev:write_ep(ep, data, timeout_ms?)` | Bulk / interrupt OUT transfer on endpoint address `ep` (e.g. `0x01`). Returns bytes written. A timeout raises an error. |
| `dev:read_ep(ep, len, timeout_ms?)` | Bulk / interrupt IN transfer on endpoint address `ep` (e.g. `0x81`, direction bit set), up to `len` bytes. Returns a **string**; `""` on timeout. |
| `dev:i2c_write(reg, data)` | I2C only. START, address+W, `reg` (an integer 0..=255, or `nil` for none), `data` (0..=255 bytes; at least 1 without `reg`), STOP. SMBus mapping: write-byte-data = `i2c_write(cmd, {v})`, write-word = `i2c_write(cmd, {lo, hi})`, write-block = `i2c_write(cmd, {n, ...})`. |
| `dev:i2c_read(reg, len)` | I2C only. With `reg`: write `reg`, repeated START; then read `len` (1..=255) bytes. Returns a **buffer**. A NAK / driver error raises an error. |
| `dev.subsys_vid`, `dev.subsys_pid`, `dev.port`, `dev.address` | I2C only (`nil` otherwise): the bus owner's PCI subsystem ids, bus port, and the bound 7-bit address. |

`data` accepts the same forms as the HID methods (an empty one is allowed and sends a zero-length
packet). `timeout_ms` defaults to 1000 and is capped at 5000; it is also clamped to what is left of
the current call's time budget. Only endpoints of the claimed interface exist; others raise an
error. IN transfers are rounded up to whole packets by the OS; if `len` is smaller than a packet the
excess bytes are dropped, so ask for at least the endpoint's max packet size when in doubt.

## `zrgb` library

| Function | Description |
|---|---|
| `zrgb.sleep(ms)` | Sleep `0..=1000` ms. Larger values raise an error. |
| `zrgb.log(msg)` | Log to the host (`tracing`, target `zerorgb_plugin`, field `plugin`). Truncated to 1 KiB. `print` is an alias. |
| `zrgb.clock()` | Monotonic milliseconds (float) since the VM was created. |
| `zrgb.crc16_ccitt(data)` | CRC-16/XMODEM (poly 0x1021, init 0, no reflection). `"123456789"` -> `0x31C3`. |
| `zrgb.crc32(data)` | Standard CRC-32 (ISO-HDLC / zlib). `"123456789"` -> `0xCBF43926`. |
| `zrgb.des_cbc_encrypt(key8, iv8, data)` | DES-CBC with PKCS#7 padding; returns a `buffer`. Key and IV must be exactly 8 bytes. |
| `zrgb.version` | Host API version string. |

`data` arguments accept the same types as `dev:write`.

## Modules

A plugin may split its code into several files. List the extra files in the manifest:

```toml
entry = "main.luau"
modules = ["effects", "tables"]     # effects.luau and tables.luau beside the entry script
```

* Names match `[a-z][a-z0-9_]{0,31}`; at most 16 modules, no duplicates, and a module cannot
  have the entry script's name. Module `name` is the file `<name>.luau` in the entry script's
  directory; like the entry it must be a regular file under 4 MiB that compiles. Any violation
  fails the plugin at load time with a message naming the module.
* Modules are compiled once, together with the entry script, and served to every VM of the
  plugin. Nothing is read from disk at run time.
* `require(name)` runs the module the first time (chunk name `<name>.luau`, so errors read
  `effects.luau:<line>: ...`) and returns its result; later calls return the same value. A module
  that returns nothing yields `true`.
* `require` of a name not listed in `modules` is an error, as is a circular `require` (a module
  that is still loading). A module that raised an error is not cached; the next `require` runs it
  again.
* A module runs in the same VM and sandbox as the caller, and its run time counts against the
  budget of the host call that required it (usually the entry script, 5 s). Modules that only
  define functions cost almost nothing to load.

## Sandbox and limits

* Luau sandbox mode: all libraries and `zrgb` are read-only; your globals are private to your VM.
* Only pure libraries exist: `coroutine`, `table`, `string`, `utf8`, `bit32`, `math`, `buffer`,
  `vector`, plus `require` for the plugin's own modules (see "Modules"). There is no `io`, `os`,
  `debug`, `package`, `loadstring`, `load`, `dofile`, `getfenv`, `setfenv`. No filesystem,
  network or process access; the only way to touch hardware is `dev`, restricted to the interface the plugin matched.
* **Memory:** 32 MB per VM. Exceeding it raises a memory error.
* **Time:** wall-clock budget per host call, measured with a Luau interrupt that fires on every
  function call and loop iteration, so an infinite loop is stopped (even inside `pcall`):

  | Call | Budget |
  |---|---|
  | `render`, `set_fan`, `read_fans`, `read_sensors`, `set_display_brightness` | `max(100 ms, 2 * 1000 / max_fps ms)`, or the manifest's `call_budget_ms` if that is larger |
  | `display` | the value above, but at least 1 s |
  | entry script, `probe`, `init`, `apply_mode`, `shutdown` | 5 s |

  So a 30 fps device gets 100 ms and a 5 fps device 400 ms. Slow devices (radio links with a
  retry/ack cycle) can raise the budget with `call_budget_ms = 100..=2000` in the manifest.

  The budget **includes** `zrgb.sleep` and blocking `dev:read` / `dev:read_ep` / `dev:write_ep`
  time (sleeps and transfers are cut short when the budget runs out). Keep `render` fast: budget
  your inter-report delays.
  Time spent inside a single native call (for example a pathological `string.find` pattern)
  cannot be interrupted; avoid running patterns on untrusted input.
* A failed call returns an error to the engine; the VM stays alive and later calls still work.
  Errors carry the plugin id and the Luau message with `main.luau:<line>:` location.

## Testing a plugin

### `plugin_run`: run a plugin without the GUI

`plugin_run` (an example of the plugin host crate) loads one plugin, plans and opens its
endpoints, creates the driver and runs actions, printing **every IO** as one line:

```
cargo run -p zerorgb-plugin-host --example plugin_run -- <plugin_dir> --fixture <file.json> [--setting KEY=VALUE]... [--do ACTION]...
cargo run -p zerorgb-plugin-host --example plugin_run -- <plugin_dir> --real [--primary <path text>] [--setting KEY=VALUE]... [--do ACTION]...
```

Actions (`--do`, repeatable, run in order; the first failure stops the run):

| Action | Meaning |
|---|---|
| `static:<zone>:#rrggbb` | Offer `Static` to `apply_mode`; render one software frame if declined |
| `off:<zone>` | Same with `Off` |
| `effect:<zone>:<id>[:speed]` | `hw:...` ids must be accepted by the device; software ids render one frame (t = 0) |
| `render:<zone>:#rrggbb` | Fill the zone and call `render` directly |
| `fan:<channel>:<percent>` | `set_fan` |
| `rpm` / `sensors` | `read_fans` / `read_sensors`, printed |
| `image:<display>:<path>[:<fit>[:<rotation>]]` | Run the runtime's own image pipeline on `<path>` (PNG, JPEG, GIF; for a GIF the first frame) and call `display` once with the result. `fit` = `cover` (default) / `contain` / `stretch`, `rotation` = 0 / 90 / 180 / 270. Windows paths with `C:` are fine. |
| `brightness:<display>:<percent>` | `set_display_brightness` |
| `shutdown` | `shutdown` |

`--setting key=value` (repeatable) is passed to `probe` / `init` as the `settings` table: `true` /
`false` become booleans, whole numbers integers, everything else text (use `key="1"` to force a
string). The harness does not validate values against the descriptors, like the runtime's driver
creation path.

Output: lines starting with `# ` are informational (plugin, enumerated endpoints, candidates, the
claim plan, device descriptor, action results). The descriptor summary lists
`# zone`, `# fan`, `# sensor` lines and, when declared,

```
# display <id> <W>x<H> shape=circle format=jpeg max_fps=20 max_bytes=60000 brightness=true keepalive_ms=1000
# setting <key> int 1..=500 default=60          (also: bool / choice [a,b,c])
```

An `image:` action prints what it hands to the plugin:

```
# display lcd 400x400 format=jpeg bytes=14004
# animation: 12 frames, sending the first      (GIF only)
# warning: animation is too large to cache ... (only when the animation had to be cut down)
```

IO lines are

```
rx   write ep=0x01 a001                USB OUT   (<role> write ep=0x.. <hex>)
rx   read  ep=0x81 a001                USB IN    ("(timeout)" instead of hex when empty)
main write report=0x01 0100003c...     HID output report (byte 0 = report id)
main feature_set report=0x02 020032    HID feature report SET
main feature_get report=0x03 030480    HID feature report GET (data returned)
main read 0a3f                         HID input report ("read (timeout)" when empty)
```

`<role>` is `main` or the companion role; when several plan endpoints share a role (`multiple`),
they are labelled `<role>#1`, `<role>#2`, ... in plan order (path order). Plugin `zrgb.log` output goes to stderr (override with
`RUST_LOG`).

**`--real`** uses the real hidapi and nusb backends, so a plugin can be exercised on real
hardware (for example over SSH) without the app. Before opening anything it prints every
enumerated endpoint that matches a `[[match]]` or `[[companion]]` rule (with USB `driver`,
`port_chain` and interfaces), then the chosen plan (`# plan: main=... rx=...`). Make sure the app
is not running (it would hold the USB interface). `--primary` restricts the primary endpoint to
paths containing the given text.

**Fixture format** (JSON). Numbers may be JSON numbers or `"0x..."` strings; data is a hex string
(spaces and `:` are ignored). The `//` comments below are for illustration only; real JSON has none.

```json
{
  "endpoints": [
    {
      "transport": "usb",
      "name": "tx",                       // path defaults to "virtual-usb:<name>"
      "vid": "0x0416", "pid": "0x8040",
      "serial": "TX-1", "product": "TX dongle",
      "port_chain": [1, 4, 2],            // hub ports; same parent hub = same prefix
      "driver": "WINUSB",                 // default "WINUSB"
      "interfaces": [                     // default: interface 0 with bulk 0x01 OUT / 0x81 IN
        { "number": 0, "class": 255,
          "endpoints": [ { "address": "0x01", "kind": "bulk", "max_packet_size": 64 },
                         { "address": "0x81", "kind": "bulk" } ] }
      ],
      "in": [ { "ep": "0x81", "data": "a001" } ],         // IN packets queued at start
      "responses": [                      // when OUT on ep starts with prefix, queue reply on reply_ep
        { "ep": "0x01", "prefix": "a0", "reply_ep": "0x81", "reply": "a001" }
      ]
    },
    {
      "transport": "hid",
      "name": "hub",                      // path defaults to "virtual:<name>"
      "vid": "0x1209", "pid": "0x0001",
      "usage_page": "0xFF00", "usage": 1, "interface": 0,   // defaults: 0xFF00, 1, 0
      "serial": "SN1",
      "inputs": [ "0a3f" ],                                  // input reports queued at start
      "feature_responses": { "0x03": "030480" },             // feature GET answers by report id
      "responses": [                                         // output/feature SET -> input report
        { "on": "write", "prefix": "01", "reply": "0100" },
        { "on": "feature", "prefix": "02", "reply": "0200" }
      ]
    }
  ]
}
```

Every matching rule fires and each queued packet is returned once, in order; reads never block
(an empty queue is a timeout). A complete example is
`examples/plugins/zerorgb-demo-usb/fixture.json`:

```
cargo run -p zerorgb-plugin-host --example plugin_run -- examples/plugins/zerorgb-demo-usb \
  --fixture examples/plugins/zerorgb-demo-usb/fixture.json \
  --do static:ring:#ff0000 --do effect:ring:hw:rainbow:70 --do fan:fan1:60 --do rpm
```

Screens and settings of the demo strip plugin can be tried the same way (`sample.png` is a small
test picture):

```
cargo run -p zerorgb-plugin-host --example plugin_run -- examples/plugins/zerorgb-demo-strip \n  --fixture examples/plugins/zerorgb-demo-strip/fixture.json --setting leds=30 \n  --do image:lcd:examples/plugins/zerorgb-demo-strip/sample.png:contain:90 --do brightness:lcd:70
```

The Lian Li wireless plugin shows how to measure a device-side effect: its upload log line
reports frames, LEDs, interval, compressed bytes, packets and the render / compress time.

```
RUST_LOG=zerorgb_plugin=info cargo run --release -p zerorgb-plugin-host --example plugin_run -- \
  plugins/lianli-wireless --fixture plugins/lianli-wireless/tests/fixtures/tl_v2_lcd_3fan_rgb_effects.json \
  --do effect:d4a1c0e5f801-f1:hw:meteor --do effect:d4a1c0e5f801-f2:hw:meteor \
  --do effect:d4a1c0e5f801-f3:hw:meteor
```

Each `--do effect:` sets one zone (one fan); set every zone of the group to see the group-wide
render. Pure modules can also be tested directly from Rust with
`PluginFactory::from_dir(dir)?.with_script_vm("return require(\"effects\")", |lua, value| ...)`
(see `crates/zerorgb-plugin-host/tests/lianli_effects.rs`).

### Rust tests

For plugin host tests you only need types implementing `zerorgb_core::transport::HidDevice` /
`UsbDevice`; see `crates/zerorgb-plugin-host/tests/plugin_host.rs`. `zerorgb-transport` ships
virtual backends: `VirtualBackend::with_demo_device()` (HID, VID `0x1209` PID `0x0001`, usage page
`0xFF00`, which is what the demo plugin matches) and `VirtualUsbBackend`, whose devices record
writes per endpoint, serve queued IN data and support response rules
(`handle.respond_to(out_ep, prefix, in_ep, response)`). `CompositeBackend` / `CompositeUsbBackend`
merge several backends.

Use `zrgb.log` liberally while developing; run the host with `RUST_LOG=zerorgb_plugin=info`.

## Licensing and provenance

Third-party plugins choose their own license (including GPL); bundled plugins must be compatible
with zerorgb's AGPL-3.0-or-later (MIT, Apache-2.0, GPL-2.0-or-later, GPL-3.0, AGPL-3.0, ...) and list
their sources in a NOTICE file. State in
`protocol_provenance` and in your README where the protocol knowledge came from, and do not
copy code or captures from sources whose license is incompatible with yours.
