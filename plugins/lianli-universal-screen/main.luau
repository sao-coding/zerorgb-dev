--!nocheck
-- zerorgb plugin: Lian Li Universal Screen 8.8" -- one device for the 480x1920 LCD (USB 1cbe:a088,
-- the primary endpoint, this file) and its LED ring (USB 0416:8050, companion "led", led.luau).
--
-- Protocol knowledge: permissive:sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109 (MIT).
-- See NOTICE, README.md and docs/protocol.md. Wire-level behaviour that comes from that project
-- is called out with "ref:" comments (crates/lianli-devices/src/winusb/lcd/{slv3,core}.rs,
-- crypto.rs).
--
-- Scope: show JPEG frames, set brightness, clear overlay layers once at init (transparent PNG)
-- and drive the LED ring. H.264 streaming, startup-image upload, desktop-mode switching, reboot
-- and clock setting are never sent.

local M = {}

local led = require("led")
-- The ring's endpoint, or nil when the screen has no LED companion.
local led_dev = nil

local EP_OUT = 0x01
local EP_IN = 0x81

-- ref: crypto.rs DES_KEY, used as key and IV of every header.
local DES_KEY = "slv3tuzx"

-- ref: crypto.rs command bytes.
local CMD_GET_VER = 0x0A
local CMD_BRIGHTNESS = 0x0E
local CMD_FRAME_RATE = 0x0F
local CMD_GET_H264_BLOCK = 0x11
local CMD_STOP_CLOCK = 0x34
local CMD_PUSH_JPG = 0x65
local CMD_PUSH_PNG = 0x66
local CMD_QUERY_BLOCK = 0x7A
local CMD_STOP_PLAY = 0x7B

-- ref: screen.rs ScreenInfo::UNIVERSAL_SCREEN. The panel is natively 480 wide and 1920 high.
local WIDTH = 480
local HEIGHT = 1920
local MAX_FPS = 30 -- the screen allows more (ScreenInfo.max_fps = 120, meant for H.264)
local MAX_PAYLOAD = 512000
local HEADER_SIZE = 512
local DEVICE_FPS = 120 -- ref: slv3.rs SLV3_FRAME_RATE

-- ref: core.rs timeouts are 2 s for writes and replies (slv3.rs WRITE_TIMEOUT / READ_TIMEOUT);
-- replies are shorter here because the whole call has a time budget.
local WRITE_TIMEOUT_MS = 1500
local REPLY_TIMEOUT_MS = 300
local REPLY_READ_LEN = 512
local FLUSH_TIMEOUT_MS = 5 -- ref: usb.rs read_flush
local FLUSH_MAX_READS = 8
local WAKE_STEP_MS = 150 -- ref: core.rs WAKE_STEP, pause after StopPlay

-- ref: core.rs send_frame / wait_buffer: when the reply to a frame reports a buffer level above
-- 3 the driver polls QueryBlock every 50 ms until the level is 2 or lower. Upstream caps this at
-- 600 polls / 30 s; here at 8 polls (~400 ms) so a render call can never stall.
local BUSY_LEVEL = 3
local READY_LEVEL = 2
local POLL_INTERVAL_MS = 50 -- ref: core.rs WAIT_BUFFER_POLL
local MAX_BUFFER_POLLS = 8

-- ===========================================================================
-- command headers (ref: crypto.rs PacketBuilder::build_winusb)
-- ===========================================================================

-- Millisecond timestamp, strictly increasing: a repeated or backwards reading becomes last + 1
-- (upstream starts at 0, so the first header carries at least 1).
local last_ts = 0

local function next_timestamp()
	local raw = math.floor(zrgb.clock())
	if raw <= last_ts then
		raw = last_ts + 1
	end
	last_ts = raw
	return raw
end

-- 500 plaintext bytes (command, 0, 0x1A 0x6D, u32 LE timestamp, params from offset 8, zero
-- padded), DES-CBC with PKCS#7 -> 504 bytes, placed in a 512-byte frame with the trailer a1 1a
-- at offsets 510 and 511.
local function build_header(command, params)
	local plain = buffer.create(500)
	buffer.writeu8(plain, 0, command)
	buffer.writeu8(plain, 2, 0x1A)
	buffer.writeu8(plain, 3, 0x6D)
	buffer.writeu32(plain, 4, next_timestamp())
	if params ~= nil then
		for i = 1, #params do
			buffer.writeu8(plain, 7 + i, params[i])
		end
	end
	local enc = zrgb.des_cbc_encrypt(DES_KEY, DES_KEY, plain)
	local out = buffer.create(HEADER_SIZE)
	buffer.copy(out, 0, enc, 0, 504)
	buffer.writeu8(out, 510, 0xA1)
	buffer.writeu8(out, 511, 0x1A)
	return out
