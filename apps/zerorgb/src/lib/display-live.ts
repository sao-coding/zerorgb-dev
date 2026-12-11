import type { DisplayMode, GaugeStyle, PanelWidget, PanelWidgetKind, Rgb } from "@/types/api";

export const GAUGE_STYLES: GaugeStyle[] = ["ring", "minimal"];
export const WIDGET_KINDS: PanelWidgetKind[] = ["ring", "bar", "clock", "value"];
/** Most widgets the editor lets you add (the runtime accepts 8). */
export const PANEL_MAX_WIDGETS = 6;
export const DEFAULT_GAUGE_SENSOR = "system:cpu.load";
export const DEFAULT_PANEL_SENSORS = ["gpu0:temp", "gpu0:load", "system:cpu.load", "system:ram.load"];
export const DEFAULT_ACCENT: Rgb = "#00e5ff";
export const DEFAULT_TEXT_COLOR: Rgb = "#ffffff";
export const DEFAULT_SCREEN_BG: Rgb = "#0b0d12";

/** One editable panel widget. Empty strings mean "not set". */
export interface WidgetDraft {
  kind: PanelWidgetKind;
  sensor: string;
  label: string;
  sublabel: string;
  min: number;
  max: number;
  /** Own main color; empty = the panel accent. */
  accent: string;
}

export const newWidgetDraft = (kind: PanelWidgetKind = "ring", sensor = ""): WidgetDraft => ({
  kind,
  sensor,
  label: "",
  sublabel: "",
  min: 0,
  max: 100,
  accent: "",
});

/** Clock plus one ring per default sensor (what the legacy dashboard layout drew). */
export const defaultWidgets = (): WidgetDraft[] => [
  newWidgetDraft("clock"),
  ...DEFAULT_PANEL_SENSORS.map((s) => newWidgetDraft("ring", s)),
];

/** Editable fields of the gauge / panel modes (the part of a display draft they own). */
export interface LiveDraft {
  gaugeStyle: GaugeStyle;
  gaugeSensor: string;
  gaugeLabel: string;
  gaugeSublabel: string;
  gaugeMin: number;
  gaugeMax: number;
  panelWidgets: WidgetDraft[];
  accent: Rgb;
  /** End color of the gradient; empty = derived from `accent`. */
  accentEnd: string;
  textColor: Rgb;
  bgColor: Rgb;
  /** Optional background image or GIF path; empty = flat color. */
  background: string;
}

export const defaultLiveDraft = (): LiveDraft => ({
  gaugeStyle: "ring",
  gaugeSensor: DEFAULT_GAUGE_SENSOR,
  gaugeLabel: "",
  gaugeSublabel: "",
  gaugeMin: 0,
  gaugeMax: 100,
  panelWidgets: defaultWidgets(),
  accent: DEFAULT_ACCENT,
  accentEnd: "",
  textColor: DEFAULT_TEXT_COLOR,
  bgColor: DEFAULT_SCREEN_BG,
  background: "",
});

const asStyle = (s: string | undefined): GaugeStyle => (GAUGE_STYLES.includes(s as GaugeStyle) ? (s as GaugeStyle) : "ring");

function widgetFromMode(w: PanelWidget): WidgetDraft {
  return {
    kind: w.kind ?? "ring",
    sensor: w.sensor ?? "",
    label: w.label ?? "",
    sublabel: w.sublabel ?? "",
    min: w.min ?? 0,
    max: w.max ?? 100,
    accent: w.accent ?? "",
  };
}

/** Live-mode fields of a stored mode (defaults for everything else). */
export function liveDraftFromMode(mode: DisplayMode | undefined): LiveDraft {
  const d = defaultLiveDraft();
  if (mode?.mode === "gauge") {
    return {
      ...d,
      gaugeStyle: asStyle(mode.style),
      gaugeSensor: mode.sensor,
      gaugeLabel: mode.label ?? "",
      gaugeSublabel: mode.sublabel ?? "",
      gaugeMin: mode.min ?? 0,
      gaugeMax: mode.max ?? 100,
      accent: mode.accent ?? d.accent,
      accentEnd: mode.accent_end ?? "",
      textColor: mode.text_color ?? d.textColor,
      bgColor: mode.background_color ?? d.bgColor,
      background: mode.background ?? "",
    };
  }
  if (mode?.mode === "panel") {
    let panelWidgets: WidgetDraft[];
    if (mode.widgets && mode.widgets.length > 0) {
      panelWidgets = mode.widgets.map(widgetFromMode);
    } else {
      // Legacy layout + sensors: clock plus one ring (or bar) per sensor.
      const sensors = mode.sensors && mode.sensors.length > 0 ? mode.sensors : DEFAULT_PANEL_SENSORS;
      const kind: PanelWidgetKind = mode.layout === "minimal_bar" ? "bar" : "ring";
      panelWidgets = [
        newWidgetDraft("clock"),
        ...sensors.map((s) => newWidgetDraft(kind, s)),
      ];
    }
    return {
      ...d,
      panelWidgets,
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
    accent_end: d.accentEnd || null,
    text_color: d.textColor,
    sublabel: d.gaugeSublabel.trim() || null,
  };
}

function widgetToMode(w: WidgetDraft): PanelWidget {
  const clock = w.kind === "clock";
  return {
    kind: w.kind,
    sensor: clock ? "" : w.sensor.trim(),
    label: w.label.trim() || null,
    sublabel: w.sublabel.trim() || null,
    min: w.min,
    max: w.max,
    accent: w.accent || null,
    accent_end: null,
  };
}

/** Widgets the runtime would reject (a sensor widget without a sensor, a scale with max <= min). */
export const widgetValid = (w: WidgetDraft) =>
  w.kind === "clock" || (w.sensor.trim() !== "" && Number.isFinite(w.min) && Number.isFinite(w.max) && w.max > w.min);

export function panelModeFromDraft(d: LiveDraft): DisplayMode {
  return {
    mode: "panel",
    layout: "dashboard",
    sensors: [],
    accent: d.accent,
    background_color: d.bgColor,
    background: d.background || null,
    widgets: d.panelWidgets.filter(widgetValid).map(widgetToMode),
  };
}
