# ASUS TUF GAMING LC III 360 ARGB LCD - USB protocol notes (USB 0b05:1c7b)

## 1. Scope and provenance

- Source studied: https://github.com/guderianXu/lumen-hub, commit `c50ca774eb9e094678e8266f4a7cab607f4d85a9` (single commit in the shallow clone, dated 2026-09-27). The repository carries no license.
- This document was derived from reading that repository. It contains no code, identifiers or quoted text from it. It states facts only, so that an independent implementation can be written from it.
- How the repository's information was obtained (according to its own documents):
  - Static analysis (disassembly/strings) of the vendor's Windows "InfoHub" software and firmware updater. It did NOT use its own USB packet captures for this device. Its notes say a capture "may still be the fastest way" to confirm opcodes and sequencing.
  - Trial and error on the author's hardware under Linux hidraw. A probe tool tried about 40 variants of frame encodings, header fields and control sequences, and the author watched the panel.
  - The author reported that an early placeholder sequence "timed out/reset" the device, and that the sequence below did not disconnect it.
- Confidence: medium. Control commands and the data-packet header are consistent between the static-analysis notes, the unit tests and the final tool. Pixel format and several details are inconsistent in the repository (see section 12).
- Scope covered: LCD only. The pump-head ARGB lighting protocol is NOT covered (section 9).

## 2. USB interfaces

The repository identifies two HID interfaces by report size:

| USB interface | Role | Report size | Notes |
|---|---|---|---|
| 0 (MI_00) | Control/command | 440 bytes | Matches the real device: interrupt OUT 0x01 / IN 0x82, max packet 440 |
| 1 (MI_01) | Frame data | 1024 bytes output | Matches the real device: OUT 0x03 / IN 0x84, IN reports 16 bytes |

- The report descriptors contain item bytes for report size/count that identify 440 (`96 B8 01`), 1024 (`96 00 04`) and 16 (`96 10 00`) bytes. The repository matches interfaces this way.
- Reports are unnumbered (no report ID in the descriptor). On Linux hidraw and on Windows WriteFile/hidapi, every write is prefixed with one leading `0x00` report-id byte:
  - Control write = 1 + 440 = 441 bytes.
  - Data write = 1 + 1024 = 1025 bytes.
  - On the wire the interrupt-OUT payload is therefore 440 and 1024 bytes. The leading zero is a host API artifact. The repository says the panel "only recovered" after the leading zero byte was included, so a host library that strips or adds it must be checked.
- Every report is zero-padded to the full size. Short reports were treated as errors, and the host checks the write count.
- The static analysis of the vendor software also names two HID handles by usage (0x01B9 for "HID1", 0x0401 for "HID2") and logs them as LED-related. This does not obviously match the 440/1024 split. The repository does not resolve it (section 12). The vendor software matches `VID_0B05&PID_1C7B&MI_00` when it detects the device.
- The 16-byte input reports (IN 0x84, and 0x82 on interface 0) are never read by the repository. No acknowledgement of any kind is used.

## 3. Initialization / handshake

There is no handshake and no read-back. The device is driven write-only. Before each frame upload, the repository sends three control reports on interface 0 (section 5), in this order:

1. Display power on.
2. Brightness (default value 100 decimal = 0x64).
3. Screen type = "custom image".

It repeats these on every frame upload, including each frame of an animation or a periodic refresh. One tool sends them once and then streams several frames. Both approaches are reported to work.

Timing: the production path does not insert delays. The standalone tool uses 0.12 s after each control command. The probe tool used 0.05 s. Whether any delay is required is not established.

## 4. Display geometry and image format

