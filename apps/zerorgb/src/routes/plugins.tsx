import { useCallback, useEffect, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { notify } from "@/lib/notify";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { PageHeader } from "@/components/layout/page-header";
import { errorMessage, execute, fetchPlugins } from "@/lib/api";
import { refreshCatalog, useTp } from "@/lib/i18n";
import { refreshDevices } from "@/store/app-store";
import type { PluginSummary } from "@/types/api";

export const Route = createFileRoute("/plugins")({ component: PluginsPage });

function PluginsPage() {
  const { t } = useTranslation();
  const tp = useTp();
  const [plugins, setPlugins] = useState<PluginSummary[]>([]);
  const load = useCallback(() => {
    fetchPlugins().then(setPlugins).catch((e) => notify.error(errorMessage(e)));
  }, []);
  useEffect(load, [load]);

  const reload = () =>
    execute({ cmd: "reload_plugins" })
      .then(() => {
        load();
        void refreshDevices();
        void refreshCatalog();
      })
      .catch((e) => notify.error(errorMessage(e)));

  return (
    <>
      <PageHeader
        title={t("nav.plugins")}
        subtitle={t("plugins.count", { count: plugins.length })}
        actions={
          <Button size="sm" variant="outline" onClick={reload}>
            <RefreshCw /> {t("plugins.reload")}
          </Button>
        }
      />
      <div className="flex-1 overflow-y-auto">
        <div className="mx-auto flex w-full max-w-4xl flex-col gap-4 p-6">
          {plugins.length === 0 && <p className="text-sm text-muted-foreground">{t("plugins.empty")}</p>}
          {plugins.map((p) => (
            <Card key={p.path} size="sm" className={p.error ? "ring-1 ring-destructive" : undefined}>
              <CardHeader>
                <CardTitle className="flex items-center gap-2">
                  {tp(p.id, "plugin.name", p.name || p.id)}
                  <span className="text-xs font-normal text-muted-foreground">v{p.version} · API {p.api}</span>
                  {p.error ? <Badge variant="destructive">{t("common.error")}</Badge> : <Badge variant="secondary">{t("plugins.loaded")}</Badge>}
                </CardTitle>
              </CardHeader>
              <CardContent className="flex flex-col gap-1 text-xs text-muted-foreground">
                {p.error && <p className="text-destructive">{p.error}</p>}
                <p className="font-mono break-all">{p.path}</p>
                {p.permissions.length > 0 && (
                  <div className="flex flex-wrap gap-1">
                    {p.permissions.map((perm) => (
                      <Badge key={perm} variant="outline">
                        {perm}
                      </Badge>
                    ))}
                  </div>
                )}
              </CardContent>
            </Card>
          ))}
        </div>
      </div>
    </>
  );
}
