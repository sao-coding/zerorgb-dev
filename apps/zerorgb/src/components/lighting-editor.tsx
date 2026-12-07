import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Check, Palette, Power, Sparkles } from "lucide-react";
import { Segmented } from "@/components/ui/segmented";
import { ColorField } from "@/components/color-field";
import { ValueSlider } from "@/components/value-slider";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import type { EffectDescriptor, LightingMode } from "@/types/api";
import { cn } from "cn";

type Kind = "off" | "static" | "effect";

interface Draft {
  kind: Kind;
  color: string;
  effect: string;
  speed: number;
  brightness: number;
  colors: string[];
}

const DEFAULT_PALETTE = ["#ff0040", "#0080ff", "#00ff80", "#ffcc00"];

function toDraft(mode: LightingMode | undefined, effects: EffectDescriptor[]): Draft {
  const d: Draft = {
    kind: "off",
    color: "#ffffff",
    effect: effects[0]?.id ?? "rainbow_wave",
    speed: 50,
    brightness: 100,
    colors: [],
  };
  if (mode?.mode === "static") return { ...d, kind: "static", color: mode.color };
  if (mode?.mode === "effect") {
    return {
      ...d,
      kind: "effect",
      effect: mode.effect,
      speed: mode.params?.speed ?? 50,
      brightness: mode.params?.brightness ?? 100,
      colors: mode.params?.colors ?? [],
    };
  }
  return d;
}

function toMode(d: Draft, count: number): LightingMode {
  if (d.kind === "off") return { mode: "off" };
  if (d.kind === "static") return { mode: "static", color: d.color };
  const colors = Array.from({ length: count }, (_, i) => d.colors[i] ?? DEFAULT_PALETTE[i % 4]);
  return {
    mode: "effect",
    effect: d.effect,
    params: { speed: d.speed, brightness: d.brightness, colors: count > 0 ? colors : [], reverse: false },
  };
}

/** Stable pseudo-preview for an effect card (the effect's real output is not known to the UI). */
export function effectGradient(e: EffectDescriptor): string {
  if (/rainbow|spectrum/i.test(e.id)) {
    return "linear-gradient(90deg,#ff3b3b,#ffb02e,#e8ff3b,#3bff6a,#3bd1ff,#7a5cff,#ff3bd0)";
  }
  let h = 0;
  for (const ch of e.id) h = (h * 31 + ch.charCodeAt(0)) % 360;
  return `linear-gradient(90deg,hsl(${h} 80% 50%),hsl(${(h + 70) % 360} 85% 58%),hsl(${(h + 140) % 360} 80% 45%))`;
}

/**
 * Editor for one LightingMode. Local draft only while editing; it resyncs from `mode` (the device
 * snapshot) whenever that changes and the user is idle. Emits `onCommit` debounced (~100 ms) and
 * flushes the pending write on unmount. Without `mode` (e.g. "apply to all") nothing is synced and
 * the draft starts from `seed`.
 *
 * `hardwareEffects` are the selected zone's device-provided effects ("hw:" ids), listed in their
 * own group of the effect grid.
 */
