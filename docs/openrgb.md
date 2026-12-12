# OpenRGB compatible server

zerorgb can speak the OpenRGB SDK network protocol, so software written for OpenRGB (Artemis,
Home Assistant's OpenRGB integration, `openrgb-python`, OpenRGB.NET, ...) can control the lighting
of every zerorgb device, including MQTT lights.

This is a **compatibility endpoint for lighting only**. Fans, screens, sensors, color correction and
device settings are not exposed; use the [native API](api.md) for those.

- Settings → *OpenRGB compatible server* (off by default)
- Default port `6742` (the same as OpenRGB), bound to `127.0.0.1` unless *Allow LAN access* is on
- Protocol versions served: **0 to 4** (OpenRGB 0.9 level). The server answers a version request
  with `4`; the client uses `min(client, 4)`. Newer clients (protocol 5/6) work by falling back to 4.

> **Security:** the OpenRGB protocol has no authentication. With *Allow LAN access* on, anyone who
> can reach the port can change your lighting. Only enable it on a network you trust.

## What works

| Packet | Behavior |
| --- | --- |
| `REQUEST_PROTOCOL_VERSION`, `SET_CLIENT_NAME` | Version negotiation; the client name shows in the settings list |
| `REQUEST_CONTROLLER_COUNT` / `REQUEST_CONTROLLER_DATA` | One controller per zerorgb device that has at least one LED |
| `DEVICE_LIST_UPDATED` | Sent to every client when a device is added/removed or a device's zones (ids, names, LED counts, layout) change |
| `RGBCONTROLLER_UPDATELEDS` / `UPDATEZONELEDS` / `UPDATESINGLELED` | Per-LED colors, applied as a *Direct* override |
| `RGBCONTROLLER_SETCUSTOMMODE` | Switches to *Direct* (override) |
| `RGBCONTROLLER_UPDATEMODE` | Selects a mode as an override (not saved) |
| `RGBCONTROLLER_SAVEMODE` | Saves the mode to the persisted user layer and drops the override |
| `RGBCONTROLLER_RESIZEZONE` | Ignored (zerorgb zones have a fixed size) |
| Profile list / load (protocol ≥ 2) | Lists zerorgb profiles by name; loading applies the profile. Saving and deleting are ignored |
| Plugin list | Always empty |

Requests the protocol has no reply for (unknown device index, malformed lighting packets, unknown
packet ids) are dropped silently, like OpenRGB does. The connection stays open. OpenRGB only sends
acknowledgements from protocol 6 on, which this server does not offer.

## Mapping

- **Controller** = one zerorgb device with lighting. `name`, `vendor` come from the device;
  `description` is the device name; `serial` is the zerorgb device id (stable); `location` is
  `zerorgb:<device id>`.
- **Device type** is a best guess from the names: DRAM, motherboard, GPU, keyboard, mouse, LED
  strip, cooler (fans and pumps; OpenRGB has no fan type), light (MQTT devices). Anything else is
  reported as *accessory*, because old clients reject the value of OpenRGB's newer `UNKNOWN`.
- **Zones** = the device's lighting zones that have LEDs; **LEDs** are numbered in zone order.
  Single zones map to *single*, matrix zones to *matrix* (row-major map), the rest to *linear*.
  Devices with more than 65 535 LEDs are cut off at that number (protocol limit).
- **Modes** (same list on every controller):

  | Mode | zerorgb lighting | Fields |
  | --- | --- | --- |
  | `Direct` (index 0) | `Direct` per zone | per-LED colors |
  | `Off` | `Off` | – |
  | `Static` | `Static` | 1 color |
  | one per built-in effect (Breathing, Color Cycle, Rainbow Wave, ...) | `Effect` | speed 0–100, brightness 0–100, effect colors, direction left/right for effects that support it |

  The active mode is read from the first zone's effective lighting. Device-specific hardware
  effects (`hw:...`) are not offered as modes; a zone running one reports *Direct*.
- Mode changes address all zones of the device. A client cannot give two zones of one device
  different modes.

## Overrides, saving and disconnects

Clients stream colors, often at 30–60 fps, so everything except `SAVEMODE` is a **temporary
override** (`ttl_secs: 0`, held until cleared) that never touches the disk. Origin is `open_rgb`.

- When a client disconnects (or the server is stopped), the zones it touched are released and
  return to your saved lighting. A zone another client is still driving is left alone.
- *Keep last colors on disconnect* (off by default) leaves the override in place instead.
  It stays until something else sets or clears that zone (UI, API, profile load).
- `SAVEMODE` writes the mode to the user layer (persisted) and clears the overrides on that device.

Frames are forwarded as they arrive; the runtime's per-device `max_fps` and the rate limit of MQTT
devices apply behind the control plane.

## Home Assistant

1. Enable the server here (LAN access only if Home Assistant runs on another machine).
2. In Home Assistant: *Settings → Devices & services → Add integration → OpenRGB*, host = this
   PC's address, port = `6742`.
3. Each zerorgb device with lighting appears as a light. Color and effect (mode) changes are sent as
   `UPDATEMODE` / `UPDATELEDS` and are overrides, so they disappear when Home Assistant disconnects
   unless *Keep last colors on disconnect* is on.

The integration is built on `openrgb-python`; if a device list looks stale, reload the integration
(the Python client does not always act on `DEVICE_LIST_UPDATED`).

## Port conflicts

The status badge shows *Error: port 6742 is already in use (is OpenRGB running?)* when another
program, usually OpenRGB with its SDK server enabled, holds the port. Close it, or choose another
port here and set the same one in the client. Changing the port restarts the listener and
disconnects clients; toggling *Keep last colors* applies immediately.

## Limitations

- Protocol versions 5 and 6 (zone flags, LED display names, ids instead of indexes, per-zone
  modes, acknowledgements, settings/log/detection packets) are not implemented.
- No segments, no resizable zones, no device-specific configuration, no detection control
  (`REQUEST_RESCAN_DEVICES` is ignored).
- Device indexes are positions in a list sorted by device id, as in OpenRGB (protocol < 6): when a
  device is added or removed, indexes may shift and clients must re-read the list
  (`DEVICE_LIST_UPDATED`).
- Color correction / white balance configured in zerorgb still applies to what clients send.

## Credits

Packet layouts are ported from [OpenRGB](https://gitlab.com/CalcProgrammer1/OpenRGB)
(`NetworkProtocol.h`, `NetworkServer.cpp`, `RGBController.cpp`), GPL-2.0-or-later, which can be
combined with this project's AGPL-3.0-or-later license.
