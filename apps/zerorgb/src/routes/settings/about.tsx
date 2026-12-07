import { useEffect, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { getTauriVersion, getVersion } from "@tauri-apps/api/app";
import { useTranslation } from "react-i18next";
import { Card, CardContent } from "@/components/ui/card";

export const Route = createFileRoute("/settings/about")({ component: AboutPage });

function AboutPage() {
  const { t } = useTranslation();
  const [version, setVersion] = useState("—");
  const [tauri, setTauri] = useState("—");
  useEffect(() => {
    getVersion().then(setVersion).catch(() => {});
    getTauriVersion().then(setTauri).catch(() => {});
  }, []);

  const rows: [string, string][] = [
    [t("about.version"), version],
    [t("about.tauriVersion"), tauri],
    [t("about.license"), "AGPL-3.0-or-later"],
  ];

  return (
    <Card>
      <CardContent className="flex flex-col gap-5">
        <div className="flex items-center gap-4">
          <img src="/logo.svg" alt="ZeroRGB" className="size-16 rounded-xl" />
          <div>
            <h2 className="text-xl font-semibold tracking-tight">ZeroRGB</h2>
            <p className="text-sm text-muted-foreground">{t("about.tagline")}</p>
          </div>
        </div>
        <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2 text-sm">
          {rows.map(([k, v]) => (
            <div key={k} className="contents">
              <dt className="text-muted-foreground">{k}</dt>
              <dd className="font-mono">{v}</dd>
            </div>
          ))}
        </dl>
        <p className="text-xs text-muted-foreground">
          {t("about.notice")}
        </p>
      </CardContent>
    </Card>
  );
}
