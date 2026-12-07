import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { RefreshCw } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { LightingEditor } from "@/components/lighting-editor";
import { PageHeader } from "@/components/layout/page-header";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { refreshDevices, send, useAppStore } from "@/store/app-store";
import { deviceIcon, deviceName, deviceSummary } from "@/utils/device";

export const Route = createFileRoute("/")({ component: DevicesPage });

function DevicesPage() {
  const { t } = useTranslation();
  const tp = useTp();
  const devices = useAppStore((s) => s.devices);
  const effects = useAppStore((s) => s.effects);
  const loaded = useAppStore((s) => s.loaded);
  const navigate = useNavigate();
  const open = (id: string) => void navigate({ to: "/devices/$deviceId", params: { deviceId: id } });

  const rescan = async () => {
    await send({ cmd: "rescan" });
    await refreshDevices();
  };

  return (
    <>
      <PageHeader
        title={t("nav.overview")}
        subtitle={t("overview.deviceCount", { count: devices.length })}
        actions={
          <Button size="sm" variant="outline" onClick={() => void rescan()}>
            <RefreshCw /> {t("overview.rescan")}
          </Button>
        }
      />
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-6 p-6">
        {!loaded && (
          <div className="grid gap-4 sm:grid-cols-2">
            <Skeleton className="h-24" />
            <Skeleton className="h-24" />
          </div>
        )}

        {loaded && devices.length === 0 && <EmptyState />}

        {devices.length > 0 && (
          <>
            <section className="flex flex-col gap-3">
              <h2 className="text-sm font-medium text-muted-foreground">{t("overview.applyAll")}</h2>
              <Card size="sm">
                <CardContent>
                  <LightingEditor
                    effects={effects}
                    onCommit={(mode) => void send({ cmd: "set_lighting", target: { type: "all" }, mode })}
                  />
                </CardContent>
              </Card>
            </section>

            <section className="flex flex-col gap-3">
              <h2 className="text-sm font-medium text-muted-foreground">{t("overview.devices")}</h2>
              <div className="grid gap-4 sm:grid-cols-2">
                {devices.map((d) => {
                  const Icon = deviceIcon(d);
                  const online = d.status.state === "online";
                  return (
                    <Card
                      key={d.info.id}
                      size="sm"
                      role="button"
                      tabIndex={0}
                      className="cursor-pointer transition hover:ring-2 hover:ring-primary/40"
                      onClick={() => open(d.info.id)}
                      onKeyDown={(e) => e.key === "Enter" && open(d.info.id)}
                    >
                      <CardHeader>
                        <CardTitle className="flex items-center gap-2">
                          <Icon className="size-4 text-muted-foreground" />
                          <span className="min-w-0 flex-1 truncate">{deviceName(tp, d.info)}</span>
                          {online ? <Badge variant="secondary">{t("common.online")}</Badge> : <Badge variant="destructive">{t("common.error")}</Badge>}
                        </CardTitle>
                        <CardDescription>{d.info.vendor}</CardDescription>
                      </CardHeader>
                      <CardContent className="text-xs text-muted-foreground">{deviceSummary(d)}</CardContent>
                    </Card>
                  );
                })}
              </div>
            </section>
          </>
        )}
      </div>
    </>
  );
}

function EmptyState() {
  const { t } = useTranslation();
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("overview.emptyTitle")}</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-2 text-sm text-muted-foreground">
        <p>{t("overview.emptyHint")}</p>
        <pre className="overflow-x-auto rounded-md bg-muted p-2 font-mono text-xs text-foreground">
          {"ZERORGB_DEMO=1\nZERORGB_PLUGIN_DIRS=<repo>\\examples\\plugins"}
        </pre>
        <p>{t("overview.emptyRestart")}</p>
      </CardContent>
    </Card>
  );
}
