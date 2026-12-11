import { useMemo, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { Cpu, Droplet, Fan, Gauge, LayoutGrid, Thermometer, TrendingUp, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Segmented, type SegmentedOption } from "@/components/ui/segmented";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ValueSlider } from "@/components/value-slider";
import { MasterDetail, type MasterDetailItem } from "@/components/workspace/master-detail";
import { DeviceSettingsSection, HardwareInfoSection, InfoSection } from "@/components/device-info";
import { FanCurveEditor } from "@/routes/devices/-components/fan-curve-editor";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import { refreshDevices, send, useAppStore } from "@/store/app-store";
import { useWorkspaceSelection } from "@/store/selection-store";
import type { CurvePoint, DeviceSnapshot, FanChannelInfo, FanCurve, FanPolicy, FanState, SensorInfo } from "@/types/api";
import { deviceName } from "@/utils/device";

export const Route = createFileRoute("/fans")({
  component: FansWorkspacePage,
});

interface FanItem {
  key: string;
  device: DeviceSnapshot;
  channel: FanChannelInfo;
  state?: FanState;
  policyState?: FanState;
  isPump: boolean;
}

type FanModeKind = "fixed" | "curve" | "hardware";

interface FanDraft {
  mode: FanModeKind;
  percent: number;
  curve: FanCurve;
}

function defaultCurve(sensor: string, min: number): FanCurve {
  const points: CurvePoint[] = [
    { temp_c: 30, percent: Math.max(min, 25) },
    { temp_c: 50, percent: Math.max(min, 45) },
    { temp_c: 70, percent: 75 },
    { temp_c: 85, percent: 100 },
  ];
  return { sensor, points, fallback_percent: 100, hysteresis_c: 2 };
}

function toFanDraft(state: FanState | undefined, fallbackSensor: string, min: number): FanDraft {
  const p = state?.policy;
  const curve: FanCurve =
    p?.mode === "curve"
      ? {
          sensor: p.sensor || fallbackSensor,
          points: p.points,
          fallback_percent: p.fallback_percent ?? 100,
          hysteresis_c: p.hysteresis_c ?? 2,
        }
      : defaultCurve(fallbackSensor, min);

  return {
    mode: p?.mode === "fixed" ? "fixed" : p?.mode === "curve" ? "curve" : "hardware",
    percent: p?.mode === "fixed" ? p.percent : (state?.percent ?? Math.max(min, 50)),
    curve,
  };
}

function toFanPolicy(d: FanDraft, min: number): FanPolicy {
  if (d.mode === "fixed") return { mode: "fixed", percent: Math.max(d.percent, min) };
  if (d.mode === "curve") {
    return {
      mode: "curve",
      sensor: d.curve.sensor,
      points: d.curve.points,
      fallback_percent: d.curve.fallback_percent ?? 100,
      hysteresis_c: d.curve.hysteresis_c ?? 2,
    };
  }
  return { mode: "hardware" };
}

