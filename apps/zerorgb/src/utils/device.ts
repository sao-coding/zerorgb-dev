import { Fan, Lightbulb, Monitor, type LucideIcon } from "lucide-react";
import { t } from "@/lib/i18n";
import type { DeviceInfo, DeviceSnapshot } from "@/types/api";

type Tp = (pluginId: string | undefined, key: string, fallback: string) => string;

export type DeviceCategory = "display" | "fan" | "lighting";

/** Plugin-translatable device name: key `device.<descriptor name>`. */
export const deviceName = (tp: Tp, info: DeviceInfo) => tp(info.plugin_id, `device.${info.name}`, info.name);

/** Primary capability category derived from device descriptors. */
export function deviceCategory(d: DeviceSnapshot): DeviceCategory {
  if ((d.info.displays ?? []).length > 0) return "display";
  if (d.info.fans.length > 0) return "fan";
  return "lighting";
}

/** Icon that best describes what a device is. */
export function deviceIcon(d: DeviceSnapshot): LucideIcon {
  switch (deviceCategory(d)) {
    case "display":
      return Monitor;
    case "fan":
      return Fan;
    case "lighting":
      return Lightbulb;
  }
}

export function deviceSummary(d: DeviceSnapshot): string {
  const parts = [
    t("overview.zones", { count: d.info.zones.length }),
    t("overview.fanChannels", { count: d.info.fans.length }),
  ];
  const n = (d.info.displays ?? []).length;
  if (n > 0) parts.push(t("overview.displays", { count: n }));
  return parts.join(" · ");
}