end

-- ===========================================================================
-- transport
-- ===========================================================================

-- ref: usb.rs read_flush: drain whatever else the device queued.
local function flush(dev)
	for _ = 1, FLUSH_MAX_READS do
		if #dev:read_ep(EP_IN, REPLY_READ_LEN, FLUSH_TIMEOUT_MS) == 0 then
			return
		end
	end
end

-- ref: core.rs exchange(): write the whole packet, read one reply, flush. A missing reply is
-- not an error, it comes back as the empty string.
local function exchange(dev, packet, reply_timeout_ms)
	dev:write_ep(EP_OUT, packet, WRITE_TIMEOUT_MS)
	local reply = dev:read_ep(EP_IN, REPLY_READ_LEN, reply_timeout_ms or REPLY_TIMEOUT_MS)
	flush(dev)
	return reply
end

-- ref: core.rs buffer_level(): reply byte 8 (the H2 AIO command bytes do not occur here).
local function buffer_level(reply)
	if #reply == 0 then
		return nil
	end
	return string.byte(reply, 9)
end

local initialized = false
local firmware = nil

-- ref: slv3.rs do_init() for a non-flex panel, which the driver runs at open:
--   stop_playback()  StopPlay, reply, flush, 150 ms pause
--   read_firmware()  GetVer
--   set_frame_rate(120)
--   query_h264_block()  (reply only matters for H.264)
--   StopClock
-- Not ported: SyncClock (the sandbox has no wall clock, and the clock is stopped right after)
-- The black-JPEG half of clear_layers() (the next frame replaces the picture anyway).
-- ref: core.rs clear_layers(): a fully transparent 480x1920 RGBA PNG pushed with command 0x66
-- removes overlay layers (clock, sensor widgets) that L-Connect leaves on the device.
-- Generated once (zlib level 9, all-zero pixels); 3653 bytes.
local CLEAR_PNG_HEX = "89504e470d0a1a0a0000000d49484452000001e000000780080600000016f084f500000e0c4944415478daedc1010d000000c2a0f74f6d0f0714000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f0664ac8000112ba886c0000000049454e44ae426082"

local function clear_overlay(dev)
	local n = #CLEAR_PNG_HEX // 2
	local packet = buffer.create(HEADER_SIZE + n)
	local header =
		build_header(CMD_PUSH_PNG, { bit32.rshift(n, 24) % 256, bit32.rshift(n, 16) % 256, bit32.rshift(n, 8) % 256, n % 256 })
	buffer.copy(packet, 0, header, 0, HEADER_SIZE)
	for i = 0, n - 1 do
		buffer.writeu8(packet, HEADER_SIZE + i, tonumber(string.sub(CLEAR_PNG_HEX, i * 2 + 1, i * 2 + 2), 16))
	end
	local ok, err = pcall(exchange, dev, packet)
	if not ok then
		zrgb.log("clearing overlay layers failed: " .. tostring(err))
	end
end

