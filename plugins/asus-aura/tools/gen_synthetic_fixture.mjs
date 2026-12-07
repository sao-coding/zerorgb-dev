// Generates tests/fixtures/synthetic_fixed.json: an invented board (not real hardware) used to
// exercise the non-AR32 channel numbering and the fixed zone. Usage: node tools/gen_synthetic_fixture.mjs
import { writeFileSync } from "node:fs";
const hex = (a) => Buffer.from(a).toString("hex");
const fw = Buffer.alloc(65); fw[0] = 0xec; fw[1] = 0x02; fw.write("AULA3-AR22-0001", 2, "ascii");
const cfg = Buffer.alloc(65); cfg[0] = 0xec; cfg[1] = 0x30;
cfg[4 + 0x02] = 2; // two ARGB headers
cfg[4 + 0x1b] = 8; // 8 fixed LEDs in total ...
cfg[4 + 0x1d] = 2; // ... of which the last 2 are 12 V RGB header entries
const doc = {
  description: "Invented board (not hardware): fixed zone of 8 LEDs, 2 ARGB headers, firmware not AR32 so the fixed zone uses effect channel 0 and header i uses channel i+1.",
  endpoints: [{
    transport: "hid", name: "aura", vid: "0x0B05", pid: "0x18F3", usage_page: "0xFF72", usage: "0xA1",
    interface: 2, serial: "SYNTH1", product: "AURA LED Controller",
    responses: [
      { on: "write", prefix: "ec82", reply: hex(fw) },
      { on: "write", prefix: "ecb0", reply: hex(cfg) },
    ],
  }],
};
writeFileSync(new URL("../tests/fixtures/synthetic_fixed.json", import.meta.url), JSON.stringify(doc, null, 2) + "\n");
