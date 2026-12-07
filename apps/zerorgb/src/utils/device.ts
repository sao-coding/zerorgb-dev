import { Fan, Lightbulb, Monitor, type LucideIcon } from "lucide-react";
import { t } from "@/lib/i18n";
import type { DeviceInfo, DeviceSnapshot } from "@/types/api";

type Tp = (pluginId: string | undefined, key: string, fallback: string) => string;

/** Plugin-translatable device name: key `device.<descriptor name>`. */
export const deviceName = (tp: Tp, info: DeviceInfo) => tp(info.plugin_id, `device.${info.name}`, info.name);

/** Icon that best describes what a device is. */
export function deviceIcon(d: DeviceSnapshot): LucideIcon {
  if ((d.info.displays ?? []).length > 0) return Monitor;
  if (d.info.fans.length > 0) return Fan;
  return Lightbulb;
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
