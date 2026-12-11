import type { ColorCorrection } from "@/types/api";

export const MIN_TEMP_K = 2000;
export const MAX_TEMP_K = 10000;
export const DEFAULT_TEMP_K = 6500;
export const MAX_GAIN = 100;

export const DEFAULT_CORRECTION: ColorCorrection = {
  temperature_k: DEFAULT_TEMP_K,
  gain_r: MAX_GAIN,
  gain_g: MAX_GAIN,
  gain_b: MAX_GAIN,
};

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

function hellandBlackbodyRgb(kelvin: number): [number, number, number] {
  const temp = clamp(kelvin, MIN_TEMP_K, MAX_TEMP_K) / 100;
  const r =
    temp <= 66
      ? 255
      : clamp(329.698727446 * Math.pow(temp - 60, -0.1332047592), 0, 255);
  const g =
    temp <= 66
      ? clamp(99.4708025861 * Math.log(temp) - 161.1195681661, 0, 255)
      : clamp(288.1221695283 * Math.pow(temp - 60, -0.0755148492), 0, 255);
  const b =
    temp >= 66
      ? 255
      : temp <= 19
        ? 0
        : clamp(138.5177312231 * Math.log(temp - 10) - 305.0447927307, 0, 255);
  return [r, g, b];
}

const REF_6500 = hellandBlackbodyRgb(DEFAULT_TEMP_K);

/** Normalized color-temperature attenuation multipliers (0..=1) relative to 6500 K. */
export function tempFactor(kelvin: number): [number, number, number] {
  const raw = hellandBlackbodyRgb(kelvin);
  const scaled: [number, number, number] = [
    raw[0] / REF_6500[0],
    raw[1] / REF_6500[1],
    raw[2] / REF_6500[2],
  ];
  const maxC = Math.max(scaled[0], scaled[1], scaled[2], 1e-12);
  return [scaled[0] / maxC, scaled[1] / maxC, scaled[2] / maxC];
}

export function isIdentityCorrection(c: ColorCorrection): boolean {
  return (
    c.temperature_k === DEFAULT_TEMP_K &&
    c.gain_r === MAX_GAIN &&
    c.gain_g === MAX_GAIN &&
    c.gain_b === MAX_GAIN
  );
}

/** Effective white (#ffffff) output after temperature and RGB gain attenuation, as #RRGGBB. */
export function whiteCorrectionHex(c: ColorCorrection): string {
  if (isIdentityCorrection(c)) return "#FFFFFF";
  const tf = tempFactor(c.temperature_k);
  const toByte = (mult: number) => Math.round(clamp(255 * mult, 0, 255));
  const r = toByte(tf[0] * (clamp(c.gain_r, 0, MAX_GAIN) / 100));
  const g = toByte(tf[1] * (clamp(c.gain_g, 0, MAX_GAIN) / 100));
  const b = toByte(tf[2] * (clamp(c.gain_b, 0, MAX_GAIN) / 100));
  return `#${[r, g, b].map((n) => n.toString(16).padStart(2, "0")).join("").toUpperCase()}`;
}
