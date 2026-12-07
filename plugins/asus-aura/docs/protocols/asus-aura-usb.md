# ASUS Aura USB lighting protocol (motherboard and addressable controllers)

## 1. Scope and provenance

This document was derived by the spec writer from reading the OpenRGB repository
at commit `7c0a47cd1f5826359fd044a15f469866e75d5024` (2026-12-04), directory
`Controllers/AsusAuraUSBController/AsusAuraUSBController`. It contains
no code and describes only observable wire behaviour. Everything here is what that
project's driver does, not vendor documentation; items not verified on hardware are
marked **[UNCERTAIN]** (see section 7).

All multi-byte quantities are single bytes unless stated. Hex values are written `0x..`.

## 2. Device identification and transport

Vendor id: `0x0B05` (ASUS).

| PID | Class | Notes |
|---|---|---|
| 0x18F3, 0x1939, 0x19AF, 0x1AA6, 0x1BED | Mainboard controller | Full protocol (section 4 to 6). 0x19AF is matched on HID usage page 0xFF72, usage 0x00A1 (the other four are matched on VID/PID only). |
| 0x1867, 0x1872, 0x18A3, 0x18A5 | Addressable-only controller (older boards) | Only addressable headers; simpler effect packet; no commit/save. |
| 0x1889 | ROG AURA Terminal | Same as addressable-only class. |
| 0x1B29 | ROG Strix LC III pump head | Driven with the mainboard protocol unchanged. |
| 0x1C7B | TUF GAMING LC III 360 ARGB LCD | **Not supported/documented by the OpenRGB tree** (a search of the whole tree for 1C7B finds nothing). See section 8. |

Target machine: `0b05:19AF`, HID interface 2, usage page 0xFF72, usage 0xA1.

Transport: HID, a single numbered report. Report id is always `0xEC`. Every host-to-device
write is a 65-byte buffer: byte 0 is the report id 0xEC, followed by 64 payload bytes. Unused payload bytes
are zero-filled. Writes are sent as ordinary HID output reports (interrupt/OUT, not feature reports).
Responses are read as 65-byte input reports; byte 0 of the read buffer is the report id, so
"offset N" below, for responses, counts from the start of that 65-byte buffer (report id at offset 0).
Request offsets below likewise count the report id as offset 0.

Open the HID collection with usage page 0xFF72 / usage 0xA1 where the platform exposes
usages; on the 19AF that is the only interface the reference driver uses.

## 3. Handshake / identification

Perform both queries once after opening the device, in this order, each as write-then-read.

### 3.1 Firmware version

Request (65 bytes): offset 0 = 0xEC, offset 1 = 0x82, rest zero.
Response: offset 1 = 0x02 (reply id); offsets 2..17 = 16-byte ASCII firmware string,
NUL padded (example prefix seen in code: `AULA3-AR32`). If offset 1 is not 0x02 the reference
driver ignores the reply (version string then undefined; treat as empty).

### 3.2 Configuration table

Request: offset 0 = 0xEC, offset 1 = 0xB0, rest zero.
Response: offset 1 = 0x30 (reply id; if different the device is treated as unusable, so
the mainboard class should be rejected). Offsets 4..63 contain a 60-byte configuration table.
Below, "table[i]" means the byte at response offset 4+i.

| table index | Meaning |
|---|---|
| 0x02 | Number of addressable (ARGB) headers |
| 0x1B | Total number of LEDs in the fixed "mainboard" zone (includes 12 V RGB header "LEDs" counted below) |
| 0x1D | Number of 12 V RGB headers (each counted as one LED inside the 0x1B total) |

Other bytes are not interpreted by the reference driver (it dumps them only for debugging).

### 3.3 Deriving channels (mainboard class)

1. Let fixed_total = table[0x1B], rgb_headers = table[0x1D], argb = table[0x02].
2. If fixed_total < rgb_headers, treat rgb_headers as 0.
3. If fixed_total > 0, there is one **fixed zone** with fixed_total LEDs. The first
   (fixed_total - rgb_headers) are on-board LEDs; the last rgb_headers are the 12 V RGB header outputs.
4. There are `argb` **addressable zones**, one per ARGB header, indices 0..argb-1. Their LED count is
   not reported by the device; the application/user must supply it (maximum 500 per header in the
   reference driver).
5. Effect-channel numbering (used in effect packets, section 4):
   - Firmware string starting with `AULA3-AR32`: addressable header i uses effect channel i; the
     fixed zone uses effect channel = argb (it comes after the headers).
   - All other firmware: fixed zone uses effect channel 0 (if present) and ARGB header i uses
     effect channel i+1; if there is no fixed zone, ARGB header i uses channel i.
