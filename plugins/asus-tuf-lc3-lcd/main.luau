-- ASUS TUF GAMING LC III 360 ARGB LCD (USB 0b05:1c7b): pump-head screen driver.
--
-- Clean-room implementation, written only from docs/protocols/asus-tuf-lc3-lcd.md.
-- Two HID interfaces are used:
--   * primary (interface 0): control reports, 440 bytes (+ report id byte 0x00 = 441 on write)
--   * companion "data" (interface 1): frame reports, 1024 bytes (+ report id = 1025 on write)
-- The device is driven write-only; nothing is ever read back.
--
-- Deliberately NOT implemented (the spec flags them as unknown or dangerous): firmware /
-- boot-mode commands, the `30 01 00 80` size command, the `0x09` data command, any other
-- opcode, raw RGB565 frames, the pump-head ARGB lighting.

local M = {}

local CONTROL_REPORT = 440
local DATA_REPORT = 1024
local DATA_HEADER = 4
local DATA_CHUNK = DATA_REPORT - DATA_HEADER -- 1020 frame bytes per report
local MAX_PACKETS = 255 -- the packet count is one byte; wrap-around is untested, so stay below it
local MAX_FRAME_BYTES = MAX_PACKETS * DATA_CHUNK

-- Control opcodes (spec section 5). Common prefix: opcode, 01, 00, 80, then one argument byte.
local OP_POWER = 0x10
local OP_BRIGHTNESS = 0x12
local OP_SCREEN_TYPE = 0x1F
local OP_ABORT = 0xFF -- sent as `ff 01`, only after a failed frame write
local OP_DATA = 0x08

-- The spec's default brightness argument (100 decimal), used until the host sets a brightness.
local DEFAULT_LEVEL = 100

-- Reused write buffers. Byte 0 is the HID report id (0x00: the reports are unnumbered).
local ctrl_buf = buffer.create(1 + CONTROL_REPORT)
local data_buf = buffer.create(1 + DATA_REPORT)

-- Per-driver state, (re)built in init.
local ctrl_dev, data_dev
local cfg = {}
local state = {
	level = DEFAULT_LEVEL, -- raw brightness argument last chosen by the host
	powered_off = false, -- true after the host asked for brightness 0 with brightness_zero_powers_off
	preamble_sent = false, -- used when resend_controls_each_frame = false
	last_controls = -math.huge, -- zrgb.clock() of the last control sequence
}

local function choice(settings, key, default, allowed)
	local v = settings[key]
	if v == nil then
		return default
	end
	v = tostring(v) -- `--setting k=1` arrives as the number 1, the UI delivers strings
	for _, a in ipairs(allowed) do
		if v == a then
			return v
		end
	end
	return default
end

local function bool_setting(settings, key, default)
	local v = settings[key]
	if type(v) == "boolean" then
		return v
	end
	return default
end

local function int_setting(settings, key, default, lo, hi)
	local v = settings[key]
	if type(v) ~= "number" then
		return default
	end
	return math.max(lo, math.min(hi, math.floor(v)))
end

local function read_config(settings)
	cfg.screen_type = tonumber(choice(settings, "screen_type", "1", { "1", "2" }))
	cfg.screen_type_timing = choice(settings, "screen_type_timing", "before", { "before", "after", "both", "never" })
	cfg.power_on = tonumber(choice(settings, "power_on_value", "0", { "0", "1" }))
	cfg.resend = bool_setting(settings, "resend_controls_each_frame", false)
	cfg.brightness_scale = choice(settings, "brightness_scale", "percent", { "percent", "byte" })
	cfg.zero_powers_off = bool_setting(settings, "brightness_zero_powers_off", false)
	cfg.delay_ms = int_setting(settings, "control_delay_ms", 0, 0, 120)
	cfg.keepalive_ms = int_setting(settings, "keepalive_ms", 1000, 0, 60000)
	cfg.refresh_ms = int_setting(settings, "control_refresh_ms", 1000, 0, 10000)
	cfg.refresh_what = choice(settings, "control_refresh_commands", "all", { "all", "screen_type" })
end

-- One control report: opcode, 01, 00, 80, arg (spec section 5), zero padded to 440 bytes.
local function send_control(opcode, arg)
	buffer.fill(ctrl_buf, 0, 0)
	buffer.writeu8(ctrl_buf, 1, opcode)
	buffer.writeu8(ctrl_buf, 2, 0x01)
	buffer.writeu8(ctrl_buf, 3, 0x00)
	buffer.writeu8(ctrl_buf, 4, 0x80)
	buffer.writeu8(ctrl_buf, 5, arg)
	ctrl_dev:write(ctrl_buf)
	if cfg.delay_ms > 0 then
		zrgb.sleep(cfg.delay_ms)
	end
