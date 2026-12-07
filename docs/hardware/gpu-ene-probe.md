# gpu-ene-probe: read-only probe for the ENE RGB controller on ASUS NVIDIA GPUs

Source: `tools/gpu-ene-probe` (binary + library). Transport: `crates/zerorgb-nvapi-i2c`.
Protocol source: `docs/protocols/ene-smbus-gpu.md` (clean-room spec; section numbers below refer to it).

## What it does

1. Loads `nvapi64.dll` (installed with the NVIDIA display driver), resolves six interfaces through
   `nvapi_QueryInterface` and calls `NvAPI_Initialize`.
2. Enumerates physical GPUs (`NvAPI_EnumPhysicalGPUs`) and prints each one's PCI ids
   (`NvAPI_GPU_GetPCIIdentifiers`).
3. **PCI gate (spec 3.1).** Only a GPU with exactly vendor 0x10DE, device 0x2C05, subsystem
   vendor 0x1043, subsystem device 0x8A37 (ASUS TUF RTX 5070 Ti O16G Gaming BTF White) is
   probed. Every other GPU, and any GPU whose PCI ids cannot be read, gets no I2C traffic.
4. On the gated GPU it talks only to I2C port 1, 7-bit slave 0x67 (8-bit 0xCE), and runs the
   spec 3.2 verification in order, stopping at the first failure:
   1. presence, 2. signature 0xA0-0xAF, 3. vendor exclusion ("Micron" at ENE 0x1030),
   4. version string at ENE 0x1000 must be one of the known GPU strings in spec 4.5.
5. Only if all four gates pass, it reads the 64-byte config table (ENE 0x1C00) and the current
   state: direct flag, mode, speed and direction (0x8020-0x8023), direct colours (0x8100-0x811D)
   and effect colours (0x8160-0x817D).
6. Prints a PASS/FAIL line per gate, hex dumps and a decoded summary: version, LED count
   (config 0x03), channel ids with names, mode/speed/direction names, colours as #RRGGBB
   (the wire order is R,B,G; spec 4.3).

It never writes lighting, mode, commit (0x80A0), flash-save, slot (0x80F8) or address (0x80F9)
registers. It does not scan other ports or addresses.

## Every bus transaction

Each line is one NvAPI call (`NvAPI_I2CReadEx` = READ, `NvAPI_I2CWriteEx` = WRITE) with
`NV_I2C_INFO_V3`: version 0x00030040, display mask 0, is-DDC 0, device address 0xCE,
speed 0xFFFF (legacy) / 0 (default), port id 1, port-id-set 1. The extra u32 out-parameter is
passed as 0. "cmd" is the one register-address byte (absent = NULL pointer, size 0).

| # | Op | cmd | Data | Purpose |
|---|----|-----|------|---------|
| 1 | READ | none | 1 byte in | presence: SMBus read-byte |
| (1b) | READ | 0x00 | 1 byte in | only if #1 failed: read-byte-data(0x00) fallback |
| 2-17 | READ | 0xA0 ... 0xAF | 1 byte in each | signature; must read 0x00 ... 0x0F |
| 18-49 | WRITE + READ pairs | 0x00 then 0x81 | write `[0x10, 0x30+i]`, read 1 byte | 16 bytes of ENE 0x1030 (vendor) |
| 50-81 | WRITE + READ pairs | 0x00 then 0x81 | write `[0x10, 0x00+i]`, read 1 byte | 16 bytes of ENE 0x1000 (version) |
| 82-209 | WRITE + READ pairs | 0x00 then 0x81 | write `[0x1C, i]`, read 1 byte | 64 bytes of ENE 0x1C00 (config) |
| 210-217 | WRITE + READ pairs | 0x00 then 0x81 | write `[0x80, 0x20+i]` | 0x8020-0x8023 |
| 218-277 | WRITE + READ pairs | 0x00 then 0x81 | write `[0x81, i]` | 0x8100-0x811D direct colours |
| 278-337 | WRITE + READ pairs | 0x00 then 0x81 | write `[0x81, 0x60+i]` | 0x8160-0x817D effect colours |

A full successful probe is 337 transactions (338 with the presence fallback): 177 reads and
160 writes. **Every write is the ENE address-select step** of spec 4.1: SMBus write-word to
command 0x00 whose two data bytes are the ENE register address, high byte first. That write
only moves the controller's internal address pointer; it is required to read any 16-bit ENE
register. Each byte is selected explicitly (no reliance on auto-increment).

`--signature-only` stops after transaction 17: 17 reads, zero writes.

Defence in depth: all I2C goes through `ReadOnlyGuard`, which refuses (without touching the bus)
any write that is not cmd 0x00 with exactly two bytes naming an address inside the readable
ranges above, and any read of a command other than none/0x00/0x81/0xA0-0xAF. The unit tests
check the exact sequence, that a failed gate or failed transaction stops all further I/O, and
that the guard refuses commit/flash/address-register selects.

## Risks

- The address-select writes change the controller's internal pointer. They do not change
  lighting or settings. OpenRGB-style software would re-select before any access, so a stale
  pointer is harmless. Spec 3.2 calls all of these reads safe.
- Presence fallback read-byte-data(0x00) writes the command byte 0x00 without data before the
  repeated start. That is a standard SMBus register read; no data is written.
- The GPU's I2C buses also carry other devices (voltage regulators, fan controllers). The tool
  touches only port 1 / 0x67, and only after the exact PCI match. It never scans.
- `NvAPI_I2CReadEx/WriteEx` are not in NVIDIA's documented SDK. Their behaviour on a new
  driver may differ. A non-zero status stops the probe immediately. The tool does not retry.
- If the RGB software of another vendor (Armoury Crate, OpenRGB, SignalRGB) talks to the same
  controller at the same time, transactions can interleave and corrupt the address pointer for
  either side. Close other RGB software before running.
- Privileges: the spec does not show whether non-elevated NvAPI I2C works. Run it non-elevated
  first. If you get `NVAPI_INVALID_USER_PRIVILEGE` or similar, re-run as Administrator and
  record both results.

## How to run

Build (on the dev machine):

```
RUSTFLAGS="-C target-feature=+crt-static" cargo build --release -p gpu-ene-probe --bin gpu-ene-probe
```

The output is `target/release/gpu-ene-probe.exe`. It has a static CRT and no VC++ runtime
dependency. Its only non-system DLL is `nvapi64.dll`, loaded at runtime from the NVIDIA driver.
Copy the single exe to the target PC.

Recommended sequence on the target PC (close Armoury Crate / other RGB tools first):

```
gpu-ene-probe.exe --dry-run                 # no NvAPI at all: shows every call it would make
gpu-ene-probe.exe --signature-only --trace  # live: 17 pure reads, zero writes
gpu-ene-probe.exe --trace > probe.txt       # live: full read-only probe, 337 transactions
```

Exit codes: 0 = all gates passed, 1 = a gate failed (including "no allow-listed GPU"),
2 = environment error (NvAPI not loadable, enumeration failed).

`--trace` prints every transaction with its result. Without it, the last failing transaction
is still printed.

## What to send back

The full output of the `--trace` run. The key facts for the next step (lighting writes) are:
the version string, config byte 0x03 (LED count), the channel table, and the current mode and
colours. Those also answer spec open questions 1, 2 and 3.
