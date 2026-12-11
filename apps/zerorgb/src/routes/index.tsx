import { useMemo, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { HexColorInput } from "react-colorful";
import { Check, Cpu, LayoutGrid, Palette, Power, Sparkles } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Segmented, type SegmentedOption } from "@/components/ui/segmented";
import { Slider } from "@/components/ui/slider";
import { ColorField } from "@/components/color-field";
import { ValueSlider } from "@/components/value-slider";
import { MasterDetail, type MasterDetailItem } from "@/components/workspace/master-detail";
import {
  ColorCorrectionSection,
  DeviceSettingsSection,
  HardwareInfoSection,
  LightingZonesSection,
} from "@/components/device-info";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import { DEFAULT_CORRECTION } from "@/lib/color-correction";
import { effectGradient, hexToHsv, hsvToHex, sampleModeLeds } from "@/lib/lighting-utils";
import { refreshDevices, send, useAppStore } from "@/store/app-store";
import { useWorkspaceSelection } from "@/store/selection-store";
import type { DeviceSnapshot, EffectDescriptor, LightingMode, Target } from "@/types/api";
import { deviceIcon, deviceName } from "@/utils/device";
import { cn } from "cn";

export const Route = createFileRoute("/")({
  component: LightingWorkspacePage,
});

type LightingKind = "off" | "static" | "effect" | "hw";

interface LightingDraft {
  kind: LightingKind;
  color: string;
  effect: string;
  hwEffect: string;
  speed: number;
  brightness: number;
  colors: string[];
}

const DEFAULT_PALETTE = ["#ff0040", "#0080ff", "#00ff80", "#ffcc00"];
const HUE_BAR_GRADIENT =
  "linear-gradient(90deg,#ff0000 0%,#ffff00 16.67%,#00ff00 33.33%,#00ffff 50%,#0000ff 66.67%,#ff00ff 83.33%,#ff0000 100%)";

function toLightingDraft(
  mode: LightingMode | undefined,
  effects: EffectDescriptor[],
  hwEffects: EffectDescriptor[],
): LightingDraft {
  const d: LightingDraft = {
    kind: "off",
    color: "#ffffff",
    effect: effects[0]?.id ?? "rainbow_wave",
    hwEffect: hwEffects[0]?.id ?? "",
    speed: 50,
    brightness: 100,
    colors: [],
  };
  if (mode?.mode === "static") return { ...d, kind: "static", color: mode.color };
  if (mode?.mode === "effect") {
    const isHw = mode.effect.startsWith("hw:") && hwEffects.some((e) => e.id === mode.effect);
    return {
      ...d,
      kind: isHw ? "hw" : "effect",
      effect: isHw ? d.effect : mode.effect,
      hwEffect: isHw ? mode.effect : d.hwEffect,
      speed: mode.params?.speed ?? 50,
      brightness: mode.params?.brightness ?? 100,
      colors: mode.params?.colors ?? [],
    };
  }
  return d;
}

function toLightingMode(d: LightingDraft, colorCount: number): LightingMode {
  if (d.kind === "off") return { mode: "off" };
  if (d.kind === "static") return { mode: "static", color: d.color };
  const effectId = d.kind === "hw" ? d.hwEffect : d.effect;
  const colors = Array.from({ length: colorCount }, (_, i) => d.colors[i] ?? DEFAULT_PALETTE[i % 4]);
  return {
    mode: "effect",
    effect: effectId,
    params: {
      speed: d.speed,
      brightness: d.brightness,
      colors: colorCount > 0 ? colors : [],
      reverse: false,
    },
  };
}

