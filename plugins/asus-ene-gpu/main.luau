--!strict
-- ASUS GPU lighting: ENE RGB controller behind the NVIDIA GPU I2C bus.
-- Written only from docs/protocols/ene-smbus-gpu.md (section numbers below refer to it).
--
-- The host binds `dev` to the manifest's bus + slave (port 1, 0x67) and only lists GPUs whose
-- four PCI ids match exactly (spec 3.1). Everything else is enforced here:
--   * probe is read-only apart from the ENE address-select writes it needs (spec 3.2);
--   * any failed gate or failed read declines the device (no writes at all);
--   * every register write goes through `ene_write`, which only accepts the minimal safe
--     write set of spec 6 and never writes 0xAA (save to flash) or 0x80F8 / 0x80F9.

local M = {}

-- ENE command bytes (spec 4.1)
local CMD_SELECT = 0x00
local CMD_WRITE = 0x01
local CMD_BLOCK = 0x03
local CMD_READ = 0x81

-- ENE registers (spec 4.2)
local REG_VERSION = 0x1000
local REG_VENDOR = 0x1030
local REG_CONFIG = 0x1C00
local REG_DIRECT = 0x8020
local REG_MODE = 0x8021
local REG_SPEED = 0x8022
local REG_DIRECTION = 0x8023
local REG_COMMIT = 0x80A0
local REG_DIRECT_COLORS = 0x8100
local REG_EFFECT_COLORS = 0x8160
local MAX_LEDS = 10 -- v2 colour area: 30 bytes

local COMMIT_APPLY = 0x01 -- never 0xAA (save to flash, spec 6)

-- Known GPU version strings (spec 4.5): all v2 layout, LED count at config offset 0x03.
local KNOWN_VERSIONS = {
	["AUMA0-E6K5-0107"] = true,
	["AUMA0-E6K5-1107"] = true,
	["AUMA0-E6K5-1110"] = true,
	["AUMA0-E6K5-1111"] = true,
	["AUMA0-E6K5-0008"] = true,
	["AUMA0-E6K5-1113"] = true,
	["AUMA0-E6K5-1114"] = true,
}

-- Hardware modes (spec 5.1). colors: palette entries the effect uses; dir: honours direction.
local HW = {
	{ id = "hw:breathing", name = "Breathing", mode = 2, colors = 1, speed = true },
	{ id = "hw:breathing_random", name = "Breathing (random colours)", mode = 6, colors = 0, speed = true },
	{ id = "hw:flashing", name = "Flashing", mode = 3, colors = 1, speed = true },
	{ id = "hw:spectrum", name = "Spectrum cycle", mode = 4, colors = 0, speed = true },
	{ id = "hw:rainbow", name = "Rainbow", mode = 5, colors = 0, speed = true, dir = true },
	{ id = "hw:chase_fade", name = "Chase fade", mode = 7, colors = 1, speed = true, dir = true },
	{ id = "hw:chase_fade_random", name = "Chase fade (random colours)", mode = 8, colors = 0, speed = true, dir = true },
	{ id = "hw:chase", name = "Chase", mode = 9, colors = 1, speed = true, dir = true },
	{ id = "hw:chase_random", name = "Chase (random colours)", mode = 10, colors = 0, speed = true, dir = true },
	{ id = "hw:random_flicker", name = "Random flicker", mode = 13, colors = 0, speed = true },
}
local HW_BY_ID: { [string]: any } = {}
for _, e in HW do
	HW_BY_ID[e.id] = e
end

-- Writable ENE ranges: start, length (spec 6 "minimal safe write set").
local WRITABLE = {
	{ REG_DIRECT, 4 }, -- 0x8020 direct flag, 0x8021 mode, 0x8022 speed, 0x8023 direction
	{ REG_COMMIT, 1 },
	{ REG_DIRECT_COLORS, 30 },
	{ REG_EFFECT_COLORS, 30 },
}

local function writable(addr: number, len: number): boolean
	for _, r in WRITABLE do
		if addr >= r[1] and addr + len <= r[1] + r[2] then
			return true
		end
	end
	return false
