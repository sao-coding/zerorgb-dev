import { useState } from "react";
import { Lightbulb, Layers } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Badge } from "@/components/ui/badge";
import { EmptyState, SectionCard } from "@/components/section-card";
import { LightingEditor } from "@/components/lighting-editor";
import { send, useAppStore } from "@/store/app-store";
import type { DeviceSnapshot, LightingMode, ZoneInfo } from "@/types/api";
import { cn } from "cn";

const ALL = "__all__";
const OFF_COLOR = "#1c1c1f";

/** CSS colours representing `mode` across `n` LEDs, derived from the snapshot (approximate for effects). */
function modeColors(mode: LightingMode | undefined, n: number): { colors: string[]; approx: boolean } {
  const count = Math.max(1, n);
  if (!mode || mode.mode === "off") return { colors: Array(count).fill(OFF_COLOR), approx: false };
  if (mode.mode === "static") return { colors: Array(count).fill(mode.color), approx: false };
  if (mode.mode === "direct") {
    if (mode.colors.length === 0) return { colors: Array(count).fill(OFF_COLOR), approx: false };
    return { colors: Array.from({ length: count }, (_, i) => mode.colors[Math.floor((i * mode.colors.length) / count)]), approx: false };
  }
  const pal = mode.params?.colors ?? [];
  if (pal.length > 0) {
    return { colors: Array.from({ length: count }, (_, i) => pal[Math.floor((i * pal.length) / count)]), approx: true };
  }
  return { colors: Array.from({ length: count }, (_, i) => `hsl(${Math.round((i * 360) / count)} 85% 55%)`), approx: true };
}

function LedStrip({ colors, className }: { colors: string[]; className?: string }) {
  return (
    <div className={cn("flex gap-px overflow-hidden rounded-md bg-black/60", className)} aria-hidden>
      {colors.map((c, i) => (
        <span key={i} className="h-full min-w-px flex-1" style={{ background: c, boxShadow: c === OFF_COLOR ? undefined : `0 0 8px ${c}` }} />
      ))}
    </div>
  );
}

/** Preview colours for a zone: at most `max` blocks. */
function zoneStrip(z: ZoneInfo, mode: LightingMode | undefined, max: number) {
  return modeColors(mode, Math.min(z.led_count || 1, max));
}

function ZoneButton({
  selected,
  onClick,
  title,
  subtitle,
  colors,
  badge,
  icon,
  overriddenLabel,
}: {
  selected: boolean;
  onClick: () => void;
  title: string;
  subtitle: string;
  colors?: string[];
  badge?: boolean;
  icon?: React.ReactNode;
  overriddenLabel?: string;
}) {
  return (
    <button
      type="button"
      aria-pressed={selected}
      onClick={onClick}
      className={cn(
        "flex w-full flex-col gap-2 rounded-lg border border-transparent p-3 text-left outline-none transition-colors hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50",
        selected && "border-border bg-muted"
      )}
    >
      <span className="flex items-center justify-between gap-2">
        <span className="flex min-w-0 items-center gap-1.5 text-sm font-medium">
          {icon}
          <span className="truncate">{title}</span>
        </span>
        {badge && <span className="size-1.5 shrink-0 rounded-full bg-primary" title={overriddenLabel} aria-label={overriddenLabel} />}
      </span>
      {colors && <LedStrip colors={colors} className="h-2" />}
      <span className="text-xs text-muted-foreground">{subtitle}</span>
    </button>
  );
}

export function LightingPanel({ device }: { device: DeviceSnapshot }) {
  const { t } = useTranslation();
  const tp = useTp();
  const pid = device.info.plugin_id;
  const effects = useAppStore((s) => s.effects);
  const id = device.info.id;
  const zones = device.info.zones;
  const [sel, setSel] = useState<string>(zones[0]?.id ?? ALL);
  const zone = zones.find((z) => z.id === sel);
  const isAll = sel === ALL && zones.length > 1;

  if (zones.length === 0) return <EmptyState icon={<Lightbulb />} title={t("lighting.noZones")} />;

  const active = zone ?? zones[0];
  const mode = device.lighting[active.id]?.mode;
  const strip = zoneStrip(active, mode, 48);

  return (
    <div className="grid gap-4 md:grid-cols-[14rem_minmax(0,1fr)]">
      <nav aria-label={t("lighting.zoneList")} className="flex flex-col gap-1 self-start rounded-xl bg-card p-2 ring-1 ring-foreground/10">
        {zones.length > 1 && (
          <ZoneButton
            selected={isAll}
            onClick={() => setSel(ALL)}
            icon={<Layers className="size-3.5 text-muted-foreground" />}
            title={t("lighting.allZones")}
            subtitle={t("lighting.syncAll", { count: zones.length })}
            overriddenLabel={t("common.overridden")}
          />
        )}
        {zones.map((z) => (
          <ZoneButton
            key={z.id}
            selected={!isAll && z.id === active.id}
            onClick={() => setSel(z.id)}
            title={tp(pid, `zone.${z.id}`, z.name)}
            subtitle={t("lighting.ledCount", { count: z.led_count })}
            overriddenLabel={t("common.overridden")}
            colors={zoneStrip(z, device.lighting[z.id]?.mode, 12).colors}
            badge={device.lighting[z.id]?.overridden}
          />
        ))}
      </nav>

      <SectionCard
        title={isAll ? t("lighting.allZones") : tp(pid, `zone.${active.id}`, active.name)}
        meta={
          !isAll && device.lighting[active.id]?.overridden ? <Badge variant="outline">{t("common.overridden")}</Badge> : undefined
        }
        description={isAll ? t("lighting.syncAllLong", { count: zones.length }) : t("lighting.ledCount", { count: active.led_count })}
      >
        {!isAll && (
          <div className="flex flex-col gap-1.5">
            <LedStrip colors={strip.colors} className="h-6" />
            {strip.approx && <span className="text-xs text-muted-foreground">{t("lighting.previewApprox")}</span>}
          </div>
        )}
        <LightingEditor
          key={`${id}/${isAll ? ALL : active.id}`}
          mode={isAll ? undefined : mode}
          seed={isAll ? device.lighting[zones[0].id]?.mode : undefined}
          effects={effects}
          pluginId={pid}
          hardwareEffects={isAll ? [] : (active.hardware_effects ?? [])}
          onCommit={(m) =>
            void send(
              {
                cmd: "set_lighting",
                target: isAll ? { type: "device", device: id } : { type: "zone", device: id, zone: active.id },
                mode: m,
              },
              id,
            )
          }
        />
      </SectionCard>
    </div>
  );
}
