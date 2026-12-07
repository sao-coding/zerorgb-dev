--!nocheck
-- LCD screens of Lian Li wireless LCD fans (UNI FAN TL V2 1cbe:0006, SL V3 1cbe:0005), loaded by
-- main.luau with require("lcd"). Each fan screen is its own USB device (a `lcd` companion of
-- the TX dongle); this module only builds and sends the screen packets. The RF side (video mode
-- on the TX dongle) is in main.luau.
--
-- Protocol knowledge: permissive:sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109 (MIT).
-- See NOTICE and docs/protocol.md. Wire-level behaviour that comes from that project is called
-- out with "ref:" comments (crates/lianli-devices/src/slv3_lcd.rs, crypto.rs).
--
-- Scope: show frames and set brightness. Startup/boot image upload, reboot, clock, rotation
-- (the host rotates the image) and H.264 are never sent.

local L = {}

local EP_OUT = 0x01
local EP_IN = 0x81

-- ref: crypto.rs DES_KEY, used as key and IV of every header.
local DES_KEY = "slv3tuzx"

-- ref: crypto.rs command bytes.
local CMD_GET_VER = 0x0A
local CMD_BRIGHTNESS = 0x0E
local CMD_FRAME_RATE = 0x0F
local CMD_PUSH_JPG = 0x65
local CMD_REVISION = 0x80 -- lcd_revision_header (WinUSB-style header, see build_winusb)

-- ref: lianli-shared screen.rs ScreenInfo::WIRELESS_LCD (400x400, max_payload 102400 - 512).
L.WIDTH = 400
L.HEIGHT = 400
local PACKET_SIZE = 102400 -- ref: slv3_lcd.rs send_frame, fixed size of every frame write
local HEADER_SIZE = 512
L.MAX_PAYLOAD = PACKET_SIZE - HEADER_SIZE
local DEVICE_FPS = 120 -- ref: slv3_lcd.rs send_init: "the vendor's fixed frame rate of 120"

-- Timeouts. Upstream writes with 200 ms (LCD_WRITE_TIMEOUT) and waits up to 5 s for replies it
-- then ignores; replies are shorter here because the whole call has a time budget.
local WRITE_TIMEOUT_MS = 400
local REPLY_TIMEOUT_MS = 150
local REVISION_TIMEOUT_MS = 10 -- ref: "Vendor CheckNewLcd checks after 10 ms"
local INIT_REPLY_TIMEOUT_MS = 300
local REPLY_READ_LEN = 512

-- ===========================================================================
-- command headers (ref: crypto.rs PacketBuilder)
-- ===========================================================================

-- ref: build(). Millisecond timestamp, strictly increasing: a repeated or backwards reading
-- becomes last + 1 (upstream starts at 0, so the first header carries at least 1). One clock
-- for all screens, like the daemon's single PacketBuilder (service/mod.rs).
local last_ts = 0

local function next_timestamp()
	local raw = math.floor(zrgb.clock())
	if raw <= last_ts then
		raw = last_ts + 1
	end
	last_ts = raw
	return raw
end

local function fill_plain(buf, command, params)
	buffer.writeu8(buf, 0, command)
	buffer.writeu8(buf, 2, 0x1A)
	buffer.writeu8(buf, 3, 0x6D)
	buffer.writeu32(buf, 4, next_timestamp()) -- little endian
	if params ~= nil then
		for i = 1, #params do
			buffer.writeu8(buf, 7 + i, params[i])
		end
	end
end

-- ref: build(). 504 plaintext bytes (command, 0, 0x1A 0x6D, u32 LE timestamp, params from
-- offset 8, zero padded), DES-CBC with PKCS#7 -> 512 bytes (the padding block is part of
-- the header).
local function build_legacy(command, params)
	local plain = buffer.create(504)
	fill_plain(plain, command, params)
	return zrgb.des_cbc_encrypt(DES_KEY, DES_KEY, plain)
end

-- ref: build_winusb(). 500 plaintext bytes -> 504 encrypted, placed in a 512-byte frame with
-- the trailer a1 1a at offsets 510 and 511.
local function build_winusb(command, params)
	local plain = buffer.create(500)
	fill_plain(plain, command, params)
	local enc = zrgb.des_cbc_encrypt(DES_KEY, DES_KEY, plain)
	local out = buffer.create(HEADER_SIZE)
	buffer.copy(out, 0, enc, 0, 504)
	buffer.writeu8(out, 510, 0xA1)
	buffer.writeu8(out, 511, 0x1A)
	return out
end

-- ===========================================================================
-- brightness (ref: slv3_lcd.rs slv3_brightness_lut)
-- ===========================================================================

local BRIGHTNESS_ANCHORS = { { 0, 0 }, { 25, 10 }, { 50, 30 }, { 75, 40 }, { 100, 100 } }

