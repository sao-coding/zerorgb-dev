import { Gauge, ImageIcon, LayoutDashboard, Monitor, Palette, Power, RotateCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Badge } from "@/components/ui/badge";
import { Segmented } from "@/components/ui/segmented";
import { ColorField } from "@/components/color-field";
import { EmptyState, SectionCard } from "@/components/section-card";
import { ValueSlider } from "@/components/value-slider";
import { GaugeControls, PanelControls } from "@/components/display-live-controls";
import {
  DISPLAY_FITS,
  DisplayPreviewFrame,
  FitGlyph,
  MediaPicker,
  effectiveSize,
  syncDraftToDisplays,
  toDisplayDraft,
  toDisplayState,
  type DisplayDraft,
  type DisplayKind,
} from "@/lib/display-utils";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import { send as sendCmd } from "@/store/app-store";
import type { DeviceSnapshot, DisplayInfo, DisplayStatus } from "@/types/api";
import { cn } from "cn";

function DisplayCard({
  device,
  pluginId,
  info,
  status,
  siblings,
}: {
  device: string;
  pluginId: string;
  info: DisplayInfo;
  status?: DisplayStatus;
  /** Ids of all screens of the device (for "sync to all"). */
  siblings: string[];
}) {
  const { t } = useTranslation();
  const tp = useTp();
  const [draft, setDraft] = useSyncedDraft(toDisplayDraft(status?.state));

  const send = (d: DisplayDraft) => {
    const state = toDisplayState(d);
    if (state) void sendCmd({ cmd: "set_display", device, display: info.id, state }, device);
  };
  const sendDebounced = useDebouncedCallback(send, 150);

  const update = (patch: Partial<DisplayDraft>, debounce = false) => {
    const next = { ...draft, ...patch };
    setDraft(next, { settle: toDisplayState(next) !== null });
    if (debounce) sendDebounced(next);
    else {
      sendDebounced.cancel();
      send(next);
    }
  };

  const { kind, path, fit, rotation } = draft;
  const round = info.shape === "circle";
  const eff = effectiveSize(info, rotation);
  const wide = eff.width / eff.height > 1.6;
  const syncAll = () => syncDraftToDisplays(device, siblings, draft);
  const previewState = toDisplayState(draft) ?? {
    mode: kind === "media" ? { mode: "media" as const, path, fit } : { mode: "off" as const },
    brightness: draft.brightness,
    rotation,
  };

  return (
    <SectionCard
      title={tp(pluginId, `display.${info.id}`, info.name)}
      icon={<Monitor />}
      meta={
        <>
          <span className="text-xs font-normal text-muted-foreground tabular-nums">
            {info.width}×{info.height}
          </span>
          {status?.overridden && <Badge variant="outline">{t("common.overridden")}</Badge>}
        </>
      }
      bodyClassName={cn("gap-6", !wide && "md:grid md:grid-cols-[minmax(0,17rem)_minmax(0,1fr)]")}
    >
      <div className={cn("flex flex-col items-center gap-2", wide && "w-full")}>
        <DisplayPreviewFrame deviceId={device} info={info} state={previewState} />
        <p className="text-xs text-muted-foreground">
          {t("displays.previewInfo", {
            width: info.width,
            height: info.height,
            shape: round ? t("displays.circle") : "",
            rotation,
          })}
        </p>
      </div>

      <div className="flex min-w-0 flex-col gap-5">
        <div className="flex flex-col gap-2">
          <span className="text-sm font-medium">{t("displays.content")}</span>
          <div className="max-w-full overflow-x-auto">
            <Segmented<DisplayKind>
              ariaLabel={t("displays.source")}
              value={kind}
              onChange={(k) => update({ kind: k })}
              fill
              options={[
                { value: "off", label: t("displays.off"), icon: <Power /> },
                { value: "color", label: t("displays.color"), icon: <Palette /> },
                { value: "media", label: t("displays.media"), icon: <ImageIcon /> },
                { value: "gauge", label: t("displays.gauge"), icon: <Gauge /> },
                { value: "panel", label: t("displays.panel"), icon: <LayoutDashboard /> },
              ]}
            />
          </div>
        </div>

        {kind === "off" && <p className="text-sm text-muted-foreground">{t("displays.offHint")}</p>}

        {kind === "color" && (
          <div className="flex flex-col gap-2">
            <span className="text-sm font-medium">{t("displays.colorLabel")}</span>
            <ColorField
              size="lg"
              label={t("displays.screenColor")}
              className="w-fit"
              value={draft.color}
              onChange={(c) => update({ color: c }, true)}
            />
          </div>
        )}

        {kind === "gauge" && <GaugeControls draft={draft} update={update} onSyncAll={syncAll} syncCount={siblings.length} />}
        {kind === "panel" && <PanelControls draft={draft} update={update} onSyncAll={syncAll} syncCount={siblings.length} />}

        {kind === "media" && (
          <>
            <MediaPicker path={path} onPick={(p) => update({ kind: "media", path: p })} />
            <div className="flex flex-col gap-2">
              <span className="text-sm font-medium">{t("displays.fit")}</span>
              <div role="radiogroup" aria-label={t("displays.fit")} className="grid grid-cols-3 gap-2">
                {DISPLAY_FITS.map((f) => (
                  <button
                    key={f.value}
                    type="button"
                    role="radio"
                    aria-checked={fit === f.value}
                    title={t(`displays.${f.key}Hint`)}
                    onClick={() => update({ fit: f.value })}
                    className={cn(
                      "flex flex-col items-center gap-1.5 rounded-lg border bg-background p-2 text-xs outline-none transition-colors hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50 dark:bg-input/20",
                      fit === f.value && "border-ring bg-popover",
                    )}
                  >
                    <FitGlyph fit={f.value} />
                    <span className="font-medium">{t(`displays.${f.key}`)}</span>
                  </button>
                ))}
              </div>
              <p className="text-xs text-muted-foreground">
                {t("displays.fitNote", {
                  hint: t(`displays.${DISPLAY_FITS.find((f) => f.value === fit)?.key ?? "fitCover"}Hint`),
                })}
              </p>
            </div>
            <div className="flex flex-col gap-2">
              <span className="flex items-center gap-1.5 text-sm font-medium">
                <RotateCw className="size-3.5 text-muted-foreground" /> {t("displays.rotation")}
              </span>
              <Segmented<number>
                ariaLabel={t("displays.rotationAngle")}
                value={rotation}
                onChange={(r) => update({ rotation: r })}
                options={[0, 90, 180, 270].map((r) => ({ value: r, label: `${r}°` }))}
                className="w-fit"
              />
            </div>
          </>
        )}

        {info.has_brightness && (
          <ValueSlider
            label={t("displays.brightness")}
            value={draft.brightness}
            onChange={(v) => update({ brightness: v }, true)}
          />
        )}
      </div>
    </SectionCard>
  );
}

export function DisplayPanel({ device }: { device: DeviceSnapshot }) {
  const { t } = useTranslation();
  const displays = device.info.displays ?? [];
  if (displays.length === 0) return <EmptyState icon={<Monitor />} title={t("displays.empty")} />;
  return (
    <div className="flex flex-col gap-4">
      {displays.map((d) => (
        <DisplayCard
          key={d.id}
          device={device.info.id}
          pluginId={device.info.plugin_id}
          info={d}
          status={device.displays?.[d.id]}
          siblings={displays.map((x) => x.id)}
        />
      ))}
    </div>
  );
}
