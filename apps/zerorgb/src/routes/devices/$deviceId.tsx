import { Link, createFileRoute } from "@tanstack/react-router";
import { ArrowLeft, Fan, Lightbulb, Monitor, SlidersHorizontal } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { LightingEditor } from "@/components/lighting-editor";
import { PageHeader } from "@/components/layout/page-header";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { deviceName } from "@/utils/device";
import { send, selectDevice, useAppStore } from "@/store/app-store";
import type { DeviceSnapshot } from "@/types/api";
import { DisplayPanel } from "./-components/display-panel";
import { FanPanel } from "./-components/fan-panel";
import { SettingsPanel } from "./-components/settings-panel";

export const Route = createFileRoute("/devices/$deviceId")({
  validateSearch: (search: Record<string, unknown>): { tab?: string } =>
    typeof search.tab === "string" ? { tab: search.tab } : {},
  component: DevicePage,
});

function DevicePage() {
  const { t } = useTranslation();
  const { deviceId: id } = Route.useParams();
  const device = useAppStore(selectDevice(id));

  if (!device) {
    return (
      <>
        <PageHeader title={t("device.notFound")} actions={<BackButton />} />
        <p className="p-6 text-sm text-muted-foreground">{t("device.notFoundHint")}</p>
      </>
    );
  }
  return <DeviceView key={id} device={device} />;
}

function BackButton() {
  const { t } = useTranslation();
  return (
    <Button size="sm" variant="ghost" render={<Link to="/" />}>
      <ArrowLeft /> {t("device.back")}
    </Button>
  );
}

function DeviceView({ device }: { device: DeviceSnapshot }) {
  const { t } = useTranslation();
  const tp = useTp();
  const { tab } = Route.useSearch();
  const navigate = Route.useNavigate();
  const effects = useAppStore((s) => s.effects);
  const live = useAppStore((s) => s.telemetry[device.info.id]);
  const id = device.info.id;

  const tabs = [
    device.info.zones.length > 0 && { value: "lighting", label: t("device.tabs.lighting"), icon: Lightbulb },
    device.info.fans.length > 0 && { value: "fans", label: t("device.tabs.fans"), icon: Fan },
    (device.info.displays ?? []).length > 0 && { value: "displays", label: t("device.tabs.displays"), icon: Monitor },
    (device.info.settings ?? []).length > 0 && { value: "settings", label: t("device.tabs.settings"), icon: SlidersHorizontal },
  ].filter(Boolean) as { value: string; label: string; icon: typeof Fan }[];

  return (
    <>
      <PageHeader
        title={deviceName(tp, device.info)}
        subtitle={device.info.vendor}
        actions={
          <>
            {device.status.state === "error" ? (
              <Badge variant="destructive" title={device.status.message}>
                {t("common.error")}
              </Badge>
            ) : (
              <Badge variant="secondary">{t("common.online")}</Badge>
            )}
            <BackButton />
          </>
        }
      />
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-4 p-6">
        {device.status.state === "error" && (
          <div role="alert" className="rounded-lg border border-destructive bg-destructive/10 p-3 text-sm">
            {device.status.message}
          </div>
        )}
        {tabs.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("device.noFeatures")}</p>
        ) : (
          <Tabs
            value={tabs.some((x) => x.value === tab) ? tab : tabs[0].value}
            onValueChange={(v) => void navigate({ search: { tab: v }, replace: true })}
          >
            <TabsList>
              {tabs.map((x) => (
                <TabsTrigger key={x.value} value={x.value}>
                  <x.icon /> {x.label}
                </TabsTrigger>
              ))}
            </TabsList>
            <TabsContent value="lighting" className="flex flex-col gap-4 pt-4">
              {device.info.zones.map((z) => (
                <Card key={z.id} size="sm">
                  <CardHeader>
                    <CardTitle className="flex items-center gap-2">
                      {tp(device.info.plugin_id, `zone.${z.id}`, z.name)}
                      <span className="text-xs font-normal text-muted-foreground">{t("lighting.ledCount", { count: z.led_count })}</span>
                      {device.lighting[z.id]?.overridden && <Badge variant="outline">{t("common.overridden")}</Badge>}
                    </CardTitle>
                  </CardHeader>
                  <CardContent>
                    <LightingEditor
                      key={`${id}/${z.id}`}
                      mode={device.lighting[z.id]?.mode}
                      effects={effects}
                      pluginId={device.info.plugin_id}
                      hardwareEffects={z.hardware_effects ?? []}
                      onCommit={(mode) =>
                        void send({ cmd: "set_lighting", target: { type: "zone", device: id, zone: z.id }, mode }, id)
                      }
                    />
                  </CardContent>
                </Card>
              ))}
            </TabsContent>
            <TabsContent value="fans" className="pt-4">
              <FanPanel device={device} live={live} />
            </TabsContent>
            <TabsContent value="displays" className="pt-4">
              <DisplayPanel device={device} />
            </TabsContent>
            <TabsContent value="settings" className="pt-4">
              <SettingsPanel device={device} />
            </TabsContent>
          </Tabs>
        )}
      </div>
    </>
  );
}