function FansWorkspacePage() {
  const { t } = useTranslation();
  const tp = useTp();

  const devices = useAppStore((s) => s.devices);
  const telemetry = useAppStore((s) => s.telemetry);
  const loaded = useAppStore((s) => s.loaded);
  const [rescanning, setRescanning] = useState(false);

  const items: FanItem[] = useMemo(
    () =>
      devices.flatMap((d) =>
        d.info.fans.map((channel) => {
          const chName = tp(d.info.plugin_id, `channel.${channel.id}`, channel.name);
          const isPump = channel.is_pump || /pump|幫浦/i.test(chName) || /pump|幫浦/i.test(channel.name);
          return {
            key: `${d.info.id}::${channel.id}`,
            device: d,
            channel,
            state: telemetry[d.info.id]?.[channel.id] ?? d.fans[channel.id],
            policyState: d.fans[channel.id],
            isPump,
          };
        }),
      ),
    [devices, telemetry, tp],
  );

  const validKeys = useMemo(() => items.map((x) => x.key), [items]);
  const { selected, set } = useWorkspaceSelection("fans", validKeys);

  const selectedItem = useMemo(
    () => (selected === "all" ? undefined : items.find((x) => x.key === selected)),
    [items, selected],
  );
  const targetItems = useMemo(() => (selectedItem ? [selectedItem] : items), [selectedItem, items]);

  const tempSensors = useMemo(() => {
    const list: { key: string; label: string }[] = [];
    for (const d of devices) {
      const dName = deviceName(tp, d.info);
      for (const s of d.info.sensors) {
        if (s.unit !== "celsius") continue;
        const sName = tp(d.info.plugin_id, `sensor.${s.id}`, s.name);
        list.push({
          key: `${d.info.id}::${s.id}`,
          label: devices.length > 1 ? `${dName} · ${sName}` : sName,
        });
      }
    }
    return list;
  }, [devices, tp]);

  const rescan = async () => {
    setRescanning(true);
    try {
      await send({ cmd: "rescan" });
      await refreshDevices();
    } finally {
      setRescanning(false);
    }
  };

  const describePolicy = (item: FanItem): string => {
    const p = item.policyState?.policy;
    if (!p || p.mode === "hardware") return t("fans.hardware");
    if (p.mode === "fixed") return `${t("fans.fixedShort")} ${p.percent}%`;
    const sInfo = item.device.info.sensors.find((s) => s.id === p.sensor);
    const sName = tp(item.device.info.plugin_id, `sensor.${p.sensor}`, sInfo?.name ?? p.sensor);
    return `${t("fans.curveShort")} · ${sName}`;
  };

  const listItems: MasterDetailItem[] = items.map((item) => {
    const { device: d, channel: ch, state, isPump } = item;
    const dName = deviceName(tp, d.info);
    const chName = tp(d.info.plugin_id, `channel.${ch.id}`, ch.name);
    const hasRpm = ch.has_rpm !== false;
    const rpmValue = hasRpm && state?.rpm != null ? state.rpm : null;
    return {
      key: item.key,
      label: chName,
      sublabel: `${dName} · ${describePolicy(item)}`,
      icon: isPump ? Droplet : Fan,
      errorMessage: d.status.state === "error" ? d.status.message : undefined,
      trailing: (
        <span className="text-xs font-medium whitespace-nowrap text-muted-foreground tabular-nums">
          {rpmValue != null ? (
            <>
              {rpmValue} <span className="text-[10px]">RPM</span>
            </>
          ) : (
            "—"
          )}
        </span>
      ),
    };
  });

  const detailTitle = selectedItem
    ? tp(selectedItem.device.info.plugin_id, `channel.${selectedItem.channel.id}`, selectedItem.channel.name)
    : t("workspace.allFans");
  const detailSubtitle = selectedItem
    ? `${deviceName(tp, selectedItem.device.info)} · ${
        selectedItem.device.status.state === "online" ? t("common.online") : t("common.error")
      } · ${selectedItem.device.info.vendor}`
    : t("fans.applyAllSubtitle", { count: items.length });
  const detailIcon = selectedItem ? (selectedItem.isPump ? Droplet : Fan) : LayoutGrid;

  return (
    <MasterDetail
      title={t("nav.fans")}
      loaded={loaded}
      rescanning={rescanning}
      onRescan={() => void rescan()}
      listHeaderExtra={
        tempSensors.length > 0 ? (
          <div className="flex flex-wrap gap-1.5" aria-label={t("fans.temperatureSensors")}>
            {tempSensors.map((s) => (
              <span
                key={s.key}
                title={s.label}
                className="inline-flex max-w-full items-center gap-1 rounded-md border border-border bg-card px-2 py-0.5 text-[11px] text-text-secondary tabular-nums"
              >
                <Thermometer className="size-3 shrink-0 text-muted-foreground" />
                <span className="min-w-0 break-words">{s.label}</span>
                <span className="shrink-0 text-muted-foreground">— °C</span>
              </span>
            ))}
          </div>
        ) : undefined
      }
      allLabel={t("workspace.allFans")}
      allCountText={t("fans.channelCount", { count: items.length })}
      items={listItems}
      selectedKey={selected}
      onSelect={set}
      detailTitle={detailTitle}
      detailSubtitle={detailSubtitle}
      detailIcon={detailIcon}
      detailError={selectedItem?.device.status.state === "error" ? selectedItem.device.status.message : undefined}
      emptyState={<p className="py-12 text-center text-sm text-muted-foreground">{t("fans.empty")}</p>}
      controls={<FanControls key={selected} targetItems={targetItems} />}
      infoSections={
        selectedItem ? (
          <>
            <FanLiveStatusSection item={selectedItem} />
            <DeviceSettingsSection device={selectedItem.device} />
            <HardwareInfoSection device={selectedItem.device} />
          </>
        ) : undefined
      }
    />
  );
}

