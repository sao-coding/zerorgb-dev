import type { EffectDescriptor, LightingMode } from "@/types/api";

export const OFF_LED_COLOR = "#2A2A2E";

/** Stable pseudo-preview CSS gradient for an effect. */
export function effectGradient(e: Pick<EffectDescriptor, "id">): string {
  if (/rainbow|spectrum/i.test(e.id)) {
    return "linear-gradient(90deg,#ff3b3b,#ffb02e,#e8ff3b,#3bff6a,#3bd1ff,#7a5cff,#ff3bd0)";
  }
  let h = 0;
  for (const ch of e.id) h = (h * 31 + ch.charCodeAt(0)) % 360;
  return `linear-gradient(90deg,hsl(${h} 80% 50%),hsl(${(h + 70) % 360} 85% 58%),hsl(${(h + 140) % 360} 80% 45%))`;
}

/** Sample `count` LED colors from a LightingMode (up to 12 blocks in preview bars). */
export function sampleModeLeds(
  mode: LightingMode | undefined,
  ledCount: number,
  maxBlocks = 12,
): { cells: string[]; gradient?: string } {
  const n = Math.max(1, Math.min(ledCount || 1, maxBlocks));
  if (!mode || mode.mode === "off") {
    return { cells: Array(n).fill(OFF_LED_COLOR) };
  }
  if (mode.mode === "static") {
    return { cells: Array(n).fill(mode.color) };
  }
  if (mode.mode === "direct") {
    if (mode.colors.length === 0) return { cells: Array(n).fill(OFF_LED_COLOR) };
    return {
      cells: Array.from({ length: n }, (_, i) => mode.colors[Math.floor((i * mode.colors.length) / n)]),
    };
  }
  // effect mode: sample palette if present, else sample gradient stops matching effectGradient
  const pal = mode.params?.colors ?? [];
  if (pal.length > 0) {
    return {
      cells: Array.from({ length: n }, (_, i) => pal[Math.floor((i * pal.length) / n)]),
    };
  }
  if (/rainbow|spectrum/i.test(mode.effect)) {
    return {
      cells: Array.from({ length: n }, (_, i) => `hsl(${Math.round((i * 360) / n)} 85% 55%)`),
      gradient: effectGradient({ id: mode.effect }),
    };
  }
  let h = 0;
  for (const ch of mode.effect) h = (h * 31 + ch.charCodeAt(0)) % 360;
  return {
    cells: Array.from({ length: n }, (_, i) => {
      const t = n === 1 ? 0 : i / (n - 1);
      return `hsl(${Math.round((h + t * 140) % 360)} 82% 52%)`;
    }),
    gradient: effectGradient({ id: mode.effect }),
  };
}

/** Parse "#rrggbb" into [h (0..360), s (0..100), v (0..100)]. */
export function hexToHsv(hex: string): { h: number; s: number; v: number } {
  const clean = hex.replace(/^#/, "");
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) return { h: 0, s: 100, v: 100 };
  const r = parseInt(clean.slice(0, 2), 16) / 255;
  const g = parseInt(clean.slice(2, 4), 16) / 255;
  const b = parseInt(clean.slice(4, 6), 16) / 255;
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  let h = 0;
  if (d !== 0) {
    if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) * 60;
    else if (max === g) h = ((b - r) / d + 2) * 60;
    else h = ((r - g) / d + 4) * 60;
  }
  const s = max === 0 ? 0 : (d / max) * 100;
  const v = max * 100;
  return { h: Math.round(h), s: Math.round(s), v: Math.round(v) };
}

/** Convert [h (0..360), s (0..100), v (0..100)] to "#rrggbb". */
export function hsvToHex(h: number, s: number, v: number): string {
  const hh = ((h % 360) + 360) % 360;
  const ss = Math.max(0, Math.min(100, s)) / 100;
  const vv = Math.max(0, Math.min(100, v)) / 100;
  const c = vv * ss;
  const x = c * (1 - Math.abs(((hh / 60) % 2) - 1));
  const m = vv - c;
  let r = 0;
  let g = 0;
  let b = 0;
  if (hh < 60) [r, g, b] = [c, x, 0];
  else if (hh < 120) [r, g, b] = [x, c, 0];
  else if (hh < 180) [r, g, b] = [0, c, x];
  else if (hh < 240) [r, g, b] = [0, x, c];
  else if (hh < 300) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  const toHex = (n: number) => Math.round((n + m) * 255).toString(16).padStart(2, "0");
  return `#${toHex(r)}${toHex(g)}${toHex(b)}`;
}
