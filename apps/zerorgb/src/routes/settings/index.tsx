import { createFileRoute } from "@tanstack/react-router";
import { useTheme } from "next-themes";
import { FileDown, FileUp } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useTranslation } from "react-i18next";
import { HttpApiSection } from "@/components/settings/http-api-section";
import { MqttDevicesSection } from "@/components/settings/mqtt-devices-section";
import { OpenRgbServerSection } from "@/components/settings/openrgb-server-section";
import { setLanguage } from "@/lib/i18n";
import { profileActions } from "@/lib/profile-actions";
import { useAppStore } from "@/store/app-store";

export const Route = createFileRoute("/settings/")({ component: GeneralSettings });

function GeneralSettings() {
  const { t } = useTranslation();
  const { theme, setTheme } = useTheme();
  const locale = useAppStore((s) => s.locale);
  const languages = useAppStore((s) => s.languages);
  return (
    <div className="flex flex-col gap-4">
      <Card size="sm">
        <CardHeader>
          <CardTitle>{t("settings.appearance")}</CardTitle>
          <CardDescription>{t("settings.appearanceDescription")}</CardDescription>
        </CardHeader>
        <CardContent>
          <Select
            items={{ light: t("settings.themeLight"), dark: t("settings.themeDark"), system: t("settings.themeSystem") }}
            value={theme ?? "dark"} onValueChange={(v) => v && setTheme(v)}>
            <SelectTrigger className="w-48" aria-label={t("settings.theme")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="light">{t("settings.themeLight")}</SelectItem>
              <SelectItem value="dark">{t("settings.themeDark")}</SelectItem>
              <SelectItem value="system">{t("settings.themeSystem")}</SelectItem>
            </SelectContent>
          </Select>
        </CardContent>
      </Card>
      <Card size="sm">
        <CardHeader>
          <CardTitle>{t("settings.language")}</CardTitle>
          <CardDescription>{t("settings.languageDescription")}</CardDescription>
        </CardHeader>
        <CardContent>
          <Select
            items={Object.fromEntries(languages.map((l) => [l.tag, l.name]))}
            value={locale}
            onValueChange={(v) => v && void setLanguage(v)}
          >
            <SelectTrigger className="w-48" aria-label={t("settings.languageLabel")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {languages.map((l) => (
                <SelectItem key={l.tag} value={l.tag}>
                  {l.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </CardContent>
      </Card>
      <Card size="sm">
        <CardHeader>
          <CardTitle>{t("settings.configFile")}</CardTitle>
          <CardDescription>{t("settings.configFileDescription")}</CardDescription>
        </CardHeader>
        <CardContent className="flex gap-2">
          <Button variant="outline" size="sm" onClick={() => void profileActions.importConfig()}>
            <FileDown /> {t("settings.importConfig")}
          </Button>
          <Button variant="outline" size="sm" onClick={() => void profileActions.exportConfig()}>
            <FileUp /> {t("settings.exportConfig")}
          </Button>
        </CardContent>
      </Card>
      <HttpApiSection />
      <OpenRgbServerSection />
      <MqttDevicesSection />
    </div>
  );
}