end

-- Abort report `ff 01` (no 00 80 tail), only used after a failed frame write.
local function send_abort()
	buffer.fill(ctrl_buf, 0, 0)
	buffer.writeu8(ctrl_buf, 1, OP_ABORT)
	buffer.writeu8(ctrl_buf, 2, 0x01)
	ctrl_dev:write(ctrl_buf)
end

local function power_on()
	send_control(OP_POWER, cfg.power_on)
end

local function power_off()
	send_control(OP_POWER, 1 - cfg.power_on)
end

local function percent_to_level(percent)
	local p = math.max(0, math.min(100, math.floor(percent + 0.5)))
	if cfg.brightness_scale == "byte" then
		return math.floor(p * 255 / 100 + 0.5)
	end
	return p
end

local function send_screen_type()
	send_control(OP_SCREEN_TYPE, cfg.screen_type)
end

-- Pre-frame control sequence (spec section 3): power on, brightness, screen type.
local function send_preamble()
	power_on()
	send_control(OP_BRIGHTNESS, state.level)
	if cfg.screen_type_timing == "before" or cfg.screen_type_timing == "both" then
		send_screen_type()
	end
end

-- Frame upload (spec section 6): 1020-byte chunks, each in its own 1024-byte report:
--   [0] 0x08  [1] packet 0 = total count, then own index  [2..3] flags LE: 0x8000 on packet 0
local function write_packets(image, len, count)
	for i = 0, count - 1 do
		local off = i * DATA_CHUNK
		local n = math.min(DATA_CHUNK, len - off)
		buffer.fill(data_buf, 0, 0)
		buffer.writeu8(data_buf, 1, OP_DATA)
		buffer.writeu8(data_buf, 2, (i == 0) and count or i)
		buffer.writeu8(data_buf, 3, 0x00) -- flags low byte
		buffer.writeu8(data_buf, 4, (i == 0) and 0x80 or 0x00) -- flags high byte (0x8000 = first)
		buffer.copy(data_buf, 1 + DATA_HEADER, image, off, n)
		data_dev:write(data_buf)
	end
end

-- On any write error, send the abort command and report the failure (spec section 6).
local function write_packets_guarded(image, len, count)
	local ok, err = pcall(write_packets, image, len, count)
	if not ok then
		pcall(send_abort)
		error(err, 0)
	end
end

function M.probe(dev, companions, settings)
	if companions == nil or companions.data == nil then
		return nil -- the data interface is required
	end
	read_config(settings)
	local display = {
		id = "lcd",
		name = "LCD",
		width = 320,
		height = 320,
		shape = "rect",
		format = "jpeg",
		max_fps = 10,
		max_bytes = MAX_FRAME_BYTES,
		brightness = true,
		-- No rotation offset: 0 degrees is the panel's own orientation. The 90 degrees seen on the
		-- reference machine (2026-12-06) came from how that pump head is mounted, which is the user's
		-- per-screen rotation setting, not a property of the device.
		rotation = 180,
	}
	if cfg.keepalive_ms > 0 then
		display.keepalive_ms = math.max(100, cfg.keepalive_ms)
	end
	return {
		name = "TUF GAMING LC III 360 ARGB LCD",
		vendor = "ASUS",
		max_fps = 10,
		displays = { display },
		settings = {
			{ key = "screen_type", name = "Screen type value",
			  description = "Argument of the screen-type command that selects 'show uploaded image'. The spec is inconsistent: 1 (final code) or 2 (vendor analysis).",
			  type = "choice", default = "1",
			  options = { { value = "1", name = "1 (final code path)" }, { value = "2", name = "2 (vendor analysis)" } } },
			{ key = "screen_type_timing", name = "Screen type command timing",
			  description = "Send the screen-type command before the frame data (default), after it, both, or never.",
			  type = "choice", default = "before",
			  options = {
				  { value = "before", name = "Before the frame" },
				  { value = "after", name = "After the frame" },
				  { value = "both", name = "Before and after" },
				  { value = "never", name = "Never" },
			  } },
			{ key = "power_on_value", name = "Power-on argument",
			  description = "Argument of the display-power command that turns the panel on. The spec's code uses 0 (on) / 1 (off); one probe sequence used 1 as on.",
			  type = "choice", default = "0",
			  options = { { value = "0", name = "0 = on, 1 = off" }, { value = "1", name = "1 = on, 0 = off" } } },
			{ key = "resend_controls_each_frame", name = "Resend control commands with every frame",
			  description = "On: power, brightness and screen type precede every frame (the reference behaviour; makes animations flicker on hardware). Off (default, verified 2026-12-06): only before the first frame after start.",
			  type = "bool", default = false },
			{ key = "brightness_scale", name = "Brightness scale",
			  description = "How 0-100 % is sent. 'Percent': value 0..100 as is (spec default 100). 'Byte': 0..255 (the spec's assumed range).",
			  type = "choice", default = "percent",
			  options = { { value = "percent", name = "0..100" }, { value = "byte", name = "0..255" } } },
			{ key = "brightness_zero_powers_off", name = "Brightness 0 also powers the panel off",
			  description = "When the host sets brightness 0 (screen 'off'), also send the power-off command. Off by default (polarity of the power command is uncertain).",
			  type = "bool", default = false },
			{ key = "control_delay_ms", name = "Delay after each control command (ms)",
			  description = "The spec does not establish whether delays are needed (its tools used 50-120 ms, production code none).",
			  type = "int", min = 0, max = 120, default = 0 },
			{ key = "keepalive_ms", name = "Re-send the frame every N ms (0 = off)",
			  description = "Re-send still images / solid colours so the control refresh below keeps running. 0 disables; otherwise 100..60000.",
			  type = "int", min = 0, max = 60000, default = 1000 },
			{ key = "control_refresh_ms", name = "Refresh control commands every N ms (0 = off)",
			  description = "The panel returns to its built-in screen after about 5 s without control commands. Default 1000 (as asus-hub).",
			  type = "int", min = 0, max = 10000, default = 1000 },
			{ key = "control_refresh_commands", name = "Commands sent on refresh",
			  description = "All: power, brightness and screen type (as asus-hub). Screen type: only the screen-type command.",
			  type = "choice", default = "all",
			  options = { { value = "all", name = "Power, brightness, screen type" }, { value = "screen_type", name = "Screen type only" } } },
		},
	}