- Resolution: 320 x 320, square (the controller is described as 2.8 inch, with the vendor identifying the class as "320x320"). An earlier design assumed 480x480. That was replaced after the vendor analysis.
- Frame encoding in the final working path: one baseline JPEG per frame, 320x320, RGB, no chroma subsampling (4:4:4), quality 95 for static images and 80 for animation, no optimized Huffman tables. Frame size is variable.
- Pre-final history: the repository's older notes describe RGB565 big-endian frames (320x320x2 = 204800 bytes, 201 packets, taken from the vendor-software analysis). Another README line mentions a 460800-byte frame (480x480 RGB565). These were superseded. The driver and the standalone tool now use JPEG, and the probe tool tested RGB565 and other raw formats against the hardware. The repository does not say which probe variant succeeded. It is not clear whether the device also accepts raw RGB565 (section 12).
- Orientation: the repository rotates the image by 180 degrees before encoding by default for static images, and its preview model uses orientation 180. The panel is therefore mounted rotated 180 degrees relative to the frame, and the host must pre-rotate. Other rotations (0/90/270) are applied host-side before encoding. Nothing is sent to the device to rotate.
- Fit: content is scaled with centre-cropping ("cover"), optional letterbox on black. EXIF orientation is applied first. This is host-side only.
- Pixel order within the JPEG is normal RGB.
- Supported media listed in the vendor UI strings: gif, jpg, jpeg, png, bmp, mp4, avi (decoded on the host).

## 5. Control commands (interface 0, 440-byte reports)

Each command is the listed bytes, followed by zero padding to 440 bytes, with the `0x00` report-id byte first in the write. All were seen in the repository's tests and the tool.

| Command | Bytes | Meaning |
|---|---|---|
| Display power | `10 01 00 80 <state>` | state 0x00 = on, 0x01 = off. The probe tool also sent `10 01 00 80 01` as "official power" before brightness, so the polarity is inconsistent (section 12). The final protocol code and the unit tests use 0 = on and 1 = off. One tool prepares the display with the byte `00` argument as "on" |
| Brightness | `12 01 00 80 <level>` | level 0..255 (one byte). Default used: 100 (0x64). The meaning of the scale beyond that is not documented |
| Screen type | `1f 01 00 80 <type>` | Type 1 = show custom (uploaded) image. The vendor analysis states that type 2 "switches out of the default animation mode so uploaded custom frames are shown". The probe tool sent type 2 after the data upload. The final protocol sends type 1 before data. Other values are not documented |
| Abort | `ff 01` | The vendor software sends it when a data write fails. The repository sends it after a failed frame write |

- The common 4-byte prefix is: opcode, `01`, `00`, `80`.
- The probe tool also tried `30 01 00 80` (with a 4-byte little-endian size) before and after data. No result is recorded for it, and it is not part of the final path.

## 6. Frame upload (interface 1, 1024-byte reports)

Each frame is split into chunks of 1020 bytes. Every chunk is sent in one 1024-byte report:

| Offset | Size | Value |
|---|---|---|
| 0 | 1 | Command `0x08` |
| 1 | 1 | Packet 0: total packet count for the frame. Later packets: the packet's own index (1, 2, ...). Only the low 8 bits are stored, so counts above 255 wrap. The vendor software does the same |
| 2..3 | 2 | Little-endian flags. `0x8000` on packet 0 (first-packet flag), `0x0000` on all others. No "last packet" flag is used. The probe tried `0x4000` and `0x0001` on the last packet, with no recorded benefit |
| 4..1023 | 1020 | Frame bytes, last chunk zero-padded |

- Reports are written back to back with no acknowledgement and no delay. No start or finish control packet is used. The end of the frame is implied by the packet count in the first report. The repository's tests explicitly assert that no start/finish control reports exist.
- The JPEG for a 320x320 frame at quality 95 is typically a few tens of kilobytes (a few tens of packets). There is no documented maximum frame size. Because the count byte wraps at 8 bits, whether a frame of 256 or more packets is accepted is untested. The vendor's own raw 320x320 RGB565 frame needs 201 packets, which is below 256.
- On any write error the host sends the abort command (`ff 01`) on interface 0 and reports the failure.
- Display behaviour: a frame appears once its last packet is received (not otherwise characterized).

## 7. Frame rate

- No measured maximum. The repository's animation player defaults to 12 fps (frame duration clamped to 20..1000 ms per frame), with JPEG quality 80. It resends the full three-command preamble plus the frame each time.
- The monitoring dashboard refreshes at user-chosen intervals of whole seconds. A keep-alive helper resends the same frame every 1.0 s by default.
- The repository describes its animation as "conservative", not the native animation protocol. A device-limit frame rate is not established.

