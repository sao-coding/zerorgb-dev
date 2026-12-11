import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ApiError,
  Command,
  DeviceSnapshot,
  DisplayMode,
  EffectDescriptor,
  FitMode,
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
