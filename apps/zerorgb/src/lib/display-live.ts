import type { DisplayMode, GaugeStyle, PanelLayout, Rgb } from "@/types/api";

export const GAUGE_STYLES: GaugeStyle[] = ["ring", "minimal"];
export const PANEL_LAYOUTS: PanelLayout[] = ["dashboard", "minimal_bar"];
export const PANEL_SLOTS = 4;
export const DEFAULT_GAUGE_SENSOR = "system:cpu.load";
export const DEFAULT_PANEL_SENSORS = ["gpu0:temp", "gpu0:load", "system:cpu.load", "system:ram.load"];
export const DEFAULT_ACCENT: Rgb = "#00e5ff";
export const DEFAULT_SCREEN_BG: Rgb = "#0b0d12";

/** Editable fields of the gauge / panel modes (the part of a display draft they own). */
export interface LiveDraft {
  gaugeStyle: GaugeStyle;
  gaugeSensor: string;
  gaugeLabel: string;
  gaugeMin: number;
  gaugeMax: number;
  panelLayout: PanelLayout;
  /** Always `PANEL_SLOTS` entries; empty strings are dropped when sending. */
  panelSensors: string[];
  accent: Rgb;
  bgColor: Rgb;
  /** Optional background image or GIF path; empty = flat color. */
  background: string;
}

export const defaultLiveDraft = (): LiveDraft => ({
  gaugeStyle: "ring",
  gaugeSensor: DEFAULT_GAUGE_SENSOR,
  gaugeLabel: "",
  gaugeMin: 0,
  gaugeMax: 100,
  panelLayout: "dashboard",
  panelSensors: [...DEFAULT_PANEL_SENSORS],
  accent: DEFAULT_ACCENT,
  bgColor: DEFAULT_SCREEN_BG,
  background: "",
});

const asStyle = (s: string | undefined): GaugeStyle => (GAUGE_STYLES.includes(s as GaugeStyle) ? (s as GaugeStyle) : "ring");
const asLayout = (s: string | undefined): PanelLayout =>
  PANEL_LAYOUTS.includes(s as PanelLayout) ? (s as PanelLayout) : "dashboard";

/** Live-mode fields of a stored mode (defaults for everything else). */
export function liveDraftFromMode(mode: DisplayMode | undefined): LiveDraft {
  const d = defaultLiveDraft();
  if (mode?.mode === "gauge") {
    return {
      ...d,
      gaugeStyle: asStyle(mode.style),
      gaugeSensor: mode.sensor,
      gaugeLabel: mode.label ?? "",
      gaugeMin: mode.min ?? 0,
      gaugeMax: mode.max ?? 100,
      accent: mode.accent ?? d.accent,
      bgColor: mode.background_color ?? d.bgColor,
      background: mode.background ?? "",
    };
  }
  if (mode?.mode === "panel") {
    const sensors = (mode.sensors ?? []).slice(0, PANEL_SLOTS);
    return {
      ...d,
      panelLayout: asLayout(mode.layout),
      panelSensors: sensors.length > 0 ? [...sensors, ...Array(PANEL_SLOTS - sensors.length).fill("")] : d.panelSensors,
      accent: mode.accent ?? d.accent,
      bgColor: mode.background_color ?? d.bgColor,
      background: mode.background ?? "",
    };
  }
  return d;
}

export function gaugeModeFromDraft(d: LiveDraft): DisplayMode | null {
  const sensor = d.gaugeSensor.trim();
  if (!sensor) return null;
  return {
    mode: "gauge",
    style: d.gaugeStyle,
    sensor,
    label: d.gaugeLabel.trim() || null,
    min: d.gaugeMin,
    max: d.gaugeMax,
    accent: d.accent,
    background_color: d.bgColor,
    background: d.background || null,
  };
}

export function panelModeFromDraft(d: LiveDraft): DisplayMode {
  return {
    mode: "panel",
    layout: d.panelLayout,
    sensors: d.panelSensors.map((s) => s.trim()).filter(Boolean),
    accent: d.accent,
    background_color: d.bgColor,
    background: d.background || null,
  };
}