## 8. Built-in modes, brightness, power, sleep

- The device has an internal default animation (screen type other than "custom image", presumably 0 or 2, not confirmed). The vendor software uses the screen-type command to select between it and uploaded frames.
- The repository does not document other built-in modes (clock, sensor display, stored animations) or how to select them. The vendor's firmware (v51 for this product) may implement sensor pages. This is unknown from the repository.
- Brightness and power: see section 5. No sleep command is documented. Power off is sent as the same command with the state byte set to 1 (see the polarity caveat in section 12).
- The repository has no command to read the device state, firmware version, or sensors. The vendor software logs a firmware number for an "LED HID1" device, so some query exists but is not documented.

## 9. Pump-head ARGB lighting

NOT covered. The repository's lighting module addresses only motherboard headers through an OpenRGB client, and the only profile it holds is for an ASUS motherboard. It says nothing about the pump-head ARGB. The vendor software strings (device enumeration "LED HID1/HID2", HID feature report calls `HidD_SetFeature`/`HidD_GetFeature`) suggest the vendor software controls LEDs over HID, possibly through the same interfaces. The packet formats are unknown from this source.

## 10. Behaviour when the host stops sending

- Not stated. The repository relies on a keep-alive loop that resends the last frame once per second in one tool. That suggests the author assumed (or observed) a need to refresh, but nothing confirms that the panel reverts on a timeout. It is not documented whether the panel holds the last frame, reverts to its internal animation, or blanks.
- Opening a device handle and closing it between uploads (a new session per frame) is used and works.

## 11. Persistent-storage risks

- The LCD commands in sections 3 to 6 are not documented as writing to non-volatile memory. The repository gives no evidence either way. A brightness or screen-type setting could be stored by the firmware. Treat that as unknown.
- The vendor's firmware updater (separate software) is HID-based and has "enter boot mode", progress and "completion flag write" operations. The repository does not implement it and gives no packet details. Flag any attempt to reverse or issue those as dangerous (bricking).
- Unknown opcodes probed by the repository's tool: `30 01 00 80 ...` (size field) and data command `0x09` instead of `0x08` were tried on real hardware, with no recorded ill effect. Do not extend probing to other opcodes without care.
- The repository reports one device reset or timeout, caused by an incorrect early packet sequence without the leading report-id byte. This means malformed traffic can wedge the device until re-plug.

## 12. Open questions and inconsistencies

1. Pixel format: JPEG is the final choice. Whether raw RGB565 (big-endian, 204800 bytes) is also accepted is unknown. The vendor-analysis notes are about RGB565 and the probe tool tried it. The repository did not record which variant worked. Verify empirically first with a solid colour in both formats.
2. Screen-type value: the analysis note says custom image is type 2. The code uses type 1 before the data, and the probe sent 2 after the data. Verify which value, if any, is needed, and whether it must come before or after the data.
3. Power-state polarity: 0 = on / 1 = off in the code and its tests, but a probe sequence used `10 01 00 80 01` as "official power on". Test it.
4. Brightness range: 0..255 assumed. Default 100. Whether 0 turns the panel off and whether the scale is linear are unknown.
5. Whether the preamble must be sent before every frame, or once, and any minimum delays between control reports and data.
6. Whether packet counts above 255 (low-8-bit wrap) work, which limits the JPEG size to about 255 packets (about 260 KB) or less.
7. Whether the IN endpoints (0x82, 0x84) emit any reports (acknowledgements, status, key input, firmware version) and what the HID usages 0x01B9 and 0x0401 in the vendor software correspond to against the real device's usage page 0xFF06 and 1024-byte interface.
8. Behaviour when the host stops sending, and existence of an idle timeout.
9. Native animations, clock and sensor display, and their selectors.
10. The pump-head ARGB protocol: completely unknown from this source.
11. The 180-degree default rotation is derived from the author's mounting. Verify against a panel, since the rotation is a host-side setting.
