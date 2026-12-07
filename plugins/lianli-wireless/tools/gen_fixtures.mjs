// Generates tests/fixtures/*.json (+ .actions) for zerorgb's `plugin_run --fixture`.
// Run:  node tools/gen_fixtures.mjs   (from the plugin directory)
// The fixtures script a virtual TX/RX dongle pair (plus LCD fan screens for the lcd_* cases); the
// `golden` object tells rf-golden (`capture` / `expect`, RF side) and lcd-golden (`lcd`, screen
// packets) what to expect (see tools/rf-golden/src/main.rs, tools/lcd-golden/src/main.rs).
import { writeFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "tests", "fixtures");
mkdirSync(out, { recursive: true });

const h = (n, w = 2) => n.toString(16).padStart(w, "0");
const MASTER = "e8c4b2a09f10";

/** One 42-byte GetDev record. */
function rec(o) {
  const rpms = o.rpms ?? [0, 0, 0, 0];
  const flags = o.flags ?? [0, 0, 0, 0];
  const ft = o.ftypes ?? [0, 0, 0, 0];
  const pwm = o.pwm ?? [0, 0, 0, 0];
  let s = o.mac + (o.master ?? MASTER) + h(o.ch ?? 8) + h(o.rx ?? 2) + "00000000" + h(o.type ?? 0) + h(o.fans);
  s += o.effect ?? "00000001";
  s += ft.map((b) => h(b)).join("");
  for (let i = 0; i < 4; i++) s += h(flags[i] | (rpms[i] >> 8)) + h(rpms[i] & 255);
  s += pwm.map((b) => h(b)).join("");
  s += h(o.seq ?? 5) + "1c";
  if (s.length !== 84) throw new Error("record length " + s.length);
  return s;
}

/** GetDev reply split into 64-byte USB packets (one scripted response rule per packet). */
function getdevRules(records) {
  const body = "10" + h(records.length) + "0000" + records.join("");
  const bytes = body.match(/../g);
  const rules = [];
  for (let i = 0; i < bytes.length; i += 64) {
    rules.push({ ep: "0x01", prefix: "1001", reply_ep: "0x81", reply: bytes.slice(i, i + 64).join("") });
  }
  return rules;
}

function endpoints(records, v2 = false) {
  const ids = v2 ? ["0x1a86", "0xe304", "0xe305"] : ["0x0416", "0x8040", "0x8041"];
  return [
    {
      transport: "usb", name: "tx", vid: ids[0], pid: ids[1], serial: "SLV3TX_V1.6", product: "SLV3TX_V1.6",
      port_chain: [14, 7, 3],
      responses: [{ ep: "0x01", prefix: "11", reply_ep: "0x81", reply: `11 ${MASTER} 0000ffff 0105` }],
    },
    {
      transport: "usb", name: "rx", vid: ids[0], pid: ids[2], serial: "SLV3RX_V1.6", product: "SLV3RX_V1.6",
      port_chain: [14, 7, 2],
      responses: getdevRules(records),
    },
  ];
}

function write(name, description, eps, golden, actions) {
  writeFileSync(join(out, name + ".json"), JSON.stringify({ description, endpoints: eps, golden }, null, 2) + "\n");
  writeFileSync(join(out, name + ".actions"), actions.join("\n") + "\n");
}

const RED = [255, 0, 0], GREEN = [0, 255, 0], BLUE = [0, 0, 255], BLACK = [0, 0, 0];
const st = (c) => ({ static: c });
const TL = "d4a1c0e5f801";
const tl = rec({ mac: TL, fans: 3, ftypes: [32, 32, 32, 0], rpms: [1234, 1210, 1198, 0], pwm: [128, 128, 128, 0] });

