# ENE (ASUS Aura) GPU RGB controller over NVIDIA I2C: protocol specification

## 1. Scope and provenance

- Subject: the ENE-family RGB controller on ASUS NVIDIA graphics cards, reached through the GPU's own I2C bus via NVIDIA's NvAPI. Target card: ASUS TUF GeForce RTX 5070 Ti O16G Gaming BTF White. PCI vendor 0x10DE, device 0x2C05, subsystem vendor 0x1043, subsystem device 0x8A37.
- Derived from a read-only study of the OpenRGB source tree at commit `7c0a47cd1f5826359fd044a15f469866e75d5024`. Files studied: the ENE SMBus controller, its detector registrations, the NvAPI I2C bus layer, the NvAPI wrapper, and the PCI ID table.
- This document contains no code and no names from that source. It states facts about bytes, addresses, sequences and rules only.
- Confidence tags: [SRC] is read directly from the source. [DERIVED] is computed from it. [GENERAL] is general hardware or NvAPI knowledge not shown in the source. [UNVERIFIED] has not been confirmed on real hardware by this study.

## 2. Transport: NvAPI I2C on NVIDIA GPUs

### 2.1 Library and entry points [SRC]

- Load `nvapi64.dll` (64-bit Windows) or `nvapi.dll` (32-bit) with a normal library load. This is NVIDIA's user-mode DLL, installed with the display driver. On Linux the equivalent is `libnvidia-api.so.1`.
- Obtain every function through the DLL's single exported resolver, `nvapi_QueryInterface`. The resolver takes a 32-bit function ID and returns a function pointer.
- IDs used:

| Function | ID |
|---|---|
| Initialize | 0x0150E828 |
| Unload | 0xD22BDD7E |
| Enumerate physical GPUs | not captured in this study |
| Get PCI identifiers | 0x2DDFB66E |
| I2C write (extended) | 0x283AC65A |
| I2C read (extended) | 0x4D7B0709 |

  The enumerate-GPUs ID was not captured. Take it from NVIDIA's public SDK header.
- Startup sequence:
  1. Initialize.
  2. Enumerate physical GPUs (up to 64 handles).
  3. For each GPU, call the get-PCI-identifiers function. It returns four 32-bit values: device ID, subsystem ID, revision ID, extended ID.
  4. Decode the values:
     - PCI vendor = low 16 bits of the device ID value.
     - PCI device = high 16 bits of the device ID value.
     - Subsystem vendor = low 16 bits of the subsystem value.
     - Subsystem device = high 16 bits of the subsystem value.
  5. Register one logical I2C bus per GPU, tagged with those four numbers.
- If PCI identification fails, the bus is still registered but with no PCI IDs. It then matches no per-card detector.

### 2.2 Bus and port selection [SRC]

- Only one port is ever used: GPU I2C port id 1. The "port id is set" flag is 1 and the DDC-port flag is 0. The comment in the source says "this is where RGB controllers are attached".
- No scanning of other ports is done. The display-mask field is 0.
- Port 1 is not guaranteed on every NVIDIA card. For this card the source treats it as correct. [UNVERIFIED on this exact board]

### 2.3 The NvAPI I2C request structure (version 3) [SRC + DERIVED]

Fields, in order:

| Field | Type | Notes |
|---|---|---|
| version | u32 | (3 << 16) OR the struct size in bytes. On 64-bit with natural alignment the struct is 64 bytes, so the version is 0x00030040. [DERIVED, verify with a size check against the official header] |
| display mask | u32 | 0 |
| is-DDC-port | u8 | 0 |
| device address | u8 | The 7-bit slave address shifted left by 1, so it is the 8-bit write-form address. For slave 0x67 this is 0xCE. |
| register-address pointer | pointer to bytes | Points to the "command" byte, or NULL |
| register-address size | u32 | 0 or 1 |
| data pointer | pointer to bytes | |
| data size | u32 | |
| speed (legacy) | u32 | 0xFFFF |
| speed (enum) | u32 | 0 means default. Other values: 1=3 kHz, 2=10 kHz, 3=33 kHz, 4=100 kHz, 5=200 kHz, 6=400 kHz. |
| port id | u8 | 1 |
| port-id-is-set | u32 | 1 |