function FanLiveStatusSection({ item }: { item: FanItem }) {
  const { t } = useTranslation();
  const { channel: ch, state } = item;
  const hasRpm = ch.has_rpm !== false;
  const rpmText = hasRpm && state?.rpm != null ? String(state.rpm) : "—";
  const pct = state?.percent;

  return (
    <InfoSection title={t("fans.liveStatus")}>
      <div className="flex flex-wrap items-baseline justify-between gap-4">
        <div className="flex items-baseline gap-1.5">
          <span className="text-3xl leading-none font-semibold tracking-tight tabular-nums">{rpmText}</span>
          <span className="text-xs text-muted-foreground">RPM</span>
        </div>
        <div className="flex items-baseline gap-1.5">
          <span className="text-xl leading-none font-medium text-text-secondary tabular-nums">
            {pct != null ? `${pct}%` : "—"}
          </span>
          <span className="text-xs text-muted-foreground">{t("fans.output")}</span>
        </div>
      </div>

      <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted" aria-hidden>
        <div
          className="h-full rounded-full bg-primary/80 transition-[width] duration-200"
          style={{ width: `${Math.max(0, Math.min(100, pct ?? 0))}%` }}
        />
      </div>

      {!hasRpm && <p className="text-xs text-muted-foreground">{t("fans.noRpm")}</p>}
      {state?.reason && <p className="text-xs text-muted-foreground">{t("fans.reason", { reason: state.reason })}</p>}
      {item.isPump && (
        <p className="flex items-start gap-1.5 rounded-md bg-destructive/10 p-2.5 text-xs text-destructive">
          <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
          {t("fans.pumpWarning")}
        </p>
      )}
    </InfoSection>
  );
}

