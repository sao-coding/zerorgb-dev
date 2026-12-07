// Generates tests/fixtures/*.json (+ .actions) for zerorgb's `plugin_run --fixture` (lcd_* and led_* cases).
// Run:  node tools/gen_fixtures.mjs   (from the plugin directory)
// The `golden` object tells lcd-golden / led-golden what to expect (tools/*-golden/src/main.rs).
// Action names `image:` and `brightness:` are the display actions of the host harness; see
// README.md ("Tests") for how they are emulated while the harness lacks them.
import { writeFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "tests", "fixtures");
mkdirSync(out, { recursive: true });

// A single scripted reply answers every OUT packet (header bytes are encrypted and carry a
// timestamp, so a prefix rule cannot tell the commands apart). Byte 8 is the "buffer level"
// of a frame acknowledgement.
const reply = (level) => "00".repeat(8) + level.toString(16).padStart(2, "0") + "00".repeat(7);

function endpoint({ level = null } = {}) {
  const ep = {
    transport: "usb",
    name: "main",
    vid: "0x1cbe",
    pid: "0xa088",
    serial: "6640972664a28700", // the user's Universal Screen 8.8"
    product: '8.8" Universal Screen-1.5',
    port_chain: [14, 3, 2],
    driver: "WINUSB",
    interfaces: [
      {
        number: 0,
        class: 255,
        endpoints: [
          { address: "0x01", kind: "bulk", max_packet_size: 512 },
          { address: "0x81", kind: "bulk", max_packet_size: 512 },
        ],
      },
    ],
  };
  if (level !== null) ep.responses = [{ ep: "0x01", prefix: "", reply_ep: "0x81", reply: reply(level) }];
  return ep;
}

function write(name, description, ep, actions, steps) {
  const fx = { description, endpoints: [ep], golden: { steps } };
  writeFileSync(join(out, `${name}.json`), JSON.stringify(fx, null, 2) + "\n");
  writeFileSync(join(out, `${name}.actions`), actions.join("\n") + "\n");
}

const BIG = "tests/data/solid480x1920.jpg";
const SMALL = "tests/data/small64.jpg";

write(
  "lcd_frames_idle",
  "Init at open (StopPlay, GetVer, frame rate, GetH264Block, StopClock), then two frames; the buffer level is 0.",
  endpoint({ level: 0 }),
  [`image:lcd:${BIG}`, `image:lcd:${SMALL}`, "shutdown"],
  [{ image: BIG, polls: 0 }, { image: SMALL, polls: 0 }],
);

write(
  "lcd_frames_busy",
  "The frame acknowledgement reports buffer level 5 (> 3) and every QueryBlock reply stays at 5: the plugin polls 8 times and goes on.",
  endpoint({ level: 5 }),
  [`image:lcd:${SMALL}`, "brightness:lcd:50"],
  [{ image: SMALL, polls: 8 }, { brightness: 50 }],
);

write(
  "lcd_brightness",
  "Brightness is sent as the plain percentage (no lookup table on this panel).",
  endpoint({ level: 0 }),
  [0, 1, 50, 99, 100].map((p) => `brightness:lcd:${p}`),
  [0, 1, 50, 99, 100].map((p) => ({ brightness: p })),
);

write(
  "lcd_no_reply",
  "The device never answers: the plugin must not fail, and must not poll.",
  endpoint(),
  [`image:lcd:${SMALL}`, "brightness:lcd:30"],
  [{ image: SMALL, polls: 0 }, { brightness: 30 }],
);

// ---- led_* cases: LCD primary + LED ring companion (role "led") -------------------------
// The LED MCU of the Universal Screen 8.8" sits behind the same hub as the LCD (port chain
// [14,3,3] next to the LCD's [14,3,2]); serial is invented because it enumerates without one.
function ledEndpoint(chain) {
  return {
    transport: "usb",
    name: "led",
    vid: "0x0416",
    pid: "0x8050",
    serial: "LED-1.0-TEST",
    product: '8.8" LED-1.0',
    port_chain: chain,
    driver: "WINUSB",
    interfaces: [
      {
        number: 0,
        class: 255,
        endpoints: [
          { address: "0x01", kind: "bulk", max_packet_size: 64 },
          { address: "0x81", kind: "bulk", max_packet_size: 64 },
        ],
      },
    ],
  };
}

function writeLed(name, description, actions, steps, chain = [14, 3, 3]) {
  const fx = { description, endpoints: [endpoint({ level: 0 }), ledEndpoint(chain)], golden: { steps } };
  writeFileSync(join(out, `${name}.json`), JSON.stringify(fx, null, 2) + "\n");
  writeFileSync(join(out, `${name}.actions`), actions.join("\n") + "\n");
}

writeLed(
  "led_static_off",
  "Static colour, off and another static colour: three full 60-LED frames (3 packets each).",
  ["static:ring:#ff8000", "off:ring", "static:ring:#0000ff"],
  [{ static: [255, 128, 0] }, { off: true }, { static: [0, 0, 255] }],
);

writeLed(
  "led_render_solid",
  "A streamed solid frame through render().",
  ["render:ring:#123456"],
  [{ static: [0x12, 0x34, 0x56] }],
);

writeLed(
  "led_effect_frame",
  "A software effect: apply_mode declines and the host renders one frame at t = 0.",
  ["effect:ring:rainbow_wave"],
  [{ frame_from_log: true }],
);

writeLed(
  "led_other_hub",
  "The LED ring is on a different hub ([14,4,3] vs the LCD's [14,3,2]): same_hub rejects it, the device is a plain LCD with no ring zone.",
  [],
  [{ no_zone: "ring" }],
  [14, 4, 3],
);
