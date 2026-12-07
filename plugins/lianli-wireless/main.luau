--!nocheck
-- zerorgb plugin: Lian Li wireless (2.4 GHz TX/RX dongle pair) fans, RGB + PWM + RPM, plus the
-- LCD screens of wireless LCD fans (each screen is its own USB device, a `lcd` companion).
--
-- Protocol knowledge: permissive:sgtaziz/lian-li-linux@ea66cd21ab4dd95dfec556a562b9a9d4dc1a1109 (MIT).
-- See NOTICE, README.md and docs/protocol.md. Wire-level behavior that comes from that
-- project is called out with "ref:" comments (file in crates/lianli-devices/src/wireless/).
--
-- Hardware effect renderers live in effects.luau (pure functions, loaded with `require`), the
-- LCD screen packets in lcd.luau.
--
-- Layout of this file:
--   1. constants and byte helpers
--   2. tinyuz encoder (RGB animation payloads)
--   3. fan type tables
--   4. USB / RF framing and air-gap pacing
--   5. discovery (TX master query, RX GetDev polling)
--   6. fan PWM
--   7. RGB: zone composition, animation upload, drift handling
--   8. keepalive / service loop
--   9. LCD screens: video mode on the TX dongle, screen ids and names
--  10. module API (probe, init, render, apply_mode, set_fan, read_fans, display, shutdown)

local effects = require("effects")
local lcd = require("lcd")

local M = {}

-- ===========================================================================
-- 1. constants and byte helpers
-- ===========================================================================

local EP_OUT = 0x01
local EP_IN = 0x81
local USB_TIMEOUT_MS = 5000

-- USB command bytes (first byte of every 64-byte dongle packet).
local USB_CMD_SEND_RF = 0x10 -- TX: carry one 60-byte slice of an RF frame; RX: GetDev
local USB_CMD_GET_MAC = 0x11 -- TX: query master MAC / clock

-- RF opcodes (second byte of the 240-byte RF frame, after the 0x12 select byte).
local RF_SELECT = 0x12
local RF_PWM = 0x10
local RF_CLOCK_SYNC = 0x14
local RF_SET_RGB = 0x20
local RF_MB_LIGHT_SYNC = 0x27

local RF_DATA_SIZE = 240
local RF_CHUNK_SIZE = 60
local RF_CHUNKS = 4

-- ref: transport.rs. A device that hears a frame too soon after a frame for another
-- target (or of another kind) latches trailing bytes of the earlier frame.
local GAP_AFTER_RGB_MS = 10
local GAP_BETWEEN_FRAMES_MS = 5

local LIVENESS_MS = 15000 -- ref: discovery.rs LIVENESS_TIMEOUT
local ACK_FRESH_MS = 3000 -- ref: discovery.rs ACK_FRESHNESS
local CLOCK_INTERVAL_MS = 1000 -- ref: fan.rs heartbeat, master clock every second
local PWM_KEEPALIVE_MS = 1000 -- ref: fan_speed.rs PWM_KEEPALIVE_INTERVAL
local PWM_RETRY_MS = 100 -- ref: convergence.rs TICK_INTERVAL
local PWM_RETRIES = 10 -- ref: convergence.rs INITIAL_RETRIES
local POLL_INTERVAL_MS = 400
local RGB_RESEND_MS = 1500
local RGB_MAX_ATTEMPTS = 5
local RGB_UPLOAD_DEADLINE_MS = 3000 -- ref: rgb.rs, upload aborted after 3 s
local RGB_MAX_COMPRESSED = 12288 -- ref: rgb.rs MAX_COMPRESSED_BYTES
local RGB_CHUNK_BYTES = 220 -- ref: rgb.rs CHUNK_BYTES
local RGB_HEADER_REPEATS = 4 -- ref: daemon rgb/upload.rs, send_rgb_upload(.., 4)
-- Time budgets (ms). set_fan/read_fans/render run under the manifest call_budget_ms (keep
-- FAST_CALL_MS equal to it); apply_mode, probe and init get the host default of 5 s.
local FAST_CALL_MS = 1500
local SLOW_CALL_MS = 4000

local LOG_PREFIX = "lianli-wireless: "

local function log(msg)
	zrgb.log(LOG_PREFIX .. msg)
end

local function hex(s)
	return (string.gsub(s, ".", function(c)
		return string.format("%02x", string.byte(c))
	end))
end

local function clamp(v, lo, hi)
	if v < lo then
		return lo
	elseif v > hi then
		return hi
	end
	return v
end

local function round(x)
	return math.floor(x + 0.5)
end

local function be16(b, off)
	return buffer.readu8(b, off) * 256 + buffer.readu8(b, off + 1)
end

