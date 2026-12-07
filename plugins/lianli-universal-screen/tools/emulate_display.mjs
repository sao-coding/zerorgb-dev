// Test-only emulation of the host display actions for a `plugin_run` that has no
// `image:` / `brightness:` actions yet.
//
//   node tools/emulate_display.mjs <plugin_dir> <actions_file> <out_dir>
//
// Writes a patched copy of the plugin into <out_dir> (plugin.toml + main.luau). The copy adds a
// fake 1-LED zone `shim` whose `render` calls `M.display(dev, "lcd", <jpeg>)` (the JPEG is
// chosen by the blue byte of the zone colour) and a fake fan `b` whose `set_fan` calls
// `M.set_display_brightness`. Prints the translated action list (one per line) on stdout:
//   image:lcd:<path>       -> render:shim:#0000NN
//   brightness:lcd:<pct>   -> fan:b:<pct>
// every other action is passed through. The packets on the wire are exactly what a host with
// display support would make the plugin send, apart from the JPEG bytes (the host would
// decode, resize and re-encode; here the file is passed through unchanged).
import { readFileSync, writeFileSync, mkdirSync, copyFileSync } from "node:fs";
import { join, resolve } from "node:path";

const [pluginDir, actionsFile, outDir] = process.argv.slice(2);
const actions = readFileSync(actionsFile, "utf8").split(/\r?\n/).filter(Boolean);
const jpegs = [];
const mapped = actions.map((a) => {
  let m = a.match(/^image:([^:]+):(.+)$/);
  if (m) {
    let i = jpegs.indexOf(m[2]);
    if (i < 0) i = jpegs.push(m[2]) - 1;
    return `render:shim:#0000${i.toString(16).padStart(2, "0")}`;
  }
  m = a.match(/^brightness:([^:]+):(\d+)$/);
  if (m) return `fan:b:${m[2]}`;
  return a;
});

const lit = (buf) => '"' + [...buf].map((b) => "\\x" + b.toString(16).padStart(2, "0")).join("") + '"';
const shim = `
-- ---- test-only shim appended by tools/emulate_display.mjs ----
local __jpegs = { ${jpegs.map((p) => lit(readFileSync(resolve(p)))).join(", ")} }
local __real_probe = M.probe
function M.probe(dev, companions)
	local d = __real_probe(dev, companions)
	d.zones = { { id = "shim", name = "shim", leds = 1 } }
	d.fans = { { id = "b", name = "b", rpm = false, min_percent = 0, allow_zero = true } }
	return d
end
function M.render(dev, frame)
	M.display(dev, "lcd", buffer.fromstring(__jpegs[buffer.readu8(frame.shim, 2) + 1]))
end
function M.set_fan(dev, channel, percent)
	M.set_display_brightness(dev, "lcd", percent)
end
`;
const src = readFileSync(join(pluginDir, "main.luau"), "utf8");
const at = src.lastIndexOf("return M");
if (at < 0) throw new Error("main.luau has no `return M`");
mkdirSync(outDir, { recursive: true });
writeFileSync(join(outDir, "main.luau"), src.slice(0, at) + shim + "\n" + src.slice(at));
copyFileSync(join(pluginDir, "plugin.toml"), join(outDir, "plugin.toml"));
process.stdout.write(mapped.join("\n") + "\n");
