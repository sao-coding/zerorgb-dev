import { useTranslation } from "react-i18next";
import { SettingsPanel } from "@/routes/devices/-components/settings-panel";
import { InfoSection } from "./info-section";
import type { DeviceSnapshot } from "@/types/api";

export function DeviceSettingsSection({ device }: { device: DeviceSnapshot }) {
  const { t } = useTranslation();
  if ((device.info.settings ?? []).length === 0) return null;

  return (
    <InfoSection title={t("deviceSettings.title")}>
      <SettingsPanel key={device.info.id} device={device} embedded />
    </InfoSection>
  );
}
