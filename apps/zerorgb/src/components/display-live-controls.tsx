import { useId } from "react";
import { X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Segmented } from "@/components/ui/segmented";
import { ColorField } from "@/components/color-field";
import { MediaPicker, type DisplayDraft } from "@/lib/display-utils";
import { GAUGE_STYLES, PANEL_LAYOUTS, PANEL_SLOTS } from "@/lib/display-live";
import { useSensors } from "@/hooks/use-sensors";
import type { SystemSensorInfo } from "@/types/api";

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

export function GaugeControls({ draft, update, disabled }: { draft: DisplayDraft; update: Update; disabled?: boolean }) {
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
      <AppearanceControls draft={draft} update={update} disabled={disabled} />
    </div>
  );
}

export function PanelControls({ draft, update, disabled }: { draft: DisplayDraft; update: Update; disabled?: boolean }) {
  const { t } = useTranslation();
  const sensors = useSensors();
  return (
    <div className="flex flex-col gap-4">
      <Row label={t("displays.panelLayout")}>
        <Segmented
          ariaLabel={t("displays.panelLayout")}
          value={draft.panelLayout}
          disabled={disabled}
          onChange={(panelLayout) => update({ panelLayout })}
          options={PANEL_LAYOUTS.map((l) => ({ value: l, label: t(`displays.panelLayouts.${l}`) }))}
          className="w-fit"
        />
        <p className="text-xs text-muted-foreground">{t("displays.panelHint")}</p>
      </Row>
      <div className="grid gap-3 sm:grid-cols-2">
        {Array.from({ length: PANEL_SLOTS }, (_, i) => (
          <Row key={i} label={t("displays.panelSlot", { n: i + 1 })}>
            <SensorField
              value={draft.panelSensors[i] ?? ""}
              sensors={sensors}
              label={t("displays.panelSlot", { n: i + 1 })}
              disabled={disabled}
              onChange={(v) => update({ panelSensors: draft.panelSensors.map((s, j) => (j === i ? v : s)) }, true)}
            />
          </Row>
        ))}
      </div>
      <AppearanceControls draft={draft} update={update} disabled={disabled} />
    </div>
  );
}
