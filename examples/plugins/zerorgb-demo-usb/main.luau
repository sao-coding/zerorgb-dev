-- zerorgb demo plugin for a USB pair (TX dongle + RX dongle). Invented protocol, see README.md.

local M = {}

local LEDS = 16
local rx -- companion handle, kept from init for set_fan / read_fans

function M.probe(dev, companions)
	if not companions.rx then
		return nil
	end
	return {
		name = "Demo USB Pair",
		vendor = "zerorgb",
		max_fps = 30,
		zones = {
			{
				id = "ring",
				name = "Ring",
				leds = LEDS,
				hardware_effects = {
					{ id = "hw:rainbow", name = "Rainbow", colors = 0, speed = true },
					{ id = "hw:breathing", name = "Breathing", colors = 1, speed = true },
				},
			},
		},
		fans = {
			{ id = "fan1", name = "Fan 1", rpm = true, min_percent = 20 },
		},
	}
end

function M.init(dev, companions)
	rx = companions.rx
	-- Handshake on the RX dongle: 0xA0 0x01 must be echoed with the same command byte.
	rx:write_ep(0x01, { 0xA0, 0x01 })
	local reply = rx:read_ep(0x81, 16, 200)
	if #reply < 2 or string.byte(reply, 1) ~= 0xA0 then
		error("RX dongle did not answer the handshake")
	end
end

local packet = buffer.create(2 + LEDS * 3)

function M.render(dev, frame)
	local ring = frame.ring
	if not ring then
		return
	end
	buffer.writeu8(packet, 0, 0xB0)
	buffer.writeu8(packet, 1, LEDS)
	buffer.copy(packet, 2, ring, 0, LEDS * 3)
	dev:write_ep(0x01, packet)
end

-- Hardware modes: the dongle runs these on its own, so no frames are streamed afterwards.
function M.apply_mode(dev, zone, mode)
	if mode.mode == "off" then
		dev:write_ep(0x01, { 0xC0, 0x00 })
		return true
	elseif mode.mode == "static" then
		dev:write_ep(0x01, { 0xC0, 0x01, mode.color.r, mode.color.g, mode.color.b })
		return true
	elseif mode.mode == "effect" and mode.effect == "hw:rainbow" then
		dev:write_ep(0x01, { 0xC0, 0x02, mode.params.speed })
		return true
	elseif mode.mode == "effect" and mode.effect == "hw:breathing" then
		local c = mode.params.colors[1] or { r = 255, g = 255, b = 255 }
		dev:write_ep(0x01, { 0xC0, 0x03, mode.params.speed, c.r, c.g, c.b })
		return true
	end
	return false -- software effects are rendered by the host
end

function M.set_fan(dev, channel, percent)
	rx:write_ep(0x01, { 0xD0, percent })
end

function M.read_fans(dev)
	rx:write_ep(0x01, { 0xE0 })
	local r = rx:read_ep(0x81, 16, 50)
	if #r < 3 then
		return {}
	end
	return { fan1 = string.byte(r, 2) * 256 + string.byte(r, 3) }
end

function M.shutdown(dev)
	-- Hand the ring back to the dongle's standalone rainbow.
	dev:write_ep(0x01, { 0xC0, 0x02, 50 })
end

return M
