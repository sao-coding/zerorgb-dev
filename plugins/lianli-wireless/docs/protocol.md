# Lian Li wireless (TX/RX dongle) protocol, as implemented

Source: `sgtaziz/lian-li-linux` at `ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109` (MIT).
Scope: RGB, fan speed, RPM, and frames / brightness of the fan LCD screens. Binding, firmware,
reboot, screen startup images, clock and H.264 are never sent.
All multi-byte integers are big-endian unless noted.

## 1. Transport

| Dongle | V1 id | V2 id | Role |
|---|---|---|---|
| TX | 0416:8040 | 1A86:E304 | Transmits RF frames, reports the master MAC |
| RX | 0416:8041 | 1A86:E305 | Reports the bound devices (status, RPM, PWM, effect index) |

Both are WinUSB, interface 0, bulk EP 0x01 OUT and 0x81 IN, 64-byte packets. The RX dongle is
required: without it there is no way to learn the device MACs, the slot order, or to confirm
that a command was applied.

## 2. USB commands

TX dongle:

* `GetMac`: send `[0x11, channel, 0...]` (64 bytes) and read 64 bytes from EP 0x81. A reply is
  valid when it passes upstream `valid_master_response`; bytes 1..7 are then the master MAC and
  the probed `channel` is the master channel. The plugin scans channels in the order 8 (3 tries),
  2..38 even, 1..39 odd, with a 500 ms read timeout each, until one answers.
* `SendRf`: one RF frame is 240 bytes, split into 4 USB packets of
  `[0x10, chunk (0..3), channel, rx_target, 60 payload bytes]`.
  `channel` is the device's own channel (not the master channel), `rx_target` is the device's
  public rx id.

RX dongle:

* `GetDev`: send `[0x10, pages]`. Reply is `[0x10, count, 2 bytes]` followed by `count` 42-byte
  records, spread over consecutive 64-byte packets.

## 3. Device record (42 bytes)

| Offset | Field |
|---|---|
| 0..6 | device MAC |
| 6..12 | master MAC the device is bound to |
| 12 | channel |
| 13 | rx id |
| 18 | device type |
| 19 | fan count (>= 10 means SL-INF with a right attachment, count - 10) |
| 20..24 | effect index (the hash of the last uploaded animation) |
| 24..28 | fan type bytes (one per fan) |
| 28..36 | status/RPM, 2 bytes per fan: bit 0x40 of the first byte = follows motherboard sync, 0x20 = PWM line on, low nibble of the first byte combined with the second byte = RPM |
| 36..40 | PWM values currently applied (one per fan) |
| 40 | command sequence number |
| 41 | marker, must be `0x1C` for the record to be valid |

Records with a zero MAC or a wrong marker are dropped. The plugin only commits a device's
address (channel/rx) after it was seen identically three times, to avoid acting on a torn
read while a device is re-addressing.

Fan type byte to model: 20..22 SL V3, 23..26 SL V3 LCD, 27 and 32..35 TL V2 LCD, 28..31 TL V2,
36..39 SL-INF, 40..41 CL, and so on; the full table is in `SPECS` / `spec_from_fan_byte` in
`main.luau`. LED count per fan: SL V3 40, TL V2 26, SL-INF 44, CL 24, SL V4 52, P28 9.

## 4. RF frame (240 bytes)

```
[0]      0x12            select
[1]      opcode          0x10 PWM, 0x14 clock sync, 0x20 RGB, 0x27 motherboard-sync switch
[2..8]   device MAC
[8..14]  master MAC
[14..]   opcode specific
```

### 4.1 PWM (0x10)

```
[14]     device rx id
[15]     master channel
[16]     slot            1-based index of the device among all devices bound to the master,
                         ordered by MAC
[17..21] PWM per fan     0..255 (duty 0..100 % scaled by 255/100)
```

Constraints applied before sending (`apply_pwm_constraints`): each fan is clamped up to the
model's minimum duty (TL V2 10 %, SL V3 14 %, SL-INF 11 %, ...), 0 is not allowed, and unused
fan positions are zero. SL-INF right-attachment devices have their fan order reversed
(`reverse_fan_order`). Ack: the next record reports PWM within 5 of the target (exact when the
target is <= 10).

### 4.2 Clock sync (0x14)

Keepalive broadcast, sent every 1 s on the master channel to rx target 0xFF:

```
[8..14]  master MAC     (device MAC field [2..8] left zero)
[14..64] 0x14           vendor "unset" sentinel for the sensor payload
```

The sensor payload is deliberately not sent (sensor values make fans drop off the receiver).

### 4.3 RGB upload (0x20)

An animation is uploaded as tinyuz-compressed RGB frames; the device loops it by itself.

```
[14..18] effect index    FNV-1a(compressed bytes, then the timing tail), first byte |= 0x80
[18]     packet index    0 = header, 1.. = payload slices
[19]     packet total    1 + ceil(len / 220)
```

Header (index 0):

