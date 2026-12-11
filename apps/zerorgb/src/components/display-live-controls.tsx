import { useId } from "react";
import { ArrowDown, ArrowUp, Monitor, Plus, Trash2, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Segmented } from "@/components/ui/segmented";
import { ColorField } from "@/components/color-field";
import { MediaPicker, type DisplayDraft } from "@/lib/display-utils";
import {
  GAUGE_STYLES,
  PANEL_MAX_WIDGETS,
  WIDGET_KINDS,
  newWidgetDraft,
  type WidgetDraft,
} from "@/lib/display-live";
import { useSensors } from "@/hooks/use-sensors";
import type { PanelWidgetKind, SystemSensorInfo } from "@/types/api";

type Update = (patch: Partial<DisplayDraft>, debounce?: boolean) => void;

const UNIT_TEXT: Record<SystemSensorInfo["unit"], string> = {
  celsius: "°C",
  rpm: "RPM",
  percent: "%",
  watts: "W",
  mhz: "MHz",
  megabytes: "MB",
  other: "",
};

function sensorOptionLabel(s: SystemSensorInfo): string {
  const unit = UNIT_TEXT[s.unit];
  return `${s.label} (${Math.round(s.value)}${unit ? ` ${unit}` : ""})`;
}

/** Sensor key input: suggestions come from the sensor hub, any key can still be typed. */
function SensorField({
  value,
  onChange,
  sensors,
  label,
  disabled,
}: {
  value: string;
  onChange: (v: string) => void;
  sensors: SystemSensorInfo[];
  label: string;
  disabled?: boolean;
}) {
  const { t } = useTranslation();
  const listId = useId();
  return (
    <>
      <Input
        list={listId}
        value={value}
        disabled={disabled}
        aria-label={label}
        placeholder={t("displays.sensorPlaceholder")}
        spellCheck={false}
        autoComplete="off"
        className="font-mono text-xs"
        onChange={(e) => onChange(e.target.value)}
      />
      <datalist id={listId}>
        {sensors.map((s) => (
          <option key={s.key} value={s.key}>
            {sensorOptionLabel(s)}
          </option>
        ))}
      </datalist>
    </>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex flex-col gap-1.5">
      <span className="text-xs font-medium text-text-secondary">{label}</span>
      {children}
    </div>
  );
}

/** Accent / background colour and optional background image or GIF, shared by gauge and panel. */
function AppearanceControls({ draft, update, disabled }: { draft: DisplayDraft; update: Update; disabled?: boolean }) {
  const { t } = useTranslation();
  return (
    <>
      <div className="flex flex-wrap items-center gap-x-6 gap-y-3">
        <div className="flex items-center gap-3">
          <span className="text-sm font-medium">{t("displays.accentColor")}</span>
          <ColorField label={t("displays.accentColor")} value={draft.accent} onChange={(c) => update({ accent: c }, true)} />
        </div>
        <div className="flex items-center gap-3">
          <span className="text-sm font-medium">{t("displays.accentEnd")}</span>
          <ColorField
            label={t("displays.accentEnd")}
            value={draft.accentEnd || draft.accent}
            onChange={(c) => update({ accentEnd: c }, true)}
          />
          {draft.accentEnd && (
            <Button variant="ghost" size="sm" disabled={disabled} onClick={() => update({ accentEnd: "" })}>
              {t("displays.autoColor")}
            </Button>
          )}
        </div>
        {draft.kind === "gauge" && (
          <div className="flex items-center gap-3">
            <span className="text-sm font-medium">{t("displays.textColor")}</span>
            <ColorField label={t("displays.textColor")} value={draft.textColor} onChange={(c) => update({ textColor: c }, true)} />
          </div>
        )}
        <div className="flex items-center gap-3">
          <span className="text-sm font-medium">{t("displays.backgroundColor")}</span>
          <ColorField
            label={t("displays.backgroundColor")}
            value={draft.bgColor}
            onChange={(c) => update({ bgColor: c }, true)}
          />
        </div>
      </div>
      <Row label={t("displays.backgroundMedia")}>
        <MediaPicker path={draft.background} disabled={disabled} onPick={(p) => update({ background: p })} />
        {draft.background && (
          <Button variant="ghost" size="sm" className="w-fit" disabled={disabled} onClick={() => update({ background: "" })}>
            <X /> {t("displays.removeBackground")}
          </Button>
        )}
        <p className="text-xs text-muted-foreground">{t("displays.backgroundHint")}</p>
      </Row>
    </>
  );
}

