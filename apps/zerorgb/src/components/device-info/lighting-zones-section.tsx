import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Badge } from "@/components/ui/badge";
import { InfoSection } from "./info-section";
import { sampleModeLeds } from "@/lib/lighting-utils";
import { useAppStore } from "@/store/app-store";
import type { DeviceSnapshot, LightingMode } from "@/types/api";

export function LightingZonesSection({ device }: { device: DeviceSnapshot }) {
  const { t } = useTranslation();
  const tp = useTp();
  const effects = useAppStore((s) => s.effects);
  const zones = device.info.zones;

  if (zones.length === 0) return null;

  const formatLightingMode = (mode: LightingMode | undefined, hwEffects = zones[0]?.hardware_effects ?? []) => {
    if (!mode || mode.mode === "off") return t("lighting.off");
    if (mode.mode === "static") return `${t("lighting.static")} · ${mode.color.toUpperCase()}`;
    if (mode.mode === "direct") return t("lighting.direct");
    const isHw = mode.effect.startsWith("hw:");
    const hw = hwEffects.find((e) => e.id === mode.effect);
    const sw = effects.find((e) => e.id === mode.effect);
    return isHw
      ? tp(device.info.plugin_id, `effect.${mode.effect}.name`, hw?.name ?? mode.effect)
      : t(`effect.${mode.effect}.name`, { defaultValue: sw?.name ?? mode.effect });
  };

  return (
    <InfoSection title={t("deviceDetail.zones")}>
      <div className="flex flex-col gap-2">
        {zones.map((z) => {
          const zs = device.lighting[z.id];
          const leds = sampleModeLeds(zs?.mode, z.led_count, 12);
          return (
            <div
              key={z.id}
              className="flex flex-col gap-2 rounded-lg border border-border bg-card/70 p-3"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="min-w-0 break-words text-sm font-medium">
                  {tp(device.info.plugin_id, `zone.${z.id}`, z.name)}
                </span>
                {zs?.overridden && <Badge variant="outline" className="shrink-0">{t("common.overridden")}</Badge>}
              </div>
              <p className="break-words text-xs text-muted-foreground">
                {t("lighting.ledCount", { count: z.led_count })} ·{" "}
                {formatLightingMode(zs?.mode, z.hardware_effects ?? [])}
              </p>
              <div className="flex gap-[3px]" aria-hidden>
                {leds.cells.map((c, idx) => (
                  <span
                    key={idx}
                    className="h-[6px] min-w-px flex-1 rounded-[2px]"
                    style={{ background: c }}
                  />
                ))}
              </div>
            </div>
          );
        })}
      </div>
    </InfoSection>
  );
}
