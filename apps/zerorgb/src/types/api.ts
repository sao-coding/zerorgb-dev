/**
 * TypeScript mirror of the zerorgb control-plane JSON (serde output).
 *
 * MUST be kept in sync by hand with:
 *   crates/zerorgb-api/src/lib.rs
 *   crates/zerorgb-core/src/{lighting.rs,fan.rs,device.rs,sensor.rs,color.rs,settings.rs,display.rs}
 * (Generation via ts-rs is a planned follow-up.)
 */

/** "#rrggbb" */
export type Rgb = string;
export type DeviceId = string;

// ---- core: lighting ----
export interface EffectParams {
  speed: number; // 0..=100
  brightness: number; // 0..=100
  colors: Rgb[];
  reverse: boolean;
}

export type LightingMode =
  | { mode: "off" }
  | { mode: "static"; color: Rgb }
  | { mode: "effect"; effect: string; params?: Partial<EffectParams> }
  | { mode: "direct"; colors: Rgb[] };

export interface EffectDescriptor {
  id: string;
  name: string;
  color_count: number;
  uses_speed: boolean;
}

// ---- core: fan ----
export interface CurvePoint {
  temp_c: number;
  percent: number;
}
export interface FanCurve {
  sensor: string;
  points: CurvePoint[];
  fallback_percent?: number;
  hysteresis_c?: number;
}
/** `Curve` is a newtype variant, so its fields are flattened next to the tag. */
export type FanPolicy =
  | { mode: "fixed"; percent: number }
  | ({ mode: "curve" } & FanCurve)
  | { mode: "hardware" };

// ---- core: settings ----
/** Serialized untagged: `true`, `60`, `"left"`. */
export type SettingValue = boolean | number | string;
export type DeviceSettings = Record<string, SettingValue>;
export type SettingKind =
  | { type: "bool" }
  | { type: "int"; min: number; max: number }
  | { type: "choice"; options: { value: string; name: string }[] };
export interface SettingDescriptor {
  key: string;
  name: string;
  description?: string | null;
  kind: SettingKind;
  default: SettingValue;
}

// ---- core: displays ----
export type FitMode = "cover" | "contain" | "stretch";
export type GaugeStyle = "ring" | "minimal";
export type PanelLayout = "dashboard" | "minimal_bar";
export type PanelWidgetKind = "ring" | "bar" | "clock" | "value";
export interface PanelWidget {
  kind?: PanelWidgetKind;
  /** Sensor key (ignored for clocks). */
  sensor?: string;
  label?: string | null;
  sublabel?: string | null;
  min?: number;
  max?: number;
  /** Per-widget accent override. */
  accent?: Rgb | null;
  accent_end?: Rgb | null;
}
export type DisplayMode =
  | { mode: "off" }
  | { mode: "color"; color: Rgb }
  | { mode: "media"; path: string; fit?: FitMode }
  | {
      mode: "gauge";
      style?: GaugeStyle | string;
      /** Sensor key from the sensor hub, e.g. "gpu0:temp". */
      sensor: string;
      label?: string | null;
      min?: number;
      max?: number;
      accent?: Rgb;
      background_color?: Rgb;
      /** Image or animated GIF path, dimmed behind the gauge. */
      background?: string | null;
      /** End color of the sweep gradient (null = derived from the accent). */
      accent_end?: Rgb | null;
      text_color?: Rgb;
      sublabel?: string | null;
    }
  | {
      mode: "panel";
      layout?: PanelLayout | string;
      /** Ordered sensor keys for the layout slots (empty = defaults). */
      sensors?: string[];
      accent?: Rgb;
      background_color?: Rgb;
      background?: string | null;
      /** Free widget list; replaces layout + sensors when non-empty. */
      widgets?: PanelWidget[];
    };
export interface DisplayState {
  mode: DisplayMode;
  /** 0..=100 */
  brightness?: number;
  /** Clockwise: 0, 90, 180 or 270. */
  rotation?: number;
}
export interface DisplayInfo {
  id: string;
  name: string;
  width: number;
  height: number;
  shape?: "rect" | "circle";
  format?: "jpeg" | "rgb888" | "rgb565_le";
  max_fps?: number;
  max_bytes?: number | null;
  has_brightness?: boolean;
  keepalive_ms?: number | null;
  /** Clockwise mounting offset (0/90/180/270) applied after the user's rotation. */
  rotation_offset?: number;
}

// ---- core: device ----
export type ZoneKind =
  | { type: "linear" }
  | { type: "single" }
  | { type: "matrix"; width: number; height: number };

