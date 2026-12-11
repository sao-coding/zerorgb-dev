import { notify } from "@/lib/notify";
import { errorMessage, onEvent, onProfiles, profileActive, profileList, startupError } from "@/lib/api";
import { refreshDevices, refreshEffects, useAppStore } from "./app-store";

let started = false;

async function refreshProfiles() {
  try {
    const [profiles, active] = await Promise.all([profileList(), profileActive()]);
    useAppStore.getState().setProfiles(active, profiles);
  } catch {
    /* backend may not support profiles yet */
  }
}

/** Fetch initial data and subscribe to runtime events. Call once at startup. */
export function initRuntimeSync(): void {
  if (started) return;
  started = true;

  startupError()
    .then((e) => useAppStore.setState({ startupError: e }))
    .catch(() => {});
  void refreshEffects();
  void refreshDevices();
  void refreshProfiles();

  onEvent((ev) => {
    const s = useAppStore.getState();
    switch (ev.event) {
      case "device_added":
      case "device_removed":
        void refreshDevices();
        break;
      case "state_changed":
        s.upsertDevice(ev.data);
        break;
      case "fan_telemetry":
        useAppStore.setState((st) => ({ telemetry: { ...st.telemetry, [ev.data.device]: ev.data.channels } }));
        break;
      case "alert":
        (ev.data.level === "info" ? notify.info : ev.data.level === "warning" ? notify.warning : notify.error)(
          ev.data.message,
        );
        break;
    }
  })
    .then(() => {
      // Catch any device added while the event listener was registering.
      void refreshDevices();
    })
    .catch((e) => notify.error(errorMessage(e)));

  onProfiles((p) => useAppStore.getState().setProfiles(p.active, p.profiles)).catch(() => {});

  const resync = () => {
    if (document.visibilityState === "visible") void refreshDevices();
  };
  window.addEventListener("focus", resync);
  document.addEventListener("visibilitychange", resync);
}

export { refreshProfiles };