// 1. fan duty + rpm ---------------------------------------------------------------------------
write(
  "tl_v2_lcd_3fan_pwm",
  "One TL V2 LCD group (3 fans) bound to the TX master; fan duty and RPM read-back. The scripted GetDev reply already reports PWM 128, so the 50% command is acknowledged at once; 5% is raised to the 10% floor (25).",
  endpoints([tl]),
  {
    capture: ["desc", "rf:10", "rpm"], dedupe: ["rf:10"],
    expect: [
      { descriptor: true },
      { pwm: { mac: TL, percent: 50 } },
      { pwm: { mac: TL, percent: 5 } },
      { rpm: { ["g-" + TL]: 1214 } },
    ],
  },
  [`fan:g-${TL}:50`, `fan:g-${TL}:5`, "rpm"],
);

// 2. static colors -------------------------------------------------------------------------------
write(
  "tl_v2_lcd_3fan_rgb_static",
  "Per-fan static colors on a 3-fan TL V2 LCD group. Each apply_mode re-uploads the whole group (one-frame loop, header sent 4 times).",
  endpoints([tl]),
  {
    capture: ["rf:20"], dedupe: [],
    expect: [
      { rgb: { mac: TL, zones: [st(RED), st(BLACK), st(BLACK)] } },
      { rgb: { mac: TL, zones: [st(RED), st(GREEN), st(BLACK)] } },
      { rgb: { mac: TL, zones: [st(RED), st(GREEN), st(BLUE)] } },
    ],
  },
  [`static:${TL}-f1:#ff0000`, `static:${TL}-f2:#00ff00`, `static:${TL}-f3:#0000ff`],
);

// 3. device-side looping effects -----------------------------------------------------------------
const fx = (effect, speed) => ({ effect, speed, brightness: 100, reverse: false });
write(
  "tl_v2_lcd_3fan_rgb_effects",
  "Looping animations (hw:rainbow, hw:color_cycle, hw:breathing) uploaded as compressed multi-frame loops.",
  endpoints([tl]),
  {
    capture: ["rf:20"], dedupe: [],
    expect: [
      { rgb: { mac: TL, zones: [fx("rainbow", 60), st(BLACK), st(BLACK)] } },
      { rgb: { mac: TL, zones: [fx("rainbow", 60), fx("color_cycle", 80), st(BLACK)] } },
      { rgb: { mac: TL, zones: [fx("rainbow", 60), fx("color_cycle", 80), fx("breathing", 20)] } },
    ],
  },
  [`effect:${TL}-f1:hw:rainbow:60`, `effect:${TL}-f2:hw:color_cycle:80`, `effect:${TL}-f3:hw:breathing:20`],
);

// 3b. one effect on the whole group ------------------------------------------------------------
write(
  "tl_v2_lcd_3fan_rgb_group_effect",
  "hw:meteor on one fan, then two, then all three fans of a TL V2 LCD group: fans with different modes are rendered one by one and stitched; once every fan runs the same effect it is rendered once over the group (176 frames, the meteor runs across all fans).",
  endpoints([tl]),
  {
    capture: ["rf:20"], dedupe: [],
    expect: [
      { rgb: { mac: TL, zones: [fx("meteor", 60), st(BLACK), st(BLACK)] } },
      { rgb: { mac: TL, zones: [fx("meteor", 60), fx("meteor", 60), st(BLACK)] } },
      { rgb: { mac: TL, zones: [fx("meteor", 60), fx("meteor", 60), fx("meteor", 60)] } },
    ],
  },
  [`effect:${TL}-f1:hw:meteor:60`, `effect:${TL}-f2:hw:meteor:60`, `effect:${TL}-f3:hw:meteor:60`],
);

