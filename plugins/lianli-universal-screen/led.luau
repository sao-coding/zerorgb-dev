--!nocheck
-- LED ring of the Lian Li Universal Screen 8.8" (USB 0416:8050), used as the "led" companion.
--
-- Protocol knowledge: permissive:sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109 (MIT).
-- Everything below comes from crates/lianli-devices/src/winusb/led.rs of that project
-- ("ref: led.rs").
--
-- The device has no built-in effects: it shows whatever per-LED frame was streamed last, and
-- keeps it when nothing more is sent (verified on hardware 2026-12-06).

local M = {}

local EP_OUT = 0x01

-- ref: led.rs. LED count is hard coded upstream (WinUsbLedDriver::open passes 60).
local LED_COUNT = 60
local LEDS_PER_CHUNK = 20 -- ref: led.rs LEDS_PER_CHUNK
local PACKET_SIZE = 64 -- ref: led.rs PACKET_SIZE
local CMD_SET_LEDS = 0x11 -- ref: led.rs CMD_SET_LEDS
local CHUNKS = (LED_COUNT + LEDS_PER_CHUNK - 1) // LEDS_PER_CHUNK

M.ZONE_ID = "ring"
M.LED_COUNT = LED_COUNT

-- One reusable packet; `write_ep` copies the bytes before it returns.
local packet = buffer.create(PACKET_SIZE)

-- ref: led.rs send_frame. One frame is CHUNKS packets:
--   [0] = 0x11, [1] = index of the first LED of the chunk, [2..3] = 0, [4..63] = 20 x RGB.
-- `frame` is a buffer of 3 * LED_COUNT RGB bytes. A short last chunk is zero padded (the
-- constants give exact multiples of 20, so this only matters if LED_COUNT is changed).
local function send_frame(dev, frame)
	for chunk = 0, CHUNKS - 1 do
		local first = chunk * LEDS_PER_CHUNK
		local count = math.min(LEDS_PER_CHUNK, LED_COUNT - first)
		buffer.fill(packet, 0, 0, PACKET_SIZE)
		buffer.writeu8(packet, 0, CMD_SET_LEDS)
		buffer.writeu8(packet, 1, first)
		buffer.copy(packet, 4, frame, first * 3, count * 3)
		dev:write_ep(EP_OUT, packet)
	end
end

local solid = buffer.create(LED_COUNT * 3)

local function send_solid(dev, r, g, b)
	for i = 0, LED_COUNT - 1 do
		buffer.writeu8(solid, i * 3, r)
		buffer.writeu8(solid, i * 3 + 1, g)
		buffer.writeu8(solid, i * 3 + 2, b)
	end
	send_frame(dev, solid)
end

-- ref: led.rs set_zone_effect: Off sends a black frame, a static mode its colour as a solid
-- frame. Anything else returns false so the host streams it through `render`.
function M.apply_mode(dev, mode)
	if mode.mode == "off" then
		send_solid(dev, 0, 0, 0)
		return true
	elseif mode.mode == "static" then
		local c = mode.color
		send_solid(dev, c.r, c.g, c.b)
		return true
	end
	return false
end

M.send_frame = send_frame

return M
