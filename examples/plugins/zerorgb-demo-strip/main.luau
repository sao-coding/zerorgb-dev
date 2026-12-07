-- zerorgb demo plugin: drives the invented "demo strip" protocol (see README.md).

local M = {}

local DEFAULT_LEDS = 60
local LEDS_PER_REPORT = 20
local REPORT_SIZE = 64

-- Set in probe from the user's `leds` setting.
local leds_total = DEFAULT_LEDS

-- Reused every frame: one output report, zero padded to REPORT_SIZE.
local report = buffer.create(REPORT_SIZE)

-- Screen id -> index used on the wire.
local DISPLAY_INDEX = { lcd = 0, side = 1 }

function M.probe(dev, companions, settings)
	local n = settings.leds
	if type(n) ~= "number" or n < 1 or n > 120 then
		n = DEFAULT_LEDS
	end
	leds_total = math.floor(n)
	return {
		name = "Demo LED Strip",
		vendor = "zerorgb",
		max_fps = 30,
		zones = {
			{ id = "strip", name = "Strip", leds = leds_total, kind = "linear" },
		},
		fans = {
			{ id = "fan1", name = "Fan 1", rpm = true, pump = false, min_percent = 20, allow_zero = false },
		},
		-- Two invented screens so the UI can be tried without hardware.
		displays = {
			{ id = "lcd", name = "Round LCD", width = 160, height = 160, shape = "circle",
			  format = "jpeg", max_fps = 10, max_bytes = 30000, brightness = true },
			{ id = "side", name = "Side panel", width = 64, height = 192, format = "rgb565le", max_fps = 5 },
		},
		settings = {
			{ key = "leds", name = "LED count", description = "Number of LEDs on the strip.",
			  type = "int", min = 1, max = 120, default = DEFAULT_LEDS },
		},
	}
end

function M.render(dev, frame)
	local strip = frame.strip
	if not strip then
		return
	end
	for offset = 0, leds_total - 1, LEDS_PER_REPORT do
		local count = math.min(LEDS_PER_REPORT, leds_total - offset)
		buffer.fill(report, 0, 0)
		buffer.writeu8(report, 0, 0x01) -- report id
		buffer.writeu8(report, 1, offset % 256) -- offset low
		buffer.writeu8(report, 2, offset // 256) -- offset high
		buffer.writeu8(report, 3, count)
		buffer.copy(report, 4, strip, offset * 3, count * 3)
		dev:write(report)
	end
end

-- A real device would stream `image` in chunks; the virtual one only needs a summary:
-- 0x04, screen index, length (u32 big endian), crc32 (u32 big endian).
function M.display(dev, display_id, image)
	local len = buffer.len(image)
	local crc = zrgb.crc32(image)
	dev:write({
		0x04, DISPLAY_INDEX[display_id] or 0,
		bit32.band(bit32.rshift(len, 24), 0xFF), bit32.band(bit32.rshift(len, 16), 0xFF),
		bit32.band(bit32.rshift(len, 8), 0xFF), bit32.band(len, 0xFF),
		bit32.band(bit32.rshift(crc, 24), 0xFF), bit32.band(bit32.rshift(crc, 16), 0xFF),
		bit32.band(bit32.rshift(crc, 8), 0xFF), bit32.band(crc, 0xFF),
	})
end

function M.set_display_brightness(dev, display_id, percent)
	dev:write({ 0x05, DISPLAY_INDEX[display_id] or 0, percent })
end

function M.set_fan(dev, channel, percent)
	-- A plain array of integers is accepted wherever a buffer is.
	dev:send_feature({ 0x02, 0x00, percent })
end

function M.read_fans(dev)
	local r = dev:get_feature(0x03, 3)
	if buffer.len(r) < 3 then
		return {}
	end
	return { fan1 = buffer.readu8(r, 1) * 256 + buffer.readu8(r, 2) }
end

return M
