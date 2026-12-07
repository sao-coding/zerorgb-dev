import { useEffect, useRef, useState } from "react";
import { CopyCheck, Fan, Gauge, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Segmented, type SegmentedOption } from "@/components/ui/segmented";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { EmptyState, SectionCard } from "@/components/section-card";
import { ValueSlider } from "@/components/value-slider";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import { send as sendCmd } from "@/store/app-store";
import type { CurvePoint, DeviceSnapshot, FanChannelInfo, FanCurve, FanPolicy, FanState, SensorInfo } from "@/types/api";
import { FanCurveEditor } from "./fan-curve-editor";

type Mode = "hardware" | "fixed" | "curve";
interface Draft {
  mode: Mode;
  percent: number;
  curve: FanCurve | null;
}

const HISTORY = 60;
const histories = new Map<string, number[]>();

function toDraft(state?: FanState): Draft {
  const p = state?.policy;
  return {
    mode: p?.mode === "fixed" ? "fixed" : p?.mode === "curve" ? "curve" : "hardware",
    percent: p?.mode === "fixed" ? p.percent : (state?.percent ?? 50),
    curve:
      p?.mode === "curve"
        ? { sensor: p.sensor, points: p.points, fallback_percent: p.fallback_percent, hysteresis_c: p.hysteresis_c }
        : null,
  };
}

function toPolicy(d: Draft, min: number): FanPolicy {
  if (d.mode === "fixed") return { mode: "fixed", percent: Math.max(d.percent, min) };
  if (d.mode === "curve" && d.curve) return { mode: "curve", ...d.curve };
  return { mode: "hardware" };
}

function defaultCurve(sensor: string, min: number): FanCurve {
  const pts: CurvePoint[] = [
    { temp_c: 30, percent: Math.max(min, 25) },
    { temp_c: 50, percent: Math.max(min, 45) },
    { temp_c: 70, percent: 75 },
    { temp_c: 85, percent: 100 },
  ];
  return { sensor, points: pts };
}

function Sparkline({ data }: { data: number[] }) {
  const { t } = useTranslation();
  if (data.length < 2) return <div className="h-10 w-full rounded-md bg-muted/40" aria-hidden />;
  const max = Math.max(...data, 1);
  const min = Math.min(...data);
  const span = Math.max(max - min, max * 0.1, 1);
  const pts = data
    .map((v, i) => `${(i / (HISTORY - 1)) * 100},${36 - ((v - min) / span) * 32 - 2}`)
    .join(" ");
  return (
    <svg viewBox="0 0 100 36" preserveAspectRatio="none" className="h-10 w-full rounded-md bg-muted/40" role="img" aria-label={t("fans.history")}>
      <polyline points={pts} fill="none" className="stroke-primary" strokeWidth={1.5} vectorEffect="non-scaling-stroke" strokeLinejoin="round" />
    </svg>
  );
}

