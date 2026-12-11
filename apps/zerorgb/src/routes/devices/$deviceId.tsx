import { useEffect } from "react";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useAppStore } from "@/store/app-store";
import { useSelectionStore } from "@/store/selection-store";

export const Route = createFileRoute("/devices/$deviceId")({
  component: DeviceRedirect,
});

function DeviceRedirect() {
  const { deviceId } = Route.useParams();
  const loaded = useAppStore((s) => s.loaded);
  const devices = useAppStore((s) => s.devices);
  const navigate = useNavigate();

  useEffect(() => {
    if (!loaded) return;
    const device = devices.find((d) => d.info.id === deviceId);
    const setSelection = useSelectionStore.getState().set;
    if (!device) {
      setSelection("lighting", "all");
      void navigate({ to: "/", replace: true });
      return;
    }
    if (device.info.zones.length > 0) {
      setSelection("lighting", device.info.id);
      void navigate({ to: "/", replace: true });
    } else if (device.info.fans.length > 0) {
      setSelection("fans", `${device.info.id}::${device.info.fans[0].id}`);
      void navigate({ to: "/fans", replace: true });
    } else if ((device.info.displays ?? []).length > 0) {
      setSelection("displays", `${device.info.id}::${device.info.displays![0].id}`);
      void navigate({ to: "/displays", replace: true });
    } else {
      setSelection("lighting", "all");
      void navigate({ to: "/", replace: true });
    }
  }, [loaded, devices, deviceId, navigate]);

  return null;
}