/** "Apply to every screen of this device" (shown when the device has several screens, e.g. 5 LCD fans). */
export function SyncAllButton({ count, onSync, disabled }: { count: number; onSync?: () => void; disabled?: boolean }) {
  const { t } = useTranslation();
  if (!onSync || count < 2) return null;
  return (
    <Button variant="outline" size="sm" className="w-fit" disabled={disabled} onClick={onSync}>
      <Monitor /> {t("displays.syncAll", { count })}
    </Button>
  );
}

interface LiveControlsProps {
  draft: DisplayDraft;
  update: Update;
  disabled?: boolean;
  /** Apply the current draft to all screens of the device. */
  onSyncAll?: () => void;
  /** Screens of the device (the button needs at least two). */
  syncCount?: number;
}

export function GaugeControls({ draft, update, disabled, onSyncAll, syncCount = 0 }: LiveControlsProps) {
  const { t } = useTranslation();
  const sensors = useSensors();
  return (
    <div className="flex flex-col gap-4">
      <Row label={t("displays.gaugeStyle")}>
        <Segmented
          ariaLabel={t("displays.gaugeStyle")}
          value={draft.gaugeStyle}
          disabled={disabled}
          onChange={(gaugeStyle) => update({ gaugeStyle })}
          options={GAUGE_STYLES.map((s) => ({ value: s, label: t(`displays.gaugeStyles.${s}`) }))}
          className="w-fit"
        />
      </Row>
      <Row label={t("displays.sensor")}>
        <SensorField
          value={draft.gaugeSensor}
          sensors={sensors}
          label={t("displays.sensor")}
          disabled={disabled}
          onChange={(gaugeSensor) => update({ gaugeSensor }, true)}
        />
        <p className="text-xs text-muted-foreground">{t("displays.sensorHint")}</p>
      </Row>
      <Row label={t("displays.gaugeLabel")}>
        <Input
          value={draft.gaugeLabel}
          disabled={disabled}
          maxLength={12}
          placeholder={t("displays.gaugeLabelPlaceholder")}
          onChange={(e) => update({ gaugeLabel: e.target.value }, true)}
        />
      </Row>
      <Row label={t("displays.gaugeSublabel")}>
        <Input
          value={draft.gaugeSublabel}
          disabled={disabled}
          maxLength={12}
          placeholder={t("displays.gaugeSublabelPlaceholder")}
          onChange={(e) => update({ gaugeSublabel: e.target.value }, true)}
        />
      </Row>
      <AppearanceControls draft={draft} update={update} disabled={disabled} />
      <SyncAllButton count={syncCount} onSync={onSyncAll} disabled={disabled} />
    </div>
  );
}