end

function M.init(dev, companions, settings)
	ctrl_dev = dev
	data_dev = companions.data
	read_config(settings)
	state.level = DEFAULT_LEVEL
	state.powered_off = false
	state.preamble_sent = false
	state.last_controls = -math.huge
	-- Nothing is sent here: a screen the user never configured is left alone.
end

function M.display(dev, display_id, image)
	if display_id ~= "lcd" then
		return
	end
	local len = buffer.len(image)
	if len == 0 then
		error("empty frame")
	end
	local count = (len + DATA_CHUNK - 1) // DATA_CHUNK
	if count > MAX_PACKETS then
		error(string.format("frame of %d bytes needs %d packets, more than the %d the 8-bit counter allows", len, count, MAX_PACKETS))
	end

	if state.powered_off then
		-- The host switched the screen "off": do not wake it with the power-on command.
		-- Still deliver the frame so it is up to date when the screen is switched on again.
		write_packets_guarded(image, len, count)
		return
	end

	-- The firmware falls back to its built-in screen after ~5 s unless it keeps receiving control
	-- commands (frame data alone is not enough; seen on hardware 2026-12-07, and asus-hub re-sends
	-- the full sequence every second). Refresh them every `control_refresh_ms`.
	local now = zrgb.clock()
	local refresh_due = cfg.refresh_ms > 0 and now - state.last_controls >= cfg.refresh_ms
	local controls = cfg.resend or not state.preamble_sent
	if controls then
		send_preamble()
		state.preamble_sent = true
		state.last_controls = now
	elseif refresh_due then
		if cfg.refresh_what == "screen_type" then
			send_screen_type()
		else
			send_preamble()
		end
		state.last_controls = now
	end
	write_packets_guarded(image, len, count)
	if controls and (cfg.screen_type_timing == "after" or cfg.screen_type_timing == "both") then
		send_screen_type()
	end
end

function M.set_display_brightness(dev, display_id, percent)
	if display_id ~= "lcd" then
		return
	end
	local level = percent_to_level(percent)
	state.level = level
	if level == 0 and cfg.zero_powers_off then
		send_control(OP_BRIGHTNESS, 0)
		power_off()
		state.powered_off = true
		return
	end
	if state.powered_off then
		power_on()
		state.powered_off = false
	end
	send_control(OP_BRIGHTNESS, level)
end

-- shutdown: intentionally nothing. The spec documents no "release" command, and the commands
-- above are not known to be non-persistent, so the panel keeps showing the last frame as is.
function M.shutdown(dev) end

return M
