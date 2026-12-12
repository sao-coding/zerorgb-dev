import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ApiError,
  Command,
  DeviceSnapshot,
  BrokerStatus,
  DiscoveredMqttLight,
  HttpApiConfig,
  HttpApiInfo,
  HttpApiStatus,
  DisplayMode,
  EffectDescriptor,
  FitMode,
  MqttConfig,
  MqttStatus,
  OpenRgbClient,
  OpenRgbConfig,
  OpenRgbInfo,
  OpenRgbStatus,
  PluginSummary,
  ProfileMeta,
  ProfilesPayload,
  Query,
  Response,
  SystemSensorInfo,
  ZerorgbEvent,
} from "@/types/api";

export const EVENT_NAME = "zerorgb://event";
export const PROFILES_EVENT = "zerorgb://profiles";
export const MQTT_STATUS_EVENT = "zerorgb://mqtt-status";
export const MQTT_DISCOVERED_EVENT = "zerorgb://mqtt-discovered";
export const MQTT_BROKER_EVENT = "zerorgb://mqtt-broker";

export function errorMessage(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) return String((e as ApiError).message);
  return String(e);
}

export const query = (q: Query) => invoke<Response>("query", { q });
export const execute = (cmd: Command) => invoke<void>("execute", { cmd });
export const startupError = () => invoke<string | null>("startup_error");

/** Small data-URL preview of what a screen will show for a media file (runtime pipeline, first GIF frame). */
export const displayPreview = (
  device: string,
  display: string,
  path: string,
  fit: FitMode,
  rotation: number,
  mode?: DisplayMode,
) => invoke<string>("display_preview", { device, display, path, fit, rotation, mode: mode ?? null });

export async function fetchDevices(): Promise<DeviceSnapshot[]> {
  const r = await query({ query: "devices" });
  return r.kind === "devices" ? r.data : [];
}
export async function fetchEffects(): Promise<EffectDescriptor[]> {
  const r = await query({ query: "effects" });
  return r.kind === "effects" ? r.data : [];
}
export async function fetchPlugins(): Promise<PluginSummary[]> {
  const r = await query({ query: "plugins" });
  return r.kind === "plugins" ? r.data : [];
}

export async function fetchSensors(): Promise<SystemSensorInfo[]> {
  const r = await query({ query: "sensors" });
  return r.kind === "sensors" ? r.data : [];
}

export function onEvent(cb: (ev: ZerorgbEvent) => void): Promise<UnlistenFn> {
  return listen<ZerorgbEvent>(EVENT_NAME, (e) => cb(e.payload));
}

export function onProfiles(cb: (p: ProfilesPayload) => void): Promise<UnlistenFn> {
  return listen<ProfilesPayload>(PROFILES_EVENT, (e) => cb(e.payload));
}

// ---- profiles & config ----
export const profileList = () => invoke<ProfileMeta[]>("profile_list");
export const profileActive = () => invoke<string | null>("profile_active");
export const profileSave = (name: string, id: string | null) => invoke<ProfileMeta>("profile_save", { name, id });
export const profileApply = (id: string) => invoke<void>("profile_apply", { id });
export const profileRename = (id: string, name: string) => invoke<ProfileMeta>("profile_rename", { id, name });
export const profileDelete = (id: string) => invoke<void>("profile_delete", { id });
export const profileImport = (path: string) => invoke<ProfileMeta>("profile_import", { path });
export const profileExport = (id: string, path: string) => invoke<void>("profile_export", { id, path });
export const configImport = (path: string) => invoke<void>("config_import", { path });
export const configExport = (path: string) => invoke<void>("config_export", { path });

// ---- local http api ----
export const HTTP_API_STATUS_EVENT = "zerorgb://http-status";
export const getHttpApi = () => invoke<HttpApiInfo>("get_http_api");
export const setHttpApiConfig = (config: HttpApiConfig) => invoke<HttpApiInfo>("set_http_api_config", { config });
export const regenerateHttpToken = () => invoke<string>("regenerate_http_token");
export const getHttpApiStatus = () => invoke<HttpApiStatus>("get_http_api_status");

export function onHttpApiStatus(cb: (s: HttpApiStatus) => void): Promise<UnlistenFn> {
  return listen<HttpApiStatus>(HTTP_API_STATUS_EVENT, (e) => cb(e.payload));
}

// ---- mqtt ----
export const getMqttConfig = () => invoke<MqttConfig>("get_mqtt_config");
export const setMqttConfig = (config: MqttConfig) => invoke<MqttConfig>("set_mqtt_config", { config });
export const getMqttStatus = () => invoke<MqttStatus>("get_mqtt_status");
export const getMqttBrokerStatus = () => invoke<BrokerStatus>("get_mqtt_broker_status");
export const testMqttConnection = (config: MqttConfig) => invoke<void>("test_mqtt_connection", { config });
export const getDiscoveredMqttLights = () => invoke<DiscoveredMqttLight[]>("get_discovered_mqtt_lights");
export const scanMqttMdns = () => invoke<void>("scan_mqtt_mdns");
/** Validate, enable, save and connect with `config`, then re-request discovery. */
export const scanMqtt = (config: MqttConfig) => invoke<MqttConfig>("scan_mqtt", { config });
export const getMqttSubscriptions = () => invoke<string[]>("get_mqtt_subscriptions");

export function onMqttBroker(cb: (s: BrokerStatus) => void): Promise<UnlistenFn> {
  return listen<BrokerStatus>(MQTT_BROKER_EVENT, (e) => cb(e.payload));
}

export function onMqttStatus(cb: (s: MqttStatus) => void): Promise<UnlistenFn> {
  return listen<MqttStatus>(MQTT_STATUS_EVENT, (e) => cb(e.payload));
}

export function onMqttDiscovered(cb: (list: DiscoveredMqttLight[]) => void): Promise<UnlistenFn> {
  return listen<DiscoveredMqttLight[]>(MQTT_DISCOVERED_EVENT, (e) => cb(e.payload));
}

// ---- openrgb compatible server ----
export const OPENRGB_STATUS_EVENT = "zerorgb://openrgb-status";
export const OPENRGB_CLIENTS_EVENT = "zerorgb://openrgb-clients";
export const getOpenRgbServer = () => invoke<OpenRgbInfo>("get_openrgb_server");
export const setOpenRgbServerConfig = (config: OpenRgbConfig) =>
  invoke<OpenRgbInfo>("set_openrgb_server_config", { config });

export function onOpenRgbStatus(cb: (s: OpenRgbStatus) => void): Promise<UnlistenFn> {
  return listen<OpenRgbStatus>(OPENRGB_STATUS_EVENT, (e) => cb(e.payload));
}

export function onOpenRgbClients(cb: (list: OpenRgbClient[]) => void): Promise<UnlistenFn> {
  return listen<OpenRgbClient[]>(OPENRGB_CLIENTS_EVENT, (e) => cb(e.payload));
}