- All other fields are zeroed.
- Read and write are two separate API calls taking (GPU handle, pointer to this struct, pointer to a u32 output). The u32 output is passed as 0 and is ignored.
- A return value of 0 is success. Any non-zero value is an error. [GENERAL: NvAPI OK is 0]
- Speed is always the default. No bus speed tuning is done.

### 2.4 Mapping SMBus-style operations onto NvAPI transactions [SRC]

The ENE driver speaks standard SMBus commands. Each maps to one NvAPI call:

| SMBus operation | NvAPI call | Register-address bytes | Data bytes |
|---|---|---|---|
| Write byte data (cmd, v) | write | 1 byte: cmd | 1 byte: v |
| Write word data (cmd, w) | write | 1 byte: cmd | 2 bytes: low byte of w first, then high byte |
| Write block data (cmd, n, bytes) | write | 1 byte: cmd | n+1 bytes: n, then the n bytes. n is clamped to 32. |
| Read byte data (cmd) | read | 1 byte: cmd | 1 byte received |
| Read byte (no command) | read | 0 bytes | 1 byte received |
| Quick command | unsupported, fails | | |

- On the wire the NvAPI "register address" byte becomes the SMBus command byte. The data bytes follow it in the same write transfer.
- Reads are a write of the command byte, a repeated start, then a read of the data bytes. [GENERAL, standard I2C register read]
- No retries, no inter-transaction delay and no error recovery exist in the transport. A failed call yields an error value. A mutex serialises all transfers on one bus.
- The ENE protocol uses the `write word` form with the bytes pre-swapped. See section 4.1.

### 2.5 Privileges and drivers [SRC + UNVERIFIED]

- The source uses only user-mode NvAPI. It loads no kernel driver and contains no privilege check for this path.
- Nothing in the source requires Administrator for the NvAPI I2C path. Other OpenRGB buses, such as motherboard SMBus, use a separate kernel-driver mechanism. That is not involved here.
- Whether NVIDIA's driver allows non-elevated I2C to the GPU is not proven by the source. Test it empirically. If a non-admin process fails, report that, but do not assume it.

## 3. Device identification for this card

### 3.1 Gating on PCI IDs [SRC]

- Registration is an exact four-way match on (vendor, device, subsystem vendor, subsystem device). For this card that is 0x10DE / 0x2C05 / 0x1043 / 0x8A37.
- The card is registered under the name "ASUS TUF GeForce RTX 5070 Ti Gaming BTF White OC".
- The I2C slave address is given at registration: 0x67 (7-bit).
- If any of the four values differs, the detector never runs on that GPU.

### 3.2 Verification before any write [SRC]

The probe uses reads only, in this order. The register notation "0xNN direct" means an SMBus command byte used as a plain register. It is not an ENE 16-bit address.

1. Presence test: a bare read-byte at 0x67. If that fails, retry as read-byte-data with command 0x00. If both fail, stop.
2. Signature test, direct commands: read command bytes 0xA0 through 0xAF individually, 16 reads. Each must equal its offset: 0xA0 returns 0x00, 0xA1 returns 0x01, and so on up to 0xAF returning 0x0F. Any mismatch means "not an ENE controller". Stop.
3. Vendor exclusion: read 16 bytes starting at ENE address 0x1030 using the section 4.1 method. If they spell the text "Micron" (NUL-terminated within the 16 bytes), skip the device. This is a memory-module exclusion that is not expected on a GPU.
4. Version string: read 16 bytes at ENE address 0x1000 and force byte 15 to NUL. The result is an ASCII version string such as "AUMA0-E6K5-0107". It must match a known string, see section 4.5. An unknown string means the LED count is forced to 0 and the controller must not be used. This is the safety fallback for a bad read.
5. Read the 64-byte configuration table at ENE address 0x1C00. This is also read-only.

