# zerorgb-demo-strip

Example plugin for the zerorgb plugin API (see `docs/plugin-api.md`). It drives an
**invented** protocol that is served by the virtual device
`zerorgb-transport::VirtualBackend::with_demo_device()`, so the whole stack can be tried
without hardware. License: MIT. Protocol provenance: `own`.

Matches VID `0x1209`, PID `0x0001` (pid.codes test range), usage page `0xFF00`.

## Device model

* 1 lighting zone `strip`: RGB LEDs, linear (host setting `leds`, 1..=120, default 60). `max_fps = 30`.
* 1 fan channel `fan1` with RPM readback (min 20 %, cannot be stopped).
* 2 screens for trying the display pipeline: `lcd` (160x160 circle, JPEG up to 30000 bytes, 10 fps,
  brightness) and `side` (64x192 rect, raw RGB565, 5 fps). Frames are only summarised on the wire.

## Protocol

All reports use numbered report IDs (byte 0 is the report ID).

### Lighting - output report `0x01` (64 bytes)

```
byte 0     0x01
byte 1     first LED index, low byte
byte 2     first LED index, high byte
byte 3     LED count in this report (1..=20)
byte 4..   count * (R, G, B)
rest       zero padding up to 64 bytes
```

A full 60 LED frame is three reports (offsets 0, 20, 40).

### Fan duty - feature report `0x02` (SET, 3 bytes)

```
0x02, 0x00, percent (0..=100)
```

### Fan RPM - feature report `0x03` (GET, 3 bytes)

```
0x03, rpm_hi, rpm_lo        rpm = rpm_hi * 256 + rpm_lo
```

### Screen frame - output report `0x04` (10 bytes)

Invented summary of a frame (a real device would receive the image data):

```
0x04, screen (0 = lcd, 1 = side), length (u32 BE), crc32 of the image (u32 BE)
```

### Screen brightness - output report `0x05` (3 bytes)

```
0x05, screen, percent (0..=100)     only `lcd` has brightness control
```