// 4. SL-INF chained right-to-left ----------------------------------------------------------------
const INF = "0f0e0d0c0b0a";
const inf = rec({ mac: INF, fans: 13, ftypes: [36, 36, 36, 0], rpms: [900, 910, 905, 0], pwm: [153, 153, 153, 0], ch: 12, rx: 3 });
write(
  "sl_inf_right_attach",
  "SL-INF group reporting fan_num >= 10 (right attach): fan blocks are reversed on the wire; the device sits on RF channel 12, so frames use it instead of the master channel.",
  endpoints([inf]),
  {
    capture: ["desc", "rf:10", "rf:20"], dedupe: ["rf:10"],
    expect: [
      { descriptor: true },
      { pwm: { mac: INF, percent: 60 } },
      { rgb: { mac: INF, zones: [st(RED), st(BLACK), st(BLACK)] } },
      { rgb: { mac: INF, zones: [st(RED), st(GREEN), st(BLACK)] } },
      { rgb: { mac: INF, zones: [st(RED), st(GREEN), st(BLUE)] } },
    ],
  },
  [`fan:g-${INF}:60`, `static:${INF}-f1:#ff0000`, `static:${INF}-f2:#00ff00`, `static:${INF}-f3:#0000ff`],
);

// 5. motherboard RGB sync must be switched off first -------------------------------------------
const mb = rec({ mac: TL, fans: 3, ftypes: [32, 32, 32, 0], rpms: [1234, 1210, 1198, 0], flags: [0x40, 0, 0, 0], pwm: [128, 128, 128, 0], seq: 5 });
write(
  "mb_sync_disable",
  "The device reports the motherboard-sync flag (0x40 in the status byte). An RGB request first sends the RF 0x27 'disable' command with cmd_seq 6; the scripted reply never clears the flag, so the request fails after 6 attempts and no RGB upload is sent. (plugin_run exits non-zero for this case, by design.)",
  endpoints([mb]),
  { capture: ["rf:27", "rf:20"], dedupe: ["rf:27"], expect_failure: true, expect: [{ mb_off: { mac: TL } }] },
  [`static:${TL}-f1:#112233`],
);

// 6. mixed bus: AIO, strimer, foreign master, two supported groups ---------------------------------------
const AIO = "0c0000000001", STR = "0c0000000002", SLV3 = "1b2c3d4e5f60", FOREIGN = "aabbccddee01";
const mixed = [
  rec({ mac: AIO, type: 10, fans: 2, ftypes: [0, 0, 0, 30], rpms: [1000, 1000, 0, 2000] }),
  rec({ mac: STR, type: 3, fans: 0 }),
  rec({ mac: SLV3, fans: 2, ftypes: [20, 20, 0, 0], rpms: [1500, 1480, 0, 0], flags: [0x20, 0x20, 0, 0], pwm: [77, 77, 0, 0], rx: 5 }),
  rec({ mac: TL, fans: 3, ftypes: [32, 32, 32, 0], rpms: [1234, 1210, 1198, 0], pwm: [128, 128, 128, 0], rx: 2 }),
  rec({ mac: FOREIGN, master: "112233445566", fans: 3, ftypes: [28, 28, 28, 0], rpms: [800, 800, 800, 0] }),
];
write(
  "mixed_bus",
  "Five records on the bus: AIO and LED strip bound to this master (ignored, but they occupy RF slots), an SL V3 group (14% floor), a TL V2 group, and a TL V2 LED group bound to a foreign master (ignored). The PWM slot index counts every device bound to this master, in MAC order.",
  endpoints(mixed),
  {
    capture: ["getmac", "desc", "rf:10", "rpm"], dedupe: ["getmac", "rf:10"],
    expect: [
      { getmac: true },
      { descriptor: true },
      { pwm: { mac: SLV3, percent: 30 } },
      { pwm: { mac: TL, percent: 50 } },
      { rpm: { ["g-" + SLV3]: 1490, ["g-" + TL]: 1214 } },
    ],
  },
  [`fan:g-${SLV3}:30`, `fan:g-${TL}:50`, "rpm"],
);