export interface ZoneInfo {
  id: string;
  name: string;
  led_count: number;
  kind?: ZoneKind;
  /** Effects the device runs by itself; ids start with "hw:". Selected via an `effect` mode. */
  hardware_effects?: EffectDescriptor[];
}
export interface FanChannelInfo {
  id: string;
  name: string;
  has_rpm?: boolean;
  is_pump?: boolean;
  min_percent?: number;
  allow_zero?: boolean;
}
export interface SensorInfo {
  id: string;
  name: string;
  unit: "celsius" | "rpm" | "percent";
}
export type SensorUnit = "celsius" | "rpm" | "percent" | "watts" | "mhz" | "megabytes" | "other";
/** A system-wide sensor from the sensor hub (`Query::Sensors`). */
export interface SystemSensorInfo {
  /** e.g. "gpu0:temp", "system:cpu.load". */
  key: string;
  label: string;
  /** Provider id: "system", "nvml", ... */
  source: string;
  unit: SensorUnit;
  value: number;
}
export interface DeviceInfo {
  id: DeviceId;
  name: string;
  vendor: string;
  plugin_id: string;
  zones: ZoneInfo[];
  fans: FanChannelInfo[];
  sensors: SensorInfo[];
  displays?: DisplayInfo[];
  settings?: SettingDescriptor[];
  max_fps: number;
}

export interface ColorCorrection {
  temperature_k: number; // 2000..=10000
  gain_r: number; // 0..=100
  gain_g: number; // 0..=100
  gain_b: number; // 0..=100
}

// ---- api ----
export type Origin = "ui" | "cli" | "api" | "mqtt" | "open_rgb" | "internal";

export type Target =
  | { type: "all" }
  | { type: "device"; device: DeviceId }
  | { type: "zone"; device: DeviceId; zone: string };

export type Command =
  | { cmd: "set_lighting"; target: Target; mode: LightingMode; ttl_secs?: number | null }
  | {
      cmd: "set_fan_policy";
      device: DeviceId;
      channel: string;
      policy: FanPolicy;
      ttl_secs?: number | null;
    }
  | { cmd: "set_display"; device: DeviceId; display: string; state: DisplayState; ttl_secs?: number | null }
  /** Merge `values` into the persisted ones; keys in `reset` return to their default. Recreates the driver. */
  | { cmd: "set_device_settings"; device: DeviceId; values?: DeviceSettings; reset?: string[] }
  | { cmd: "set_color_correction"; device: DeviceId; correction: ColorCorrection }
  | { cmd: "clear_overrides"; target: Target }
  | { cmd: "rescan" }
  | { cmd: "reload_plugins" };

export type Query =
  | { query: "devices" }
  | { query: "effects" }
  | { query: "plugins" }
  | { query: "status" }
  | { query: "sensors" };

export type DeviceStatus = { state: "online" } | { state: "error"; message: string };

export interface ZoneState {
  mode: LightingMode;
  overridden: boolean;
  uncorrectable?: boolean;
}
export interface FanState {
  policy: FanPolicy;
  overridden: boolean;
  percent: number | null;
  rpm: number | null;
  reason: string | null;
}
export interface DisplayStatus {
  state: DisplayState;
  overridden: boolean;
}
export interface DeviceSnapshot {
  info: DeviceInfo;
  status: DeviceStatus;
  lighting: Record<string, ZoneState>;
  fans: Record<string, FanState>;
  /** Effective state per display id. */
  displays: Record<string, DisplayStatus>;
  /** Values the user chose (absent key = the descriptor's default). */
  settings: DeviceSettings;
  color_correction?: ColorCorrection;
}

export interface PluginSummary {
  id: string;
  name: string;
  version: string;
  api: string;
  permissions: string[];
  path: string;
  error: string | null;
}
export interface StatusInfo {
  version: string;
  uptime_secs: number;
  device_count: number;
  plugin_count: number;
  plugin_dirs: string[];
}

export type Response =
  | { kind: "devices"; data: DeviceSnapshot[] }
  | { kind: "effects"; data: EffectDescriptor[] }
  | { kind: "plugins"; data: PluginSummary[] }
  | { kind: "status"; data: StatusInfo }
  | { kind: "sensors"; data: SystemSensorInfo[] };

export type AlertLevel = "info" | "warning" | "critical";

export type ZerorgbEvent =
  | { event: "device_added"; data: DeviceSnapshot }
  | { event: "device_removed"; data: { id: DeviceId } }
  | { event: "state_changed"; data: DeviceSnapshot }
  | { event: "fan_telemetry"; data: { device: DeviceId; channels: Record<string, FanState> } }
  | { event: "alert"; data: { level: AlertLevel; message: string } };

export type ErrorCode =
  | "not_found"
  | "invalid_argument"
  | "unsupported"
  | "permission_denied"
  | "internal";
export interface ApiError {
  code: ErrorCode;
  message: string;
}

// ---- profiles (情境) ----
export interface ProfileMeta {
  id: string;
  name: string;
  updated_at: number;
}
export interface ProfilesPayload {
  active: string | null;
  profiles: ProfileMeta[];
}