```
[20..24] compressed length (BE32)
[25..27] frame count (BE16)
[27]     LED count (all fans of the device)
[32..34] interval, whole 0.625 ms ticks (BE16)
[34]     interval fraction in hundredths
[35..40] secondary region timing, zero
```

Payload (index >= 1): `[20..240]` holds up to 220 bytes of the compressed stream.
Interval value is `ms * 160` hundredths of a tick. Maximum compressed size is 12288 bytes.

Raw data is `frame_count * led_count * 3` bytes, RGB order, frame-major, fans in device order.

Sequencing: the header packet is sent 4 times with 20 ms between repeats, then the payload
slices in order. The effect index in the RX record confirms the upload; if it does not match
after 1.5 s the whole upload is repeated (at most 5 attempts, and the upload is abandoned
after 3 s of RF time per attempt).

### 4.4 Motherboard sync switch (0x27)

Needed only to turn the "follow motherboard RGB" mode off, because uploads are ignored while
it is active.

```
[14] rx id  [15] master channel  [16] slave index (0-based position in MAC order)
[17] sequence number  [20] 0 = disable
```

The sequence follows `next_target_sequence`: previous + 1 wrapping 254 to 1, seeded from the
record's command sequence byte.

## 5. tinyuz stream (as consumed by the device)

* 4-byte little-endian dictionary size (the plugin uses a 4096-byte window).
* Bit stream, least significant bit first; flag bytes are allocated lazily, i.e. a new flag
  byte is reserved in the output the first time a bit from it is needed.
* Each item: a flag bit (0 = literal run follows, 1 = dictionary match). Lengths and positions
  use Elias-gamma-like codes: two-bit groups for lengths, three-bit groups for positions.
* The stream ends with the dedicated stream-end control code.

The encoder in `main.luau` is a greedy LZ. Its output is not byte-identical to the reference
encoder on arbitrary input but is accepted by the reference decoder (verified with a decoder
ported from tinyuz) and is byte-identical for solid-colour frames.

## 6. Timings and pacing

| What | Value |
|---|---|
| Air gap after an RGB frame to the same target | 10 ms |
| Gap between consecutive frames | 5 ms |
| Clock sync | every 1 s |
| PWM keepalive | every 1 s |
| PWM retry until acked | every 100 ms, up to 10 times |
| Device liveness | 15 s without being seen in `GetDev` |
| Poll interval | 400 ms |
| RGB drift re-upload | after 1.5 s, at most 5 attempts |

The host drives `service()` from `read_fans` / `set_fan` calls, so keepalive accuracy depends
on how often the host calls them.

## 7. TX video mode

Ref: `controller.rs` `ensure_video_mode`; the daemon calls it before every LCD frame,
brightness and shutdown command of a wireless screen (`runtime.rs`, `LcdBackend::Slv3`), and
it only acts once until the controller restarts.

1. TX `11 01 00..` (64 bytes; the same bytes as `GetMac` on channel 1, no reply is read).
2. Wait 2 ms.
3. One paced frame (pacing identity: target `00..00`, opcode 0): for every discovered device
   (all live records seen by `GetDev`, at least 1) TX `10 <idx> <master channel> ff 00..` (64
   bytes), each followed by 1 ms.

The plugin sends it once per driver, before the first screen command.

## 8. LCD screens

Ref: `slv3_lcd.rs`, `crypto.rs`, `lianli-shared` `ScreenInfo::WIRELESS_LCD`.

| | |
|---|---|
| USB | `1CBE:0006` (TL V2 LCD), `1CBE:0005` (SL V3 LCD); interface 0, bulk OUT 0x01, IN 0x81 |
| Screen | 400 x 400, round, JPEG, payload at most 102400 - 512 bytes |
| Link to a group | upstream: `1A86:2107` HID controller on the same USB hub (group MAC only) |

Headers (512 bytes), DES-CBC with key = IV = `slv3tuzx`:

* legacy: 504 plaintext bytes `[cmd, 0, 0x1a, 0x6d, u32 LE timestamp ms, params from offset 8,
  zero padding]`, PKCS#7 -> 512 bytes;
* WinUSB style (revision query only): 500 plaintext bytes -> 504 encrypted, then zeros and
  `a1 1a` at offsets 510 / 511.

The timestamp is strictly increasing over all screens (a repeat becomes last + 1).

| Command | Header | Params | Notes |
|---|---|---|---|
| 0x80 revision | WinUSB | - | first init step, reply read after 10 ms |
| 0x0F frame rate | legacy | `120` | init |
| 0x0A GetVer | legacy | - | init; reply byte 0 = 0x0a, firmware text from offset 8 |
| 0x0E brightness | legacy | LUT(percent) | LUT anchors 0/25/50/75/100 % -> 0/10/30/40/100 |
| 0x65 JPEG frame | legacy | u32 BE payload length | one 102400-byte write: header + JPEG + zeros |

Every write is followed by one reply read (ignored, a missing reply is not an error). Init
runs lazily before the first frame or brightness command of a screen.