function WidgetEditor({
  w,
  index,
  total,
  sensors,
  disabled,
  onChange,
  onMove,
  onRemove,
}: {
  w: WidgetDraft;
  index: number;
  total: number;
  sensors: SystemSensorInfo[];
  disabled?: boolean;
  onChange: (patch: Partial<WidgetDraft>, debounce?: boolean) => void;
  onMove: (dir: -1 | 1) => void;
  onRemove: () => void;
}) {
  const { t } = useTranslation();
  const clock = w.kind === "clock";
  return (
    <div className="flex flex-col gap-3 rounded-lg border border-border-subtle bg-card/60 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-xs font-medium text-text-secondary">{t("displays.widgetN", { n: index + 1 })}</span>
        <div className="flex items-center gap-1">
          <Button variant="ghost" size="icon-sm" aria-label={t("displays.moveUp")} disabled={disabled || index === 0} onClick={() => onMove(-1)}>
            <ArrowUp />
          </Button>
          <Button variant="ghost" size="icon-sm" aria-label={t("displays.moveDown")} disabled={disabled || index === total - 1} onClick={() => onMove(1)}>
            <ArrowDown />
          </Button>
          <Button variant="ghost" size="icon-sm" aria-label={t("displays.removeWidget")} disabled={disabled} onClick={onRemove}>
            <Trash2 />
          </Button>
        </div>
      </div>
      <Segmented<PanelWidgetKind>
        ariaLabel={t("displays.widgetKind")}
        value={w.kind}
        disabled={disabled}
        onChange={(kind) => onChange({ kind })}
        options={WIDGET_KINDS.map((k) => ({ value: k, label: t(`displays.widgetKinds.${k}`) }))}
        className="w-fit max-w-full overflow-x-auto"
      />
      <div className="grid gap-3 sm:grid-cols-2">
        {!clock && (
          <Row label={t("displays.sensor")}>
            <SensorField
              value={w.sensor}
              sensors={sensors}
              label={t("displays.sensor")}
              disabled={disabled}
              onChange={(sensor) => onChange({ sensor }, true)}
            />
          </Row>
        )}
        {!clock && (
          <Row label={t("displays.gaugeLabel")}>
            <Input
              value={w.label}
              disabled={disabled}
              maxLength={12}
              placeholder={t("displays.gaugeLabelPlaceholder")}
              onChange={(e) => onChange({ label: e.target.value }, true)}
            />
          </Row>
        )}
        {!clock && (
          <Row label={t("displays.gaugeSublabel")}>
            <Input
              value={w.sublabel}
              disabled={disabled}
              maxLength={12}
              placeholder={t("displays.gaugeSublabelPlaceholder")}
              onChange={(e) => onChange({ sublabel: e.target.value }, true)}
            />
          </Row>
        )}
        <Row label={t("displays.widgetAccent")}>
          <div className="flex items-center gap-2">
            <ColorField label={t("displays.widgetAccent")} value={w.accent || "#00e5ff"} onChange={(c) => onChange({ accent: c }, true)} />
            {w.accent && (
              <Button variant="ghost" size="sm" disabled={disabled} onClick={() => onChange({ accent: "" })}>
                {t("displays.panelAccent")}
              </Button>
            )}
          </div>
        </Row>
      </div>
    </div>
  );
}

export function PanelControls({ draft, update, disabled, onSyncAll, syncCount = 0 }: LiveControlsProps) {
  const { t } = useTranslation();
  const sensors = useSensors();
  const list = draft.panelWidgets;
  const set = (next: WidgetDraft[], debounce = false) => update({ panelWidgets: next }, debounce);
  const patch = (i: number, p: Partial<WidgetDraft>, debounce = false) =>
    set(
      list.map((w, j) => (j === i ? { ...w, ...p } : w)),
      debounce,
    );
  const move = (i: number, dir: -1 | 1) => {
    const next = [...list];
    const j = i + dir;
    if (j < 0 || j >= next.length) return;
    [next[i], next[j]] = [next[j]!, next[i]!];
    set(next);
  };
  return (
    <div className="flex flex-col gap-4">
      <Row label={t("displays.widgets")}>
        <p className="text-xs text-muted-foreground">{t("displays.panelHint")}</p>
      </Row>
      <div className="flex flex-col gap-3">
        {list.map((w, i) => (
          <WidgetEditor
            key={i}
            w={w}
            index={i}
            total={list.length}
            sensors={sensors}
            disabled={disabled}
            onChange={(p, debounce) => patch(i, p, debounce)}
            onMove={(dir) => move(i, dir)}
            onRemove={() => set(list.filter((_, j) => j !== i))}
          />
        ))}
        <Button
          variant="outline"
          size="sm"
          className="w-fit"
          disabled={disabled || list.length >= PANEL_MAX_WIDGETS}
          onClick={() => set([...list, newWidgetDraft("ring")])}
        >
          <Plus /> {t("displays.addWidget")}
        </Button>
        {list.length >= PANEL_MAX_WIDGETS && (
          <p className="text-xs text-muted-foreground">{t("displays.widgetLimit", { max: PANEL_MAX_WIDGETS })}</p>
        )}
      </div>
      <AppearanceControls draft={draft} update={update} disabled={disabled} />
      <SyncAllButton count={syncCount} onSync={onSyncAll} disabled={disabled} />
    </div>
  );
}
