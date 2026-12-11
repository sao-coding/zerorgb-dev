import { RotateCcw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { ValueSlider } from "@/components/value-slider";
import { InfoSection } from "./info-section";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import { DEFAULT_CORRECTION, whiteCorrectionHex } from "@/lib/color-correction";
import { send, useAppStore } from "@/store/app-store";
import type { ColorCorrection, DeviceSnapshot } from "@/types/api";

export function ColorCorrectionSection({
  device,
  uncorrectable,
}: {
  device: DeviceSnapshot;
  uncorrectable: boolean;
}) {
  const { t } = useTranslation();
  const correction = device.color_correction ?? DEFAULT_CORRECTION;
  const [draft, setDraft] = useSyncedDraft(correction);

  const emit = useDebouncedCallback((next: ColorCorrection) => {
    const latestTemp =
      useAppStore.getState().devices.find((d) => d.info.id === device.info.id)?.color_correction?.temperature_k ??
      next.temperature_k;
    void send(
      {
        cmd: "set_color_correction",
        device: device.info.id,
        correction: { ...next, temperature_k: latestTemp },
      },
      device.info.id,
    );
  }, 100);

  const updateGain = (patch: Partial<Pick<ColorCorrection, "gain_r" | "gain_g" | "gain_b">>) => {
    const next = { ...draft, ...patch };
    setDraft(next);
    emit(next);
  };

  const reset = () => {
    emit.cancel();
    const next: ColorCorrection = {
      temperature_k: correction.temperature_k,
      gain_r: 100,
      gain_g: 100,
      gain_b: 100,
    };
    setDraft(next);
    void send({ cmd: "set_color_correction", device: device.info.id, correction: next }, device.info.id);
  };

  const gainModified = draft.gain_r !== 100 || draft.gain_g !== 100 || draft.gain_b !== 100;
  const previewCorrection: ColorCorrection = {
    temperature_k: correction.temperature_k,
    gain_r: draft.gain_r,
    gain_g: draft.gain_g,
    gain_b: draft.gain_b,
  };
  const whiteHex = whiteCorrectionHex(previewCorrection);

  return (
    <InfoSection
      title={t("deviceDetail.colorCorrection")}
      action={
        gainModified ? (
          <Button variant="ghost" size="sm" className="h-7 px-2 text-xs" onClick={reset}>
            <RotateCcw className="size-3.5" />
            {t("lighting.whiteBalance.reset")}
          </Button>
        ) : undefined
      }
    >
      <div className="flex flex-col gap-3">
        <ValueSlider
          label={t("lighting.whiteBalance.gainR")}
          labelClassName="text-[#FF8A8A]"
          value={draft.gain_r}
          min={0}
          max={100}
          step={1}
          onChange={(v) => updateGain({ gain_r: v })}
        />
        <ValueSlider
          label={t("lighting.whiteBalance.gainG")}
          labelClassName="text-[#7FE0A8]"
          value={draft.gain_g}
          min={0}
          max={100}
          step={1}
          onChange={(v) => updateGain({ gain_g: v })}
        />
        <ValueSlider
          label={t("lighting.whiteBalance.gainB")}
          labelClassName="text-[#8AB8FF]"
          value={draft.gain_b}
          min={0}
          max={100}
          step={1}
          onChange={(v) => updateGain({ gain_b: v })}
        />

        <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border pt-2.5 text-xs">
          <span className="text-muted-foreground">{t("deviceDetail.whiteOutput")}</span>
          <span className="inline-flex items-center gap-2 font-mono text-foreground">
            <span
              className="size-4 rounded-sm border border-border-subtle"
              style={{ background: whiteHex }}
              aria-hidden
            />
            {whiteHex}
          </span>
        </div>

        <p className="text-xs text-muted-foreground">{t("deviceDetail.colorCorrectionHint")}</p>
        {uncorrectable && (
          <p className="rounded-md border border-border-subtle bg-background/60 px-2.5 py-1.5 text-xs text-muted-foreground">
            {t("lighting.whiteBalance.uncorrectableHint")}
          </p>
        )}
      </div>
    </InfoSection>
  );
}