local function ensure_init(dev)
	if initialized then
		return
	end
	exchange(dev, build_header(CMD_STOP_PLAY, nil))
	zrgb.sleep(WAKE_STEP_MS)

	local ver = exchange(dev, build_header(CMD_GET_VER, nil))
	if #ver > 8 then
		local stop = math.min(#ver, 40)
		for i = 9, #ver do
			if string.byte(ver, i) == 0 then
				stop = i - 1
				break
			end
		end
		firmware = string.sub(ver, 9, stop)
		if #firmware > 0 then
			zrgb.log("LCD firmware: " .. firmware)
		end
	end

	exchange(dev, build_header(CMD_FRAME_RATE, { DEVICE_FPS }))
	exchange(dev, build_header(CMD_GET_H264_BLOCK, nil))
	exchange(dev, build_header(CMD_STOP_CLOCK, { 0 }))
	clear_overlay(dev)
	initialized = true
end

-- ref: core.rs wait_buffer(threshold = 2). Stops early when the device does not answer.
local function wait_buffer(dev)
	for _ = 1, MAX_BUFFER_POLLS do
		local level = buffer_level(exchange(dev, build_header(CMD_QUERY_BLOCK, nil)))
		if level == nil or level <= READY_LEVEL then
			return
		end
		zrgb.sleep(POLL_INTERVAL_MS)
	end
end

-- ref: core.rs send_frame(): 512-byte header (command 0x65, payload size as u32 big endian at
-- offset 8) immediately followed by the JPEG, written as one packet; then the reply is read.
local function send_frame(dev, jpeg)
	local n = buffer.len(jpeg)
	if n == 0 then
		error("empty frame")
	end
	if n > MAX_PAYLOAD then
		error("frame payload " .. n .. " exceeds LCD limit " .. MAX_PAYLOAD)
	end
	ensure_init(dev)
	local header =
		build_header(CMD_PUSH_JPG, { bit32.rshift(n, 24) % 256, bit32.rshift(n, 16) % 256, bit32.rshift(n, 8) % 256, n % 256 })
	local packet = buffer.create(HEADER_SIZE + n)
	buffer.copy(packet, 0, header, 0, HEADER_SIZE)
	buffer.copy(packet, HEADER_SIZE, jpeg, 0, n)
	local level = buffer_level(exchange(dev, packet))
	if level ~= nil and level > BUSY_LEVEL then
		wait_buffer(dev)
	end
end

-- ===========================================================================
-- module API
-- ===========================================================================

local DISPLAY_ID = "lcd"

function M.probe(dev, companions)
	led_dev = companions.led
	local zones = {}
	if led_dev ~= nil then
		table.insert(zones, { id = led.ZONE_ID, name = "燈環", leds = led.LED_COUNT, kind = "linear" })
	end
	local ident = dev.serial
	if ident == nil or ident == "" then
		ident = dev.path
	end
	return {
		name = "Lian Li Universal Screen 8.8\" " .. ident,
		vendor = "Lian Li",
		-- Upstream has no LED frame cap; every ring frame is 3 bulk packets and the host never
		-- re-sends identical frames.
		max_fps = 30,
		zones = zones,
		displays = {
			{
				id = DISPLAY_ID,
				name = "LCD",
				width = WIDTH,
				height = HEIGHT,
				shape = "rect",
				format = "jpeg",
				max_fps = MAX_FPS,
				max_bytes = MAX_PAYLOAD,
				brightness = true,
				-- The panel is mounted as a landscape bar; native frames appear turned 90 degrees
				-- counter-clockwise (verified on hardware 2026-12-06), so the host pre-rotates by 90.
				rotation = 90,
			},
		},
	}
end

-- ref: registry/WinUsbLcdDriver::open runs LcdDevice::initialize right after opening.
function M.init(dev, companions)
	led_dev = companions.led
	ensure_init(dev)
end

function M.apply_mode(dev, zone_id, mode)
	if zone_id ~= led.ZONE_ID or led_dev == nil then
		return false
	end
	return led.apply_mode(led_dev, mode)
end

function M.render(dev, frame)
	local ring = frame[led.ZONE_ID]
	if ring ~= nil and led_dev ~= nil then
		led.send_frame(led_dev, ring)
	end
end

function M.display(dev, display_id, image)
	if display_id ~= DISPLAY_ID then
		error("unknown display " .. tostring(display_id))
	end
	send_frame(dev, image)
end

-- ref: core.rs set_brightness_val(): header 0x0E with the percentage as is (no lookup table on
-- this panel), reply read and flushed.
function M.set_display_brightness(dev, display_id, percent)
	if display_id ~= DISPLAY_ID then
		error("unknown display " .. tostring(display_id))
	end
	ensure_init(dev)
	local value = math.max(0, math.min(100, math.floor(percent + 0.5)))
	exchange(dev, build_header(CMD_BRIGHTNESS, { value }))
end

-- Nothing is sent: the ring keeps its last frame and the screen keeps showing the last frame at its current brightness. Upstream's
-- own shutdown (StopPlay + brightness 0) is an explicit "turn the screen off" and is not done.
function M.shutdown(dev) end

return M
