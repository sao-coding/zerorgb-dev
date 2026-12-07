// Independent structural check of tests/expected/*.txt, written from the spec (not from the plugin).
//   node tools/verify_expected.mjs [expected_dir]
// For every `main write` (control) and `data write` (frame) line it checks the byte layout,
// reassembles each frame's JPEG from its packets, compares its length with the `bytes=N` line the
// harness printed for the image, and prints a one-line-per-event summary to read by hand.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const dir = process.argv[2] ?? new URL("../tests/expected", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const names = { 0x10: "power", 0x12: "brightness", 0x1f: "screen_type" };
let bad = 0;
const fail = (file, msg) => { console.log(`  FAIL ${file}: ${msg}`); bad++; };

for (const file of readdirSync(dir).filter((f) => f.endsWith(".txt")).sort()) {
  console.log(file);
  let frameBytes = null; // from "# display lcd 320x320 format=jpeg bytes=N"
  let pkts = []; // packets of the frame being collected
  const flush = () => {
    if (!pkts.length) return;
    const count = pkts[0][2];
    if (pkts.length !== count) fail(file, `frame has ${pkts.length} packets, packet 0 says ${count}`);
    let payload = Buffer.alloc(0);
    pkts.forEach((p, i) => {
      if (p[1] !== 0x08) fail(file, `packet ${i}: command ${p[1]}`);
      if (i > 0 && p[2] !== i) fail(file, `packet ${i}: index byte ${p[2]}`);
      const flags = p[3] | (p[4] << 8);
      if (flags !== (i === 0 ? 0x8000 : 0)) fail(file, `packet ${i}: flags 0x${flags.toString(16)}`);
      payload = Buffer.concat([payload, p.subarray(5)]);
    });
    const end = payload.lastIndexOf(Buffer.from([0xff, 0xd9])) + 2;
    if (payload[0] !== 0xff || payload[1] !== 0xd8) fail(file, "payload does not start with FFD8");
    if (end < 2 || payload.subarray(end).some((b) => b !== 0)) fail(file, "bytes after FFD9 are not zero padding");
    if (frameBytes !== null && end !== frameBytes) fail(file, `JPEG length ${end} != bytes=${frameBytes}`);
    if (Math.ceil(end / 1020) !== count) fail(file, `${end} bytes need ${Math.ceil(end / 1020)} packets, header says ${count}`);
    console.log(`  frame: ${count} packets, ${end} JPEG bytes, flags ok`);
    pkts = [];
  };
  for (const line of readFileSync(join(dir, file), "utf8").split(/\r?\n/)) {
    let m = line.match(/^# display lcd .* bytes=(\d+)/);
    if (m) frameBytes = Number(m[1]);
    m = line.match(/^(main|data) write report=0x00 ([0-9a-f]+)$/);
    if (!m) { if (line.startsWith("# action")) { flush(); console.log("  " + line.slice(2, 60)); } continue; }
    const b = Buffer.from(m[2], "hex");
    if (m[1] === "main") {
      flush();
      if (b.length !== 441) fail(file, `control write is ${b.length} bytes`);
      if (b.subarray(6).some((x) => x !== 0)) fail(file, "control report not zero padded");
      if (b[1] === 0xff) { if (b[2] !== 1 || b.subarray(3).some((x) => x)) fail(file, "bad abort"); console.log("  abort"); continue; }
      if (!names[b[1]]) fail(file, `unknown opcode ${b[1].toString(16)}`);
      if (b[2] !== 1 || b[3] !== 0 || b[4] !== 0x80) fail(file, "bad 01 00 80 prefix");
      console.log(`  ctrl ${names[b[1]] ?? "?"} arg=${b[5]}`);
    } else {
      if (b.length !== 1025) fail(file, `data write is ${b.length} bytes`);
      if (b[0] !== 0) fail(file, "report id");
      if (b[2] === undefined) continue;
      pkts.push(b); // note: b[0] is the report id, so b[1] = command, b[2] = count/index
    }
  }
  flush();
}
console.log(bad ? `${bad} problem(s)` : "all structural checks passed");
process.exit(bad ? 1 : 0);