function FanControls({ targetItems }: { targetItems: FanItem[] }) {
  const { t } = useTranslation();
  const tp = useTp();
  const count = targetItems.length;

  // Intersection of celsius sensors across the unique devices of the target channels
  const commonSensors: { sensor: SensorInfo; label: string }[] = useMemo(() => {
    if (targetItems.length === 0) return [];
    const seenDevices = new Map<string, DeviceSnapshot>();
    for (const item of targetItems) seenDevices.set(item.device.info.id, item.device);
    const deviceList = [...seenDevices.values()];
    const firstSensors = deviceList[0].info.sensors.filter((s) => s.unit === "celsius");
    return firstSensors
      .filter((s) => deviceList.every((d) => d.info.sensors.some((ds) => ds.unit === "celsius" && ds.id === s.id)))
      .map((s) => ({
        sensor: s,
        label: tp(deviceList[0].info.plugin_id, `sensor.${s.id}`, s.name),
      }));
  }, [targetItems, tp]);

  const minPercent = targetItems.reduce((acc, x) => Math.max(acc, x.channel.min_percent ?? 0), 0);
  const policies = targetItems.map((x) => x.policyState?.policy).filter((p): p is FanPolicy => Boolean(p));
  const firstPolicy = policies[0];
  const sharedPolicy =
    firstPolicy && policies.every((p) => JSON.stringify(p) === JSON.stringify(firstPolicy))
      ? firstPolicy
      : undefined;

  const fallbackSensor = commonSensors[0]?.sensor.id ?? "";
  const [draft, setDraft] = useSyncedDraft(
    toFanDraft(targetItems[0]?.policyState, fallbackSensor, minPercent),
    { enabled: sharedPolicy !== undefined },
  );

  const commitPolicy = (d: FanDraft) => {
    for (const item of targetItems) {
      const chMin = item.channel.min_percent ?? 0;
      const policy = toFanPolicy(d, chMin);
      void send(
        {
          cmd: "set_fan_policy",
          device: item.device.info.id,
          channel: item.channel.id,
          policy,
        },
        item.device.info.id,
      );
    }
  };
  const commitDebounced = useDebouncedCallback(commitPolicy, 100);

  const curveAllowed = commonSensors.length > 0;
  const activeSensor = commonSensors.some((s) => s.sensor.id === draft.curve.sensor)
    ? draft.curve.sensor
    : fallbackSensor;

  const modeOptions: SegmentedOption<FanModeKind>[] = [
    { value: "fixed", label: t("fans.fixed"), icon: <Gauge /> },
    {
      value: "curve",
      label: t("fans.curve"),
      icon: <TrendingUp />,
      disabled: !curveAllowed,
      title: !curveAllowed ? t("fans.noCommonSensors") : undefined,
    },
    { value: "hardware", label: t("fans.hardware"), icon: <Cpu /> },
  ];

  const changeMode = (mode: FanModeKind) => {
    if (mode === draft.mode) return;
    commitDebounced.cancel();
    const next: FanDraft = {
      ...draft,
      mode,
      percent: Math.max(draft.percent, minPercent),
      curve: {
        ...draft.curve,
        sensor: activeSensor,
      },
    };
    setDraft(next);
    if (count > 0) commitPolicy(next);
  };

  const updateCurve = (patch: Partial<FanCurve>, debounce = true) => {
    const next: FanDraft = {
      ...draft,
      mode: "curve",
      curve: { ...draft.curve, sensor: activeSensor, ...patch },
    };
    setDraft(next);
    if (count === 0) return;
    if (debounce) commitDebounced(next);
    else {
      commitDebounced.cancel();
      commitPolicy(next);
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium text-foreground">{t("fans.mode")}</span>
        <div className="max-w-full overflow-x-auto">
          <Segmented<FanModeKind>
            ariaLabel={t("fans.mode")}
            value={draft.mode}
            disabled={count === 0}
            options={modeOptions}
            onChange={changeMode}
          />
        </div>
      </div>

      {count > 0 && !curveAllowed && (
        <p className="text-xs text-muted-foreground">{t("fans.noCommonSensors")}</p>
      )}

      {draft.mode === "fixed" && (
        <ValueSlider
          label={t("fans.fixedSpeed")}
          min={minPercent}
          max={100}
          value={Math.max(draft.percent, minPercent)}
          disabled={count === 0}
          hint={minPercent > 0 ? t("fans.minHint", { min: minPercent }) : undefined}
          onChange={(v) => {
            const next: FanDraft = { ...draft, mode: "fixed", percent: v };
            setDraft(next);
            if (count > 0) commitDebounced(next);
          }}
        />
      )}

      {draft.mode === "curve" && curveAllowed && (
        <div className="grid gap-4 md:grid-cols-[minmax(0,1fr)_14rem]">
          <FanCurveEditor
            points={draft.curve.points}
            minPercent={minPercent}
            disabled={count === 0}
            onChange={(points) => updateCurve({ points }, true)}
          />
          <div className="flex flex-col gap-3">
            <div className="flex flex-col gap-1.5">
              <Label className="text-xs text-text-secondary">{t("fans.sensor")}</Label>
              <Select
                items={Object.fromEntries(commonSensors.map((s) => [s.sensor.id, s.label]))}
                value={activeSensor}
                disabled={count === 0}
                onValueChange={(v) => v && updateCurve({ sensor: v }, false)}
              >
                <SelectTrigger className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {commonSensors.map((s) => (
                    <SelectItem key={s.sensor.id} value={s.sensor.id}>
                      {s.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>

            <div className="flex flex-col gap-1.5">
              <Label htmlFor="fan-fallback-pct" className="text-xs text-text-secondary">
                {t("fans.fallbackPercent")}
              </Label>
              <div className="flex items-center gap-2">
                <Input
                  id="fan-fallback-pct"
                  type="number"
                  min={0}
                  max={100}
                  step={1}
                  disabled={count === 0}
                  className="tabular-nums"
                  value={draft.curve.fallback_percent ?? 100}
                  onChange={(e) => {
                    const n = e.target.valueAsNumber;
                    if (!Number.isFinite(n)) return;
                    updateCurve({ fallback_percent: Math.min(100, Math.max(0, Math.round(n))) }, true);
                  }}
                />
                <span className="text-xs text-muted-foreground">%</span>
              </div>
            </div>

            <div className="flex flex-col gap-1.5">
              <Label htmlFor="fan-hysteresis" className="text-xs text-text-secondary">
                {t("fans.hysteresisC")}
              </Label>
              <div className="flex items-center gap-2">
                <Input
                  id="fan-hysteresis"
                  type="number"
                  min={0}
                  max={30}
                  step={0.5}
                  disabled={count === 0}
                  className="tabular-nums"
                  value={draft.curve.hysteresis_c ?? 2}
                  onChange={(e) => {
                    const n = e.target.valueAsNumber;
                    if (!Number.isFinite(n)) return;
                    updateCurve({ hysteresis_c: Math.min(30, Math.max(0, n)) }, true);
                  }}
                />
                <span className="text-xs text-muted-foreground">°C</span>
              </div>
            </div>
          </div>
        </div>
      )}

      {draft.mode === "hardware" && (
        <p className="text-xs text-muted-foreground">{t("fans.hardwareDockHint")}</p>
      )}
    </div>
  );
}