- The value that proves an ENE controller is the 0xA0-0xAF counting pattern. The version string then identifies the sub-model.
- All the reads above are safe. They are non-destructive register reads of a microcontroller's RAM and ROM. [GENERAL: only the direct-command reads 0xA0-0xAF go outside the normal ENE address scheme; they are read-only too.]

## 4. Register map

### 4.1 Access protocol for 16-bit ENE registers [SRC]

All accesses are in two steps to the same slave address (0x67).

- Select register: SMBus write-word to command 0x00 with a 16-bit data value equal to the byte-swapped ENE register address. The word goes on the wire low byte first. So the wire carries the ENE address high byte, then low byte. Example: ENE 0x8020 sends command 0x00, then data bytes 0x80, 0x20.
- Read one byte: after select, SMBus read-byte-data from command 0x81. The select and the read are separate NvAPI transactions.
- Write one byte: after select, SMBus write-byte-data to command 0x01 with the value.
- Write several bytes: after select, SMBus write-block-data to command 0x03. The payload is a length byte followed by that many data bytes. If the block write fails (returns -1), fall back to repeated write-byte-data to command 0x01 for each byte. The device auto-increments the ENE address after each byte.
- Block size cap: the controller layer limits each block to 3 bytes, one RGB triplet. Larger color arrays are split into 3-byte chunks, each with its own select. The protocol maximum is 32 bytes. Do not exceed 3 unless proven stable on this card.

### 4.2 Register table (ENE address, all one byte unless stated)

| Address | Meaning |
|---|---|
| 0x1000 | Version/name string, 16 bytes ASCII. Read-only. |
| 0x1030 | Second string, 16 bytes. "Micron" means a DRAM part. Read-only. |
| 0x1C00 | Configuration table, 64 bytes. Read-only. |
| 0x8000 | Direct colors, v1 layout. Not used on this family. |
| 0x8010 | Effect colors, v1 layout. Not used on this family. |
| 0x8020 | Direct mode flag: 0 means off, 1 means on. |
| 0x8021 | Mode id |
| 0x8022 | Speed |
| 0x8023 | Direction |
| 0x80A0 | Commit register. 0x01 means apply to RAM. 0xAA means save to flash. |
| 0x80F8 | Slot index (RAM only). Not used here. |
| 0x80F9 | I2C address (RAM only). Writing it re-addresses the device. Never write it. |
| 0x8100 | Direct colors, v2 layout. 30 bytes. 3 bytes per LED, so 10 LEDs. |
| 0x8160 | Effect colors, v2 layout. 30 bytes. 3 bytes per LED. |

- Both GPU generations listed in section 4.5 use the v2 layout. Direct colors are at 0x8100 and effect colors at 0x8160.

### 4.3 Color layout [SRC]

- The per-LED triplet byte order on the wire is Red, Blue, Green. Not RGB. For LED n, bytes at (base + 3n), (base + 3n + 1) and (base + 3n + 2) are R, B, G.
- The same order applies on read-back: +0 is red, +1 is blue, +2 is green.

### 4.4 Configuration table and LED discovery [SRC]

- For the GPU versions in 4.5, the total LED count is configuration byte offset 0x03 (that is ENE 0x1C03).
- Exception: the older first-gen motherboard string uses offset 0x02. It does not apply to this card.
- Channel (zone) identifiers are at offset 0x1B for most v2 devices. This is eight entries, 0x1B-0x22. One version, AUMA0-E6K5-0008, uses offset 0x13 instead.
- Known channel IDs include 0x82 and 0x83 (center), 0x84 audio, 0x85 back I/O, 0x86 and 0x87 and 0x91 RGB headers, 0x88 backplate, 0x8A DRAM, 0x8B PCIe. An unknown ID is treated as "Unknown".
- The OpenRGB zone layer also reads the per-zone LED counts from offsets 0x03 + zone index (zone 0 to 7). It sums same-named zones. For GPUs this overlaps with the total-count byte. See open questions.
- The direct write uses only the total count times 3 bytes starting at the direct color base.

### 4.5 Known GPU version strings and their layout [SRC]