// 7. V2 dongles --------------------------------------------------------------------------------
const slv3 = rec({ mac: SLV3, fans: 2, ftypes: [20, 20, 0, 0], rpms: [1500, 1480, 0, 0], pwm: [255, 255, 0, 0] });
write(
  "v2_dongles",
  "V2 hardware ids (1a86:e304 TX, 1a86:e305 RX) with one 2-fan SL V3 group; full-speed command.",
  endpoints([slv3], true),
  {
    capture: ["getmac", "desc", "rf:10", "rpm"], dedupe: ["getmac", "rf:10"],
    expect: [
      { getmac: true },
      { descriptor: true },
      { pwm: { mac: SLV3, percent: 100 } },
      { rpm: { ["g-" + SLV3]: 1490 } },
    ],
  },
  [`fan:g-${SLV3}:100`, "rpm"],
);
// 8. render() fallback ------------------------------------------------------------------------
write(
  "render_direct",
  "The fallback path for per-LED / software-rendered modes: a frame delivered through render() becomes a one-frame upload (same bytes as a static color of the same value).",
  endpoints([tl]),
  { capture: ["rf:20"], dedupe: [], expect: [{ rgb: { mac: TL, zones: [st([0x33, 0x66, 0x99]), st(BLACK), st(BLACK)] } }] },
  [`render:${TL}-f1:#336699`],
);

// 9. LCD fan screens ---------------------------------------------------------------------------
// Each screen is its own USB device (1cbe:0006 TL V2, 1cbe:0005 SL V3), a `lcd` companion of the
// TX. A single scripted reply answers every OUT packet of a screen: byte 0 = 0x0a ("GetVer"
// style), text from offset 8. Headers are encrypted and carry a timestamp, so a prefix rule
// cannot tell the commands apart. Display ids are "lcd-<serial>". In the transcript a single
// screen is labelled `lcd`, several are `lcd#1`, `lcd#2`, ... in USB path order.
const LCD_REPLY = "0a00000000000000" + Buffer.from("TL-LCD-FW-TEST\0\0\0\0\0\0\0\0\0\0").toString("hex");
function lcdEp(name, serial, port_chain, { pid = "0x0006", product = "TL-LCD Wireless-1.4", reply = true } = {}) {
  const ep = {
    transport: "usb", name, vid: "0x1cbe", pid, serial, product, port_chain, driver: "WINUSB",
    interfaces: [{
      number: 0, class: 255,
      endpoints: [{ address: "0x01", kind: "bulk", max_packet_size: 512 }, { address: "0x81", kind: "bulk", max_packet_size: 512 }],
    }],
  };
  if (reply) ep.responses = [{ ep: "0x01", prefix: "", reply_ep: "0x81", reply: LCD_REPLY }];
  return ep;
}
const BIG = "tests/data/solid400.jpg", SMALL = "tests/data/small64.jpg";
const LCD1 = "07617ad27b1712a6";
const lcd1 = (opts) => lcdEp("lcd1", LCD1, [14, 3, 4], opts);

write(
  "lcd_image_frames",
  "One TL V2 LCD screen next to its 3-fan group: lazy init (revision, frame rate, GetVer), then a large and a small frame (padding of the reused buffer must be cleared).",
  [...endpoints([tl]), lcd1()],
  { lcd: { lcd: [{ image: BIG }, { image: SMALL }] } },
  [`image:lcd-${LCD1}:${BIG}`, `image:lcd-${LCD1}:${SMALL}`, "shutdown"],
);

const LUT = [0, 25, 37, 50, 62, 75, 100, 10, 90];
write(
  "lcd_brightness_lut",
  "Screen brightness LUT: anchors (0, 25, 50, 75, 100) and interpolated values (37, 62, 10, 90).",
  [...endpoints([tl]), lcd1()],
  { lcd: { lcd: LUT.map((p) => ({ brightness: p })) } },
  LUT.map((p) => `brightness:lcd-${LCD1}:${p}`),
);