end

-- ---- ENE register access (spec 4.1) -------------------------------------------------------

local function ene_select(dev, addr: number)
	-- write-word to command 0x00, byte-swapped: ENE high byte goes first on the wire
	dev:i2c_write(CMD_SELECT, { bit32.rshift(addr, 8), bit32.band(addr, 0xFF) })
end

local function read_byte(dev, addr: number): number
	ene_select(dev, addr)
	return buffer.readu8(dev:i2c_read(CMD_READ, 1), 0)
end

local function read_bytes(dev, addr: number, len: number): { number }
	local out = table.create(len)
	for i = 0, len - 1 do
		out[i + 1] = read_byte(dev, addr + i)
	end
	return out
end

local function ene_write(dev, addr: number, bytes: { number })
	local len = #bytes
	assert(len >= 1 and len <= 3, "ENE write: 1..3 bytes per block")
	if not writable(addr, len) then
		error(string.format("refusing ENE write to 0x%04X (+%d): outside the safe write set", addr, len))
	end
	if addr == REG_COMMIT and bytes[1] ~= COMMIT_APPLY then
		error("refusing commit value other than 0x01")
	end
	ene_select(dev, addr)
	if len == 1 then
		dev:i2c_write(CMD_WRITE, bytes)
		return
	end
	local block = { len }
	for _, b in bytes do
		table.insert(block, b)
	end
	local ok = pcall(function()
		dev:i2c_write(CMD_BLOCK, block)
	end)
	if not ok then
		-- spec 4.1 fallback: single-byte writes, the device auto-increments the address
		ene_select(dev, addr)
		for _, b in bytes do
			dev:i2c_write(CMD_WRITE, { b })
		end
	end
end

local function bytes_to_text(t: { number }): string
	local chars = {}
	for _, b in t do
		if b == 0 then
			break
		end
		table.insert(chars, string.char(b))
	end
	return table.concat(chars)
end

-- ---- state --------------------------------------------------------------------------------

local leds = 0
local direct = false -- controller currently in direct mode
local last: { number } = {} -- last direct colours written, 3 per LED in R,G,B order

local function set_direct(dev, on: boolean)
	ene_write(dev, REG_DIRECT, { if on then 1 else 0 })
	ene_write(dev, REG_COMMIT, { COMMIT_APPLY })
	direct = on
	last = {}
end

local function clamp8(v: number): number
	return math.clamp(math.floor(v + 0.5), 0, 255)
end

-- ---- module -------------------------------------------------------------------------------

function M.probe(dev, _companions, _settings)
	-- 1. presence: bare read-byte, fallback read-byte-data command 0x00
	if not pcall(function()
		dev:i2c_read(nil, 1)
	end) and not pcall(function()
		dev:i2c_read(0x00, 1)
	end) then
		zrgb.log("no device answers at 0x67")
		return nil
	end
	-- 2. signature: direct commands 0xA0..0xAF return 0x00..0x0F
	for i = 0, 15 do
		local v = buffer.readu8(dev:i2c_read(0xA0 + i, 1), 0)
		if v ~= i then
			zrgb.log(string.format("not an ENE controller (0x%02X returned 0x%02X)", 0xA0 + i, v))
			return nil
		end
	end
	-- 3. vendor exclusion (DRAM part)
	if string.sub(bytes_to_text(read_bytes(dev, REG_VENDOR, 16)), 1, 6) == "Micron" then
		zrgb.log("Micron DRAM controller, skipping")
		return nil
	end
	-- 4. version string (byte 15 forced to NUL)
	local raw = read_bytes(dev, REG_VERSION, 16)
	raw[16] = 0
	local version = bytes_to_text(raw)
	zrgb.log("ENE version " .. version)
	if not KNOWN_VERSIONS[version] then
		zrgb.log("unknown ENE version string, not touching the controller")
		return nil
	end
	-- 5. configuration table; GPU LED count at offset 0x03 (spec 4.4)
	local cfg = read_bytes(dev, REG_CONFIG, 64)
	local hexes = {}
	for _, b in cfg do
		table.insert(hexes, string.format("%02x", b))
	end
	zrgb.log("ENE config " .. table.concat(hexes))
	leds = cfg[0x03 + 1]
	if leds < 1 or leds > MAX_LEDS then
		zrgb.log(string.format("implausible LED count %d, not touching the controller", leds))
		return nil
	end

	local effects = {}
	for _, e in HW do
		table.insert(effects, { id = e.id, name = e.name, colors = e.colors, speed = e.speed })
	end
	return {
		name = "ASUS GPU (" .. version .. ")",
		vendor = "ASUS",
		max_fps = 20, -- 2 NvAPI transactions per changed LED (spec 5.3); conservative
		zones = {
			{ id = "gpu", name = "GPU", leds = leds, kind = "linear", hardware_effects = effects },
		},
	}