| Version string | Seen on | Color layout | Channel table offset | LED count offset |
|---|---|---|---|---|
| AUMA0-E6K5-0107 | first-gen GPU string (reference variant) | v2 | 0x1B | 0x03 |
| AUMA0-E6K5-1107 | TUF 4070 Ti OC | v2 | 0x1B | 0x03 |
| AUMA0-E6K5-1110 | ROG Strix 4080 OC | v2 | 0x1B | 0x03 |
| AUMA0-E6K5-1111 | ROG Strix 4090 OC EVA-02 | v2 | 0x1B | 0x03 |
| AUMA0-E6K5-0008 | Strix 4070 Super OC | v2 | 0x13 | 0x03 |
| AUMA0-E6K5-1113 | ROG Astral 5080 OC | v2 | 0x1B | 0x03 |
| AUMA0-E6K5-1114 | ROG Matrix Platinum 5090 | v2 | 0x1B | 0x03 |

- The exact version string of the 5070 Ti BTF White is not recorded in the source. It is probably one of the above. Read it at runtime and refuse to write if it is unknown. This is a deliberate fail-safe.
- Motherboard and DRAM strings (AUMA0-E6K5-0104, 0105, 0106, AUMA0-E8K4-0101, DIMM_LED-xxxx, AUDA0-E6K5-0101, LED-0116) are not GPUs. Treat them as "not this device".

## 5. Modes, direct mode and timing

### 5.1 Mode ids written to 0x8021

| Id | Mode |
|---|---|
| 0 | Off |
| 1 | Static |
| 2 | Breathing |
| 3 | Flashing |
| 4 | Spectrum cycle |
| 5 | Rainbow |
| 6 | Spectrum cycle with breathing (random-color breathing) |
| 7 | Chase with fade |
| 8 | Spectrum cycle with chase fade (random-color chase fade) |
| 9 | Chase |
| 10 | Spectrum cycle with chase (random-color chase) |
| 11 | Wave. Defined but not exposed by the OpenRGB UI. |
| 12 | Chase with rainbow pulse. Defined but not exposed. |
| 13 | Random flicker |
| 14 | Double fade. Only exposed when the config table has channel 0x0E. That is DRAM only, not GPU. |

- Speed values: 0 = fastest, 1 = fast, 2 = normal (default), 3 = slow, 4 = slowest.
- Direction values: 0 = forward (OpenRGB maps "left" to this), 1 = reverse (OpenRGB maps "right" to this). Direction matters only for Rainbow, Chase and Chase Fade. Other modes write 0.
- Per-LED color support: Static, Breathing, Flashing, Chase Fade and Chase. Off, Spectrum cycle, Rainbow and Random flicker ignore colors.
- Random-color variant: for Breathing, Chase and Chase Fade with "random" colors, write the matching id 6, 10 or 8 instead of 2, 9 or 7.
- Read-back is the inverse: ids 6, 10 and 8 are reported as breathing, chase and chase fade with random colors.

### 5.2 Applying a hardware (effect) mode [SRC]

1. Write the effect colors (0x8160 + 3n, using the R,B,G order) in blocks of 3 bytes. The OpenRGB code writes the apply value after each full color update.
2. Write mode (0x8021), speed (0x8022) and direction (0x8023) one byte each.
3. Write 0x01 to the commit register 0x80A0.
4. Write 0x00 to the direct flag 0x8020, then write 0x01 to 0x80A0.

Speed is written as 0 when the mode has no speed control. Direction is written as 0 when the mode has none.

### 5.3 Direct mode [SRC]

1. Write 0x01 to 0x8020, then 0x01 to 0x80A0. This is the only setup.
2. For each frame, write each LED's triplet to 0x8100 + 3n in R,B,G order, 3 bytes per block.
3. No apply write is needed after direct color writes. The OpenRGB code issues none. The device updates immediately. [UNVERIFIED on this card]
4. To leave direct mode, write 0x00 to 0x8020, then 0x01 to 0x80A0, as in 5.2 step 4.