6. Direct-mode channel ids (section 5): fixed zone = 0x04; ARGB header i = i.

### 3.4 Extra init packet (mainboard class only)

After identification the reference driver sends one packet: offsets 0..4 = 0xEC, 0x52, 0x53, 0x00, 0x01
(rest zero), no reply read. Its meaning is not known **[UNCERTAIN]** (the source calls it
"gen1" mode); keep it, it is harmless. The addressable-only class does not send it.

### 3.5 Addressable-only class (1867/1872/18A3/18A5/1889)

Same two queries. Number of ARGB headers = table[0x02]; no fixed zone. Direct channel id = header
index. No other table fields are used.

## 4. Hardware effects

### 4.1 Mode ids

| id | Name | Takes colour? |
|---|---|---|
| 0 | Off | no |
| 1 | Static | yes (one) |
| 2 | Breathing | yes |
| 3 | Flashing | yes |
| 4 | Spectrum cycle | no |
| 5 | Rainbow | no |
| 6 | Spectrum cycle breathing | no |
| 7 | Chase fade | yes |
| 8 | Spectrum cycle chase fade | no |
| 9 | Chase | yes |
| 10 | Spectrum cycle chase | no |
| 11 | Spectrum cycle wave | no |
| 12 | Chase rainbow pulse | no |
| 13 | Random flicker | no |
| 14 | Music | (defined; not exposed by the reference driver) |
| 16 | Gentle transition | no |
| 17 | Wave propagation | no |
| 18 | Wave propagation with pause | no |
| 19 | Red pulse | no |
| 0xFF | Direct (host-streamed per-LED colours, section 5) | per-LED |

Id 15 is unused. "No colour" modes ignore the sent colour. The protocol as used has no
speed, brightness or direction field; effects run at the firmware's fixed rate **[UNCERTAIN]**
whether a speed/direction byte exists in unused packet bytes.

### 4.2 Mainboard class: two packets per zone, then optional commit

For each zone that has at least one LED, send, in this order:

**Effect packet** (65 bytes):

| offset | value |
|---|---|
| 0 | 0xEC |
| 1 | 0x35 |
| 2 | effect channel (section 3.3) |
| 3 | 0x00 |
| 4 | shutdown flag: 0x00 normal, 0x01 = this packet configures the shutdown/off-state effect (section 4.3) |
| 5 | mode id |
| 6..64 | 0 |

If the mode is Direct (0xFF) nothing more is sent for that zone. Otherwise send:

**Effect colour packet** (65 bytes):

| offset | value |
|---|---|
| 0 | 0xEC |
| 1 | 0x36 |
| 2 | high byte of 16-bit LED mask |
| 3 | low byte of the mask |
| 4 | shutdown flag (same as above) |
| 5 + 3*k .. 7 + 3*k | R, G, B of LED slot k |

LED slot numbering is a single flat index over all zones in the order: fixed zone first (if
present), then ARGB header 0, 1, ... where every ARGB header counts as exactly 1 slot
(the device cannot colour ARGB LEDs individually in effect mode; one colour per header).
For a zone starting at slot s with n slots: mask has bits s .. s+n-1 set (bit 0 = slot 0), and the
n colours are all the same chosen colour, placed at offsets 5+3*s onward. The colour data area is
60 bytes (20 slots), so slot index must stay below 20. For "no colour" modes the reference sends
black (0,0,0).

### 4.3 Commit (persist to device)

**Commit packet**: offsets 0..2 = 0xEC, 0x3F, 0x55, rest zero.

Behaviour as implemented by the reference driver:
- Plain mode change (effect + colour packets only): applies immediately, treated as not saved to flash
  (it flags all non-direct modes as "needs manual save").
- "Save" operation: re-send the effect and colour packets for the fixed zone only with shutdown flag = 1
  (and for non-direct modes also the normal ones first), then send the commit packet. The flag-1 pair
  defines the effect the board shows when the PC is off/asleep, and commit writes configuration to
  device storage **[UNCERTAIN: exact split between "stored" and "volatile" is inferred]**. ARGB header
  zones are not given a shutdown effect.
- Direct mode (0xFF) is never saved.

Avoid sending commit repeatedly or per frame (flash wear); use only on explicit user "save".

### 4.4 Addressable-only class effect packet

| offset | value |
|---|---|
| 0 | 0xEC |
| 1 | 0x3B |
| 2 | header index (0-based) |
| 3 | 0x00 |
| 4 | mode id |
| 5, 6, 7 | R, G, B |

One packet per header; no commit exists; not persisted.