function LightingWorkspacePage() {
  const { t } = useTranslation();
  const tp = useTp();

  const devices = useAppStore((s) => s.devices);
  const effects = useAppStore((s) => s.effects);
  const loaded = useAppStore((s) => s.loaded);
  const [rescanning, setRescanning] = useState(false);

  const lightingDevices = useMemo(() => devices.filter((d) => d.info.zones.length > 0), [devices]);
  const validIds = useMemo(() => lightingDevices.map((d) => d.info.id), [lightingDevices]);
  const { selected, set } = useWorkspaceSelection("lighting", validIds);

  const selectedDevice = useMemo(
    () => (selected === "all" ? undefined : lightingDevices.find((d) => d.info.id === selected)),
    [lightingDevices, selected],
  );
  const targetDevices = useMemo(
    () => (selectedDevice ? [selectedDevice] : lightingDevices),
    [selectedDevice, lightingDevices],
  );

  const rescan = async () => {
    setRescanning(true);
    try {
      await send({ cmd: "rescan" });
      await refreshDevices();
    } finally {
      setRescanning(false);
    }
  };

  const describeMode = (d: DeviceSnapshot): string => {
    const zone = d.info.zones[0];
    const mode = zone ? d.lighting[zone.id]?.mode : undefined;
    if (!mode || mode.mode === "off") return t("lighting.off");
    if (mode.mode === "static") return t("lighting.static");
    if (mode.mode === "direct") return t("lighting.direct");
    const hw = zone?.hardware_effects?.find((e) => e.id === mode.effect);
    if (mode.effect.startsWith("hw:")) {
      return tp(d.info.plugin_id, `effect.${mode.effect}.name`, hw?.name ?? mode.effect);
    }
    const sw = effects.find((e) => e.id === mode.effect);
    return t(`effect.${mode.effect}.name`, { defaultValue: sw?.name ?? mode.effect });
  };

  const listItems: MasterDetailItem[] = lightingDevices.map((d) => {
    const firstZone = d.info.zones[0];
    const firstMode = firstZone ? d.lighting[firstZone.id]?.mode : undefined;
    const leds = sampleModeLeds(firstMode, firstZone?.led_count ?? 1, 12);
    return {
      key: d.info.id,
      label: deviceName(tp, d.info),
      sublabel: describeMode(d),
      icon: deviceIcon(d),
      errorMessage: d.status.state === "error" ? d.status.message : undefined,
      trailing: (
        <div className="flex h-[6px] w-[56px] gap-[1.5px]" aria-hidden>
          {leds.cells.map((c, idx) => (
            <span
              key={idx}
              className="h-full min-w-px flex-1 rounded-[1.5px]"
              style={{ background: c }}
            />
          ))}
        </div>
      ),
    };
  });

  const detailTitle = selectedDevice ? deviceName(tp, selectedDevice.info) : t("workspace.allDevices");
  const detailSubtitle = selectedDevice
    ? `${selectedDevice.status.state === "online" ? t("common.online") : t("common.error")} · ${selectedDevice.info.vendor}`
    : t("lighting.applyAllSubtitle", { count: lightingDevices.length });
  const detailIcon = selectedDevice ? deviceIcon(selectedDevice) : LayoutGrid;

  return (
    <MasterDetail
      title={t("nav.lighting")}
      loaded={loaded}
      rescanning={rescanning}
      onRescan={() => void rescan()}
      allLabel={t("workspace.allDevices")}
      allCountText={t("overview.deviceCount", { count: lightingDevices.length })}
      items={listItems}
      selectedKey={selected}
      onSelect={set}
      detailTitle={detailTitle}
      detailSubtitle={detailSubtitle}
      detailIcon={detailIcon}
      detailError={selectedDevice?.status.state === "error" ? selectedDevice.status.message : undefined}
      emptyState={
        devices.length === 0 ? (
          <EmptyState />
        ) : (
          <p className="py-12 text-center text-sm text-muted-foreground">{t("lighting.noDevices")}</p>
        )
      }
      controls={
        <LightingControls
          key={selected}
          selectedKey={selected}
          selectedDevice={selectedDevice}
          targetDevices={targetDevices}
          effects={effects}
        />
      }
      infoSections={
        selectedDevice ? (
          <>
            <LightingZonesSection device={selectedDevice} />
            <ColorCorrectionSection
              key={`cc-${selectedDevice.info.id}`}
              device={selectedDevice}
              uncorrectable={selectedDevice.info.zones.some((z) => selectedDevice.lighting[z.id]?.uncorrectable)}
            />
            <DeviceSettingsSection device={selectedDevice} />
            <HardwareInfoSection device={selectedDevice} />
          </>
        ) : undefined
      }
    />
  );
}