write(
  "lcd_no_reply",
  "The screen never answers: the plugin must not fail on empty reads.",
  [...endpoints([tl]), lcd1({ reply: false })],
  { lcd: { lcd: [{ image: BIG }, { brightness: 50 }, { image: SMALL }] } },
  [`image:lcd-${LCD1}:${BIG}`, `brightness:lcd-${LCD1}:50`, `image:lcd-${LCD1}:${SMALL}`],
);

const SLV3_LCD = "SLV3-LCD-TEST";
write(
  "lcd_slv3_pid",
  "SL V3 LCD screen (1cbe:0005) next to a 2-fan SL V3 group: same protocol.",
  [...endpoints([slv3]), lcdEp("lcd1", SLV3_LCD, [14, 3, 4], { pid: "0x0005", product: "SLV3-LCD Wireless" })],
  { lcd: { lcd: [{ image: SMALL }] } },
  [`image:lcd-${SLV3_LCD}:${SMALL}`],
);

// The user's layout: two TL V2 LCD groups (3 + 2 fans) bound to the master, every group with
// its screens on its own USB hub.
const GA = "b8c85d6232e1", GB = "ef10dc6232e1";
const ga = rec({ mac: GA, fans: 3, ftypes: [32, 32, 32, 0], rpms: [1215, 1220, 1210, 0], pwm: [128, 128, 128, 0], rx: 2 });
const gb = rec({ mac: GB, fans: 2, ftypes: [32, 32, 0, 0], rpms: [1190, 1200, 0, 0], pwm: [128, 128, 0, 0], rx: 3 });
const B1 = "1f2e3d4c5b6a7980", B2 = "2a3b4c5d6e7f8091";
write(
  "lcd_video_mode",
  "Two RF groups, two screens on group B's hub. The first screen command sends the TX video mode sequence once (11 01, then one 10 <idx> <master ch> ff packet per discovered device: 2), paced between the PWM frames; later screen commands do not repeat it. Display lcd-<serial> drives exactly its own USB device (lcd#1 = first by path, lcd#2 = second).",
  [...endpoints([ga, gb]), lcdEp("lcdb1", B1, [14, 5, 1]), lcdEp("lcdb2", B2, [14, 5, 2])],
  {
    capture: ["video", "rf:10"], dedupe: ["rf:10"],
    expect: [{ pwm: { mac: GA, percent: 50 } }, { video: true }, { pwm: { mac: GA, percent: 60 } }],
    lcd: { "lcd#1": [{ image: BIG }], "lcd#2": [{ brightness: 40 }, { image: SMALL }] },
  },
  [`fan:g-${GA}:50`, `image:lcd-${B1}:${BIG}`, `brightness:lcd-${B2}:40`, `image:lcd-${B2}:${SMALL}`, `fan:g-${GA}:60`],
);

// Five screens: three on group A's hub, two on group B's (the user's hardware), in path order
// lcd#1..lcd#5. Display names are checked by crates/zerorgb-plugin-host/tests/lianli_wireless_lcd.rs.
const A1 = "07617ad27b1712a6", A2 = "3c4d5e6f708192a3", A3 = "4d5e6f708192a3b4";
write(
  "lcd_five_screens",
  "The user's layout: groups of 3 and 2 TL V2 LCD fans, five screens on two hubs. A brightness command on the fourth screen by path reaches only that USB device (video mode first: 2 discovered devices).",
  [
    ...endpoints([ga, gb]),
    lcdEp("lcd1", A1, [14, 3, 1]), lcdEp("lcd2", A2, [14, 3, 2]), lcdEp("lcd3", A3, [14, 3, 3]),
    lcdEp("lcd4", B1, [14, 5, 1]), lcdEp("lcd5", B2, [14, 5, 2]),
  ],
  { capture: ["video"], dedupe: [], expect: [{ video: true }], lcd: { "lcd#4": [{ brightness: 75 }] } },
  [`brightness:lcd-${B1}:75`],
);
console.log("fixtures written to", out);