-- Maps 0..100 percent to the byte the firmware expects: 5 anchors, linear interpolation with
-- integer rounding exactly as upstream (num * step + span / 2) / span.
function L.brightness_lut(value)
	local v = math.max(0, math.min(100, math.floor(value + 0.5)))
	for _, a in ipairs(BRIGHTNESS_ANCHORS) do
		if a[1] == v then
			return a[2]
		end
	end
	local pos = #BRIGHTNESS_ANCHORS
	for i, a in ipairs(BRIGHTNESS_ANCHORS) do
		if a[1] > v then
			pos = i
			break
		end
	end
	local lo = BRIGHTNESS_ANCHORS[pos - 1]
	local hi = BRIGHTNESS_ANCHORS[pos]
	local span = hi[1] - lo[1]
	local step = math.max(0, hi[2] - lo[2])
	return math.min(255, lo[2] + (((v - lo[1]) * step + span // 2) // span))
end

-- ===========================================================================
-- one screen
-- ===========================================================================

-- A screen: the opened USB endpoint plus its lazy-init state.
function L.new(dev)
	return { dev = dev, initialized = false, firmware = nil }
end

-- A reply is read after every write, as upstream does. A missing reply is not an error.
local function read_reply(s, timeout_ms)
	return s.dev:read_ep(EP_IN, REPLY_READ_LEN, timeout_ms)
end

-- ref: slv3_lcd.rs send_init(): revision query, device frame rate 120, GetVer. It runs lazily
-- before the first frame or brightness command, as upstream does. Nothing in the replies is
-- needed to drive the screen, they are only logged. A failed write leaves the screen
-- uninitialised, so the next call starts over.
local function ensure_init(s, log)
	if s.initialized then
		return
	end
	-- CheckNewLcd. Reply byte 0 = 0x80 and byte 8 = 2 mean "new LCD" (only matters for the
	-- startup-image path, which is not used).
	s.dev:write_ep(EP_OUT, build_winusb(CMD_REVISION, nil), WRITE_TIMEOUT_MS)
	local rev = read_reply(s, REVISION_TIMEOUT_MS)
	if #rev >= 10 and string.byte(rev, 1) == 0x80 then
		log("revision byte " .. tostring(string.byte(rev, 9)))
	end

	s.dev:write_ep(EP_OUT, build_legacy(CMD_FRAME_RATE, { DEVICE_FPS }), WRITE_TIMEOUT_MS)
	read_reply(s, INIT_REPLY_TIMEOUT_MS)

	s.dev:write_ep(EP_OUT, build_legacy(CMD_GET_VER, nil), WRITE_TIMEOUT_MS)
	local ver = read_reply(s, INIT_REPLY_TIMEOUT_MS)
	if #ver > 8 and string.byte(ver, 1) == 0x0A then
		-- ref: text from offset 8 up to the first NUL (or at most up to offset 40), trimmed.
		local stop = math.min(#ver, 40)
		for i = 9, #ver do
			if string.byte(ver, i) == 0 then
				stop = i - 1
				break
			end
		end
		s.firmware = string.match(string.sub(ver, 9, stop), "^%s*(.-)%s*$")
		if #s.firmware > 0 then
			log("firmware " .. s.firmware)
		end
	end
	s.initialized = true
end

-- Shared by all screens: frames are sent one at a time from the device worker.
local packet = buffer.create(PACKET_SIZE)

-- ref: slv3_lcd.rs send_frame(): one write of 102400 bytes = 512-byte header (command 0x65,
-- payload size as u32 big endian at offset 8) + JPEG + zero padding, then one reply read.
function L.send_frame(s, jpeg, log)
	local n = buffer.len(jpeg)
	if n == 0 then
		error("empty frame")
	end
	if n > L.MAX_PAYLOAD then
		error("frame payload " .. n .. " exceeds LCD payload limit " .. L.MAX_PAYLOAD)
	end
	ensure_init(s, log)
	local header =
		build_legacy(CMD_PUSH_JPG, { bit32.rshift(n, 24) % 256, bit32.rshift(n, 16) % 256, bit32.rshift(n, 8) % 256, n % 256 })
	buffer.copy(packet, 0, header, 0, HEADER_SIZE)
	buffer.copy(packet, HEADER_SIZE, jpeg, 0, n)
	-- the buffer is reused, so the tail of an earlier, larger frame has to be cleared
	buffer.fill(packet, HEADER_SIZE + n, 0, PACKET_SIZE - HEADER_SIZE - n)
	s.dev:write_ep(EP_OUT, packet, WRITE_TIMEOUT_MS)
	read_reply(s, REPLY_TIMEOUT_MS)
end

-- ref: slv3_lcd.rs set_brightness(): LUT, header 0x0E (legacy DES path), one reply read.
function L.set_brightness(s, percent, log)
	ensure_init(s, log)
	s.dev:write_ep(EP_OUT, build_legacy(CMD_BRIGHTNESS, { L.brightness_lut(percent) }), WRITE_TIMEOUT_MS)
	read_reply(s, REPLY_TIMEOUT_MS)
end

return L
