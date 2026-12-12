# Native HTTP + WebSocket API (v1)

zerorgb can expose its control plane over HTTP and WebSocket, for scripts, Home Assistant, the
OpenRGB-compatible bridge and anything else on your PC or LAN. It speaks the same JSON as the
internal `Command` / `Query` / `Response` / `Event` types, so everything the UI can do is
reachable.

Enable it in **Settings → Local API**. It is **off by default**, listens on `127.0.0.1:6743`
and needs a bearer token.

- [Authentication](#authentication)
- [Security model](#security-model)
- [Errors](#errors)
- [Endpoints](#endpoints)
- [WebSocket events](#websocket-events)
- [OpenAPI](#openapi)
- [Versioning policy](#versioning-policy)

In the examples `$T` is your token and `$B` is `http://127.0.0.1:6743`.

```sh
B=http://127.0.0.1:6743
T=<token from Settings → Local API>
```

## Authentication

Every endpoint except `GET /v1/info` needs the header

```
Authorization: Bearer <token>
```

The token is 32 random bytes, base64url encoded. It is generated the first time you enable the
API and stored in Windows Credential Manager (never in an exported config). You can show, copy
and regenerate it in the settings; regenerating invalidates the old one immediately.

Missing or wrong token → `401` with `WWW-Authenticate: Bearer`.

## Security model

- **Loopback by default.** *Allow LAN access* binds `0.0.0.0` instead; the settings show a
  warning because anyone on the network holding the token can control your devices. There is no
  TLS; use a trusted network (or a reverse proxy that adds TLS).
- **Browsers are kept out.** Any request carrying an `Origin` header is rejected with `403
  forbidden_origin`, so a web page you visit cannot call `localhost`. CORS is off. Origins can be
  allow-listed in `config.json` (`http_api.allowed_origins`), which also enables CORS for them;
  the token is still required.
- Request bodies are limited to **1 MiB** (`413 payload_too_large`).
- Media paths in display commands (`media` mode and gauge/panel `background`) must be absolute
  local paths to an existing `png`, `jpg`, `jpeg` or `gif` of at most 32 MiB. URLs, UNC paths
  (`\\host\share`) and `..` are refused.
- At most 64 concurrent WebSocket clients.

## Errors

```json
{ "error": { "code": "not_found", "message": "no such device: p/zzz" } }
```

| HTTP | `code`                                     | meaning                                   |
|------|--------------------------------------------|-------------------------------------------|
| 400  | `invalid_argument`                         | bad JSON / values / media path            |
| 401  | `unauthorized`                             | token missing or wrong                    |
| 403  | `forbidden_origin`, `permission_denied`    | `Origin` header not allowed / not allowed |
| 404  | `not_found`                                | no such device, display, profile, endpoint|
| 405  | `method_not_allowed`                       |                                           |
| 413  | `payload_too_large`                        |                                           |
| 422  | `unsupported`                              | the device cannot do that                 |
| 500  | `internal`                                 |                                           |
| 501  | `not_implemented`                          | host without profile support              |
| 503  | `too_many_clients`                         | WebSocket limit                           |

New `code` values may appear; clients should treat unknown ones like their HTTP status class.

## Endpoints

Device ids contain a `/` (for example `lian_li_tl/0123`). In URLs **percent-encode** it:
`/v1/devices/lian_li_tl%2F0123`.

### `GET /v1/info` (no auth)

```sh
curl $B/v1/info
```

```json
{
  "api_version": "1",
  "app_version": "0.1.0",
  "node_id": "my-pc",
  "hostname": "My-PC",
  "capabilities": ["devices", "command", "lighting", "fans", "displays", "profiles", "events", "openapi"]
}
```

`node_id` is the lower-cased host name; use it as the stable identity of this installation.
`capabilities` only ever grows within v1. Clients should check for what they use.

### `GET /v1/devices`, `GET /v1/devices/{id}`

Returns `DeviceSnapshot`s: `info` (id, name, vendor, zones, fan channels, displays, ...),
`status`, effective `lighting` per zone, `fans`, `displays`, `settings`, `color_correction`.

```sh
curl -H "Authorization: Bearer $T" $B/v1/devices
curl -H "Authorization: Bearer $T" $B/v1/devices/lian_li_tl%2F0123
```

### `POST /v1/command`

Body is any `Command` (the `cmd` field selects it). Answers `200 {}`.

```sh
curl -X POST -H "Authorization: Bearer $T" $B/v1/command \
  -d '{"cmd":"set_lighting","target":{"type":"all"},"mode":{"mode":"static","color":"#ff8800"}}'

curl -X POST -H "Authorization: Bearer $T" $B/v1/command -d '{"cmd":"rescan"}'
```

Commands: `set_lighting`, `set_fan_policy`, `set_display`, `set_device_settings`,
`set_color_correction`, `clear_overrides`, `rescan`, `reload_plugins`. `ttl_secs` makes a change
a temporary override (`0` = until cleared); absent changes the persisted user layer. Commands
are executed with origin `api`.

### Lighting

`mode` is one of `{"mode":"off"}`, `{"mode":"static","color":"#rrggbb"}`,
`{"mode":"effect","effect":"rainbow_wave","params":{"speed":50,"brightness":100,"colors":[]}}`,
`{"mode":"direct","colors":["#ff0000", ...]}` (see `GET /v1/effects`).

```sh
# every device
curl -X PUT -H "Authorization: Bearer $T" $B/v1/lighting \
  -d '{"mode":{"mode":"static","color":"#0000ff"},"ttl_secs":60}'

# one device (all zones), or one zone
curl -X PUT -H "Authorization: Bearer $T" $B/v1/devices/lian_li_tl%2F0123/lighting \
  -d '{"mode":{"mode":"off"}}'
curl -X PUT -H "Authorization: Bearer $T" $B/v1/devices/lian_li_tl%2F0123/lighting \
  -d '{"mode":{"mode":"static","color":"#00ff00"},"zone":"fan1"}'
```

### Fans

`policy`: `{"mode":"fixed","percent":60}`, `{"mode":"curve","sensor":"gpu0:temp","points":[{"temp_c":40,"percent":30}, ...]}` or `{"mode":"hardware"}`.

```sh
curl -X PUT -H "Authorization: Bearer $T" $B/v1/devices/lian_li_tl%2F0123/fans/fan1 \
  -d '{"policy":{"mode":"fixed","percent":60}}'
```

### Displays

`state` is a `DisplayState`: `mode` (`off`, `color`, `media`, `gauge`, `panel`), `brightness`
0–100, `rotation` 0/90/180/270. See [sensors-and-displays.md](sensors-and-displays.md).

```sh
curl -X PUT -H "Authorization: Bearer $T" $B/v1/devices/lian_li_tl%2F0123/displays/lcd \
  -d '{"state":{"mode":{"mode":"media","path":"C:/Pictures/cat.gif","fit":"cover"},"brightness":80,"rotation":0}}'
```

### Effects and sensors

```sh
curl -H "Authorization: Bearer $T" $B/v1/effects
curl -H "Authorization: Bearer $T" $B/v1/sensors
```

### Profiles

```sh
curl -H "Authorization: Bearer $T" $B/v1/profiles
# {"active":"p19a3","profiles":[{"id":"p19a3","name":"Night","updated_at":1796353564765}]}
curl -X POST -H "Authorization: Bearer $T" $B/v1/profiles/p19a3/apply
```

## WebSocket events

`GET /v1/events` upgrades to a WebSocket (send the same `Authorization` header; browsers cannot,
which is intended). Query: `?telemetry=0` stops `fan_telemetry` (about 1 Hz) for this client;
`?telemetry=1` (default) includes it.

Frames are JSON text. First frame, immediately after connecting, is the full device list:

```json
{"event":"devices","data":[ {"info":{...},"status":{"state":"online"},"lighting":{...},"fans":{...}} ]}
```

Then one frame per runtime `Event`:

```json
{"event":"state_changed","data":{ "...DeviceSnapshot..." }}
{"event":"device_added","data":{ "...DeviceSnapshot..." }}
{"event":"device_removed","data":{"id":"lian_li_tl/0123"}}
{"event":"fan_telemetry","data":{"device":"lian_li_tl/0123","channels":{"fan1":{"policy":{"mode":"hardware"},"overridden":false,"percent":55,"rpm":1210,"reason":null}}}}
{"event":"alert","data":{"level":"warning","message":"..."}}
```

If a slow client misses events the server sends `{"event":"resync","data":{"missed":12}}`
followed by a fresh `devices` frame. Treat `devices` as authoritative state at any time.

Clients may send commands on the socket:

```json
{"type":"command","id":42,"command":{"cmd":"set_lighting","target":{"type":"all"},"mode":{"mode":"off"}}}
```

Reply:

```json
{"event":"command_result","data":{"id":42,"ok":true}}
{"event":"command_result","data":{"id":42,"ok":false,"error":{"code":"not_found","message":"..."}}}
```

```sh
# example client (websocat)
websocat -H "Authorization: Bearer $T" "ws://127.0.0.1:6743/v1/events?telemetry=0"
```

The server closes sockets when the API is disabled or restarted; reconnect and read the
`devices` frame again.

## OpenAPI

`GET /v1/openapi.json` (token required) returns an OpenAPI 3 document generated from the same
route table the server is built from, so it always lists exactly the endpoints that exist. The
payload types of the core model (lighting modes, fan policies, display states) are described
loosely there; this document and `docs/plugin-api.md` have the details.

## Versioning policy

- Everything under `/v1` only changes **additively**: new endpoints, new optional request
  fields, new response fields, new event types, new error codes, new capability strings.
  Clients must ignore unknown fields and unknown events.
- Anything breaking (removing or renaming a field, changing a meaning or a status code) is
  introduced under `/v2`; `/v1` keeps working alongside it for a deprecation period announced in
  the release notes.
- `GET /v1/info` returns `api_version` (the major version) and `app_version`.

## LAN discovery (mDNS)

While **Allow LAN access** is on, zerorgb advertises `_zerorgb._tcp.local.` (instance = `node_id`,
the API port) with TXT records `node_id`, `api_version` and `app_version`. The token is never
advertised. Home Assistant uses this to offer the node for setup. If advertising fails (no
multicast on the interface, ...) the API keeps working; it is only logged.

## Home Assistant

A HACS-installable custom integration lives in
[`integrations/home-assistant`](../integrations/home-assistant/README.md); it only uses this API.