function LightingControls({
  selectedKey,
  selectedDevice,
  targetDevices,
  effects,
}: {
  selectedKey: string;
  selectedDevice?: DeviceSnapshot;
  targetDevices: DeviceSnapshot[];
  effects: EffectDescriptor[];
}) {
  const { t } = useTranslation();
  const tp = useTp();
  const [zoneScope, setZoneScope] = useState<string>("device");

  const zones = selectedDevice?.info.zones ?? [];
  const activeZone =
    selectedDevice && zoneScope !== "device" ? zones.find((z) => z.id === zoneScope) : undefined;
  const effectiveScope = activeZone ? activeZone.id : "device";

  const target: Target = selectedDevice
    ? activeZone
      ? { type: "zone", device: selectedDevice.info.id, zone: activeZone.id }
      : { type: "device", device: selectedDevice.info.id }
    : { type: "all" };

  const singleHwEffects = selectedDevice
    ? activeZone
      ? (activeZone.hardware_effects ?? [])
      : (zones[0]?.hardware_effects ?? [])
    : [];

  const zoneModes = selectedDevice
    ? activeZone
      ? [selectedDevice.lighting[activeZone.id]?.mode].filter((m): m is LightingMode => Boolean(m))
      : zones.map((z) => selectedDevice.lighting[z.id]?.mode).filter((m): m is LightingMode => Boolean(m))
    : targetDevices.flatMap((d) =>
        d.info.zones.map((z) => d.lighting[z.id]?.mode).filter((m): m is LightingMode => Boolean(m)),
      );

  const anyUncorrectable = selectedDevice
    ? activeZone
      ? Boolean(selectedDevice.lighting[activeZone.id]?.uncorrectable)
      : zones.some((z) => selectedDevice.lighting[z.id]?.uncorrectable)
    : targetDevices.some((d) => d.info.zones.some((z) => d.lighting[z.id]?.uncorrectable));

  // White balance temperature across targetDevices (preserving each device's gains)
  const targetIds = targetDevices.map((d) => d.info.id);
  const temps = targetDevices.map((d) => d.color_correction?.temperature_k ?? DEFAULT_CORRECTION.temperature_k);
  const tempMixed = temps.length > 1 && new Set(temps).size > 1;
  const firstTempClamped = Math.min(9000, Math.max(2700, temps[0] ?? 6500));
  const [wbTemp, setWbTemp] = useSyncedDraft(firstTempClamped, {
    enabled: targetIds.length > 0 && !tempMixed,
  });

  const commitWb = useDebouncedCallback((tempK: number) => {
    const latestDevices = useAppStore.getState().devices;
    for (const devId of targetIds) {
      const snap = latestDevices.find((d) => d.info.id === devId);
      const prev = snap?.color_correction ?? DEFAULT_CORRECTION;
      void send(
        {
          cmd: "set_color_correction",
          device: devId,
          correction: { ...prev, temperature_k: tempK },
        },
        devId,
      );
    }
  }, 100);

  return (
    <div className="flex flex-col gap-4">
      {selectedDevice && zones.length > 1 && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-3">
          <span className="text-xs font-medium text-text-secondary">{t("lighting.targetScope")}</span>
          <div className="max-w-full overflow-x-auto">
            <Segmented<string>
              ariaLabel={t("lighting.targetScope")}
              size="sm"
              value={effectiveScope}
              onChange={setZoneScope}
              options={[
                { value: "device", label: t("lighting.wholeDevice") },
                ...zones.map((z) => ({
                  value: z.id,
                  label: tp(selectedDevice.info.plugin_id, `zone.${z.id}`, z.name),
                })),
              ]}
            />
          </div>
        </div>
      )}

      <LightingModeEditor
        key={`${selectedKey}::${effectiveScope}`}
        target={target}
        zoneModes={zoneModes}
        effects={effects}
        singleHwEffects={singleHwEffects}
        singlePluginId={selectedDevice?.info.plugin_id}
        disabled={targetDevices.length === 0}
      />

      <div className="flex flex-col gap-2 border-t border-border pt-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-xs font-medium text-text-secondary">
            {t("lighting.whiteBalance.temperature")}
          </span>
          <div className="flex items-center gap-2">
            {tempMixed && (
              <span className="text-xs text-muted-foreground">{t("lighting.whiteBalance.mixed")}</span>
            )}
            <span className="font-mono text-xs text-foreground tabular-nums">{wbTemp} K</span>
          </div>
        </div>
        <Slider
          aria-label={t("lighting.whiteBalance.temperature")}
          min={2700}
          max={9000}
          step={100}
          disabled={targetIds.length === 0}
          value={[wbTemp]}
          onValueChange={(v) => {
            const k = Array.isArray(v) ? v[0] : v;
            setWbTemp(k);
            commitWb(k);
          }}
        />
        {anyUncorrectable && (
          <p className="text-xs text-muted-foreground">{t("lighting.whiteBalance.uncorrectableHint")}</p>
        )}
      </div>
    </div>
  );
}