- Per block write cost: one select-word write plus one block write, which is 2 NvAPI transactions per LED. The source has no rate limit and no sleeps. The practical limit is the I2C speed and driver latency. Choose a conservative frame rate, such as 30 Hz or less for a handful of LEDs, and validate it.
- The v2 color area is 30 bytes, so at most 10 LEDs. Do not write past 0x811D (direct) or 0x817D (effect).

## 6. Safety

- Never write 0xAA to 0x80A0. That is "save to flash" and persists the current mode and colors in the controller's non-volatile memory. Use only 0x01 (apply). The OpenRGB code writes 0xAA only on an explicit user "save" action, and the setting that enables the feature is off by default.
- Never write to 0x80F8 or 0x80F9. They re-address the device.
- Never write outside the register ranges in 4.2. Writing to unknown ENE addresses could alter firmware settings. [GENERAL]
- The I2C slave 0x67 on port 1 is the only address the source touches on this card. OpenRGB does not scan other addresses on GPU buses for ENE devices. It relies on the exact PCI subsystem match plus the 0xA0-0xAF signature.
- A GPU's I2C buses may also carry voltage regulators, fan controllers and similar devices. [GENERAL] The source contains no information about them, and its protection is only the exact PCI match plus the 0x67 signature check. Do not probe other addresses or ports. Do not do a bus scan on this card.
- The signature check also means a different device at 0x67 on a different card cannot be mistaken for ENE, unless it happens to return the counting pattern 0x00-0x0F in 0xA0-0xAF.
- If any step of the section 3.2 probe fails or the version is unknown, do not write anything.
- Known issues: none documented in the source for this controller on GPUs. In the OpenRGB clone, a failed block write falls back to single-byte writes.
- A failed read returns an error. Treat it as failure. Never use a stale or partial byte as data.
- Minimal safe write set, if direct control is wanted:
  - 0x8020 (direct flag)
  - 0x80A0, value 0x01 only
  - 0x8100 to 0x811D (direct colors)
  - 0x8021, 0x8022, 0x8023 and 0x8160-0x817D for hardware modes

## 7. Variants

- The same detector and slave address 0x67 are used for all ASUS NVIDIA RTX 30, 40 and 50 series entries in the list, and for AMD RX 6000, 7000 and 9000 TUF cards. All use port 1 on NVIDIA.
- Differences by card are only: the exact PCI subsystem IDs and the version string. The string decides channel offset (0x13 vs 0x1B) and the LED count offset (0x03 for all GPU entries).
- Other RTX 5070 Ti entries in the same detector list (all device 0x2C05, subvendor 0x1043, slave 0x67). Their subsystem IDs are not recorded here, except for this card's 0x8A37. They are TUF Gaming OC, TUF White OC, ROG Strix OC and ProArt OC.
- The BTF ("back-connector") boards place the power connector on the back of the PCB. Their LED topology may differ from standard cards. Read the zone and LED counts at runtime. Do not hard-code them. [GENERAL]

## 8. Open questions

1. What version string does this card report (0107, 1107, 1110, and so on) and what are its real LED count and zone layout? Read the config table at 0x1C00 and log it before writing anything.
2. Does NvAPI port 1 reach the ENE controller on this exact board (BTF, 50 series)? OpenRGB lists it, but this study did not confirm it works on this board.
3. Does NvAPI I2C work without Administrator rights? The source implies yes. Not confirmed.
4. The enumerate-GPUs NvAPI function ID was not captured. Obtain it from NVIDIA's public SDK header.
5. The exact NV_I2C_INFO_V3 size and layout for the version field (0x00030040 derived for 64-bit). Verify with the official SDK.
6. OpenRGB's zone builder sums LED counts from configuration offsets 0x03 to 0x0A, but the GPU total comes from 0x03 only. These may disagree. Possible mismatch with the real LED count on multi-zone GPUs.
7. Whether direct-mode color writes show immediately without a commit write, and what frame rate is safe. [UNVERIFIED]
8. Whether the BTF White variant has any LEDs outside the 10-LED v2 block, or any extra zones (for example the connector).