local function put_be16(b, off, v)
	buffer.writeu8(b, off, (v // 256) % 256)
	buffer.writeu8(b, off + 1, v % 256)
end

local function put_be32(b, off, v)
	buffer.writeu8(b, off, (v // 16777216) % 256)
	buffer.writeu8(b, off + 1, (v // 65536) % 256)
	buffer.writeu8(b, off + 2, (v // 256) % 256)
	buffer.writeu8(b, off + 3, v % 256)
end

local function mac_str(mac)
	return (string.gsub(mac, ".", function(c)
		return string.format("%02x", string.byte(c))
	end))
end

local ZERO_MAC = string.rep("\0", 6)

-- ===========================================================================
-- 2. tinyuz encoder
-- ===========================================================================
-- The fan firmware decompresses RGB animations with tinyuz (sisong/tinyuz, MIT; ref: rgb.rs).
-- This is a small greedy LZ encoder producing a stream the stock tuz decoder accepts: a
-- 4-byte little-endian dictionary size, then flag bits (LSB first, one flag byte allocated
-- lazily inside the stream) interleaved with literal / position bytes, then the stream-end
-- control code. Literal-line runs are not used (always valid, ~12% larger on random data).
-- For solid colors the output is byte-identical to the vendor encoder.

local TUZ_MIN_MATCH = 2 -- tuz_kMinDictMatchLen
local TUZ_BIG_POS = 2048 + 512 + 128 - 1 -- tuz_kBigPosForLen
local TUZ_WINDOW = 4096

local function tuz_compress(input) -- input: Luau buffer; returns string
	local n = buffer.len(input)
	local out = buffer.create(n * 2 + 64)
	local outp = 4 -- reserve the dictionary-size header
	local flag_at, flag_used = -1, 8

	local function put_bit(bit)
		if flag_used == 8 then
			buffer.writeu8(out, outp, 0)
			flag_at = outp
			outp += 1
			flag_used = 0
		end
		if bit ~= 0 then
			buffer.writeu8(out, flag_at, bit32.bor(buffer.readu8(out, flag_at), bit32.lshift(1, flag_used)))
		end
		flag_used += 1
	end

	local function put_byte(v)
		buffer.writeu8(out, outp, v)
		outp += 1
	end

	-- Elias-gamma-like length code: groups of (read_bit - 1) data bits LSB first plus one
	-- continuation bit, outermost group first. Inverse of _def_unpack_len in tuz_dec.c.
	local function put_len(v, read_bit)
		local dbits = read_bit - 1
		local base = bit32.lshift(1, dbits)
		local datas, conts = { v % base }, { 0 }
		v = v // base
		while v > 0 do
			v -= 1
			table.insert(datas, v % base)
			table.insert(conts, 1)
			v = v // base
		end
		for i = #datas, 1, -1 do
			local d = datas[i]
			for k = 0, dbits - 1 do
				put_bit(bit32.band(bit32.rshift(d, k), 1))
			end
			put_bit(conts[i])
		end
	end

	local table_last = {} -- 3-byte key -> most recent position
	local back_dist, have_back, max_dist = 1, false, 1

	local function match_len(p, i)
		local l = 0
		while i + l < n and buffer.readu8(input, p + l) == buffer.readu8(input, i + l) do
			l += 1
		end
		return l
	end

	local function key_at(i)
		return buffer.readu8(input, i) + buffer.readu8(input, i + 1) * 256 + buffer.readu8(input, i + 2) * 65536
	end

	local i = 0
	while i < n do
		local best_len, best_dist = 0, 0
		local cand1 = nil
		if have_back and back_dist <= i then
			cand1 = i - back_dist
			local l = match_len(cand1, i)
			if l > best_len then
				best_len, best_dist = l, back_dist
			end
		end
		if i + 3 <= n then
			local p = table_last[key_at(i)]
			if p ~= nil and i - p <= TUZ_WINDOW and p ~= cand1 then
				local l = match_len(p, i)
				if l > best_len then
					best_len, best_dist = l, i - p
				end
			end
		end
		local min_len = if best_dist >= 128 then 4 else 3
		local adv
		if best_len >= min_len then
			put_bit(0)
			if have_back and best_dist == back_dist then
				put_len(best_len - TUZ_MIN_MATCH, 2)
				put_bit(1)
			else
				put_len(best_len - TUZ_MIN_MATCH - (if best_dist > TUZ_BIG_POS then 1 else 0), 2)
				if have_back then
					put_bit(0)
				end
				if best_dist < 128 then
					put_byte(best_dist)
				else
					local v = best_dist - 128
					put_byte(128 + v % 128)
					put_len(v // 128, 3)
				end
			end
			back_dist = best_dist
			have_back = false
			if best_dist > max_dist then
				max_dist = best_dist
			end
			adv = best_len
		else
			put_bit(1)
			put_byte(buffer.readu8(input, i))
			have_back = true
			adv = 1
		end
		for k = i, i + adv - 1 do
			if k + 3 <= n then
				table_last[key_at(k)] = k
			end
		end
		i += adv
	end

	-- stream end control: dict bit, ctrl type 3, (not-back flag), position byte 0
	put_bit(0)
	put_len(3, 2)
	if have_back then
		put_bit(0)
	end
	put_byte(0)

	buffer.writeu8(out, 0, max_dist % 256)
	buffer.writeu8(out, 1, (max_dist // 256) % 256)
	buffer.writeu8(out, 2, (max_dist // 65536) % 256)
	buffer.writeu8(out, 3, (max_dist // 16777216) % 256)
	return buffer.readstring(out, 0, outp)
end

-- ===========================================================================
-- 3. fan type tables (ref: fan_type.rs)
-- ===========================================================================

-- lcd_pid: USB product id (vendor 0x1cbe) of the fan screens of this family (ref: daemon
-- service/lcd_group_recovery.rs lcd_recovery_groups: SL V3 -> 0x0005, TL V2 -> 0x0006).
local SPECS = {
	slv3_led = { name = "UNI FAN SL V3 Wireless", short = "SL V3", leds = 40, min_duty = 14, lcd_pid = 0x0005 },
	slv3_lcd = { name = "UNI FAN SL V3 Wireless LCD", short = "SL V3 LCD", leds = 40, min_duty = 14, lcd_pid = 0x0005 },
	tlv2_lcd = { name = "UNI FAN TL Wireless LCD", short = "TL V2 LCD", leds = 26, min_duty = 10, lcd_pid = 0x0006 },
	tlv2_led = { name = "UNI FAN TL Wireless", short = "TL V2", leds = 26, min_duty = 11, lcd_pid = 0x0006 },
	slinf = { name = "UNI FAN SL-INF Wireless", short = "SL-INF", leds = 44, min_duty = 11, chain = true },
	clv1 = { name = "UNI FAN CL Wireless", short = "CL", leds = 24, min_duty = 10, cl_filter = true },
	slinfv3 = { name = "UNI FAN SL-INF V3 Wireless", short = "SL-INF V3", leds = 44, min_duty = 10, chain = true },
	slinfv3_lcd = {
		name = "UNI FAN SL-INF V3 Wireless LCD",
		short = "SL-INF V3 LCD",
		leds = 44,
		min_duty = 10,
		chain = true,
	},
	tlv3 = { name = "UNI FAN TL V3 Wireless", short = "TL V3", leds = 26, min_duty = 11 },
	tlv3_lcd = { name = "UNI FAN TL V3 Wireless LCD", short = "TL V3 LCD", leds = 26, min_duty = 11 },
	slv4 = { name = "UNI FAN SL V4 Wireless", short = "SL V4", leds = 52, min_duty = 14 },
	p28v2 = { name = "UNI FAN P28 V2 Wireless", short = "P28 V2", leds = 9, min_duty = 8 },
	clv2 = { name = "UNI FAN CL V2 Wireless", short = "CL V2", leds = 24, min_duty = 10, cl_filter = true },
}

-- ref: WirelessFanType::from_fan_type_byte
local function spec_from_fan_byte(b)
	if b >= 20 and b <= 22 then
		return SPECS.slv3_led
	elseif b >= 23 and b <= 26 then
		return SPECS.slv3_lcd
	elseif b == 27 or (b >= 32 and b <= 35) then
		return SPECS.tlv2_lcd
	elseif b >= 28 and b <= 31 then
		return SPECS.tlv2_led
	elseif b >= 36 and b <= 39 then
		return SPECS.slinf
	elseif b >= 40 and b <= 42 then
		return SPECS.clv1
	elseif b >= 43 and b <= 50 then
		if b == 43 or b == 44 or b == 47 or b == 48 then
			return SPECS.slinfv3_lcd
		end
		return SPECS.slinfv3
	elseif b >= 51 and b <= 58 then
		if b == 51 or b == 52 or b == 55 or b == 56 then
			return SPECS.tlv3_lcd
		end
		return SPECS.tlv3
	elseif b >= 59 and b <= 62 then
		return SPECS.slv4
	elseif b == 63 then
		return SPECS.p28v2
	elseif b == 126 or b == 127 then
		return SPECS.clv2
	end
	return nil
end

-- ref: discovery.rs parse_device_record. Returns spec (or nil) and a label for devices
-- this plugin does not drive (AIO pumps, LED strips, case rings, screens).
local function classify(device_type, fan_types)
	if device_type == 10 or device_type == 11 then
		return nil, "AIO"
	elseif device_type >= 1 and device_type <= 9 then
		return nil, "LED strip"
	elseif device_type == 65 or device_type == 66 or device_type == 88 then
		return nil, "case/screen device"
	end
	for i = 1, 4 do
		if fan_types[i] ~= 0 then
			return spec_from_fan_byte(fan_types[i]), "unknown fan type"
		end
	end
	return nil, "unknown fan type"
end

-- ===========================================================================
-- 4. USB / RF framing and pacing (ref: controller.rs send_rf_packet_addressed, transport.rs)
-- ===========================================================================

local S = {
	tx = nil,
	rx = nil,
	master = nil, -- 6-byte string
	master_channel = 8,
	pages = 1,
	devs = {}, -- mac -> live device record
	order = {}, -- macs in discovery order (slot / slave index)
	groups = {}, -- mac -> group
	group_list = {},
	zones = {}, -- zone id -> { group, index }
	chan_to_group = {},
	last_frame = nil, -- { target, opcode, sent_at }
	last_poll = -1e9,
	last_clock = -1e9,
	call_t0 = 0,
	budget = FAST_CALL_MS,
	target_seq = {}, -- mac -> last command sequence we issued
	screens = {}, -- LCD screens in companion order: { id, name, lcd, dev, pid, hub, port }
	screen_by_id = {},
	video_active = false, -- TX video mode sent (ref: controller.rs video_mode_active)
}

local pkt64 = buffer.create(64)

local function begin_call(budget_ms)
	S.call_t0 = zrgb.clock()
	S.budget = budget_ms or FAST_CALL_MS
end

local function budget_used()
	return zrgb.clock() - S.call_t0
end

local function in_soft_budget()
	return budget_used() < S.budget * 0.75 -- optional work is skipped past this point
end

local function usb_write(dev, data, what)
	local n = dev:write_ep(EP_OUT, data, USB_TIMEOUT_MS)
	if n ~= buffer.len(data) then
		error(string.format("short USB write (%s): %s/%d bytes", what, tostring(n), buffer.len(data)))
	end
end

-- Send one 240-byte RF frame as 4 USB packets: [0x10, chunk, channel, rx_target, 60 bytes].
local function usb_send_rf(rf, channel, rx_target)
	for chunk = 0, RF_CHUNKS - 1 do
		buffer.fill(pkt64, 0, 0)
		buffer.writeu8(pkt64, 0, USB_CMD_SEND_RF)
		buffer.writeu8(pkt64, 1, chunk)
		buffer.writeu8(pkt64, 2, channel)
		buffer.writeu8(pkt64, 3, rx_target)
		buffer.copy(pkt64, 4, rf, chunk * RF_CHUNK_SIZE, RF_CHUNK_SIZE)
		usb_write(S.tx, pkt64, "RF chunk")
		zrgb.sleep(1)
	end
end

-- ref: transport.rs RfPacer::send / gap_before / DongleLink::paced_frame. `target` (6 bytes)
-- and `opcode` identify the frame about to be sent (bytes 2..8 and byte 1 of an RF frame); they
-- decide whether the previous frame's air gap must elapse. `send` writes the USB packets.
local function paced_frame(target, opcode, send)
	local last = S.last_frame
	if last ~= nil and not (last.target == target and last.opcode == opcode) then
		local gap = if last.opcode == RF_SET_RGB then GAP_AFTER_RGB_MS else GAP_BETWEEN_FRAMES_MS
		local wait = gap - (zrgb.clock() - last.sent_at)
		if wait > 0 then
			zrgb.sleep(wait)
		end
	end
	send()
	S.last_frame = { target = target, opcode = opcode, sent_at = zrgb.clock() }
end

local function paced_send(rf, channel, rx_target)
	paced_frame(buffer.readstring(rf, 2, 6), buffer.readu8(rf, 1), function()
		usb_send_rf(rf, channel, rx_target)
	end)
end

local function flush_ep(dev)
	for _ = 1, 16 do
		local r = dev:read_ep(EP_IN, 64, 5)
		if #r == 0 then
			return
		end
	end
end

-- ===========================================================================
-- 5. discovery
-- ===========================================================================

-- ref: discovery.rs is_valid_channel / is_valid_rx / is_valid_address / traffic_channel
local function valid_channel(ch)
	return ch >= 1 and ch <= 39
end
local function valid_rx(rx)
	return rx ~= 0 and rx < 14
end
local function valid_address(ch, rx)
	return valid_channel(ch) and valid_rx(rx)
end
local function traffic_channel(published, master)
	if valid_channel(published) then
		return published
	end
	return master
end

-- ref: controller.rs valid_master_response (r is the full USB reply string)
local function valid_master_response(r)
	if #r < 13 or string.byte(r, 1) ~= USB_CMD_GET_MAC then
		return false
	end
	local any = false
	for i = 2, 7 do
		if string.byte(r, i) ~= 0 then
			any = true
		end
	end
	if not any then
		return false
	end
	local b1, b2, b3, b4 = string.byte(r, 8, 11)
	return (((b1 * 256 + b2) * 256 + b3) * 256 + b4) > 1
end

-- ref: controller.rs discover_master_mac. Channel order: 8, other even 2..38, odd 1..39.
-- The reply carries the TX master MAC (bytes 1..6) and its 0.625 ms clock (bytes 7..10).
local function query_master(deadline_ms)
	local channels = { 8 }
	for ch = 2, 38, 2 do
		if ch ~= 8 then
			table.insert(channels, ch)
		end
	end
	for ch = 1, 39, 2 do
		table.insert(channels, ch)
	end
	local t0 = zrgb.clock()
	for _, ch in ipairs(channels) do
		local attempts = if ch == 8 then 3 else 1
		for attempt = 1, attempts do
			if zrgb.clock() - t0 > deadline_ms then
				return nil
			end
			flush_ep(S.tx)
			buffer.fill(pkt64, 0, 0)
			buffer.writeu8(pkt64, 0, USB_CMD_GET_MAC)
			buffer.writeu8(pkt64, 1, ch)
			usb_write(S.tx, pkt64, "GetMac")
			local r = S.tx:read_ep(EP_IN, 64, 500)
			if valid_master_response(r) then
				S.master = string.sub(r, 2, 7)
				S.master_channel = ch
				return true
			end
		end
	end
	return nil
end

-- ref: discovery.rs parse_device_record / parse_master_record. `rec` is a 42-byte string.
local function parse_record(rec)
	local function u8(k)
		return string.byte(rec, k + 1)
	end
	if #rec < 42 or u8(41) ~= 0x1C then
		return nil
	end
	local mac = string.sub(rec, 1, 6)
	if u8(18) == 0xFF then
		if mac == ZERO_MAC then
			return nil
		end
		return { master_record = true, mac = mac, channel = u8(12) }
	end
	if mac == ZERO_MAC then
		return nil
	end
	local raw_fans = u8(19)
	local fan_count, right_attach
	if raw_fans >= 10 then
		fan_count, right_attach = math.min(raw_fans - 10, 4), true
	else
		fan_count, right_attach = math.min(raw_fans, 4), false
	end
	local fan_types = { u8(24), u8(25), u8(26), u8(27) }
	local rpms, pwm = {}, {}
	for i = 0, 3 do
		rpms[i + 1] = bit32.band(u8(28 + 2 * i), 0x0F) * 256 + u8(29 + 2 * i)
		pwm[i + 1] = u8(36 + i)
	end
	local device_type = u8(18)
	local spec, why = classify(device_type, fan_types)
	return {
		mac = mac,
		master = string.sub(rec, 7, 12),
		channel = u8(12),
		rx = u8(13),
		device_type = device_type,
		fan_count = fan_count,
		right_attach = right_attach,
		fan_types = fan_types,
		effect_index = string.sub(rec, 21, 24),
		sync_mb = bit32.band(u8(28), 0x40) ~= 0,
		rpms = rpms,
		pwm = pwm,
		seq = u8(40),
		spec = spec,
		unsupported = if spec == nil then why else nil,
	}
end

-- One GetDev poll on the RX dongle. Returns a list of parsed records or nil on a bad reply.
-- ref: discovery.rs poll_and_discover. Reply: [0]=0x10 [1]=record count [2..3]=motherboard
-- PWM duty info, then count x 42-byte records starting at byte 4.
local function get_dev()
	local pages = S.pages
	flush_ep(S.rx)
	buffer.fill(pkt64, 0, 0)
	buffer.writeu8(pkt64, 0, USB_CMD_SEND_RF)
	buffer.writeu8(pkt64, 1, pages)
	usb_write(S.rx, pkt64, "GetDev")
	local parts, total, timeout, expect = {}, 0, 100, nil
	local limit = pages * 512
	while total < limit do
		local r = S.rx:read_ep(EP_IN, 64, timeout)
		if #r == 0 then
			break
		end
		table.insert(parts, r)
		total += #r
		timeout = 10
		if expect == nil and total >= 4 then
			local first = parts[1]
			local count = math.min(string.byte(first, 2), pages * 10)
			expect = 4 + count * 42
		end
		if expect ~= nil and total >= expect then
			break
		end
	end
	local resp = table.concat(parts)
	if #resp < 4 or string.byte(resp, 1) ~= USB_CMD_SEND_RF then
		return nil, "missing or invalid GetDev response"
	end
	local reported = string.byte(resp, 2)
	local count = math.min(reported, pages * 10)
	if #resp < 4 + count * 42 then
		return nil, "truncated GetDev response"
	end
	S.pages = math.max(1, (reported + 9) // 10)
	local recs = {}
	for idx = 0, count - 1 do
		local off = 4 + idx * 42
		local rec = parse_record(string.sub(resp, off + 1, off + 42))
		if rec ~= nil then
			table.insert(recs, rec)
		end
	end
	return recs
end

-- Merge a poll into the live device table. The published address (channel/rx) only changes
-- after the same new value was seen 3 times in a row (ref: discovery.rs commit_streak).
local function merge_poll(recs)
	local now = zrgb.clock()
	for _, r in ipairs(recs) do
		if not r.master_record then
			local d = S.devs[r.mac]
			if d == nil then
				d = {
					mac = r.mac,
					pub_channel = 0,
					pub_rx = 0,
					addr_cand = nil,
					addr_n = 0,
					layout_warned = false,
				}
				S.devs[r.mac] = d
				if r.master == S.master then
					table.insert(S.order, r.mac)
				end
				if valid_address(r.channel, r.rx) then
					d.pub_channel, d.pub_rx = r.channel, r.rx
				end
				d.device_type = r.device_type
				d.fan_count = r.fan_count
				d.right_attach = r.right_attach
				d.fan_types = r.fan_types
				d.spec = r.spec
				d.unsupported = r.unsupported
			else
				if d.fan_count ~= r.fan_count or d.device_type ~= r.device_type then
					if not d.layout_warned then
						d.layout_warned = true
						log(string.format("%s changed layout after discovery; restart to pick it up", mac_str(r.mac)))
					end
				end
				if valid_address(r.channel, r.rx) then
					local key = r.channel * 256 + r.rx
					if key == d.pub_channel * 256 + d.pub_rx then
						d.addr_cand, d.addr_n = nil, 0
					elseif d.addr_cand == key then
						d.addr_n += 1
						if d.addr_n >= 3 then
							d.pub_channel, d.pub_rx = r.channel, r.rx
							d.addr_cand, d.addr_n = nil, 0
						end
					else
						d.addr_cand, d.addr_n = key, 1
					end
				end
			end
			d.master = r.master
			d.raw_channel, d.raw_rx = r.channel, r.rx
			d.effect_index = r.effect_index
			d.sync_mb = r.sync_mb
			d.rpms = r.rpms
			d.pwm = r.pwm
			d.seq = r.seq
			d.last_seen = now
			d.raw_seen = now
		end
	end
end

local function poll_now()
	local recs, err = get_dev()
	S.last_poll = zrgb.clock()
	if recs == nil then
		return false, err
	end
	merge_poll(recs)
	return true
end

local function device_fresh(d)
	return d ~= nil and d.raw_seen ~= nil and (zrgb.clock() - d.raw_seen) <= ACK_FRESH_MS
end

local function device_alive(d)
	return d ~= nil and d.last_seen ~= nil and (zrgb.clock() - d.last_seen) <= LIVENESS_MS
end

-- ===========================================================================
-- 6. fan PWM (ref: fan_speed.rs, convergence.rs)
-- ===========================================================================

-- ref: apply_pwm_constraints + reverse_fan_order + prepare_pwm. Input: 4 numbers 0..255.
local function prepare_pwm(g, input)
	local pwm = { input[1], input[2], input[3], input[4] }
	local min_pwm = (g.spec.min_duty * 255) // 100
	for i = 1, 4 do
		local v = pwm[i]
		if i > g.fan_count then
			v = 0
		else
			if v > 0 and v < min_pwm then
				v = min_pwm
			end
			if g.spec.cl_filter then
				if v == 153 or v == 154 then
					v = 152
				elseif v == 155 then
					v = 156
				end
			end
		end
		pwm[i] = v
	end
	if g.right_attach and g.fan_count > 1 then
		local n = g.fan_count
		for i = 1, n // 2 do
			pwm[i], pwm[n + 1 - i] = pwm[n + 1 - i], pwm[i]
		end
	end
	return pwm
end

-- ref: fan_speed.rs build_pwm_packet. data[14]=rx, data[15]=master channel, data[16]=slot.
local function build_pwm_frame(g, pwm)
	local rf = buffer.create(RF_DATA_SIZE)
	buffer.writeu8(rf, 0, RF_SELECT)
	buffer.writeu8(rf, 1, RF_PWM)
	buffer.writestring(rf, 2, g.mac)
	buffer.writestring(rf, 8, S.master)
	buffer.writeu8(rf, 14, g.dev.pub_rx)
	buffer.writeu8(rf, 15, S.master_channel)
	buffer.writeu8(rf, 16, g.slot)
	for i = 1, 4 do
		buffer.writeu8(rf, 16 + i, pwm[i])
	end
	return rf
end

-- ref: convergence.rs pwm_acked (the device rounds to its nearest internal step)
local function pwm_acked(reported, target)
	for i = 1, 4 do
		local r, t = reported[i], target[i]
		if t <= 10 then
			if r ~= t then
				return false
			end
		elseif math.abs(r - t) > 5 then
			return false
		end
	end
	return true
end

local function send_to_group(g, rf)
	local d = g.dev
	paced_send(rf, traffic_channel(d.pub_channel, S.master_channel), d.pub_rx)
end

local function send_pwm(g)
	local rf = build_pwm_frame(g, g.pwm_target)
	send_to_group(g, rf)
	g.pwm_last_sent = zrgb.clock()
end

-- ===========================================================================
-- 7. RGB
-- ===========================================================================

-- ---- zone composition ---------------------------------------------------------
-- Effects come from effects.luau (the L-Connect TL set); the device loops the uploaded
-- animation by itself. Effect ids are "hw:<key>"; older configs used the software ids below.
local EFFECT_BY_ID = {}
for _, e in ipairs(effects.list) do
	EFFECT_BY_ID[e.id] = e
end
EFFECT_BY_ID.rainbow_wave = effects.by_key.rainbow
EFFECT_BY_ID.breathing = effects.by_key.breathing
EFFECT_BY_ID.color_cycle = effects.by_key.color_cycle

local STATIC_INTERVAL_HUNDREDTHS = 5000 * 160 -- ref: send_rgb_direct uses a single 5 s frame
local MAX_INTERVAL_HUNDREDTHS = 6553599 -- ref: rgb.rs, at most 65535.99 RF ticks
local TL_LEDS = 26 -- effects.luau renders the TL layout, 26 LEDs per fan

local function static_state(color)
	local r = clamp(round(color[1]), 0, 255)
	local g = clamp(round(color[2]), 0, 255)
	local b = clamp(round(color[3]), 0, 255)
	return { kind = "static", r = r, g = g, b = b }
end

local function same_effect(a, b)
	if a.kind ~= "effect" or b.kind ~= "effect" then
		return false
	end
	if a.effect ~= b.effect or a.speed ~= b.speed or a.brightness ~= b.brightness or a.reverse ~= b.reverse then
		return false
	end
	if #a.colors ~= #b.colors then
		return false
	end
	for i, c in ipairs(a.colors) do
		local d = b.colors[i]
		if c[1] ~= d[1] or c[2] ~= d[2] or c[3] ~= d[3] then
			return false
		end
	end
	return true
end

local function render_effect(st, fans)
	return effects.render(st.effect, {
		fans = fans,
		speed = st.speed,
		brightness = st.brightness,
		colors = st.colors,
		reverse = st.reverse,
	})
end

-- Split a rendered animation into frame strings of `fans * leds` LEDs. Fans with another LED
-- count than the TL layout get the nearest TL LED of the same fan.
local function anim_frames(a, fans, leds)
	local src = a.leds * 3
	local out = table.create(a.frames)
	if leds == TL_LEDS then
		for k = 0, a.frames - 1 do
			out[k + 1] = buffer.readstring(a.data, k * src, src)
		end
		return out
	end
	local frame = buffer.create(fans * leds * 3)
	for k = 0, a.frames - 1 do
		for fan = 0, fans - 1 do
			for j = 0, leds - 1 do
				local s = k * src + (fan * TL_LEDS + j * TL_LEDS // leds) * 3
				buffer.copy(frame, (fan * leds + j) * 3, a.data, s, 3)
			end
		end
		out[k + 1] = buffer.tostring(frame)
	end
	return out
end

-- Frames of one zone (one fan): a single frame for static / direct zones, otherwise the
-- effect rendered for one fan (cached on the zone state, which is replaced on every change).
local function zone_frames(st, leds)
	if st.kind == "static" then
		st.frame_cache = st.frame_cache or string.rep(string.char(st.r, st.g, st.b), leds)
		return { st.frame_cache }, nil
	elseif st.kind == "direct" then
		return { st.buf or string.rep("\0", leds * 3) }, nil
	end
	if st.anim == nil then
		local a = render_effect(st, 1)
		st.anim = { frames = anim_frames(a, 1, leds), interval = a.interval_hundredths }
	end
	return st.anim.frames, st.anim.interval
end

local function reverse_fan_blocks(frame, fans, leds)
	local parts = {}
	for fan = fans - 1, 0, -1 do
		table.insert(parts, string.sub(frame, fan * leds * 3 + 1, (fan + 1) * leds * 3))
	end
	return table.concat(parts)
end

-- Compose all zones of a group into frames. Returns a list of frame strings, the LED count
-- per frame and the frame interval in hundredths of an RF tick.
--  * every zone runs the same effect with the same parameters: rendered once for the whole
--    group, so the effect flows across the fans (as L-Connect does);
--  * otherwise every fan is rendered on its own and the frames are stitched: the animation
--    takes the longest zone's frame count, shorter zones repeat (frame index modulo their
--    own count), static zones repeat their color, the interval is the first animated zone's.
-- Swap the two halves (top / bottom ring) of every fan block: an upside-down group.
-- ref: lian-li-linux tl/mod.rs render_region (`fan.split_at_mut(13)` + swap).
local function flip_fan_halves(frame, fans, leds)
	local half = (leds // 2) * 3
	local parts = table.create(fans * 2)
	for f = 0, fans - 1 do
		local base = f * leds * 3
		table.insert(parts, string.sub(frame, base + half + 1, base + leds * 3))
		table.insert(parts, string.sub(frame, base + 1, base + half))
	end
	return table.concat(parts)
end

local function compose(g)
	local leds, n = g.spec.leds, g.fan_count
	local first = g.zone_state[1]
	local uniform = first.kind == "effect"
	for z = 2, n do
		if not same_effect(first, g.zone_state[z]) then
			uniform = false
		end
	end
	local frames, interval
	if uniform then
		local a = render_effect(first, n)
		frames, interval = anim_frames(a, n, leds), a.interval_hundredths
	else
		local lists, count = {}, 1
		for z = 1, n do
			local list, iv = zone_frames(g.zone_state[z], leds)
			lists[z] = list
			count = math.max(count, #list)
			interval = interval or iv
		end
		frames = table.create(count)
		local parts = table.create(n)
		for k = 0, count - 1 do
			for z = 1, n do
				local list = lists[z]
				parts[z] = list[k % #list + 1]
			end
			frames[k + 1] = table.concat(parts)
		end
	end
	if g.flipped then
		for k, f in ipairs(frames) do
			frames[k] = flip_fan_halves(f, n, leds)
		end
	end
	if g.reverse_blocks then -- ref: SL-INF right attach, fans chain right-to-left
		for k, f in ipairs(frames) do
			frames[k] = reverse_fan_blocks(f, n, leds)
		end
	end
	-- An animation whose frames are all equal (static colors, the TL "static" effect) is
	-- uploaded as one frame.
	local constant = true
	for k = 2, #frames do
		if frames[k] ~= frames[1] then
			constant = false
			break
		end
	end
	if constant then
		frames = { frames[1] }
	end
	return frames, n * leds, interval or STATIC_INTERVAL_HUNDREDTHS
end

-- ---- upload (ref: rgb.rs WirelessRgbUpload) -----------------------------------
local function fnv1a(bytes_string, h)
	h = h or 0x811C9DC5
	for i = 1, #bytes_string do
		h = bit32.bxor(h, string.byte(bytes_string, i))
		h = (bit32.lshift(h, 24) + h * 403) % 4294967296 -- * 0x01000193 mod 2^32
	end
	return h
end

-- `hundredths`: frame interval in hundredths of the 0.625 ms RF tick (1 ms = 160). Returns nil
-- and the compressed size when the animation does not fit the device.
local function build_upload(raw, frame_count, led_count, hundredths)
	local ticks, fraction = hundredths // 100, hundredths % 100
	local compressed = tuz_compress(buffer.fromstring(raw))
	if #compressed > RGB_MAX_COMPRESSED then
		return nil, #compressed
	end
	local tail = string.char(
		ticks // 256,
		ticks % 256,
		fraction,
		frame_count // 256,
		frame_count % 256,
		led_count,
		0,
		0, -- secondary interval ticks
		0,
		0, -- secondary frame count
		0 -- outer_longest
	)
	local h = fnv1a(tail, fnv1a(compressed))
	-- The high bit keeps the first index byte from ever forming a valid rx slot should a
	-- device latch it as its address (ref: rgb.rs).
	local index = string.char(bit32.bor(h // 16777216, 0x80), (h // 65536) % 256, (h // 256) % 256, h % 256)
	return {
		compressed = compressed,
		frame_count = frame_count,
		led_count = led_count,
		ticks = ticks,
		fraction = fraction,
		effect_index = index,
		packets = (#compressed + RGB_CHUNK_BYTES - 1) // RGB_CHUNK_BYTES + 1,
	}
end

-- ref: rgb.rs WirelessRgbUpload::packet. Index 0 is the header, 1.. carry 220-byte slices.
local function rgb_packet(up, mac, index)
	local rf = buffer.create(RF_DATA_SIZE)
	buffer.writeu8(rf, 0, RF_SELECT)
	buffer.writeu8(rf, 1, RF_SET_RGB)
	buffer.writestring(rf, 2, mac)
	buffer.writestring(rf, 8, S.master)
	buffer.writestring(rf, 14, up.effect_index)
	buffer.writeu8(rf, 18, index)
	buffer.writeu8(rf, 19, up.packets)
	if index == 0 then
		put_be32(rf, 20, #up.compressed)
		put_be16(rf, 25, up.frame_count)
		buffer.writeu8(rf, 27, up.led_count)
		put_be16(rf, 32, up.ticks)
		buffer.writeu8(rf, 34, up.fraction)
		-- 35..40: secondary region timing, always zero
	else
		local off = (index - 1) * RGB_CHUNK_BYTES
		local slice = string.sub(up.compressed, off + 1, off + RGB_CHUNK_BYTES)
		buffer.writestring(rf, 20, slice)
	end
	return rf
end

-- ref: mb_sync.rs. RGB uploads are ignored while the device follows motherboard RGB sync;
-- only the "disable" transition is implemented (RF 0x27, byte 20 = 0).
local function next_target_seq(mac, observed)
	local prev = S.target_seq[mac]
	local base = if prev ~= nil then prev else observed
	local nxt = if base <= 253 then base + 1 else 1
	S.target_seq[mac] = nxt
	return nxt
end

local function build_mb_sync_off_frame(g, seq, slave_index)
	local rf = buffer.create(RF_DATA_SIZE)
	buffer.writeu8(rf, 0, RF_SELECT)
	buffer.writeu8(rf, 1, RF_MB_LIGHT_SYNC)
	buffer.writestring(rf, 2, g.mac)
	buffer.writestring(rf, 8, S.master)
	buffer.writeu8(rf, 14, g.dev.pub_rx)
	buffer.writeu8(rf, 15, S.master_channel)
	buffer.writeu8(rf, 16, slave_index)
	buffer.writeu8(rf, 17, seq)
	buffer.writeu8(rf, 20, 0)
	return rf
end

local function ensure_mb_sync_off(g)
	if not g.dev.sync_mb then
		return
	end
	local slave_index = 0
	for i, mac in ipairs(S.order) do
		if mac == g.mac then
			slave_index = i - 1
		end
	end
	local seq = next_target_seq(g.mac, g.dev.seq)
	log(string.format("%s follows motherboard RGB sync; disabling it (seq %d)", mac_str(g.mac), seq))
	for attempt = 1, 6 do
		send_to_group(g, build_mb_sync_off_frame(g, seq, slave_index))
		zrgb.sleep(150)
		poll_now()
		if not g.dev.sync_mb then
			return
		end
	end
	error("device still follows motherboard RGB sync; could not disable it")
end

local function send_rgb_upload(g, up)
	ensure_mb_sync_off(g)
	local prep = up.prep
	up.prep = nil
	log(
		string.format(
			"%s: RGB upload %s, %d frame(s) x %d LEDs, interval %.2f ms, %d bytes compressed, %d packets (%s)",
			mac_str(g.mac),
			hex(up.effect_index),
			up.frame_count,
			up.led_count,
			(up.ticks * 100 + up.fraction) / 160,
			#up.compressed,
			up.packets,
			prep or "resend"
		)
	)
	local t0 = zrgb.clock()
	for index = 0, up.packets - 1 do
		if zrgb.clock() - t0 > RGB_UPLOAD_DEADLINE_MS or budget_used() > S.budget - 150 then
			error("wireless RGB upload timed out")
		end
		local rf = rgb_packet(up, g.mac, index)
		local repeats = if index == 0 then RGB_HEADER_REPEATS else 1
		for rep = 1, repeats do
			send_to_group(g, rf)
			if rep < repeats then
				zrgb.sleep(if repeats <= 2 then 2 else 20)
			end
		end
	end
	g.rgb_up = up
	g.rgb_sent_at = zrgb.clock()
	g.rgb_attempts = 0
	g.rgb_ok = false
end

-- Recompose a group's zones and upload when the result differs from what the device runs.
-- Build the upload for a frame list. An animation too large for the device loses every other
-- frame (at twice the interval, so it keeps its speed) until it fits.
local function fit_upload(g, frames, led_count, hundredths)
	while true do
		local up, size = build_upload(table.concat(frames), #frames, led_count, hundredths)
		if up ~= nil then
			return up
		end
		if #frames == 1 or hundredths * 2 > MAX_INTERVAL_HUNDREDTHS then
			error(string.format("compressed RGB animation is %d bytes, device limit is %d", size, RGB_MAX_COMPRESSED))
		end
		local kept = {}
		for k = 1, #frames, 2 do
			table.insert(kept, frames[k])
		end
		log(
			string.format(
				"%s: animation of %d frames is %d bytes compressed (limit %d); keeping every other frame",
				mac_str(g.mac),
				#frames,
				size,
				RGB_MAX_COMPRESSED
			)
		)
		frames, hundredths = kept, hundredths * 2
	end
end

local function commit_rgb(g, force)
	local t0 = zrgb.clock()
	local frames, led_count, hundredths = compose(g)
	local t1 = zrgb.clock()
	local up = fit_upload(g, frames, led_count, hundredths)
	up.prep = string.format("render %d ms, compress %d ms", t1 - t0, zrgb.clock() - t1)
	if not force and g.rgb_up ~= nil and g.rgb_up.effect_index == up.effect_index and g.rgb_ok then
		return up
	end
	send_rgb_upload(g, up)
	return up
end

-- ===========================================================================
-- 8. keepalive / service loop
-- ===========================================================================

local function send_clock_sync()
	-- ref: controller.rs master_clock_rf_data. rf[14..64] is the vendor "unset" sentinel 0x14
	-- (sensor values there make fans drop off the receiver); the sensor payload is not sent.
	local rf = buffer.create(RF_DATA_SIZE)
	buffer.writeu8(rf, 0, RF_SELECT)
	buffer.writeu8(rf, 1, RF_CLOCK_SYNC)
	buffer.writestring(rf, 8, S.master)
	buffer.fill(rf, 14, 0x14, 50)
	paced_send(rf, S.master_channel, 0xFF)
	S.last_clock = zrgb.clock()
end

local function service(force_poll)
	local now = zrgb.clock()
	if force_poll or now - S.last_poll >= POLL_INTERVAL_MS then
		local ok, err = poll_now()
		if not ok then
			log("GetDev poll failed: " .. tostring(err))
		end
	end
	if not in_soft_budget() then
		return
	end
	if zrgb.clock() - S.last_clock >= CLOCK_INTERVAL_MS then
		send_clock_sync()
	end
	for _, g in ipairs(S.group_list) do
		if not in_soft_budget() then
			return
		end
		local d = g.dev
		-- fan PWM: retry until the device reports it, keepalive at 1 Hz
		if g.pwm_target ~= nil and device_alive(d) then
			local t = zrgb.clock()
			local acked = device_fresh(d) and pwm_acked(d.pwm, g.pwm_target)
			if acked then
				g.pwm_pending = false
			end
			if g.pwm_pending and g.pwm_retries > 0 and t - g.pwm_last_sent >= PWM_RETRY_MS then
				g.pwm_retries -= 1
				send_pwm(g)
			elseif t - g.pwm_last_sent >= PWM_KEEPALIVE_MS then
				send_pwm(g)
			end
		end
		-- RGB drift: the firmware forgets its loop (idle watchdog, PWM traffic, other apps)
		if g.rgb_up ~= nil and device_fresh(d) and not d.sync_mb then
			if d.effect_index == g.rgb_up.effect_index then
				if not g.rgb_ok then
					log(string.format("%s: device runs RGB loop %s (%d ms after upload, %d resend(s))", mac_str(g.mac), hex(g.rgb_up.effect_index), zrgb.clock() - g.rgb_sent_at, g.rgb_attempts))
				end
				g.rgb_ok = true
				g.rgb_attempts = 0
				g.rgb_warned = false
			elseif zrgb.clock() - g.rgb_sent_at >= RGB_RESEND_MS then
				if g.rgb_attempts < RGB_MAX_ATTEMPTS then
					local attempts = g.rgb_attempts + 1
					log(string.format("%s runs another effect; re-sending RGB loop (attempt %d)", mac_str(g.mac), attempts))
					send_rgb_upload(g, g.rgb_up)
					g.rgb_attempts = attempts
				elseif not g.rgb_warned then
					g.rgb_warned = true
					log(string.format("%s: RGB loop not acknowledged after %d attempts", mac_str(g.mac), RGB_MAX_ATTEMPTS))
				end
			end
		end
	end
end

-- ===========================================================================
-- 9. LCD screens
-- ===========================================================================
-- Every screen of a wireless LCD fan is its own USB device (role `lcd`, any number, optional).
-- The packets are built in lcd.luau. Before a screen accepts host frames, the TX dongle has to
-- switch the fans' radios to video mode (ensure_video_mode below).

-- Per screen. The device worker serves every screen and the RF link from one thread; 5 screens
-- at 15 fps are at most 75 frames (~100 KB each) per second, and the host hands over at most one
-- frame per screen between two fan / RGB calls, so fan control is never starved (README,
-- "Budgets").
local LCD_MAX_FPS = 15

-- ref: wireless/mod.rs CMD_VIDEO_START = decode_command("11010000"): 11 01 00 00, zero padded to
-- 64 bytes. (The same bytes as GetMac on channel 1.)
local USB_CMD_VIDEO_START_ARG = 0x01

-- ref: controller.rs WirelessController::ensure_video_mode, called by the daemon before every
-- frame and brightness command of a TL V2 / SL V3 LCD (service/runtime.rs LcdBackend::Slv3
-- send_frame / set_brightness):
--   * TX: CMD_VIDEO_START, written directly (not paced), then 2 ms;
--   * one paced "frame" whose identity is the all-zero 60-byte slice (target 00..00, opcode 0):
--     per discovered device index 0..count-1 the 64-byte packet [0x10, idx, master channel,
--     0xFF, 0...] followed by 1 ms. count = discovered (live) devices, at least 1; upstream
--     counts every live record the RX reports, also devices bound to another dongle.
-- Sent once; upstream only clears video_mode_active when the controller (re)starts its workers
-- (start_workers), which here is a new driver: every probe starts with video mode off.
local function ensure_video_mode()
	if S.video_active then
		return
	end
	local count = 0
	for _, d in pairs(S.devs) do
		if device_alive(d) then
			count += 1
		end
	end
	count = math.max(count, 1)
	buffer.fill(pkt64, 0, 0)
	buffer.writeu8(pkt64, 0, USB_CMD_GET_MAC)
	buffer.writeu8(pkt64, 1, USB_CMD_VIDEO_START_ARG)
	usb_write(S.tx, pkt64, "video start")
	zrgb.sleep(2)
	paced_frame(ZERO_MAC, 0, function()
		for idx = 0, count - 1 do
			buffer.fill(pkt64, 0, 0)
			buffer.writeu8(pkt64, 0, USB_CMD_SEND_RF)
			buffer.writeu8(pkt64, 1, idx)
			buffer.writeu8(pkt64, 2, S.master_channel)
			buffer.writeu8(pkt64, 3, 0xFF)
			usb_write(S.tx, pkt64, "video prep")
			zrgb.sleep(1)
		end
	end)
	S.video_active = true
	log(string.format("video mode activated with %d device(s)", count))
end

local function safe_id(s)
	return (string.gsub(s, "[^%w_%-]", "_"))
end

-- Parent hub of a USB endpoint ("<bus>/<ports but the last>"), nil when unknown. ref: daemon
-- lcd_group_recovery.rs same_hub: equal bus and port numbers except the last, at least 2 ports.
local function parent_hub(dev)
	local pc = dev.port_chain
	if type(pc) ~= "table" or #pc < 2 then
		return nil
	end
	local parts = {}
	for i = 1, #pc - 1 do
		parts[i] = tostring(pc[i])
	end
	local bus = string.match(dev.path or "", "^usb:(%d+)%-") or ""
	return bus .. "/" .. table.concat(parts, "."), pc[#pc]
end

-- Build S.screens from the `lcd` companions (ordered by path by the host) and return the probe
-- `displays` list. `groups` are the RF groups in display order (index = "Group <n>").
--
-- Display id: "lcd-<USB serial>" (or "lcd-<path>" when the serial is missing or not unique).
-- It never depends on the guess below, so persisted screen settings survive regrouping.
--
-- Name: upstream knows which wireless group a screen belongs to only through the 1a86:2107
-- HID interface on the group's USB hub (wireless/v2_hid.rs query_v2_hid_macs + daemon
-- sync.rs find_wireless_group_mac: same parent hub -> group MAC); it never knows the fan index.
-- The host gives plugins no hub position for HID endpoints, so that link cannot be made here.
-- What is used instead: screens on one parent hub form one LCD group (upstream's own notion,
-- lcd_group_recovery.rs), and a hub is named after an RF group only when exactly one RF group
-- of the matching fan family has exactly as many fans as the hub has screens, and no other hub
-- fits that group. Otherwise the screen is just "螢幕 <n>".
local function setup_screens(list, groups)
	S.screens, S.screen_by_id = {}, {}
	if type(list) ~= "table" then
		return {}
	end
	local serial_count = {}
	for _, d in ipairs(list) do
		if d.serial ~= nil and d.serial ~= "" then
			serial_count[d.serial] = (serial_count[d.serial] or 0) + 1
		end
	end
	local hubs, hub_by_key = {}, {}
	for _, d in ipairs(list) do
		local key = if d.serial ~= nil and d.serial ~= "" and serial_count[d.serial] == 1 then d.serial else d.path
		local hub, port = parent_hub(d)
		local s = { id = "lcd-" .. safe_id(key), lcd = lcd.new(d), dev = d, pid = d.pid, hub = hub, port = port or 0 }
		table.insert(S.screens, s)
		S.screen_by_id[s.id] = s
		if hub ~= nil then
			local h = hub_by_key[hub]
			if h == nil then
				h = { key = hub, pid = d.pid, screens = {}, cands = {} }
				hub_by_key[hub] = h
				table.insert(hubs, h)
			end
			h.mixed = h.mixed or h.pid ~= d.pid
			table.insert(h.screens, s)
		end
	end
	local hubs_fitting = {} -- group index -> number of hubs it fits
	for _, h in ipairs(hubs) do
		table.sort(h.screens, function(a, b)
			return a.port < b.port
		end)
		if not h.mixed then
			for gi, g in ipairs(groups) do
				if g.spec.lcd_pid == h.pid and g.fan_count == #h.screens then
					table.insert(h.cands, gi)
					hubs_fitting[gi] = (hubs_fitting[gi] or 0) + 1
				end
			end
		end
	end
	for _, h in ipairs(hubs) do
		local gi = h.cands[1]
		if #h.cands == 1 and hubs_fitting[gi] == 1 then
			-- The hub ports run opposite to the RF fan index: the screen on the highest port belongs
			-- to fan 1 (verified on hardware 2026-12-06 with one 3-fan and one 2-fan group: each
			-- screen was painted the colour of fan zone f<n> and every pair matched only reversed).
			local n = #h.screens
			for k, s in ipairs(h.screens) do
				s.fan = n - k + 1
				s.name = string.format("群組 %d 風扇 %d 螢幕", gi, s.fan)
				s.group = gi
			end
		end
	end
	local displays, unlinked = {}, 0
	for _, s in ipairs(S.screens) do
		if s.name == nil then
			unlinked += 1
			s.name = string.format("螢幕 %d", unlinked)
		end
		log(
			string.format(
				"screen %s (%s, %04x:%04x): %s%s",
				s.id,
				tostring(s.dev.path),
				s.dev.vid,
				s.pid,
				s.name,
				if s.group ~= nil then " (group matched by hub and fan count)" else ""
			)
		)
		table.insert(displays, {
			id = s.id,
			name = s.name,
			width = lcd.WIDTH,
			height = lcd.HEIGHT,
			shape = "circle",
			format = "jpeg",
			max_fps = LCD_MAX_FPS,
			max_bytes = lcd.MAX_PAYLOAD,
			brightness = true,
			rotation = if s.group ~= nil and groups[s.group].flipped then 180 else 0,
		})
	end
	return displays
end

-- Run one screen operation. Screen IO errors (unplugged or stalled screen) are re-raised as plain
-- errors, so the host reports this screen as failing instead of treating the whole device (the
-- TX/RX pair and every fan) as disconnected.
local function screen_io(s, what, fn, arg)
	local ok, err = pcall(fn, s.lcd, arg, function(msg)
		log(s.id .. ": " .. msg)
	end)
	if not ok then
		error(string.format("%s %s failed: %s", s.id, what, tostring(err)), 0)
	end
end

-- ===========================================================================
-- 10. module API
-- ===========================================================================

local function group_label(groups)
	local family
	for _, g in ipairs(groups) do
		if family == nil then
			family = g.spec.short
		elseif family ~= g.spec.short then
			return "Lian Li Wireless"
		end
	end
	return "Lian Li Wireless (" .. family .. ")"
end

local function bind_handles(dev, companions)
	S.tx = dev
	if companions ~= nil and companions.rx ~= nil then
		S.rx = companions.rx
	end
end

function M.probe(dev, companions, settings)
	settings = settings or {}
	begin_call(SLOW_CALL_MS)
	if companions == nil or companions.rx == nil then
		return nil -- the RX dongle is how bound devices are enumerated; without it nothing works
	end
	bind_handles(dev, companions)
	S.devs, S.order, S.groups, S.group_list, S.zones, S.chan_to_group = {}, {}, {}, {}, {}, {}
	S.pages, S.last_frame, S.target_seq = 1, nil, {}
	S.video_active = false

	if not query_master(2500) then
		error("TX dongle did not answer the master query on any channel")
	end
	log(string.format("TX master %s on channel %d", mac_str(S.master), S.master_channel))

	-- Wait for two consecutive polls that report the same set of devices bound to this master.
	local prev_sig, stable = nil, 0
	for _ = 1, 8 do
		local ok = poll_now()
		if ok then
			local parts = {}
			for _, mac in ipairs(S.order) do
				local d = S.devs[mac]
				if d.master == S.master and device_fresh(d) then
					table.insert(parts, string.format("%s/%d/%d/%d", mac_str(mac), d.fan_count, d.device_type, d.raw_rx))
				end
			end
			table.sort(parts)
			local sig = table.concat(parts, ",")
			if sig == prev_sig and #parts > 0 then
				stable += 1
			else
				stable = 1
			end
			prev_sig = sig
			if stable >= 2 then
				break
			end
		end
		zrgb.sleep(250)
	end

	-- Build groups from devices bound to our master that this plugin can drive.
	local macs = {}
	for _, mac in ipairs(S.order) do
		table.insert(macs, mac)
	end
	table.sort(macs)
	S.order = macs -- ref: the first published device list is ordered by MAC
	local groups = {}
	local setting_list = {}
	for slot, mac in ipairs(S.order) do
		local d = S.devs[mac]
		if d.master ~= S.master then
			-- not bound to this dongle
		elseif d.spec == nil then
			log(string.format("ignoring %s (%s, not supported by this plugin)", mac_str(mac), d.unsupported))
		elseif d.fan_count < 1 then
			log(string.format("ignoring %s (no fans reported)", mac_str(mac)))
		elseif not valid_address(d.pub_channel, d.pub_rx) then
			log(string.format("ignoring %s (no valid RF address reported yet)", mac_str(mac)))
		else
			local g = {
				mac = mac,
				dev = d,
				spec = d.spec,
				fan_count = d.fan_count,
				right_attach = d.right_attach,
				reverse_blocks = d.right_attach and d.spec.chain == true,
				slot = slot,
				zone_state = {},
				pwm_target = nil,
			}
			for z = 1, g.fan_count do
				g.zone_state[z] = static_state({ 0, 0, 0 })
				g.zone_state[z].untouched = true
			end
			table.insert(groups, g)
		end
	end
	if #groups == 0 then
		error("no supported wireless devices are bound to this dongle pair")
	end

	local zones, fans = {}, {}
	for gi, g in ipairs(groups) do
		g.id = "g-" .. mac_str(g.mac)
		g.name = string.format("Group %d (%dx %s)", gi, g.fan_count, g.spec.short)
		S.groups[g.mac] = g
		S.chan_to_group[g.id] = g
		table.insert(S.group_list, g)
		table.insert(fans, {
			id = g.id,
			name = g.name,
			rpm = true,
			pump = false,
			min_percent = g.spec.min_duty,
			allow_zero = false,
		})
		-- Per-group "mounted upside down" switch (L-Connect has the same per group). ref: lian-li-linux
		-- tl/mod.rs render_region `flip`: the two 13-LED halves of every fan swap places.
		local flip_key = "flip_" .. mac_str(g.mac)
		g.flipped = settings[flip_key] == true
		table.insert(setting_list, {
			key = flip_key,
			name = string.format("群組 %d 倒裝", gi),
			description = "風扇倒過來安裝時開啟：每顆風扇的燈光上下對調，這組的螢幕旋轉 180°。",
			type = "bool",
			default = false,
		})
		for z = 1, g.fan_count do
			local zid = string.format("%s-f%d", mac_str(g.mac), z)
			S.zones[zid] = { group = g, index = z }
			local hw = {}
			for _, e in ipairs(effects.list) do
				table.insert(hw, { id = e.id, name = e.name, colors = e.color_count, speed = e.uses_speed })
			end
			table.insert(zones, {
				id = zid,
				name = string.format("群組 %d 風扇 %d", gi, z),
				leds = g.spec.leds,
				kind = "linear",
				hardware_effects = hw,
			})
		end
		log(string.format("group %d: %s %s fans=%d slot=%d rx=%d ch=%d", gi, mac_str(g.mac), g.spec.name, g.fan_count, g.slot, g.dev.pub_rx, g.dev.pub_channel))
	end

	local displays = setup_screens(companions.lcd, groups)

	return {
		settings = setting_list,
		name = group_label(groups),
		vendor = "Lian Li",
		max_fps = 1, -- the RF link cannot stream frames; see README (render is a throttled fallback)
		zones = zones,
		fans = fans,
		displays = displays,
	}
end

function M.init(dev, companions)
	begin_call(SLOW_CALL_MS)
	bind_handles(dev, companions)
	S.last_frame = nil
	send_clock_sync()
	log("initialized")
end

-- Fallback path for modes the device cannot run by itself (per-LED "direct" colors and
-- software effects): the frame becomes a static one-frame upload, at most once per
-- RGB_RESEND_MS per group. Not a streaming path.
function M.render(dev, frame)
	begin_call()
	bind_handles(dev, nil)
	local touched = {}
	for zid, buf in pairs(frame) do
		local z = S.zones[zid]
		if z ~= nil then
			local g = z.group
			local bytes = buffer.readstring(buf, 0, buffer.len(buf))
			local cur = g.zone_state[z.index]
			if cur.kind ~= "direct" or cur.buf ~= bytes then
				g.zone_state[z.index] = { kind = "direct", buf = bytes }
				touched[g] = true
			end
		end
	end
	for g in pairs(touched) do
		g.rgb_dirty = true
	end
	for _, g in ipairs(S.group_list) do
		if g.rgb_dirty and (g.rgb_sent_at == nil or zrgb.clock() - g.rgb_sent_at >= RGB_RESEND_MS) then
			g.rgb_dirty = false
			commit_rgb(g, false)
		end
	end
	service(false)
end

local function parse_color(c)
	if type(c) ~= "table" then
		return nil
	end
	local r, g, b = c.r or c[1], c.g or c[2], c.b or c[3]
	if r == nil or g == nil or b == nil then
		return nil
	end
	return { r, g, b }
end

function M.apply_mode(dev, zone_id, mode)
	begin_call(SLOW_CALL_MS)
	bind_handles(dev, nil)
	local z = S.zones[zone_id]
	if z == nil then
		error("unknown zone " .. tostring(zone_id))
	end
	local g = z.group
	local new_state
	local kind = mode.mode
	if kind == "off" then
		new_state = static_state({ 0, 0, 0 })
	elseif kind == "static" then
		local c = parse_color(mode.color)
		if c == nil then
			error("static mode needs a color")
		end
		new_state = static_state(c)
	elseif kind == "effect" then
		local e = EFFECT_BY_ID[mode.effect]
		if e == nil then
			if string.sub(mode.effect, 1, 3) == "hw:" then
				error("unknown hardware effect " .. mode.effect)
			end
			return false -- let the runtime render it in software (throttled fallback)
		end
		local p = mode.params or {}
		local colors = {}
		if type(p.colors) == "table" then
			for _, pc in ipairs(p.colors) do
				local c = parse_color(pc)
				if c ~= nil then
					table.insert(colors, c)
				end
			end
		end
		local brightness = clamp(p.brightness or 100, 0, 100)
		if brightness == 0 then
			new_state = static_state({ 0, 0, 0 }) -- brightness 0 is off
		else
			new_state = {
				kind = "effect",
				effect = e.key,
				speed = clamp(p.speed or 50, 0, 100),
				brightness = brightness,
				reverse = p.reverse == true,
				colors = colors, -- empty: the effect's default colors
			}
		end
	else
		return false -- "direct" and anything unknown: software rendering via render()
	end
	g.zone_state[z.index] = new_state
	-- Deferred: the host calls M.flush once after offering every changed zone, so a change to
	-- several fans of one group becomes a single radio upload (back-to-back uploads to the
	-- same group were observed to get lost on hardware).
	g.mode_dirty = true
	return true
end

function M.flush(dev)
	begin_call(SLOW_CALL_MS)
	bind_handles(dev, nil)
	for _, g in ipairs(S.group_list) do
		if g.mode_dirty then
			g.mode_dirty = false
			commit_rgb(g, false)
		end
	end
	service(false)
end

function M.set_fan(dev, channel, percent)
	begin_call()
	bind_handles(dev, nil)
	local g = S.chan_to_group[channel]
	if g == nil then
		error("unknown fan channel " .. tostring(channel))
	end
	if not device_alive(g.dev) then
		error("wireless device is not reporting (powered off or out of range)")
	end
	local raw = clamp(round(percent * 255 / 100), 0, 255)
	local target = prepare_pwm(g, { raw, raw, raw, raw })
	local d = g.dev
	-- ref: fan_speed.rs send_fan_pwm: send when the device reports something different or
	-- the 1 s keepalive is due.
	local needs = false
	for i = 1, 4 do
		local t, r = target[i], d.pwm[i]
		if math.abs(t - r) > 5 or (t <= 10 and r ~= t) then
			needs = true
		end
	end
	local changed = g.pwm_target == nil
	if not changed then
		for i = 1, 4 do
			if g.pwm_target[i] ~= target[i] then
				changed = true
			end
		end
	end
	g.pwm_target = target
	if needs or changed or g.pwm_last_sent == nil or zrgb.clock() - g.pwm_last_sent >= PWM_KEEPALIVE_MS then
		g.pwm_pending = true
		g.pwm_retries = PWM_RETRIES
		send_pwm(g)
		-- Confirm quickly; PWM frames can be lost on the RF link.
		for _ = 1, 3 do
			if budget_used() > S.budget * 0.45 then
				break
			end
			zrgb.sleep(PWM_RETRY_MS)
			poll_now()
			if device_fresh(d) and pwm_acked(d.pwm, target) then
				g.pwm_pending = false
				break
			end
			g.pwm_retries -= 1
			send_pwm(g)
		end
	end
	service(false)
end

function M.read_fans(dev)
	begin_call()
	bind_handles(dev, nil)
	service(true)
	local out = {}
	for _, g in ipairs(S.group_list) do
		local d = g.dev
		if device_alive(d) then
			local sum, n = 0, 0
			for i = 1, g.fan_count do
				if d.rpms[i] > 0 then
					sum += d.rpms[i]
					n += 1
				end
			end
			out[g.id] = if n > 0 then round(sum / n) else 0
		end
	end
	return out
end

-- ref: daemon service/runtime.rs LcdBackend::send_frame (Slv3 backend): the TX video mode is
-- ensured first, then the screen gets its (lazy init and) frame.
function M.display(dev, display_id, image)
	begin_call()
	bind_handles(dev, nil)
	local s = S.screen_by_id[display_id]
	if s == nil then
		error("unknown display " .. tostring(display_id))
	end
	ensure_video_mode()
	screen_io(s, "frame", lcd.send_frame, image)
end

-- ref: daemon service/runtime.rs LcdBackend::set_brightness (Slv3 backend), same order.
function M.set_display_brightness(dev, display_id, percent)
	begin_call()
	bind_handles(dev, nil)
	local s = S.screen_by_id[display_id]
	if s == nil then
		error("unknown display " .. tostring(display_id))
	end
	ensure_video_mode()
	screen_io(s, "brightness", lcd.set_brightness, percent)
end

function M.shutdown(dev)
	begin_call(SLOW_CALL_MS)
	-- Nothing is sent on purpose: with PWM traffic gone the fans fall back to their own
	-- default curve, and the last uploaded RGB loop keeps running on the device. The screens
	-- keep their last frame and brightness (the host sends brightness 0 itself for "off").
	log("shutdown: stopped keepalive traffic")
end

return M