export function LightingEditor({
  mode,
  seed,
  effects,
  hardwareEffects = [],
  pluginId,
  onCommit,
}: {
  mode?: LightingMode;
  seed?: LightingMode;
  effects: EffectDescriptor[];
  hardwareEffects?: EffectDescriptor[];
  /** Plugin that owns `hardwareEffects` (for their translations). */
  pluginId?: string;
  onCommit: (m: LightingMode) => void;
}) {
  const { t } = useTranslation();
  const tp = useTp();
  /** Display name of an effect: plugin translation for hardware effects, app translation for built-ins. */
  const effectName = (e: EffectDescriptor) =>
    e.id.startsWith("hw:")
      ? tp(pluginId, `effect.${e.id}.name`, e.name)
      : t(`effect.${e.id}.name`, { defaultValue: e.name });
  /** Parameter label: a plugin may rename it per effect (`effect.<id>.param.<param>`). */
  const paramLabel = (e: EffectDescriptor | undefined, param: string, fallback: string) =>
    e && e.id.startsWith("hw:") ? tp(pluginId, `effect.${e.id}.param.${param}`, fallback) : fallback;
  const [draft, setDraft] = useSyncedDraft(toDraft(mode ?? seed, effects), { enabled: mode !== undefined });
  const allEffects = [...effects, ...hardwareEffects];
  const fx = allEffects.find((e) => e.id === draft.effect);
  const emit = useDebouncedCallback((d: Draft) => {
    const f = allEffects.find((e) => e.id === d.effect);
    onCommit(toMode(d, f?.color_count ?? 0));
  }, 100);

  const update = (patch: Partial<Draft>) => {
    const next = { ...draft, ...patch };
    setDraft(next);
    emit(next);
  };

  const paletteCount = draft.kind === "effect" ? (fx?.color_count ?? 0) : 0;
  const paletteColor = (i: number) => draft.colors[i] ?? DEFAULT_PALETTE[i % 4];

  return (
    <div className="flex flex-col gap-5">
      <Segmented<Kind>
        ariaLabel={t("lighting.mode")}
        value={draft.kind}
        onChange={(kind) => update({ kind })}
        options={[
          { value: "off", label: t("lighting.off"), icon: <Power /> },
          { value: "static", label: t("lighting.static"), icon: <Palette /> },
          { value: "effect", label: t("lighting.effect"), icon: <Sparkles />, disabled: allEffects.length === 0, title: allEffects.length === 0 ? t("lighting.noEffects") : undefined },
        ]}
      />

      {draft.kind === "off" && <p className="text-sm text-muted-foreground">{t("lighting.offHint")}</p>}

      {draft.kind === "static" && (
        <div className="flex flex-col gap-2">
          <span className="text-sm font-medium">{t("lighting.color")}</span>
          <ColorField size="lg" label={t("lighting.staticColor")} value={draft.color} onChange={(c) => update({ color: c })} className="w-fit" />
        </div>
      )}

      {draft.kind === "effect" && (
        <>
          <EffectGrid title={hardwareEffects.length > 0 ? t("lighting.softwareEffects") : t("lighting.effects")} items={effects} nameOf={effectName} selected={draft.effect} onSelect={(id) => update({ effect: id })} />
          {hardwareEffects.length > 0 && (
            <EffectGrid title={t("lighting.builtin")} items={hardwareEffects} nameOf={effectName} selected={draft.effect} onSelect={(id) => update({ effect: id })} />
          )}

          <div className="flex flex-col gap-4 rounded-lg bg-muted/40 p-4">
            <div className="text-sm font-medium">{fx ? t("lighting.params", { name: effectName(fx) }) : t("lighting.paramsFallback")}</div>
            <div className={cn("grid gap-x-6 gap-y-4", (fx?.uses_speed ?? true) && "sm:grid-cols-2")}>
              <ValueSlider label={paramLabel(fx, "brightness", t("lighting.brightness"))} value={draft.brightness} onChange={(v) => update({ brightness: v })} />
              {(fx?.uses_speed ?? true) && <ValueSlider label={paramLabel(fx, "speed", t("lighting.speed"))} value={draft.speed} onChange={(v) => update({ speed: v })} />}
            </div>
            {paletteCount > 0 && (
              <div className="flex flex-col gap-2">
                <span className="text-sm font-medium">{paramLabel(fx, "colors", t("lighting.palette"))}</span>
                <div className="flex flex-wrap gap-2">
                  {Array.from({ length: paletteCount }, (_, i) => (
                    <ColorField
                      key={i}
                      label={t("lighting.colorN", { n: i + 1 })}
                      value={paletteColor(i)}
                      onChange={(c) => {
                        const colors = Array.from({ length: paletteCount }, (_, j) => paletteColor(j));
                        colors[i] = c;
                        update({ colors });
                      }}
                    />
                  ))}
                </div>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}

function EffectGrid({
  title,
  items,
  nameOf,
  selected,
  onSelect,
}: {
  title: string;
  items: EffectDescriptor[];
  nameOf: (e: EffectDescriptor) => string;
  selected: string;
  onSelect: (id: string) => void;
}) {
  return (
    <div className="flex flex-col gap-2">
      <span className="text-sm font-medium">{title}</span>
      <div role="radiogroup" aria-label={title} className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-4">
        {items.map((e) => {
          const on = e.id === selected;
          return (
            <button
              key={e.id}
              type="button"
              role="radio"
              aria-checked={on}
              onClick={() => onSelect(e.id)}
              className={cn(
                "group flex flex-col gap-2 rounded-lg border bg-background p-2 text-left outline-none transition-colors hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50 dark:bg-input/20",
                on && "border-primary ring-1 ring-primary"
              )}
            >
              <span className="relative block h-10 w-full overflow-hidden rounded-md" style={{ background: effectGradient(e) }}>
                {on && (
                  <span className="absolute top-1 right-1 flex size-4 items-center justify-center rounded-full bg-background text-foreground">
                    <Check className="size-3" />
                  </span>
                )}
              </span>
              <span className="truncate text-xs font-medium">{nameOf(e)}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
