--!nocheck
-- zerorgb plugin module: Lian Li wireless hardware effects (the L-Connect "TL" effect set).
-- Pure renderers, no device I/O. Loaded by main.luau with `require("effects")`.
--
-- Provenance (see NOTICE):
--  * TL renderers (rainbow, rainbow_morph, static, breathing, meteor, runway, twinkle,
--    color_cycle, cover_cycle, wave, meteor_shower, ripple), the palette preparation, the
--    top/bottom composition and the speed -> interval rule are ported from
--    sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109 (MIT),
--    crates/lianli-media/src/rgb/tl/*.rs, rgb/color.rs and rgb/effects/chase.rs. Those
--    renderers are verified against L-Connect upstream; this port is checked bit for bit
--    against upstream's own hash fixtures (crates/zerorgb-plugin-host/tests/lianli_effects.rs).
--    "ref:" comments name the upstream file. Rust f32 arithmetic is reproduced with `f32()`.
--  * disco, blow_up, heartbeat, warning, ocean and echo are ported from the asus-hub project
--    (usb9_lcd/lianli/wireless.py `_extra_tlv2_effect_frame` and helpers, effect catalog
--    usb9_lcd/lianli/effects.py), used with the author's permission. Python semantics
--    (banker's rounding, floored float modulo) are reproduced by `pyround` / `pymod`.
--
-- API:
--   effects.list                 ordered catalog: { id, key, name, color_count, uses_speed,
--                                uses_direction, default_colors = { {r,g,b}, ... } }
--   effects.by_key[key]          catalog entry
--   effects.render(key, opts)    opts = { fans = 1..4, speed = 0..100, brightness = 0..100,
--                                colors = { {r,g,b}, ... } (empty/nil = defaults), reverse }
--                                -> { data = buffer (frames x leds x RGB), frames, leds,
--                                     interval_hundredths, interval_ms }
--   `leds` is always fans * 26 (TL layout: LED 0..12 one side of a fan, 13..25 the other).
--   interval_hundredths is in hundredths of the 0.625 ms RF tick, as the upload header wants.

local E = {}

local LEDS_PER_FAN = 26
local SIDE = 13
local BLACK = { 0, 0, 0 }

-- ===========================================================================
-- helpers
-- ===========================================================================

-- Round a double to the nearest IEEE single (Rust `f32` arithmetic: every f32 operation is
-- the exact result rounded once, which equals computing in double and rounding to single).
local F32 = buffer.create(4)
local function f32(x)
	buffer.writef32(F32, 0, x)
	return buffer.readf32(F32, 0)
end

local function trunc(x) -- Rust `as i32` / `as usize` for in-range values
	if x >= 0 then
		return math.floor(x)
	end
	return math.ceil(x)
end

local function new_frame(leds)
	return buffer.create(leds * 3)
end

local function put(frame, led, c)
	local o = led * 3
	buffer.writeu8(frame, o, c[1])
	buffer.writeu8(frame, o + 1, c[2])
	buffer.writeu8(frame, o + 2, c[3])
end

local function copy_frame(f)
	local n = buffer.create(buffer.len(f))
	buffer.copy(n, 0, f)
	return n
end

-- ref: rgb/color.rs scale: (channel * factor) >> 8
local function scale8(c, factor)
	return { (c[1] * factor) // 256, (c[2] * factor) // 256, (c[3] * factor) // 256 }
end

local BRIGHT = { 0, 64, 128, 192, 255 } -- index: TL brightness 0..4 + 1

local function bright(level)
	return BRIGHT[math.min(level, 4) + 1]
end

-- ===========================================================================
-- TL engine (ref: tl/engine.rs)
-- ===========================================================================

-- LED coordinates of one fan, flat (x, y) pairs.
local LED_POINTS = {
	0, 63, 13, 46, 27, 29, 44, 17, 61, 7, 77, 0, 94, 0, 111, 0, 127, 7, 144, 17, 161, 29, 173, 46,
	187, 63, 0, 99, 13, 116, 27, 133, 44, 146, 61, 156, 77, 166, 94, 166, 111, 166, 127, 156, 144,
	146, 161, 133, 173, 116, 187, 99,
}

local function update_bounds(m)
	local min_x, max_x, min_y, max_y = math.huge, -math.huge, math.huge, -math.huge
	for i = 1, m.n do
		local x, y = m.xs[i], m.ys[i]
		if x < min_x then
			min_x = x
		end
		if x > max_x then
			max_x = x
		end
		if y < min_y then
			min_y = y
		end
		if y > max_y then
			max_y = y
		end
	end
	m.min_x, m.max_x, m.max_y = min_x, max_x, max_y
	m.center_x = (max_x - min_x) // 2
	m.center_y = (max_y - min_y) // 2
end

local function matrix_new(fans)
	local xs, ys = {}, {}
	for fan = 0, fans - 1 do
		for i = 0, LEDS_PER_FAN - 1 do
			table.insert(xs, LED_POINTS[2 * i + 1] + fan * 203)
			table.insert(ys, LED_POINTS[2 * i + 2])
		end
	end
	local m = { xs = xs, ys = ys, n = fans * LEDS_PER_FAN }
	update_bounds(m)
	return m
end

local function flip_fan_y(m, fan, max_y)
	for i = fan * LEDS_PER_FAN + 1, (fan + 1) * LEDS_PER_FAN do
		m.ys[i] = max_y - m.ys[i]
	end
end

local function fold_lower_half(m, max_x, center_y)
	for i = 1, m.n do
		if m.ys[i] > center_y then
			m.xs[i] = max_x + (max_x - m.xs[i]) + 10
		end
	end
end

-- ref: Matrix::transform_wave
local function transform_wave(m, fans, ccw)
	local omx, omy, ocy = m.max_x, m.max_y, m.center_y
	if ccw then
		for i = 1, m.n do
			m.xs[i] = omx - m.xs[i]
		end
		local even = fans % 2 == 0
		for fan = 0, fans - 1 do
			if if even then fan % 2 == 0 else fan % 2 ~= 0 then
				flip_fan_y(m, fan, omy)
			end
		end
	else
		for fan = 0, fans - 1 do
			if fan % 2 ~= 0 then
				flip_fan_y(m, fan, omy)
			end
		end
	end
	fold_lower_half(m, omx, ocy)
	update_bounds(m)
end

-- ref: Matrix::transform_cover
local function transform_cover(m, ccw)
	local omx, ocy = m.max_x, m.center_y
	if ccw then
		for i = 1, m.n do
			m.xs[i] = omx - m.xs[i]
		end
	end
	fold_lower_half(m, omx, ocy)
	update_bounds(m)
end

-- ref: engine.rs scaled_colors
local function scaled_colors(effect)
	local f = BRIGHT[effect.brightness + 1]
	local out = {}
	for i, c in ipairs(effect.colors) do
		out[i] = scale8(c, f)
	end
	return out
end

-- ref: engine.rs gradient (f32 interpolation, truncation toward zero). 1-based result.
local function gradient(s, e, steps)
	local out = {}
	for step = 0, steps do
		local t = f32(step / steps)
		local c = {}
		for ch = 1, 3 do
			local delta = e[ch] - s[ch]
			c[ch] = (s[ch] + trunc(f32(delta * t))) % 256
		end
		out[step + 1] = c
	end
	return out
end

-- ref: engine.rs select_side: keep one side (13 LEDs per fan) of a full frame.
local function select_side(frame, fans, bottom)
	local out = new_frame(fans * LEDS_PER_FAN)
	local off = if bottom then SIDE else 0
	for fan = 0, fans - 1 do
		local start = (fan * LEDS_PER_FAN + off) * 3
		buffer.copy(out, start, frame, start, SIDE * 3)
	end
	return out
end

-- ref: engine.rs place_side_track: a fans*13 LED track onto one side of every fan.
local function place_side_track(track, fans, bottom)
	local out = new_frame(fans * LEDS_PER_FAN)
	local off = if bottom then SIDE else 0
	for fan = 0, fans - 1 do
		buffer.copy(out, (fan * LEDS_PER_FAN + off) * 3, track, fan * SIDE * 3, SIDE * 3)
	end
	return out
end

-- ===========================================================================
-- TL palette (ref: tl/palette.rs, rgb/color.rs limit_current)
-- ===========================================================================

local function limit_current(c, limit)
	local r, g, b = c[1], c[2], c[3]
	while r + g + b > limit do
		r, g, b = math.floor(r * 0.95), math.floor(g * 0.95), math.floor(b * 0.95)
	end
	return { r, g, b }
end

-- Modes whose unfilled slots keep side-specific defaults.
local PADDED = { static = true, breathing = true, runway = true, meteor = true, color_cycle = true, twinkle = true }

local function prepare(effect, bottom)
	local colors = {}
	local any = false
	for i, c in ipairs(effect.colors) do
		colors[i] = limit_current(c, 600)
		if colors[i][1] ~= 0 or colors[i][2] ~= 0 or colors[i][3] ~= 0 then
			any = true
		end
	end
	if PADDED[effect.mode] then
		local palette = if bottom
			then { { 255, 0, 0 }, { 0, 255, 0 }, { 0, 0, 255 }, { 255, 255, 0 } }
			else { { 255, 0, 0 }, { 0, 0, 255 }, { 0, 255, 0 }, { 255, 255, 0 } }
		if any then
			for i = 1, math.min(#colors, 4) do
				palette[i] = colors[i]
			end
		end
		colors = palette
	end
	return { mode = effect.mode, colors = colors, brightness = effect.brightness, ccw = effect.ccw }
end

-- ===========================================================================
-- TL renderers. Each returns a list of frames (buffers of fans*26 LEDs) for one side.
-- `effect` = { colors = { {r,g,b}, ... }, brightness = 0..4, ccw = bool }
-- ===========================================================================

local TL = {}

-- ref: tl/solid.rs
function TL.solid(effect, fans, bottom)
	local f = bright(effect.brightness)
	local out = new_frame(fans * LEDS_PER_FAN)
	local off = if bottom then SIDE else 0
	for fan = 0, fans - 1 do
		local c = scale8(effect.colors[fan + 1] or BLACK, f)
		for i = 0, SIDE - 1 do
			put(out, fan * LEDS_PER_FAN + off + i, c)
		end
	end
	local frames = {}
	for i = 1, 30 do
		frames[i] = copy_frame(out)
	end
	return frames
end

-- Rainbow color tables per fan count, flat RGB triples (ref: tl/rainbow.rs TABLES).
local RAINBOW_TABLES = {
	{
		255, 0, 0, 204, 51, 0, 153, 102, 0, 102, 153, 0, 51, 204, 0, 0, 255, 0, 0, 204, 51, 0, 153,
		102, 0, 102, 153, 0, 51, 204, 0, 0, 255, 51, 0, 204, 102, 0, 153, 153, 0, 102, 204, 0, 51,
	},
	{
		255, 0, 0, 226, 23, 0, 197, 52, 0, 168, 81, 0, 139, 110, 0, 110, 139, 0, 81, 168, 0, 52, 197,
		0, 23, 226, 0, 0, 255, 0, 0, 226, 23, 0, 197, 52, 0, 168, 81, 0, 139, 110, 0, 110, 139, 0, 81,
		168, 0, 52, 197, 0, 23, 226, 0, 0, 255, 23, 0, 226, 52, 0, 197, 81, 0, 168, 110, 0, 139, 139,
		0, 110, 168, 0, 81, 197, 0, 52, 226, 0, 23,
	},
	{
		255, 0, 0, 235, 15, 0, 215, 35, 0, 195, 55, 0, 175, 75, 0, 155, 95, 0, 135, 115, 0, 115, 135,
		0, 95, 155, 0, 75, 175, 0, 55, 195, 0, 35, 215, 0, 15, 235, 0, 0, 255, 0, 0, 235, 15, 0, 215,
		35, 0, 195, 55, 0, 175, 75, 0, 155, 95, 0, 135, 115, 0, 115, 135, 0, 95, 155, 0, 75, 175, 0,
		55, 195, 0, 35, 215, 0, 15, 235, 0, 0, 255, 15, 0, 235, 35, 0, 215, 55, 0, 195, 75, 0, 175, 95,
		0, 155, 115, 0, 135, 135, 0, 115, 155, 0, 95, 175, 0, 75, 195, 0, 55, 215, 0, 35, 235, 0, 15,
	},
	{
		255, 0, 0, 241, 17, 0, 227, 31, 0, 213, 45, 0, 199, 59, 0, 185, 73, 0, 171, 87, 0, 157, 101, 0,
		143, 115, 0, 129, 129, 0, 115, 143, 0, 101, 157, 0, 87, 171, 0, 73, 185, 0, 59, 199, 0, 45,
		213, 0, 31, 227, 0, 17, 241, 0, 0, 255, 0, 0, 241, 17, 0, 227, 31, 0, 213, 45, 0, 199, 59, 0,
		185, 73, 0, 171, 87, 0, 157, 101, 0, 143, 115, 0, 129, 129, 0, 115, 143, 0, 101, 157, 0, 87,
		171, 0, 73, 185, 0, 59, 199, 0, 45, 213, 0, 31, 227, 0, 17, 241, 0, 0, 255, 17, 0, 241, 31, 0,
		227, 45, 0, 213, 59, 0, 199, 73, 0, 185, 87, 0, 171, 101, 0, 157, 115, 0, 143, 129, 0, 129,
		143, 0, 115, 157, 0, 101, 171, 0, 87, 185, 0, 73, 199, 0, 59, 213, 0, 45, 227, 0, 31, 241, 0,
		17,
	},
}

-- ref: tl/twinkle.rs. COLOR_INDEX is indexed by LED (0-based, +1 in Luau).
local TWINKLE_COLOR_INDEX = {
	1, 0, 2, 3, 1, 2, 1, 0, 2, 3, 0, 3, 1, 0, 1, 2, 0, 2, 1, 0, 3, 1, 3, 0, 1, 0, 2, 0, 1, 3, 1, 2,
	3, 1, 2, 1, 0, 2, 1, 2, 0, 2, 0, 1, 3, 0, 2, 3, 1, 0, 1, 2, 3, 0, 1, 2, 1, 3, 0, 3, 2, 1, 0, 3,
	0, 2, 1, 0, 3, 0, 1, 2, 0, 3, 2, 1, 0, 1, 2, 3, 0, 1, 2, 1, 3, 2, 1, 0, 1, 3, 2, 0, 2, 1, 0, 1,
	3, 2, 1, 0, 2, 3, 0, 1,
}
local TWINKLE_PULSE = {
	5, 30, 55, 80, 105, 130, 160, 190, 220, 255, 220, 190, 160, 130, 105, 80, 55, 30, 5,
}
-- (led, start frame) pairs, flat
local TWINKLE_PULSE_STARTS = {
	0, 54, 0, 129, 1, 14, 1, 91, 1, 176, 2, 115, 3, 64, 3, 155, 4, -3, 4, 197, 6, 48, 7, 4, 7, 84,
	8, 121, 10, 160, 11, 11, 11, 109, 12, 55, 13, -9, 13, 134, 13, 191, 14, 32, 17, 154, 19, 66, 20,
	29, 20, 94, 21, 0, 22, 116, 23, 54, 23, 179, 24, 84, 25, 21, 25, 131, 26, -4, 26, 196, 27, 40,
	29, 150, 30, 3, 31, 57, 31, 167, 32, 102, 33, 79, 36, -6, 36, 194, 37, 84, 38, 130, 39, 45, 40,
	14, 42, 122, 43, -10, 43, 63, 43, 192, 44, 157, 45, 9, 46, 104, 47, 77, 49, 175, 50, 48, 50,
	147, 51, 24, 53, 6, 54, 120, 55, 67, 56, 43, 57, -6, 57, 194, 59, 163, 60, 89, 62, 148, 63, 27,
	63, 122, 64, 49, 65, 7, 67, 67, 68, 99, 68, 180, 69, 35, 70, 0, 71, 138, 72, 73, 73, 169, 76,
	21, 76, 126, 77, 47, 78, 4, 78, 84, 81, 142, 82, -7, 82, 195, 83, 53, 84, 30, 84, 129, 84, 176,
	86, 80, 90, 101, 91, 148, 93, 31, 94, 61, 95, 0, 96, 43, 96, 116, 97, 82, 99, 178, 100, 23, 100,
	56, 101, 3, 101, 136,
}
local TWINKLE_SINGLE_SPARKS = { 9, 64, 48, 0, 70, 107 }

-- ref: tl/rainbow.rs
function TL.rainbow(effect, fans, bottom)
	local tbl = RAINBOW_TABLES[fans]
	local tlen = #tbl // 3
	local f = bright(effect.brightness)
	local off = if bottom then SIDE else 0
	local len = fans * SIDE
	local frames = {}
	for shift = 0, len - 1 do
		local out = new_frame(fans * LEDS_PER_FAN)
		for fan = 0, fans - 1 do
			for i = 0, SIDE - 1 do
				local position = fan * SIDE + i
				local source = if effect.ccw then position else len - position - 1
				local t = ((shift + source) % tlen) * 3
				put(out, fan * LEDS_PER_FAN + off + i, scale8({ tbl[t + 1], tbl[t + 2], tbl[t + 3] }, f))
			end
		end
		frames[shift + 1] = out
	end
	return frames
end

-- ref: tl/morph.rs (127 frames: every other step of a 255-step hue walk)
function TL.morph(effect, fans, bottom)
	local f = bright(effect.brightness)
	local leds = fans * LEDS_PER_FAN
	local r, g, b = 255, 0, 0
	local frames = {}
	for i = 0, 254 do
		if i % 2 == 0 and i < 254 then
			local c = scale8({ r, g, b }, f)
			local out = new_frame(leds)
			for fan = 0, fans - 1 do
				local start = fan * LEDS_PER_FAN + (if bottom then SIDE else 0)
				for led = start, start + SIDE - 1 do
					put(out, led, c)
				end
			end
			table.insert(frames, out)
		end
		if i < 85 then
			r -= 3
			g += 3
		elseif i < 170 then
			g -= 3
			b += 3
		else
			r += 3
			b -= 3
		end
	end
	return frames
end

-- ref: tl/breathing.rs (170 frames, per-fan colors, double truncation)
function TL.breathing(effect, fans, bottom)
	local f = bright(effect.brightness)
	local off = if bottom then SIDE else 0
	local frames = {}
	for i = 0, 169 do
		local v = if i < 85 then i * 3 else (170 - i) * 3
		local out = new_frame(fans * LEDS_PER_FAN)
		for fan = 0, fans - 1 do
			local c = effect.colors[fan + 1] or BLACK
			local s = {
				(((c[1] * v) // 256) * f) // 256,
				(((c[2] * v) // 256) * f) // 256,
				(((c[3] * v) // 256) * f) // 256,
			}
			for led = 0, SIDE - 1 do
				put(out, fan * LEDS_PER_FAN + off + led, s)
			end
		end
		frames[i + 1] = out
	end
	return frames
end

-- ref: rgb/effects/chase.rs METEOR_TAILS / meteor
local METEOR_TAILS = {
	{ 32, 255 },
	{ 16, 64, 128, 255 },
	{ 8, 16, 32, 64, 128, 255 },
	{ 6, 10, 16, 32, 64, 96, 168, 255 },
}

function TL.meteor(effect, fans, bottom)
	local len = fans * SIDE
	local tail = METEOR_TAILS[fans]
	local f = bright(effect.brightness)
	local span = len + #tail - 1
	local frames = {}
	for ci = 1, 4 do
		local color = effect.colors[ci] or BLACK
		for step = 0, span - 1 do
			local track = buffer.create(len * 3)
			local ti = 1
			for position = 0, len - 1 do
				local c = BLACK
				if position <= step and position + #tail > step then
					c = scale8(scale8(color, tail[ti]), f)
					ti += 1
				end
				put(track, if effect.ccw then len - position - 1 else position, c)
			end
			table.insert(frames, place_side_track(track, fans, bottom))
		end
	end
	return frames
end

-- ref: tl/runway.rs + rgb/effects/chase.rs runway
function TL.runway(effect, fans, bottom)
	local f = bright(effect.brightness)
	local c0 = scale8(effect.colors[1] or BLACK, f)
	local c1 = scale8(effect.colors[2] or BLACK, f)
	local len, head = fans * SIDE, 2 * fans
	local span = len + head - 1
	local frames = {}
	for _, reverse in ipairs({ false, true }) do
		for step = 0, span - 1 do
			local track = buffer.create(len * 3)
			for position = 0, len - 1 do
				local c = if position <= step and position + head > step then c0 else c1
				put(track, if reverse then len - position - 1 else position, c)
			end
			table.insert(frames, place_side_track(track, fans, bottom))
		end
	end
	return frames
end

-- ref: tl/cycle.rs
function TL.cycle(effect, fans, bottom)
	local led_count = fans * SIDE
	local lit = ({ 1, 2, 5, 8 })[fans]
	local gap = ({ 3, 6, 8, 9 })[fans]
	local pattern = {}
	for color_index = 0, 2 do
		for _ = 1, lit do
			table.insert(pattern, color_index)
		end
		for _ = 1, gap do
			table.insert(pattern, 4)
		end
		if not bottom and (fans == 1 or fans == 4) then
			table.remove(pattern)
		end
		if not bottom and fans == 2 then
			table.insert(pattern, 4)
		end
	end
	while #pattern > led_count do
		table.remove(pattern)
	end
	while #pattern < led_count do
		table.insert(pattern, 4)
	end
	local f = bright(effect.brightness)
	local off = if bottom then SIDE else 0
	local scaled = {}
	for i = 0, 3 do
		scaled[i] = scale8(effect.colors[i + 1] or BLACK, f)
	end
	scaled[4] = BLACK
	local frames = {}
	for shift = 0, led_count - 1 do
		local out = new_frame(fans * LEDS_PER_FAN)
		for position = 0, led_count - 1 do
			local dest = if effect.ccw then position else led_count - position - 1
			local ci = pattern[(position + shift) % led_count + 1]
			put(out, dest // SIDE * LEDS_PER_FAN + off + dest % SIDE, scaled[ci])
		end
		frames[shift + 1] = out
	end
	return frames
end

-- 2.0 + 10.0 * 0.73 + 1.5 * fans, in f32 (ref: cover_cycle.rs / wave.rs increment)
local function sweep_increment(fans)
	return f32(f32(2 + f32(f32(10) * f32(0.73))) + f32(1.5 * fans))
end

-- ref: tl/cover_cycle.rs
function TL.cover_cycle(effect, fans, bottom)
	local colors = scaled_colors(effect)
	local m = matrix_new(fans)
	transform_cover(m, effect.ccw)
	local n = m.n
	local current = new_frame(n)
	for i = 0, n - 1 do
		put(current, i, colors[#colors])
	end
	local inc = sweep_increment(fans)
	local limit = m.max_x + 20
	local frames = {}
	local step = 0
	for _, color in ipairs(colors) do
		while step <= limit do
			for i = 1, n do
				if m.xs[i] < step then
					put(current, i - 1, color)
				end
			end
			table.insert(frames, select_side(current, fans, bottom))
			step = f32(step + inc)
		end
		step = 0
	end
	return frames
end

-- ref: tl/wave.rs
function TL.wave(effect, fans, bottom)
	local m = matrix_new(fans)
	transform_wave(m, fans, effect.ccw)
	local colors = scaled_colors(effect)
	local width = 30 + 25 * fans
	local inc = sweep_increment(fans)
	local n = m.n
	local frames = {}
	local step = 0
	for _, color in ipairs(colors) do
		local rise = width // 5 * 2
		local ribbon = gradient(BLACK, color, rise)
		for _, c in ipairs(gradient(color, color, width - rise)) do
			table.insert(ribbon, c)
		end
		local rlen = #ribbon
		while step <= m.max_x + width do
			local frame = new_frame(n)
			local lo = f32(step - width)
			for i = 1, n do
				local x = m.xs[i]
				if x > lo and x < step then
					local distance = trunc(f32(step - x))
					local index = math.min(rlen - 1 - distance, rlen - 1)
					put(frame, i - 1, ribbon[index + 1])
				end
			end
			table.insert(frames, select_side(frame, fans, bottom))
			step = f32(step + inc)
		end
		step = 0
	end
	return frames
end

-- ref: tl/ripple.rs
local RIPPLE_STEP = f32(15.3)

function TL.ripple(effect, fans, bottom)
	local colors = scaled_colors(effect)
	local m = matrix_new(fans)
	local band_width = f32(8 * fans)
	local spacing = f32(50 * fans)
	local cx = m.center_x
	local step = 0
	local ci = 1
	local frames = {}
	while true do
		if step > m.max_x * 1.5 then
			step = 0
			ci += 1
			if ci > #colors then
				break
			end
		end
		local color = colors[ci]
		local frame = new_frame(m.n)
		for i = 1, m.n do
			local px = m.xs[i]
			local lit = false
			if px > cx then
				for band = 0, 3 do
					local start = f32(f32(cx + step) - f32(spacing * band))
					if px >= start and px < f32(start + band_width) then
						lit = true
						break
					end
				end
			else
				for band = 0, 3 do
					local stop = f32(f32(cx - step) + f32(spacing * band))
					if px < stop and px >= f32(stop - band_width) then
						lit = true
						break
					end
				end
			end
			if lit then
				put(frame, i - 1, color)
			end
		end
		table.insert(frames, select_side(frame, fans, bottom))
		step = f32(step + RIPPLE_STEP)
	end
	return frames
end

-- ref: tl/twinkle.rs (200 frames of fixed pulses)
function TL.twinkle(effect, fans, bottom)
	local led_count = fans * LEDS_PER_FAN
	local half = if bottom then 1 else 0
	local f = bright(effect.brightness)
	local frames = {}
	for i = 1, 200 do
		frames[i] = new_frame(led_count)
	end
	local function scaled(c, intensity)
		return {
			(((c[1] * intensity) // 256) * f) // 256,
			(((c[2] * intensity) // 256) * f) // 256,
			(((c[3] * intensity) // 256) * f) // 256,
		}
	end
	for p = 1, #TWINKLE_PULSE_STARTS, 2 do
		local led, start = TWINKLE_PULSE_STARTS[p], TWINKLE_PULSE_STARTS[p + 1]
		if led < led_count and led % LEDS_PER_FAN // SIDE == half then
			local c = effect.colors[TWINKLE_COLOR_INDEX[led + 1] + 1] or BLACK
			for offset, intensity in ipairs(TWINKLE_PULSE) do
				local frame = start + offset - 1
				if frame >= 0 and frame < 200 then
					put(frames[frame + 1], led, scaled(c, intensity))
				end
			end
		end
	end
	for p = 1, #TWINKLE_SINGLE_SPARKS, 2 do
		local led, frame = TWINKLE_SINGLE_SPARKS[p], TWINKLE_SINGLE_SPARKS[p + 1]
		if led < led_count and led % LEDS_PER_FAN // SIDE == half then
			local c = effect.colors[TWINKLE_COLOR_INDEX[led + 1] + 1] or BLACK
			put(frames[frame + 1], led, scaled(c, 5))
		end
	end
	return frames
end

-- ref: tl/random.rs, a port of .NET's System.Random (subtractive generator).
local RANDOM_COLORS = {
	{ 255, 0, 0 },
	{ 255, 128, 0 },
	{ 255, 255, 0 },
	{ 128, 255, 0 },
	{ 0, 255, 0 },
	{ 0, 255, 128 },
	{ 0, 255, 255 },
	{ 0, 128, 255 },
	{ 0, 0, 255 },
	{ 128, 0, 255 },
	{ 255, 0, 255 },
	{ 255, 0, 128 },
	{ 255, 255, 255 },
}

local function dotnet_random(seed)
	local BIG, MAGIC = 2147483647, 161803398
	local sub = if seed == -2147483648 then BIG else math.abs(seed)
	local sa = {}
	for i = 0, 55 do
		sa[i] = 0
	end
	local current = MAGIC - sub
	if current < 0 then
		current += BIG
	end
	sa[55] = current
	local previous = 1
	for index = 1, 54 do
		local dest = 21 * index % 55
		sa[dest] = previous
		previous = current - previous
		if previous < 0 then
			previous += BIG
		end
		current = sa[dest]
	end
	for _ = 1, 4 do
		for index = 1, 55 do
			sa[index] -= sa[1 + (index + 30) % 55]
			if sa[index] < 0 then
				sa[index] += BIG
			end
		end
	end
	local rng = { nxt = 0, peer = 21 }
	function rng.next_double()
		rng.nxt += 1
		if rng.nxt >= 56 then
			rng.nxt = 1
		end
		rng.peer += 1
		if rng.peer >= 56 then
			rng.peer = 1
		end
		local sample = sa[rng.nxt] - sa[rng.peer]
		if sample == BIG then
			sample -= 1
		end
		if sample < 0 then
			sample += BIG
		end
		sa[rng.nxt] = sample
		return sample * (1.0 / BIG)
	end
	function rng.next(lo, hi)
		return trunc(rng.next_double() * (hi - lo)) + lo
	end
	return rng
end

-- ref: tl/meteor_shower.rs (seeded, so deterministic; colors come from RANDOM_COLORS)
function TL.meteor_shower(effect, fans, bottom)
	local m = matrix_new(fans)
	local reverse = effect.ccw
	local rng = dotnet_random(0)
	local spacing = (m.max_x - m.min_x) // 8
	local max_x = m.max_x
	local tracks = {}
	for index = 0, 7 do
		local t = {}
		t.step = if reverse then max_x + index % 4 * spacing else -(index % 4 * spacing)
		t.speed = f32(rng.next(10, 23) + f32(0.3))
		t.width = rng.next(40, 80)
		t.color = RANDOM_COLORS[rng.next(0, #RANDOM_COLORS) + 1]
		t.count = 0
		tracks[index + 1] = t
	end
	local f = BRIGHT[effect.brightness + 1]
	local frames = {}
	while true do
		for _, t in ipairs(tracks) do
			if (reverse and t.step < 0) or (not reverse and t.step > max_x) then
				t.step = if reverse then max_x else 0
				t.speed = f32(f32(10 + f32(f32(rng.next_double()) * 13)) + f32(0.3))
				t.width = rng.next(40, 80)
				t.color = RANDOM_COLORS[rng.next(0, #RANDOM_COLORS) + 1]
				t.count += 1
			end
		end
		local frame = new_frame(m.n)
		local finished = true
		for i = 1, m.n do
			local px = m.xs[i]
			local first = if m.ys[i] < m.center_y then 1 else 5
			for k = first, first + 3 do
				local t = tracks[k]
				if t.count < 5 and px > f32(t.step - t.width) and px <= t.step then
					finished = false
					put(frame, i - 1, scale8(t.color, f))
					break
				end
			end
		end
		table.insert(frames, select_side(frame, fans, bottom))
		if finished then
			break
		end
		for _, t in ipairs(tracks) do
			t.step = f32(if reverse then t.step - t.speed else t.step + t.speed)
		end
	end
	return frames
end

-- ref: tl/mod.rs render_region dispatch (catalog key -> renderer)
local TL_RENDERER = {
	static = TL.solid,
	rainbow = TL.rainbow,
	rainbow_morph = TL.morph,
	breathing = TL.breathing,
	runway = TL.runway,
	meteor = TL.meteor,
	color_cycle = TL.cycle,
	wave = TL.wave,
	twinkle = TL.twinkle,
	meteor_shower = TL.meteor_shower,
	ripple = TL.ripple,
	cover_cycle = TL.cover_cycle,
}

-- ref: tl/mod.rs render_region (palette preparation + renderer, no flip)
local function tl_region(effect, fans, bottom)
	return TL_RENDERER[effect.mode](prepare(effect, bottom), fans, bottom)
end

-- ref: tl/composition.rs combine: the shorter side is repeated and time-mapped onto the
-- longer one. Mutates and returns `longer`.
local function combine(top, bottom, interval)
	local longer, shorter, replace_top
	if #bottom > #top then
		longer, shorter, replace_top = bottom, top, true
	else
		longer, shorter, replace_top = top, bottom, false
	end
	local fans = buffer.len(longer[1]) // (LEDS_PER_FAN * 3)
	local repeated = #shorter * (#longer // #shorter)
	local shorter_interval = interval * #longer // repeated
	for index = 0, #longer - 1 do
		local source = math.min(index * interval // shorter_interval, repeated - 1) % #shorter
		for fan = 0, fans - 1 do
			local start = (fan * LEDS_PER_FAN + (if replace_top then 0 else SIDE)) * 3
			buffer.copy(longer[index + 1], start, shorter[source + 1], start, SIDE * 3)
		end
	end
	return longer
end

-- ref: tl/mod.rs render: both sides of every fan run the effect, speed sets the interval in
-- RF ticks: (7 - speed) * 11.
local function tl_render(effect, fans, speed)
	local interval = (7 - speed) * 11
	local top = tl_region(effect, fans, false)
	local bottom = tl_region(effect, fans, true)
	return combine(top, bottom, interval), interval * 100
end

-- ===========================================================================
-- asus-hub generated effects (ref: asus-hub usb9_lcd/lianli/wireless.py)
-- Rendered on a linear strip of `n` LEDs; `dir` is 1 (left) or -1 (right).
-- ===========================================================================

local TAU = 2 * math.pi

-- Python round(): ties to even.
local function pyround(x)
	local f = math.floor(x)
	local d = x - f
	if d > 0.5 then
		return f + 1
	elseif d < 0.5 then
		return f
	end
	return if f % 2 == 0 then f else f + 1
end

-- Python float `%`: fmod with the sign of the divisor.
local function pymod(a, b)
	local m = math.fmod(a, b)
	if m ~= 0 and ((b < 0) ~= (m < 0)) then
		m += b
	end
	return m
end

local function clamp01(v)
	return math.max(0.0, math.min(1.0, v))
end

-- ref: _scale_rgb
local function scale_rgb(c, s)
	local k = clamp01(s)
	return {
		math.max(0, math.min(255, pyround(c[1] * k))),
		math.max(0, math.min(255, pyround(c[2] * k))),
		math.max(0, math.min(255, pyround(c[3] * k))),
	}
end

-- ref: _mix_rgb
local function mix_rgb(a, b, amount)
	local t = clamp01(amount)
	return {
		pyround(a[1] * (1.0 - t) + b[1] * t),
		pyround(a[2] * (1.0 - t) + b[2] * t),
		pyround(a[3] * (1.0 - t) + b[3] * t),
	}
end

local WHITE = { 255, 255, 255 }

-- One frame of a generated effect as a list of n colors. ref: _extra_tlv2_effect_frame.
local ASUS_FRAME = {}

function ASUS_FRAME.disco(n, k, fc, colors, primary, accent, dir)
	local out = {}
	local block = math.max(2, n // 6)
	local beat = k // 3
	for led = 0, n - 1 do
		local block_index = (led // block + beat * dir) % #colors
		local strobe = ((led * 7 + k * 11) % 23) < 4
		local level = if strobe or (beat + led // block) % 2 == 0 then 1.0 else 0.28
		out[led + 1] = scale_rgb(colors[block_index % #colors + 1], level)
	end
	return out
end

function ASUS_FRAME.blow_up(n, k, fc, colors, primary, accent, dir)
	local out = {}
	local progress = k / math.max(1, fc)
	local center = (n - 1) / 2.0
	local radius = pymod(progress * math.max(1, n), math.max(1, n))
	for led = 0, n - 1 do
		local distance = math.abs(led - center)
		local ring = math.max(0.0, 1.0 - math.abs(distance - radius) / 3.0)
		local flash = math.max(0.0, 1.0 - radius / math.max(2.0, n / 2.0))
		local source = if led <= center then primary else accent
		local pal = colors[(led + k // 4) % #colors + 1]
		out[led + 1] = mix_rgb(scale_rgb(source, ring), pal, flash * 0.35)
	end
	if dir < 0 then
		local rev = {}
		for i = 1, n do
			rev[i] = out[n + 1 - i]
		end
		out = rev
	end
	return out
end

function ASUS_FRAME.heartbeat(n, k, fc, colors, primary, accent, dir)
	local out = {}
	local primary_center = pyround(fc * 0.18)
	local accent_center = pyround(fc * 0.34)
	local primary_width = math.max(2.0, fc * 0.055)
	local accent_width = math.max(2.0, fc * 0.05)
	local travel = math.max(2.0, fc * 0.09)
	local function pulse(position, center, width)
		local distance = math.abs(pymod(position - center + fc / 2.0, fc) - fc / 2.0)
		return math.max(0.0, 1.0 - distance / width)
	end
	for led = 0, n - 1 do
		local phase_offset = (led / math.max(1, n - 1)) * travel * dir
		local local_frame = pymod(k - phase_offset, fc)
		local pl = pulse(local_frame, primary_center, primary_width)
		local al = pulse(local_frame, accent_center, accent_width)
		out[led + 1] = if pl >= al then scale_rgb(primary, pl) else scale_rgb(accent, al)
	end
	return out
end

function ASUS_FRAME.warning(n, k, fc, colors, primary, accent, dir)
	local out = {}
	local block = math.max(2, n // 4)
	local flash = (k // 6) % 2
	for led = 0, n - 1 do
		local lane = ((led * dir) // block) % 2
		local color = if lane == flash then primary else accent
		out[led + 1] = if (k // 3) % 2 == 0 then color else scale_rgb(color, 0.22)
	end
	return out
end

function ASUS_FRAME.ocean(n, k, fc, colors, primary, accent, dir)
	local out = {}
	local progress = k / math.max(1, fc)
	local p0, p1 = colors[1], colors[1 % #colors + 1]
	for led = 0, n - 1 do
		local x = led / math.max(1, n - 1)
		local swell = (math.sin((x * 3.0 * dir + progress) * TAU) + 1.0) / 2.0
		local foam = math.max(0.0, math.sin((x * 8.0 - progress * 2.0 * dir) * TAU))
		out[led + 1] = mix_rgb(mix_rgb(p0, p1, swell * 0.7), WHITE, foam * 0.22)
	end
	return out
end

function ASUS_FRAME.echo(n, k, fc, colors, primary, accent, dir)
	local out = {}
	local progress = k / math.max(1, fc)
	local origin = if dir > 0 then 0 else n - 1
	local span = math.max(1, n - 1)
	for led = 0, n - 1 do
		local distance = math.abs(led - origin)
		local first = pymod(progress * span * 2.0, span)
		local second = pymod(first - span * 0.32, span)
		local level = math.max(
			math.max(0.0, 1.0 - math.abs(distance - first) / 2.2),
			math.max(0.0, 0.58 - math.abs(distance - second) / 3.0)
		)
		out[led + 1] = mix_rgb(scale_rgb(primary, level), accent, level * 0.35)
	end
	return out
end

-- Which inputs each generated effect reads (ref: TLV2_EFFECT_CAPABILITIES) and its frame
-- count at the native 60 ms interval (ref: TLV2_EFFECT_SPECS).
local ASUS_SPEC = {
	disco = { frames = 48, palette = true },
	blow_up = { frames = 64, primary = true, accent = true, palette = true },
	heartbeat = { frames = 72, primary = true, accent = true },
	warning = { frames = 48, primary = true, accent = true },
	ocean = { frames = 80, palette = true },
	echo = { frames = 96, primary = true, accent = true },
}

-- ref: _effective_tlv2_color_inputs / _resolve_tlv2_palette. `colors` are the slot colors.
local function asus_inputs(spec, colors, brightness)
	local bs = brightness / 100.0
	local primary = scale_rgb(if spec.primary then colors[1] else { 255, 0, 0 }, bs)
	local accent = scale_rgb(if spec.accent then colors[2] else WHITE, bs)
	local source
	if spec.palette then
		source = colors
	elseif spec.accent then
		source = { { 0, 255, 0 }, { 0, 0, 255 } }
	else
		source = { { 255, 0, 0 }, { 0, 255, 0 }, { 0, 0, 255 }, WHITE }
	end
	local palette = {}
	for i, c in ipairs(source) do
		palette[i] = scale_rgb(c, bs)
	end
	if #palette == 0 then
		palette = { primary }
	end
	return primary, accent, palette
end

local function asus_render(key, n, colors, brightness, reverse)
	local spec = ASUS_SPEC[key]
	local primary, accent, palette = asus_inputs(spec, colors, brightness)
	local dir = if reverse then -1 else 1
	local frames = {}
	for k = 0, spec.frames - 1 do
		local list = ASUS_FRAME[key](n, k, spec.frames, palette, primary, accent, dir)
		local out = new_frame(n)
		for i, c in ipairs(list) do
			put(out, i - 1, c)
		end
		frames[k + 1] = out
	end
	return frames
end

-- ===========================================================================
-- catalog
-- ===========================================================================

local function hex_color(s)
	return { tonumber(string.sub(s, 2, 3), 16), tonumber(string.sub(s, 4, 5), 16), tonumber(string.sub(s, 6, 7), 16) }
end

-- Order, names and default colors follow L-Connect (defaults: asus-hub effects.py, taken
-- from L-Connect). color_count / direction for TL effects: tl/parameters.rs; static and
-- breathing take one color that applies to every fan (or one color per fan, see render).
-- source: "tl" = lian-li-linux renderer, "asus" = asus-hub generator.
local CATALOG = {
	{ "rainbow", "彩虹", "tl", 0, true, {} },
	{ "rainbow_morph", "漸變彩虹", "tl", 0, false, {} },
	{ "static", "單色", "tl", 1, false, { "#00fe00" } },
	{ "breathing", "呼吸", "tl", 1, false, { "#fe0000" } },
	{ "meteor", "流星", "tl", 4, true, { "#fe0000" } },
	{ "runway", "跑道", "tl", 2, false, { "#fe0000", "#00fe00" } },
	{ "twinkle", "星空", "tl", 0, false, { "#87002a", "#ff69d9" } },
	{ "color_cycle", "顏色循環", "tl", 3, true, { "#0000fe", "#fe0000", "#ffff00" } },
	{ "cover_cycle", "覆蓋循環", "tl", 4, true, { "#0000fe", "#fe0000" } },
	{ "wave", "波浪", "tl", 4, false, { "#8a00ff" } },
	{ "meteor_shower", "流星雨", "tl", 0, true, { "#ff0090", "#0000fe", "#ffff00", "#00fe00" } },
	{ "disco", "迪斯可", "asus", 4, true, { "#fe0000", "#00fe00", "#0000fe", "#ffff00" } },
	{ "blow_up", "爆破", "asus", 2, true, { "#fe0000", "#007800" } },
	{ "heartbeat", "心跳", "asus", 2, true, { "#87002a", "#ff69d9" } },
	{ "warning", "警示", "asus", 2, true, { "#ffff00", "#00ffff" } },
	{ "ocean", "海洋", "asus", 2, true, { "#00008a", "#ffffff" } },
	{ "ripple", "漣漪", "tl", 4, false, { "#87002a", "#00ffff" } },
	{ "echo", "迴音", "asus", 2, true, { "#000000", "#00ffff" } },
}

E.list = {}
E.by_key = {}
for _, row in ipairs(CATALOG) do
	local defaults = {}
	for i, h in ipairs(row[6]) do
		defaults[i] = hex_color(h)
	end
	local e = {
		key = row[1],
		id = "hw:" .. row[1],
		name = row[2],
		source = row[3],
		color_count = row[4],
		uses_direction = row[5],
		uses_speed = row[1] ~= "static",
		per_fan_colors = row[1] == "static" or row[1] == "breathing",
		default_colors = defaults,
	}
	table.insert(E.list, e)
	E.by_key[e.key] = e
end

-- Host 0..100 -> TL level 0..4 (0-19 -> 0, ..., 80-100 -> 4).
function E.level(v)
	return math.min(4, math.max(0, v) * 5 // 100)
end

-- Brightness 0..100 -> TL level. TL level 0 renders black, so only 0 maps to it; any visible
-- setting is at least level 1 (1-25 -> 1, 26-50 -> 2, 51-75 -> 3, 76-100 -> 4).
function E.brightness_level(v)
	if v <= 0 then
		return 0
	end
	return math.clamp(math.ceil(v * 4 / 100), 1, 4)
end

local function clamp_color(c)
	return {
		math.clamp(math.floor(c[1] or 0), 0, 255),
		math.clamp(math.floor(c[2] or 0), 0, 255),
		math.clamp(math.floor(c[3] or 0), 0, 255),
	}
end

-- Slot colors for an effect: the given colors (up to color_count) or the catalog defaults.
-- Generated (asus) effects read fixed slots, so missing slots fall back to the defaults.
local function slot_colors(e, given)
	local out = {}
	if e.color_count == 0 or given == nil or #given == 0 then
		for i, c in ipairs(e.default_colors) do
			out[i] = c
		end
		return out
	end
	-- static / breathing: one color for every fan, or one color per fan when more are given
	local limit = if e.per_fan_colors then 4 else e.color_count
	for i = 1, math.min(#given, limit) do
		out[i] = clamp_color(given[i])
	end
	if e.source == "asus" then
		for i = #out + 1, e.color_count do
			out[i] = e.default_colors[i]
		end
	end
	return out
end

-- Flatten a frame list into one buffer.
local function flatten(frames)
	local fl = buffer.len(frames[1])
	local data = buffer.create(#frames * fl)
	for i, f in ipairs(frames) do
		buffer.copy(data, (i - 1) * fl, f)
	end
	return data
end

function E.render(key, opts)
	local e = E.by_key[key]
	if e == nil then
		error("unknown effect " .. tostring(key))
	end
	local fans = opts.fans or 1
	if fans < 1 or fans > 4 then
		error("TL effects support 1..4 fans per group")
	end
	local speed = E.level(opts.speed or 50)
	local colors = slot_colors(e, opts.colors)
	local reverse = opts.reverse == true and e.uses_direction
	local frames, hundredths
	if e.source == "tl" then
		if e.per_fan_colors and #colors > 0 then
			local per_fan = {}
			for i = 1, fans do
				per_fan[i] = colors[i] or colors[1]
			end
			colors = per_fan
		end
		local effect = { mode = key, colors = colors, brightness = E.brightness_level(opts.brightness or 100), ccw = reverse }
		frames, hundredths = tl_render(effect, fans, speed)
	else
		frames = asus_render(key, fans * LEDS_PER_FAN, colors, math.clamp(opts.brightness or 100, 0, 100), reverse)
		-- native 60 ms at the default speed, scaled like the TL interval: 84 .. 36 ms
		hundredths = math.floor(60 * (7 - speed) / 5 + 0.5) * 160
	end
	return {
		data = flatten(frames),
		frames = #frames,
		leds = fans * LEDS_PER_FAN,
		interval_hundredths = hundredths,
		interval_ms = hundredths / 160,
	}
end

-- Test hooks (used by the bit-exactness tests): the raw upstream renderers and the per-side
-- region renderer with palette preparation. Not used by the plugin itself.
E._tl = TL
E._tl_render = tl_render
function E._tl_region(key, effect, fans, bottom)
	return tl_region({ mode = key, colors = effect.colors, brightness = effect.brightness, ccw = effect.ccw }, fans, bottom)
end
E._asus_frame = ASUS_FRAME

return E
