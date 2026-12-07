import { create } from "zustand";
import { notify } from "@/lib/notify";
import { errorMessage, execute, fetchDevices, fetchEffects } from "@/lib/api";
import type { Command, DeviceSnapshot, EffectDescriptor, FanState, ProfileMeta } from "@/types/api";

export interface AppState {
  devices: DeviceSnapshot[];
  effects: EffectDescriptor[];
  /** Live fan telemetry, device id -> channel id -> state. */
  telemetry: Record<string, Record<string, FanState>>;
  startupError: string | null;
  loaded: boolean;
  profiles: ProfileMeta[];
  activeProfile: string | null;
  /** Active UI language tag. */
  locale: string;
  /** Every selectable language (built-in + user + plugin files). */
  languages: { tag: string; name: string }[];

  setDevices: (d: DeviceSnapshot[]) => void;
  upsertDevice: (d: DeviceSnapshot) => void;
  setProfiles: (active: string | null, profiles: ProfileMeta[]) => void;
}

export const useAppStore = create<AppState>((set) => ({
  devices: [],
  effects: [],
  telemetry: {},
  startupError: null,
  loaded: false,
  profiles: [],
  activeProfile: null,
  locale: "en",
  languages: [],

  setDevices: (devices) => set({ devices, loaded: true }),
  upsertDevice: (d) =>
    set((s) =>
      s.devices.some((x) => x.info.id === d.info.id)
        ? { devices: s.devices.map((x) => (x.info.id === d.info.id ? d : x)) }
        : { devices: [...s.devices, d] },
    ),
  setProfiles: (activeProfile, profiles) => set({ activeProfile, profiles }),
}));

export const selectDevice = (id: string) => (s: AppState) => s.devices.find((d) => d.info.id === id);

export async function refreshDevices(): Promise<void> {
  try {
    useAppStore.getState().setDevices(await fetchDevices());
  } catch {
    useAppStore.setState({ loaded: true });
  }
}

export async function refreshEffects(): Promise<void> {
  try {
    useAppStore.setState({ effects: await fetchEffects() });
  } catch {
    /* keep previous */
  }
}

/** Refetch one device (after a failed write) so the UI reverts to the real state. */
export async function refreshDevice(id: string): Promise<void> {
  try {
    const d = (await fetchDevices()).find((x) => x.info.id === id);
    if (d) useAppStore.getState().upsertDevice(d);
    else useAppStore.getState().setDevices(await fetchDevices());
  } catch {
    /* ignore */
  }
}

/** Run a command; on failure toast the error and resync the affected device(s). */
export async function send(cmd: Command, deviceId?: string): Promise<boolean> {
  try {
    await execute(cmd);
    return true;
  } catch (e) {
    notify.error(errorMessage(e));
    await (deviceId ? refreshDevice(deviceId) : refreshDevices());
    return false;
  }
}
