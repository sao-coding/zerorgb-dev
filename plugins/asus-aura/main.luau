-- zerorgb plugin for ASUS Aura USB mainboard lighting controllers.
-- Implemented solely from docs/protocols/asus-aura-usb.md (clean-room). Section numbers in the
-- comments below refer to that document. See README.md for scope and policies.

local M = {}

------------------------------------------------------------------------------------------
-- Configuration
------------------------------------------------------------------------------------------

-- The device does NOT report how many LEDs are plugged into an ARGB header (spec 3.3 / 6), so
-- the user tells us: every detected header gets a host setting `argb<i>_leds` (0-based header
-- number, matching the zone id `argb<i>`) that defaults to DEFAULT_ARGB_LEDS.
local DEFAULT_ARGB_LEDS = 60
-- Spec maximum per header.
local MAX_ARGB_LEDS = 500

-- Hardware mode used on shutdown when a zone was streaming and no hardware mode was ever
-- applied to it in this session (5 = Rainbow, spec 4.1).
local FALLBACK_MODE = 5

------------------------------------------------------------------------------------------
-- Protocol constants
------------------------------------------------------------------------------------------

local REPORT_ID = 0xEC
local PACKET_LEN = 65 -- report id + 64 payload bytes
local CMD_FIRMWARE = 0x82
local CMD_CONFIG = 0xB0
local REPLY_FIRMWARE = 0x02
local REPLY_CONFIG = 0x30
local CMD_EFFECT = 0x35
local CMD_EFFECT_COLOR = 0x36
local CMD_DIRECT = 0x40
-- NOTE: the commit / save-to-flash packet (0xEC 0x3F 0x55) is deliberately never sent.

local MODE_OFF = 0
local MODE_STATIC = 1
local MODE_DIRECT = 0xFF

local DIRECT_CHANNEL_FIXED = 0x04
local DIRECT_FLAG_APPLY = 0x80
local DIRECT_FLAG_HIGH = 0x10
local DIRECT_CHUNK = 20

-- The effect colour packet has a 16-bit slot mask (spec 4.2); stay inside it.
local MAX_SLOTS = 16

-- Hardware effects (spec 4.1). `colors` = number of palette colours the mode uses (0 = the
-- device ignores the colour). Static/Off are plain modes; Music (14) is not exposed.
local HW_EFFECTS = {
	{ id = "hw:breathing", name = "Breathing", mode = 2, colors = 1 },
	{ id = "hw:flashing", name = "Flashing", mode = 3, colors = 1 },
	{ id = "hw:spectrum_cycle", name = "Spectrum Cycle", mode = 4, colors = 0 },
	{ id = "hw:rainbow", name = "Rainbow", mode = 5, colors = 0 },
	{ id = "hw:spectrum_breathing", name = "Spectrum Breathing", mode = 6, colors = 0 },
	{ id = "hw:chase_fade", name = "Chase Fade", mode = 7, colors = 1 },
	{ id = "hw:spectrum_chase_fade", name = "Spectrum Chase Fade", mode = 8, colors = 0 },
	{ id = "hw:chase", name = "Chase", mode = 9, colors = 1 },
	{ id = "hw:spectrum_chase", name = "Spectrum Chase", mode = 10, colors = 0 },
	{ id = "hw:spectrum_wave", name = "Spectrum Wave", mode = 11, colors = 0 },
	{ id = "hw:chase_rainbow_pulse", name = "Chase Rainbow Pulse", mode = 12, colors = 0 },
	{ id = "hw:random_flicker", name = "Random Flicker", mode = 13, colors = 0 },
	{ id = "hw:gentle_transition", name = "Gentle Transition", mode = 16, colors = 0 },
	{ id = "hw:wave_propagation", name = "Wave Propagation", mode = 17, colors = 0 },
	{ id = "hw:wave_propagation_pause", name = "Wave Propagation (Pause)", mode = 18, colors = 0 },
	{ id = "hw:red_pulse", name = "Red Pulse", mode = 19, colors = 0 },
}

local HW_BY_ID = {}
for _, e in ipairs(HW_EFFECTS) do
	HW_BY_ID[e.id] = e
end

------------------------------------------------------------------------------------------
-- State (one Luau VM per device, so plain upvalues are fine)
------------------------------------------------------------------------------------------

-- zone id -> {
--   leds, slot, slots, effect_channel, direct_channel,
--   direct   = true while the device is in Direct mode for this zone,
--   last     = { mode = <id>, r, g, b } of the last hardware mode applied,
-- }
local zones = {}
local zone_order = {}

local packet = buffer.create(PACKET_LEN)

------------------------------------------------------------------------------------------
-- Helpers
------------------------------------------------------------------------------------------

local function clear_packet()
	buffer.fill(packet, 0, 0)
	buffer.writeu8(packet, 0, REPORT_ID)
end