function FanChannel({
  device,
  pluginId,
  ch,
  state,
  policyState,
  sensors,
  canApplyAll,
  onApplyAll,
}: {
  device: string;
  pluginId: string;
  ch: FanChannelInfo;
  state?: FanState;
  policyState?: FanState;
  sensors: SensorInfo[];
  canApplyAll: boolean;
  onApplyAll: (policy: FanPolicy) => void;
}) {
  const { t } = useTranslation();
  const tp = useTp();
  const chName = tp(pluginId, `channel.${ch.id}`, ch.name);
  const [draft, setDraft] = useSyncedDraft(toDraft(policyState));
  const { mode, percent, curve } = draft;
  const min = ch.min_percent ?? 0;

  const send = (policy: FanPolicy) => sendCmd({ cmd: "set_fan_policy", device, channel: ch.id, policy }, device);
  const sendDebounced = useDebouncedCallback((p: FanPolicy) => void send(p), 100);

  // In-memory RPM history (survives tab switches within the session).
  const key = `${device}/${ch.id}`;
  const [, tick] = useState(0);
  const hist = useRef<number[]>(histories.get(key) ?? []);
  useEffect(() => {
    if (state?.rpm == null) return;
    hist.current = [...hist.current, state.rpm].slice(-HISTORY);
    histories.set(key, hist.current);
    tick((n) => n + 1);
  }, [state, key]);

  const sensorName = (s: SensorInfo) => tp(pluginId, `sensor.${s.id}`, s.name);
  const tempSensors = sensors.filter((s) => s.unit === "celsius");
  const curveAvailable = mode === "curve" || tempSensors.length > 0;

  const options: SegmentedOption<Mode>[] = [
    { value: "hardware", label: t("fans.hardware") },
    { value: "fixed", label: t("fans.fixed") },
    ...(curveAvailable ? [{ value: "curve" as const, label: t("fans.curve") }] : []),
  ];

  const changeMode = (m: Mode) => {
    if (m === mode) return;
    sendDebounced.cancel();
    let next: Draft = { ...draft, mode: m, percent: Math.max(percent, min) };
    if (m === "curve" && !curve) next = { ...next, curve: defaultCurve(tempSensors[0]?.id ?? "", min) };
    setDraft(next);
    void send(toPolicy(next, min));
  };

  const editCurve = (c: FanCurve) => {
    const next: Draft = { ...draft, mode: "curve", curve: c };
    setDraft(next);
    sendDebounced(toPolicy(next, min));
  };

  const hasRpm = ch.has_rpm !== false;
  return (
    <SectionCard
      title={chName}
      icon={ch.is_pump ? <Gauge /> : <Fan />}
      meta={
        <>
          {ch.is_pump && <Badge variant="destructive">{t("fans.pump")}</Badge>}
          {state?.overridden && <Badge variant="outline">{t("common.overridden")}</Badge>}
        </>
      }
      actions={
        canApplyAll && !ch.is_pump ? (
          <Tooltip>
            <TooltipTrigger
              render={
                <Button variant="ghost" size="icon-sm" aria-label={t("fans.applyAllLabel")} onClick={() => onApplyAll(toPolicy(draft, min))} />
              }
            >
              <CopyCheck />
            </TooltipTrigger>
            <TooltipContent>{t("fans.applyAllTip")}</TooltipContent>
          </Tooltip>
        ) : undefined
      }
    >
      <div className="grid grid-cols-[auto_minmax(0,1fr)] items-end gap-4">
        <div className="flex items-baseline gap-4">
          <div>
            <div className="text-3xl leading-none font-semibold tabular-nums">{hasRpm && state?.rpm != null ? state.rpm : "—"}</div>
            <div className="mt-1 text-xs text-muted-foreground">RPM</div>
          </div>
          <div>
            <div className="text-xl leading-none font-medium tabular-nums">{state?.percent != null ? `${state.percent}%` : "—"}</div>
            <div className="mt-1 text-xs text-muted-foreground">{t("fans.output")}</div>
          </div>
        </div>
        {hasRpm ? <Sparkline data={hist.current} /> : <span className="text-xs text-muted-foreground">{t("fans.noRpm")}</span>}
      </div>
      {state?.reason && <p className="-mt-2 text-xs text-muted-foreground">{t("fans.reason", { reason: state.reason })}</p>}

      {ch.is_pump && (
        <p className="flex items-start gap-1.5 rounded-md bg-destructive/10 p-2 text-xs text-destructive">
          <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
          {t("fans.pumpWarning")}
        </p>
      )}

      <Segmented<Mode> ariaLabel={t("fans.modeLabel", { name: chName })} value={mode} options={options} onChange={changeMode} />

      {mode === "hardware" && <p className="text-sm text-muted-foreground">{t("fans.hardwareHint")}</p>}

      {mode === "fixed" && (
        <ValueSlider
          label={t("fans.fixedSpeed")}
          min={min}
          value={Math.max(percent, min)}
          hint={min > 0 ? t("fans.minHint", { min }) : undefined}
          onChange={(v) => {
            const next: Draft = { ...draft, mode: "fixed", percent: v };
            setDraft(next);
            sendDebounced(toPolicy(next, min));
          }}
        />
      )}

      {mode === "curve" && curve && (
        <div className="flex flex-col gap-3">
          {tempSensors.length > 1 && (
            <div className="flex items-center justify-between gap-2">
              <span className="text-sm font-medium">{t("fans.sensor")}</span>
              <Select
                items={Object.fromEntries(tempSensors.map((s) => [s.id, sensorName(s)]))}
                value={curve.sensor}
                onValueChange={(v) => v && editCurve({ ...curve, sensor: v })}
              >
                <SelectTrigger className="w-44">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {tempSensors.map((s) => (
                    <SelectItem key={s.id} value={s.id}>
                      {sensorName(s)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          )}
          <FanCurveEditor points={curve.points} minPercent={min} onChange={(points) => editCurve({ ...curve, points })} />
        </div>
      )}
    </SectionCard>
  );
}

export function FanPanel({ device, live }: { device: DeviceSnapshot; live?: Record<string, FanState> }) {
  const { t } = useTranslation();
  const fans = device.info.fans;
  if (fans.length === 0) return <EmptyState icon={<Fan />} title={t("fans.empty")} />;

  const applyAll = (policy: FanPolicy, fromId: string) => {
    for (const ch of fans) {
      if (ch.id === fromId || ch.is_pump) continue;
      const p: FanPolicy = policy.mode === "fixed" ? { mode: "fixed", percent: Math.max(policy.percent, ch.min_percent ?? 0) } : policy;
      void sendCmd({ cmd: "set_fan_policy", device: device.info.id, channel: ch.id, policy: p }, device.info.id);
    }
  };

  return (
    <div className="grid gap-4 lg:grid-cols-2">
      {fans.map((ch) => (
        <FanChannel
          key={ch.id}
          device={device.info.id}
          pluginId={device.info.plugin_id}
          ch={ch}
          state={live?.[ch.id] ?? device.fans[ch.id]}
          policyState={device.fans[ch.id]}
          sensors={device.info.sensors}
          canApplyAll={fans.filter((f) => !f.is_pump).length > 1}
          onApplyAll={(p) => applyAll(p, ch.id)}
        />
      ))}
    </div>
  );
}
