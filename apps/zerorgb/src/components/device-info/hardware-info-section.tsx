import { useEffect, useState } from "react";
import { Check, Copy } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { InfoSection } from "./info-section";
import type { DeviceSnapshot } from "@/types/api";

export function HardwareInfoSection({ device }: { device: DeviceSnapshot }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(timer);
  }, [copied]);

  const copyDeviceId = () => {
    void navigator.clipboard.writeText(device.info.id).then(() => setCopied(true)).catch(() => {});
  };

  const hasVendor = Boolean(device.info.vendor);
  const hasPlugin = Boolean(device.info.plugin_id);
  const hasFps = typeof device.info.max_fps === "number" && device.info.max_fps > 0;
  const hasId = Boolean(device.info.id);

  if (!hasVendor && !hasPlugin && !hasFps && !hasId) return null;

  return (
    <InfoSection title={t("deviceDetail.hardwareInfo")}>
      <dl className="grid grid-cols-[auto_1fr] items-baseline gap-x-5 gap-y-2 text-xs">
        {hasVendor && (
          <>
            <dt className="whitespace-nowrap text-muted-foreground">{t("deviceDetail.vendor")}</dt>
            <dd className="min-w-0 break-words text-foreground">{device.info.vendor}</dd>
          </>
        )}

        {hasPlugin && (
          <>
            <dt className="whitespace-nowrap text-muted-foreground">{t("deviceDetail.pluginId")}</dt>
            <dd className="min-w-0 break-all font-mono text-foreground">{device.info.plugin_id}</dd>
          </>
        )}

        {hasFps && (
          <>
            <dt className="whitespace-nowrap text-muted-foreground">{t("deviceDetail.maxFps")}</dt>
            <dd className="tabular-nums text-foreground">{device.info.max_fps} fps</dd>
          </>
        )}

        {hasId && (
          <>
            <dt className="whitespace-nowrap text-muted-foreground">{t("deviceDetail.deviceId")}</dt>
            <dd className="flex min-w-0 items-start justify-between gap-2">
              <span className="min-w-0 break-all font-mono text-foreground" title={device.info.id}>
                {device.info.id}
              </span>
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                className="shrink-0"
                aria-label={t("deviceDetail.copyId")}
                title={t("deviceDetail.copyId")}
                onClick={copyDeviceId}
              >
                {copied ? <Check className="size-3.5 text-foreground" /> : <Copy className="size-3.5" />}
              </Button>
            </dd>
          </>
        )}
      </dl>
    </InfoSection>
  );
}