-- Write a request, then read until a reply with the expected id arrives (stale reports are
-- skipped). Returns the reply buffer or nil.
local function query(dev, cmd, reply_id)
	clear_packet()
	buffer.writeu8(packet, 1, cmd)
	dev:write(packet)
	for _ = 1, 4 do
		local r = dev:read(PACKET_LEN, 250)
		if r == nil then
			return nil
		end
		if buffer.len(r) >= 2 and buffer.readu8(r, 1) == reply_id then
			return r
		end
	end
	return nil
end

local function cstring(r, first, last)
	local out = {}
	local n = buffer.len(r)
	for i = first, math.min(last, n - 1) do
		local b = buffer.readu8(r, i)
		if b == 0 then
			break
		end
		out[#out + 1] = string.char(b)
	end
	return table.concat(out)
end

-- Effect packet (spec 4.2): channel, shutdown flag 0, mode.
local function send_effect(dev, z, mode)
	clear_packet()
	buffer.writeu8(packet, 1, CMD_EFFECT)
	buffer.writeu8(packet, 2, z.effect_channel)
	buffer.writeu8(packet, 3, 0x00)
	buffer.writeu8(packet, 4, 0x00)
	buffer.writeu8(packet, 5, mode)
	dev:write(packet)
end

-- Effect colour packet (spec 4.2): 16-bit slot mask, colour repeated for every slot of the zone.
local function send_effect_color(dev, z, r, g, b)
	local mask = 0
	clear_packet()
	buffer.writeu8(packet, 1, CMD_EFFECT_COLOR)
	for k = z.slot, z.slot + z.slots - 1 do
		mask = bit32.bor(mask, bit32.lshift(1, k))
		buffer.writeu8(packet, 5 + 3 * k, r)
		buffer.writeu8(packet, 6 + 3 * k, g)
		buffer.writeu8(packet, 7 + 3 * k, b)
	end
	buffer.writeu8(packet, 2, bit32.rshift(mask, 8))
	buffer.writeu8(packet, 3, bit32.band(mask, 0xFF))
	buffer.writeu8(packet, 4, 0x00)
	dev:write(packet)
end

local function apply_hw(dev, z, mode, r, g, b)
	if z.slot + z.slots > MAX_SLOTS then
		error("zone does not fit the 16-slot effect colour mask")
	end
	send_effect(dev, z, mode)
	send_effect_color(dev, z, r, g, b)
	z.direct = false
	z.last = { mode = mode, r = r, g = g, b = b }
end

local function color_of(c)
	if c == nil then
		return 255, 255, 255
	end
	return c.r or 0, c.g or 0, c.b or 0
end

------------------------------------------------------------------------------------------
-- Module
------------------------------------------------------------------------------------------

function M.probe(dev, _companions, settings)
	settings = settings or {}
	-- 3.1 firmware query (reply is informational; an unexpected reply yields an empty string).
	local fw = ""
	local ok, res = pcall(query, dev, CMD_FIRMWARE, REPLY_FIRMWARE)
	if not ok then
		return nil -- not an Aura interface (writes failed)
	end
	if res ~= nil then
		fw = cstring(res, 2, 17)
	end

	-- 3.2 configuration table; a missing/unknown reply means this interface is not usable.
	local cfg = query(dev, CMD_CONFIG, REPLY_CONFIG)
	if cfg == nil then
		return nil
	end
	local function t(i) -- table[i] lives at response offset 4 + i
		if 4 + i < buffer.len(cfg) then
			return buffer.readu8(cfg, 4 + i)
		end
		return 0
	end

	-- 3.3 derive channels.
	local argb = t(0x02)
	local fixed_total = t(0x1B)
	local rgb_headers = t(0x1D)
	if fixed_total < rgb_headers then
		rgb_headers = 0
	end
	local has_fixed = fixed_total > 0
	local ar32 = string.sub(fw, 1, 10) == "AULA3-AR32"

	zones = {}
	zone_order = {}
	local descr_zones = {}
	local slot = 0
	local settings_decl = {}
	local effects_decl = {}
	for _, e in ipairs(HW_EFFECTS) do
		effects_decl[#effects_decl + 1] = { id = e.id, name = e.name, colors = e.colors, speed = false }
	end

	if has_fixed then
		local z = {
			leds = fixed_total,
			slot = 0,
			slots = fixed_total, -- every fixed LED occupies one mask slot
			direct_channel = DIRECT_CHANNEL_FIXED,
			direct = false,
		}
		z.effect_channel = ar32 and argb or 0
		zones["mainboard"] = z
		zone_order[#zone_order + 1] = "mainboard"
		slot = fixed_total
		descr_zones[#descr_zones + 1] = {
			id = "mainboard",
			name = "Mainboard",
			leds = fixed_total,
			kind = "linear",
			hardware_effects = effects_decl,
		}
	end

	for i = 0, argb - 1 do
		local id = "argb" .. i
		local key = id .. "_leds"
		settings_decl[#settings_decl + 1] = {
			key = key,
			name = "ARGB Header " .. (i + 1) .. " LED count",
			description = "Number of LEDs plugged into ARGB header " .. (i + 1) .. " (the board cannot detect it).",
			type = "int",
			min = 1,
			max = MAX_ARGB_LEDS,
			default = DEFAULT_ARGB_LEDS,
		}
		local leds = settings[key]
		if type(leds) ~= "number" then
			leds = DEFAULT_ARGB_LEDS
		end
		leds = math.max(1, math.min(math.floor(leds), MAX_ARGB_LEDS))
		local z = {
			leds = leds,
			slot = slot, -- an ARGB header is exactly one slot in effect mode
			slots = 1,
			direct_channel = i,
			direct = false,
		}
		if ar32 then
			z.effect_channel = i
		elseif has_fixed then
			z.effect_channel = i + 1
		else
			z.effect_channel = i
		end
		zones[id] = z
		zone_order[#zone_order + 1] = id
		descr_zones[#descr_zones + 1] = {
			id = id,
			name = "ARGB Header " .. (i + 1),
			leds = leds,
			kind = "linear",
			hardware_effects = effects_decl,
		}
		slot = slot + 1
	end

	if #descr_zones == 0 then
		return nil
	end

	zrgb.log(string.format(
		"firmware=%q argb_headers=%d fixed_leds=%d rgb12v=%d zones=%d",
		fw, argb, fixed_total, rgb_headers, #descr_zones
	))

	return {
		name = "ASUS Aura Mainboard" .. (fw ~= "" and (" (" .. fw .. ")") or ""),
		vendor = "ASUS",
		max_fps = 30,
		zones = descr_zones,
		settings = settings_decl,
	}
end

function M.init(dev)
	-- 3.4: extra init packet, purpose unknown but documented as harmless. No reply is read.
	clear_packet()
	buffer.writeu8(packet, 1, 0x52)
	buffer.writeu8(packet, 2, 0x53)
	buffer.writeu8(packet, 3, 0x00)
	buffer.writeu8(packet, 4, 0x01)
	dev:write(packet)
end

function M.apply_mode(dev, zone_id, mode)
	local z = zones[zone_id]
	if z == nil then
		return false
	end
	if mode.mode == "off" then
		apply_hw(dev, z, MODE_OFF, 0, 0, 0)
		return true
	elseif mode.mode == "static" then
		local r, g, b = color_of(mode.color)
		apply_hw(dev, z, MODE_STATIC, r, g, b)
		return true
	elseif mode.mode == "effect" then
		local e = HW_BY_ID[mode.effect]
		if e == nil then
			return false -- software effect: the host renders it through render()
		end
		local r, g, b = 0, 0, 0 -- modes without a colour ignore it; send black as per spec
		if e.colors > 0 then
			local colors = mode.params and mode.params.colors
			r, g, b = color_of(colors and colors[1])
		end
		apply_hw(dev, z, e.mode, r, g, b)
		return true
	end
	return false
end

-- Direct mode (spec 5): enable once, then stream chunks of up to 20 LEDs.
local function render_zone(dev, z, colors)
	if not z.direct then
		send_effect(dev, z, MODE_DIRECT)
		z.direct = true
	end
	local n = z.leds
	for start = 0, n - 1, DIRECT_CHUNK do
		local count = math.min(DIRECT_CHUNK, n - start)
		local cmd = z.direct_channel
		local low = start
		if start + count >= n then
			cmd = bit32.bor(cmd, DIRECT_FLAG_APPLY)
		end
		if start >= 256 then
			cmd = bit32.bor(cmd, DIRECT_FLAG_HIGH)
			low = start - 256
		end
		clear_packet()
		buffer.writeu8(packet, 1, CMD_DIRECT)
		buffer.writeu8(packet, 2, cmd)
		buffer.writeu8(packet, 3, low)
		buffer.writeu8(packet, 4, count)
		buffer.copy(packet, 5, colors, start * 3, count * 3)
		dev:write(packet)
	end
end

function M.render(dev, frame)
	for _, id in ipairs(zone_order) do
		local colors = frame[id]
		if colors then
			render_zone(dev, zones[id], colors)
		end
	end
end

-- Spec 6: a device left in Direct mode freezes on the last frame. Hand streaming zones back to
-- their last hardware mode (or FALLBACK_MODE). Nothing is committed to flash.
function M.shutdown(dev)
	for _, id in ipairs(zone_order) do
		local z = zones[id]
		if z.direct then
			local l = z.last or { mode = FALLBACK_MODE, r = 0, g = 0, b = 0 }
			apply_hw(dev, z, l.mode, l.r, l.g, l.b)
		end
	end
end

return M