## 5. Direct (per-LED) mode

1. Switch the zone into Direct: send the effect packet (mainboard: 4.2; addressable-only: 4.4)
   with mode 0xFF. The reference driver does this lazily before the first colour frame and again
   whenever the mode is re-selected.
2. Stream colours. For each zone: split its colour list into chunks of at most 20 (0x14) LEDs. Each chunk is
   one packet:

| offset | value |
|---|---|
| 0 | 0xEC |
| 1 | 0x40 |
| 2 | command byte = direct channel id (fixed zone 0x04; ARGB header i = i) OR-ed with flags |
| 3 | LED start offset (low 8 bits) of this chunk within the zone |
| 4 | number of LEDs in this chunk (max 20) |
| 5 + 3*j | R, G, B of LED j (j = 0..count-1), 3 bytes each |
| remainder | 0 |

   Flags in byte 2: `0x80` = apply/latch (set only on the last chunk of a zone's frame; device shows
   the new frame when it arrives); `0x10` = start offset has wrapped past 255 (see below).
3. Offset >255 handling: byte 3 holds only the low 8 bits. Once the number of LEDs already sent in the
   frame (including the current chunk) exceeds 255, the 0x10 flag is set on all *following* chunks of that
   frame and byte 3 = (start index - 256). Chunks that begin below 256 carry no 0x10 flag even if they
   extend beyond 255.
4. Colour byte order on the wire is R, G, B.
5. Limits: ARGB header up to 500 LEDs in the reference (25 chunks); fixed zone count comes from
   the config table (on-board LEDs first, then 12 V header entries). Zero-length zones send nothing.
6. No acknowledgement is read after direct writes. A frame is each zone's chunk sequence; send
   zones back to back. The reference defines no frame rate; the transport is plain HID writes, so
   keep to about 30-60 fps per device and avoid flooding (a 500-LED header is 25 packets/frame)
   **[UNCERTAIN]** what the firmware tolerates.
7. Gen1 vs gen2: the reference does not distinguish by PID in the packet format. The only
   structural differences are the effect-channel numbering by firmware string (3.3) and that the
   older addressable-only controllers use the 0x3B effect packet and lack commit.

## 6. Behaviour notes

- After app exit or disconnect, a controller left in Direct mode keeps showing the last latched frame
  (no host heartbeat is used by the reference) **[UNCERTAIN]**. To return to a hardware effect, send an
  effect packet with a non-direct mode (e.g. Static, Rainbow) for each zone, then optionally commit.
- Persisted behaviour on the mainboard class exists only through the shutdown-flag packets plus commit.
- Armoury Crate / Aura service uses the same device; if it is running it will overwrite state and
  can fight for the HID handle. Close or stop it (ASUS services) before streaming **[UNCERTAIN]**.
- ARGB header LED counts are not discoverable from the device; the user must configure them per header
  (headers with 0 configured LEDs get no effect packet in the reference driver).
- 12 V RGB header "LEDs" are the tail entries of the fixed zone and take part in the same colour
  mask/stream as on-board LEDs.
- Name/DMI strings, bus enumeration and serial number are host-side only (serial from the HID descriptor).

## 7. Open questions / uncertainties

1. Meaning of the extra init packet 0xEC 0x52 0x53 0x00 0x01 (3.4).
2. Whether any packet bytes carry effect speed, brightness, or direction (none used by reference).
3. Exact persistence semantics of commit and of the shutdown flag; the reference infers them.
4. Frame-rate ceiling and whether firmware times out of Direct mode when the host stops.
5. Addressable-only class: whether effect channel byte is the header index (as sent) while the table lists effect channel 1 for all headers (the reference stores 1 but sends the index).
6. Which HID interface the non-19AF PIDs use (no usage filter in the reference).
7. Whether config table bytes other than 0x02/0x1B/0x1D matter for the 19AF.
8. Behaviour when the first reply is not read promptly (reference ignores reply validity of the firmware query).

## 8. TUF GAMING LC III 360 ARGB LCD (0b05:1C7B)

Not covered. OpenRGB (at the commit above) has no entry for PID 0x1C7B anywhere in the tree. The nearest
relatives are PID 0x1B29 (ROG Strix LC III, which reuses the mainboard protocol above) and the older Ryuo/Ryujin
AIOs (0x1887, 0x18AE, usage page 0xFF72 usage 0xA1; separate driver). The TUF LC III LCD uses HID usage page
0xFF06 on interface 0, which differs from the Aura usage page 0xFF72, so it is likely a different (LCD-oriented)
protocol. No lighting packets can be specified from this source; hardware capture or other sources would be
required.