function LightingModeEditor({
  target,
  zoneModes,
  effects,
  singleHwEffects,
  singlePluginId,
  disabled,
}: {
  target: Target;
  zoneModes: LightingMode[];
  effects: EffectDescriptor[];
  singleHwEffects: EffectDescriptor[];
  singlePluginId?: string;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const tp = useTp();

  const firstMode = zoneModes[0];
  const sharedMode =
    firstMode && zoneModes.every((m) => JSON.stringify(m) === JSON.stringify(firstMode))
      ? firstMode
      : undefined;

  const [draft, setDraft] = useSyncedDraft(
    toLightingDraft(sharedMode ?? firstMode, effects, singleHwEffects),
    { enabled: sharedMode !== undefined },
  );

  const allEffects = [...effects, ...singleHwEffects];
  const activeEffectId = draft.kind === "hw" ? draft.hwEffect : draft.effect;
  const fx = allEffects.find((e) => e.id === activeEffectId);

  const commitLighting = useDebouncedCallback((d: LightingDraft) => {
    if (disabled) return;
    const id = d.kind === "hw" ? d.hwEffect : d.effect;
    const f = allEffects.find((e) => e.id === id);
    const mode = toLightingMode(d, f?.color_count ?? 0);
    const devId = target.type === "all" ? undefined : target.device;
    void send({ cmd: "set_lighting", target, mode }, devId);
  }, 100);

  const updateDraft = (patch: Partial<LightingDraft>) => {
    const next = { ...draft, ...patch };
    setDraft(next);
    commitLighting(next);
  };

  const modeOptions: SegmentedOption<LightingKind>[] = [
    { value: "off", label: t("lighting.off"), icon: <Power /> },
    { value: "static", label: t("lighting.static"), icon: <Palette /> },
    {
      value: "effect",
      label: t("lighting.effect"),
      icon: <Sparkles />,
      disabled: effects.length === 0,
      title: effects.length === 0 ? t("lighting.noEffects") : undefined,
    },
    ...(singleHwEffects.length > 0
      ? [{ value: "hw" as const, label: t("lighting.hwBuiltin"), icon: <Cpu /> }]
      : []),
  ];

  const effectName = (e: EffectDescriptor) =>
    e.id.startsWith("hw:")
      ? tp(singlePluginId, `effect.${e.id}.name`, e.name)
      : t(`effect.${e.id}.name`, { defaultValue: e.name });

  const paramLabel = (e: EffectDescriptor | undefined, param: string, fallback: string) =>
    e && e.id.startsWith("hw:") ? tp(singlePluginId, `effect.${e.id}.param.${param}`, fallback) : fallback;

  const hsv = hexToHsv(draft.color);
  const paletteCount = draft.kind === "effect" || draft.kind === "hw" ? (fx?.color_count ?? 0) : 0;
  const paletteColor = (i: number) => draft.colors[i] ?? DEFAULT_PALETTE[i % 4];

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium text-foreground">{t("lighting.mode")}</span>
        <div className="max-w-full overflow-x-auto">
          <Segmented<LightingKind>
            ariaLabel={t("lighting.mode")}
            value={draft.kind}
            disabled={disabled}
            onChange={(kind) => {
              if (kind === "hw" && !draft.hwEffect && singleHwEffects[0]) {
                updateDraft({ kind, hwEffect: singleHwEffects[0].id });
              } else {
                updateDraft({ kind });
              }
            }}
            options={modeOptions}
          />
        </div>
      </div>

      {draft.kind === "off" && (
        <p className="text-xs text-muted-foreground">{t("lighting.offHint")}</p>
      )}

      {draft.kind === "static" && (
        <div className="flex flex-wrap items-center gap-4">
          <div className="flex min-w-[220px] flex-1 flex-col gap-1.5">
            <div className="flex items-center justify-between text-xs">
              <span className="font-medium text-foreground">{t("lighting.hue")}</span>
              <span className="font-mono text-muted-foreground tabular-nums">{hsv.h}°</span>
            </div>
            <Slider
              aria-label={t("lighting.hue")}
              min={0}
              max={360}
              step={1}
              disabled={disabled}
              value={[hsv.h]}
              onValueChange={(v) => {
                const h = Array.isArray(v) ? v[0] : v;
                const s = hsv.s < 10 ? 100 : hsv.s;
                const val = hsv.v < 15 ? 100 : hsv.v;
                updateDraft({ color: hsvToHex(h, s, val) });
              }}
            />
            <div
              aria-hidden
              className="h-[10px] w-full rounded-[3px] border border-border"
              style={{ background: HUE_BAR_GRADIENT }}
            />
          </div>

          <div className="flex items-center gap-2">
            <ColorField
              label={t("lighting.staticColor")}
              value={draft.color}
              showHex={false}
              onChange={(c) => updateDraft({ color: c })}
            />
            <HexColorInput
              prefixed
              color={draft.color}
              onChange={(c) => updateDraft({ color: c })}
              disabled={disabled}
              aria-label={t("color.hex")}
              className="h-8 w-24 rounded-md border border-border bg-input/40 px-2 font-mono text-xs uppercase outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/40"
            />
          </div>
        </div>
      )}

      {(draft.kind === "effect" || draft.kind === "hw") && (
        <div className="flex flex-col gap-4">
          <div
            role="radiogroup"
            aria-label={draft.kind === "hw" ? t("lighting.hwBuiltin") : t("lighting.effects")}
            className="flex flex-wrap gap-1.5"
          >
            {(draft.kind === "hw" ? singleHwEffects : effects).map((e) => {
              const selectedId = draft.kind === "hw" ? draft.hwEffect : draft.effect;
              const on = e.id === selectedId;
              return (
                <button
                  key={e.id}
                  type="button"
                  role="radio"
                  aria-checked={on}
                  disabled={disabled}
                  onClick={() =>
                    draft.kind === "hw" ? updateDraft({ hwEffect: e.id }) : updateDraft({ effect: e.id })
                  }
                  className={cn(
                    "inline-flex items-center gap-2 rounded-lg border px-2.5 py-1.5 text-xs font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring",
                    on
                      ? "border-ring bg-popover text-foreground dark:border-[#8E8E96] dark:bg-[#232327]"
                      : "border-border bg-card text-text-secondary hover:border-border-subtle hover:text-foreground",
                  )}
                >
                  <span
                    aria-hidden
                    className="h-2.5 w-6 shrink-0 rounded-[2px]"
                    style={{ background: effectGradient(e) }}
                  />
                  <span>{effectName(e)}</span>
                  {on && <Check className="size-3 shrink-0" />}
                </button>
              );
            })}
          </div>

          <div className="grid gap-4 sm:grid-cols-2">
            <ValueSlider
              label={paramLabel(fx, "brightness", t("lighting.brightness"))}
              value={draft.brightness}
              disabled={disabled}
              onChange={(v) => updateDraft({ brightness: v })}
            />
            {(fx?.uses_speed ?? true) && (
              <ValueSlider
                label={paramLabel(fx, "speed", t("lighting.speed"))}
                value={draft.speed}
                disabled={disabled}
                onChange={(v) => updateDraft({ speed: v })}
              />
            )}
          </div>

          {paletteCount > 0 && (
            <div className="flex flex-col gap-1.5">
              <span className="text-sm font-medium">
                {paramLabel(fx, "colors", t("lighting.palette"))}
              </span>
              <div className="flex flex-wrap gap-1.5">
                {Array.from({ length: paletteCount }, (_, i) => (
                  <ColorField
                    key={i}
                    showHex={false}
                    label={t("lighting.colorN", { n: i + 1 })}
                    value={paletteColor(i)}
                    onChange={(c) => {
                      const colors = Array.from({ length: paletteCount }, (_, j) => paletteColor(j));
                      colors[i] = c;
                      updateDraft({ colors });
                    }}
                  />
                ))}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function EmptyState() {
  const { t } = useTranslation();
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("overview.emptyTitle")}</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-2 text-sm text-muted-foreground">
        <p>{t("overview.emptyHint")}</p>
        <pre className="overflow-x-auto rounded-md bg-muted p-2 font-mono text-xs text-foreground">
          {"ZERORGB_DEMO=1\nZERORGB_PLUGIN_DIRS=<repo>\\examples\\plugins"}
        </pre>
        <p>{t("overview.emptyRestart")}</p>
      </CardContent>
    </Card>
  );
}
