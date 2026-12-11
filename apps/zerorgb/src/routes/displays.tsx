import { useMemo, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { CircleDot, Gauge, ImageIcon, LayoutDashboard, LayoutGrid, Monitor, Palette, Power, RotateCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Segmented } from "@/components/ui/segmented";
import { ColorField } from "@/components/color-field";
import { ValueSlider } from "@/components/value-slider";
import { GaugeControls, PanelControls } from "@/components/display-live-controls";
import { MasterDetail, type MasterDetailItem } from "@/components/workspace/master-detail";
import { DeviceSettingsSection, HardwareInfoSection, InfoSection } from "@/components/device-info";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import {
  DISPLAY_FITS,
  DisplayStagePreview,
  DisplayThumbnail,
  FitGlyph,
  MediaPicker,
  syncDraftToDisplays,
  toDisplayDraft,
  toDisplayState,
  type DisplayDraft,
  type DisplayKind,
} from "@/lib/display-utils";
import { refreshDevices, send, useAppStore } from "@/store/app-store";
import { useWorkspaceSelection } from "@/store/selection-store";
import type { DeviceSnapshot, DisplayInfo, DisplayMode, DisplayStatus } from "@/types/api";
import { cn } from "cn";

export const Route = createFileRoute("/displays")({
  component: DisplaysWorkspacePage,
});

interface DisplayItem {
  key: string;
  device: DeviceSnapshot;
  info: DisplayInfo;
  status?: DisplayStatus;
}

function DisplaysWorkspacePage() {
  const { t } = useTranslation();
  const tp = useTp();

  const devices = useAppStore((s) => s.devices);
  const loaded = useAppStore((s) => s.loaded);
  const [rescanning, setRescanning] = useState(false);

  const items: DisplayItem[] = useMemo(
    () =>
      devices.flatMap((d) =>
        (d.info.displays ?? []).map((info) => ({
          key: `${d.info.id}::${info.id}`,
          device: d,
          info,
          status: d.displays?.[info.id],
        })),
      ),
    [devices],
  );

  const validKeys = useMemo(() => items.map((x) => x.key), [items]);
  const { selected, set } = useWorkspaceSelection("displays", validKeys);

  const selectedItem = useMemo(
    () => (selected === "all" ? undefined : items.find((x) => x.key === selected)),
    [items, selected],
  );
  const targetItems = useMemo(() => (selectedItem ? [selectedItem] : items), [selectedItem, items]);

  const rescan = async () => {
    setRescanning(true);
    try {
      await send({ cmd: "rescan" });
      await refreshDevices();
    } finally {
      setRescanning(false);
    }
  };

  const listItems: MasterDetailItem[] = items.map((item) => {
    const { device: d, info, status } = item;
    const dispName = tp(d.info.plugin_id, `display.${info.id}`, info.name);
    const Icon = info.shape === "circle" ? CircleDot : Monitor;
    return {
      key: item.key,
      label: dispName,
      sublabel: `${info.width} × ${info.height}`,
      icon: Icon,
      errorMessage: d.status.state === "error" ? d.status.message : undefined,
      trailing: <DisplayThumbnail info={info} mode={status?.state.mode} rotation={status?.state.rotation} />,
    };
  });

  const detailTitle = selectedItem
    ? tp(selectedItem.device.info.plugin_id, `display.${selectedItem.info.id}`, selectedItem.info.name)
    : t("workspace.allDevices");
  const detailSubtitle = selectedItem
    ? `${selectedItem.device.status.state === "online" ? t("common.online") : t("common.error")} · ${selectedItem.device.info.vendor}`
    : t("displays.applyAllSubtitle", { count: items.length });
  const detailIcon = selectedItem
    ? selectedItem.info.shape === "circle"
      ? CircleDot
      : Monitor
    : LayoutGrid;

  return (
    <MasterDetail
      title={t("nav.displays")}
      loaded={loaded}
      rescanning={rescanning}
      onRescan={() => void rescan()}
      allLabel={t("workspace.allDevices")}
      allCountText={t("displays.displayCount", { count: items.length })}
      items={listItems}
      selectedKey={selected}
      onSelect={set}
      detailTitle={detailTitle}
      detailSubtitle={detailSubtitle}
      detailIcon={detailIcon}
      detailError={selectedItem?.device.status.state === "error" ? selectedItem.device.status.message : undefined}
      emptyState={<p className="py-12 text-center text-sm text-muted-foreground">{t("displays.empty")}</p>}
      controls={<DisplayControls key={`${selected}::${targetItems.map((x) => x.key).join(",")}`} targetItems={targetItems} />}
      infoSections={
        selectedItem ? (
          <>
            <OrientationSection item={selectedItem} />
            <DeviceSettingsSection device={selectedItem.device} />
            <HardwareInfoSection device={selectedItem.device} />
          </>
        ) : undefined
      }
    />
  );
}

function DisplayControls({ targetItems }: { targetItems: DisplayItem[] }) {
  const { t } = useTranslation();
  const count = targetItems.length;

  const allHaveBrightness = count > 0 && targetItems.every((x) => Boolean(x.info.has_brightness));
  const drafts = targetItems.map((x) => toDisplayDraft(x.status?.state));
  const firstDraft = drafts[0] ?? toDisplayDraft(undefined);
  const sharedDraft =
    count > 0 && drafts.every((d) => JSON.stringify(d) === JSON.stringify(firstDraft))
      ? firstDraft
      : undefined;
  const seedDraft = sharedDraft ?? drafts.find((d) => d.kind !== "off") ?? firstDraft;

  const [draft, setDraft] = useSyncedDraft(seedDraft, {
    enabled: sharedDraft !== undefined,
  });

  const commitDisplay = (d: DisplayDraft) => {
    const baseState = toDisplayState(d);
    if (!baseState || count === 0) return;
    const latestDevices = useAppStore.getState().devices;
    for (const item of targetItems) {
      const latestState = latestDevices
        .find((dev) => dev.info.id === item.device.info.id)
        ?.displays?.[item.info.id]?.state;
      const currentRotation = latestState?.rotation ?? item.status?.state.rotation ?? 0;
      const currentBrightness = latestState?.brightness ?? item.status?.state.brightness ?? 80;
      void send(
        {
          cmd: "set_display",
          device: item.device.info.id,
          display: item.info.id,
          state: {
            ...baseState,
            brightness: allHaveBrightness ? baseState.brightness : currentBrightness,
            rotation: currentRotation,
          },
        },
        item.device.info.id,
      );
    }
  };
  const commitDebounced = useDebouncedCallback(commitDisplay, 150);

  const update = (patch: Partial<DisplayDraft>, debounce = false) => {
    const next = { ...draft, ...patch };
    setDraft(next, { settle: toDisplayState(next) !== null });
    if (count === 0) return;
    if (debounce) commitDebounced(next);
    else {
      commitDebounced.cancel();
      commitDisplay(next);
    }
  };

  const first = targetItems[0];
  const previewInfo = first?.info ?? { width: 320, height: 320, shape: "rect" as const };
  const previewRotation = first?.status?.state.rotation ?? 0;
  // "Sync to all": every screen of the selected screen's device (needs one selected screen and a sibling).
  const siblingIds =
    count === 1 && first ? (first.device.info.displays ?? []).map((x) => x.id) : [];
  const syncAll = () => first && syncDraftToDisplays(first.device.info.id, siblingIds, draft);
  const previewMode: DisplayMode =
    draft.kind === "media"
      ? { mode: "media", path: draft.path, fit: draft.fit }
      : (toDisplayState(draft)?.mode ?? { mode: "off" });

  return (
    <div className="flex flex-col gap-5">
      <DisplayStagePreview
        info={previewInfo}
        mode={previewMode}
        rotation={previewRotation}
        deviceId={first?.device.info.id}
        displayId={first?.info.id}
      />

      {count > 1 && sharedDraft === undefined && (
        <p className="text-xs text-muted-foreground">{t("displays.mixedNotice")}</p>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium text-foreground">{t("displays.content")}</span>
        <div className="max-w-full overflow-x-auto">
          <Segmented<DisplayKind>
            ariaLabel={t("displays.source")}
            value={draft.kind}
            disabled={count === 0}
            onChange={(kind) => update({ kind })}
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

      {draft.kind === "off" && (
        <p className="text-xs text-muted-foreground">{t("displays.offHint")}</p>
      )}

      {draft.kind === "color" && (
        <div className="flex items-center gap-3">
          <span className="text-sm font-medium">{t("displays.colorLabel")}</span>
          <ColorField
            label={t("displays.screenColor")}
            value={draft.color}
            onChange={(c) => update({ color: c }, true)}
          />
        </div>
      )}

      {draft.kind === "gauge" && (
        <GaugeControls draft={draft} update={update} disabled={count === 0} onSyncAll={syncAll} syncCount={siblingIds.length} />
      )}
      {draft.kind === "panel" && (
        <PanelControls draft={draft} update={update} disabled={count === 0} onSyncAll={syncAll} syncCount={siblingIds.length} />
      )}

      {draft.kind === "media" && (
        <div className="flex flex-col gap-3">
          <MediaPicker
            path={draft.path}
            disabled={count === 0}
            onPick={(p) => update({ kind: "media", path: p })}
          />
          <div className="flex flex-wrap items-center gap-3">
            <span className="text-xs font-medium text-text-secondary">{t("displays.fit")}</span>
            <div role="radiogroup" aria-label={t("displays.fit")} className="flex flex-wrap gap-2">
              {DISPLAY_FITS.map((f) => {
                const on = draft.fit === f.value;
                return (
                  <button
                    key={f.value}
                    type="button"
                    role="radio"
                    aria-checked={on}
                    disabled={count === 0}
                    title={t(`displays.${f.key}Hint`)}
                    onClick={() => update({ fit: f.value })}
                    className={cn(
                      "inline-flex items-center gap-2 rounded-lg border px-2.5 py-1.5 text-xs font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring",
                      on
                        ? "border-ring bg-popover text-foreground dark:border-[#8E8E96] dark:bg-[#232327]"
                        : "border-border bg-card text-text-secondary hover:border-border-subtle hover:text-foreground",
                    )}
                  >
                    <FitGlyph fit={f.value} />
                    <span>{t(`displays.${f.key}`)}</span>
                  </button>
                );
              })}
            </div>
          </div>
        </div>
      )}

      {allHaveBrightness && (
        <div className="border-t border-border pt-3">
          <ValueSlider
            label={t("displays.brightness")}
            value={draft.brightness}
            disabled={count === 0}
            onChange={(v) => update({ brightness: v }, true)}
          />
        </div>
      )}
    </div>
  );
}

function OrientationSection({ item }: { item: DisplayItem }) {
  const { t } = useTranslation();
  const rotation = item.status?.state.rotation ?? 0;

  const setRotation = (nextRotation: number) => {
    const latestState = useAppStore
      .getState()
      .devices.find((d) => d.info.id === item.device.info.id)
      ?.displays?.[item.info.id]?.state;
    const base = latestState ?? item.status?.state ?? { mode: { mode: "off" as const }, brightness: 80, rotation: 0 };
    void send(
      {
        cmd: "set_display",
        device: item.device.info.id,
        display: item.info.id,
        state: {
          mode: base.mode,
          brightness: base.brightness,
          rotation: nextRotation,
        },
      },
      item.device.info.id,
    );
  };

  return (
    <InfoSection title={t("displays.orientation")}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <span className="flex items-center gap-1.5 text-xs text-text-secondary">
          <RotateCw className="size-3.5" />
          {t("displays.rotationAngle")}
        </span>
        <div className="max-w-full overflow-x-auto">
          <Segmented<number>
            ariaLabel={t("displays.rotationAngle")}
            value={rotation}
            onChange={setRotation}
            options={[0, 90, 180, 270].map((r) => ({ value: r, label: `${r}°` }))}
          />
        </div>
      </div>
      <p className="text-xs text-muted-foreground">{t("displays.orientationHint")}</p>
    </InfoSection>
  );
}
