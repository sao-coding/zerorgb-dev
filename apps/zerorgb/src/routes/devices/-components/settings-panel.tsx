import { useEffect, useRef, useState } from "react";
import { RotateCcw, Save, TriangleAlert } from "lucide-react";
import { notify } from "@/lib/notify";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { errorMessage, execute } from "@/lib/api";
import { refreshDevice } from "@/store/app-store";
import type { DeviceSettings, DeviceSnapshot, SettingDescriptor, SettingValue } from "@/types/api";
import { cn } from "cn";

/** Is `v` an acceptable value for `d`? (Mirrors `SettingDescriptor::validate` in the core.) */
function isValid(d: SettingDescriptor, v: SettingValue | undefined): boolean {
  switch (d.kind.type) {
    case "bool":
      return typeof v === "boolean";
    case "int":
      return typeof v === "number" && Number.isInteger(v) && v >= d.kind.min && v <= d.kind.max;
    case "choice":
      return typeof v === "string" && d.kind.options.some((o) => o.value === v);
  }
}

function SettingField({
  d,
  pluginId,
  value,
  onChange,
}: {
  d: SettingDescriptor;
  pluginId: string;
  value: SettingValue | undefined;
  onChange: (v: SettingValue) => void;
}) {
  const { t } = useTranslation();
  const tp = useTp();
  const id = `setting-${d.key}`;
  const label = tp(pluginId, `setting.${d.key}.label`, d.name);
  const optionName = (o: { value: string; name: string }) => tp(pluginId, `setting.${d.key}.option.${o.value}`, o.name);
  const invalid = !isValid(d, value);
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Label htmlFor={id} className="min-w-0 break-words">{label}</Label>
        {d.kind.type === "bool" && (
          <Switch id={id} checked={value === true} onCheckedChange={(c) => onChange(c)} />
        )}
        {d.kind.type === "int" && (
          <div className="flex items-center gap-2">
            <Input
              id={id}
              type="number"
              inputMode="numeric"
              step={1}
              min={d.kind.min}
              max={d.kind.max}
              className="w-28 tabular-nums"
              aria-invalid={invalid}
              value={typeof value === "number" ? value : ""}
              onChange={(e) => onChange(Number.isNaN(e.target.valueAsNumber) ? "" : e.target.valueAsNumber)}
            />
            <span className="text-xs text-muted-foreground tabular-nums">
              {d.kind.min}–{d.kind.max}
            </span>
          </div>
        )}
        {d.kind.type === "choice" && (
          <Select
            items={Object.fromEntries(d.kind.options.map((o) => [o.value, optionName(o)]))}
            value={typeof value === "string" ? value : undefined} onValueChange={(v) => v !== null && onChange(v)}>
            <SelectTrigger id={id} className="w-44 max-w-full" aria-invalid={invalid}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {d.kind.options.map((o) => (
                <SelectItem key={o.value} value={o.value}>
                  {optionName(o)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </div>
      {d.description && (
        <p className="text-xs text-muted-foreground">{tp(pluginId, `setting.${d.key}.description`, d.description)}</p>
      )}
      {invalid && d.kind.type === "int" && (
        <p className="text-xs text-destructive">
          {t("deviceSettings.intRange", { min: d.kind.min, max: d.kind.max })}
        </p>
      )}
    </div>
  );
}

function SettingsForm({ device, embedded = false }: { device: DeviceSnapshot; embedded?: boolean }) {
  const { t } = useTranslation();
  const descriptors = device.info.settings ?? [];
  const persisted = device.settings ?? {};
  const effective = (d: SettingDescriptor): SettingValue => persisted[d.key] ?? d.default;
  const [draft, setDraft] = useState<Record<string, SettingValue>>(() =>
    Object.fromEntries(descriptors.map((d) => [d.key, effective(d)])),
  );
  const [saving, setSaving] = useState(false);
  const touched = useRef(false);

  // Resync from the snapshot unless the user has unsaved edits.
  const signature = JSON.stringify([descriptors, persisted]);
  useEffect(() => {
    if (!touched.current) setDraft(Object.fromEntries(descriptors.map((d) => [d.key, effective(d)])));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signature]);

  const dirty = descriptors.some((d) => draft[d.key] !== effective(d));
  const valid = descriptors.every((d) => isValid(d, draft[d.key]));

  const save = async () => {
    const values: DeviceSettings = {};
    const reset: string[] = [];
    for (const d of descriptors) {
      if (draft[d.key] === effective(d)) continue;
      if (draft[d.key] === d.default) {
        // Back to the default: forget the stored value (the key is only stored when it was set).
        if (d.key in persisted) reset.push(d.key);
        else values[d.key] = draft[d.key];
      } else values[d.key] = draft[d.key];
    }
    setSaving(true);
    try {
      await execute({ cmd: "set_device_settings", device: device.info.id, values, reset });
      touched.current = false;
      notify.success(t("deviceSettings.saved"));
    } catch (e) {
      notify.error(errorMessage(e));
      void refreshDevice(device.info.id);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      className={cn(
        "flex flex-col gap-3",
        !embedded && "rounded-lg border border-border bg-card p-3.5",
      )}
    >
      <div className="flex gap-2 rounded-md border border-border-subtle bg-background/60 p-2.5 text-xs text-muted-foreground">
        <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
        <p>{t("deviceSettings.warning")}</p>
      </div>
      <div className="flex flex-col gap-3">
        {descriptors.map((d) => (
          <SettingField
            key={d.key}
            d={d}
            pluginId={device.info.plugin_id}
            value={draft[d.key]}
            onChange={(v) => {
              touched.current = true;
              setDraft((s) => ({ ...s, [d.key]: v }));
            }}
          />
        ))}
      </div>
      <div className="flex flex-wrap justify-end gap-2 pt-1">
        <Button
          variant="ghost"
          size="sm"
          disabled={saving}
          onClick={() => {
            touched.current = true;
            setDraft(Object.fromEntries(descriptors.map((d) => [d.key, d.default])));
          }}
        >
          <RotateCcw className="size-3.5" />
          {t("deviceSettings.resetAll")}
        </Button>
        <Button size="sm" disabled={!dirty || !valid || saving} onClick={() => void save()}>
          <Save className="size-3.5" />
          {saving ? t("deviceSettings.saving") : t("deviceSettings.save")}
        </Button>
      </div>
    </div>
  );
}

/** "裝置設定": inputs for the driver-declared settings. Resyncs from the snapshot when idle. */
export function SettingsPanel({ device, embedded = false }: { device: DeviceSnapshot; embedded?: boolean }) {
  const { t } = useTranslation();
  if ((device.info.settings ?? []).length === 0) {
    return <p className="text-sm text-muted-foreground">{t("deviceSettings.empty")}</p>;
  }
  return <SettingsForm device={device} embedded={embedded} />;
}