end

-- Write a hardware mode (spec 5.2). `colors` has `leds` entries of {r,g,b}.
local function apply_hw(dev, mode: number, speed: number, direction: number, colors: { any }?)
	if colors then
		for n = 0, leds - 1 do
			local c = colors[n + 1]
			ene_write(dev, REG_EFFECT_COLORS + 3 * n, { c.r, c.b, c.g }) -- wire order R, B, G
		end
		ene_write(dev, REG_COMMIT, { COMMIT_APPLY })
	end
	ene_write(dev, REG_MODE, { mode })
	ene_write(dev, REG_SPEED, { speed })
	ene_write(dev, REG_DIRECTION, { direction })
	ene_write(dev, REG_COMMIT, { COMMIT_APPLY })
	set_direct(dev, false)
end

local function scaled(c, brightness: number)
	local k = math.clamp(brightness, 0, 100) / 100
	return { r = clamp8(c.r * k), g = clamp8(c.g * k), b = clamp8(c.b * k) }
end

-- 0..100 (host) -> 4 (slowest) .. 0 (fastest)
local function ene_speed(speed: number?): number
	local s = math.clamp(speed or 50, 0, 100)
	return 4 - math.min(4, math.floor(s / 20))
end

function M.apply_mode(dev, _zone: string, mode): boolean
	if mode.mode == "off" then
		apply_hw(dev, 0, 0, 0, nil)
		return true
	elseif mode.mode == "static" then
		local list = table.create(leds, mode.color)
		apply_hw(dev, 1, 0, 0, list)
		return true
	elseif mode.mode == "effect" then
		local e = HW_BY_ID[mode.effect]
		if not e then
			return false -- software effect: rendered through direct mode
		end
		local p = mode.params or {}
		local colors = nil
		if e.colors > 0 then
			local palette = p.colors or {}
			if #palette == 0 then
				palette = { { r = 255, g = 0, b = 0 } }
			end
			colors = table.create(leds)
			for n = 1, leds do
				colors[n] = scaled(palette[((n - 1) % #palette) + 1], p.brightness or 100)
			end
		end
		local direction = if e.dir and p.reverse then 1 else 0
		apply_hw(dev, e.mode, if e.speed then ene_speed(p.speed) else 0, direction, colors)
		return true
	end
	return false
end

function M.render(dev, frame)
	local buf = frame.gpu
	if not buf then
		return
	end
	if not direct then
		set_direct(dev, true)
	end
	for n = 0, leds - 1 do
		local r = buffer.readu8(buf, 3 * n)
		local g = buffer.readu8(buf, 3 * n + 1)
		local b = buffer.readu8(buf, 3 * n + 2)
		local i = 3 * n
		if last[i + 1] ~= r or last[i + 2] ~= g or last[i + 3] ~= b then
			ene_write(dev, REG_DIRECT_COLORS + 3 * n, { r, b, g }) -- wire order R, B, G
			last[i + 1], last[i + 2], last[i + 3] = r, g, b
		end
	end
end

function M.shutdown(dev)
	-- Leave direct mode so the last hardware mode keeps running without the host.
	if direct then
		pcall(set_direct, dev, false)
	end
end

return M
