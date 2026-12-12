import { useEffect, useState } from "react";
import { Cable, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { SectionCard } from "@/components/section-card";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import {
  errorMessage,
  getOpenRgbServer,
  onOpenRgbClients,
  onOpenRgbStatus,
  setOpenRgbServerConfig,
} from "@/lib/api";
import { notify } from "@/lib/notify";
import type { OpenRgbClient, OpenRgbConfig, OpenRgbStatus } from "@/types/api";

const DOCS_URL = "https://github.com/sao-coding/zerorgb/blob/main/docs/openrgb.md";
const DEFAULT_PORT = 6742;

const DEFAULT_CONFIG: OpenRgbConfig = { enabled: false, port: DEFAULT_PORT, allow_lan: false, keep_last_colors: false };

export function OpenRgbServerSection() {
  const { t } = useTranslation();
  const [saved, setSaved] = useState<OpenRgbConfig>(DEFAULT_CONFIG);
  const [draft, setDraft] = useState<OpenRgbConfig>(DEFAULT_CONFIG);
  const [status, setStatus] = useState<OpenRgbStatus>({ state: "disabled" });
  const [clients, setClients] = useState<OpenRgbClient[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    const unlisten: Array<() => void> = [];
    void getOpenRgbServer()
      .then((info) => {
        if (!active) return;
        setSaved(info.config);
        setDraft(info.config);
        setStatus(info.status);
        setClients(info.clients);
        setLoaded(true);
      })
      .catch((e) => active && notify.error(errorMessage(e)));
    const track = (p: Promise<() => void>) =>
      void p.then((u) => {
        if (active) unlisten.push(u);
        else u();
      });
    track(onOpenRgbStatus((s) => setStatus(s)));
    track(onOpenRgbClients((list) => setClients(list)));
    return () => {
      active = false;
      unlisten.forEach((u) => u());
    };
  }, []);

  const save = async (cfg: OpenRgbConfig) => {
    setBusy(true);
    try {
      const info = await setOpenRgbServerConfig(cfg);
      setSaved(info.config);
      setDraft(info.config);
      setStatus(info.status);
      setClients(info.clients);
      notify.success(t("settings.openrgb.saved"));
    } catch (e) {
      notify.error(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const dirty = draft.port !== saved.port || draft.allow_lan !== saved.allow_lan || draft.keep_last_colors !== saved.keep_last_colors;

  const statusBadge =
    status.state === "listening" ? (
      <Badge variant="outline" className="gap-1.5">
        <span className="size-1.5 rounded-full bg-emerald-500" />
        {t("settings.openrgb.statusListening", { addr: status.addr })}
      </Badge>
    ) : status.state === "error" ? (
      <Badge variant="destructive">{t("settings.openrgb.statusError")}</Badge>
    ) : (
      <Badge variant="secondary">{t("settings.openrgb.statusDisabled")}</Badge>
    );

  return (
    <SectionCard
      title={t("settings.openrgb.title")}
      description={t("settings.openrgb.description")}
      icon={<Cable />}
      meta={statusBadge}
      actions={
        <div className="flex items-center gap-2">
          <Label htmlFor="openrgb-enabled" className="text-xs font-normal text-muted-foreground">
            {t("settings.openrgb.enabled")}
          </Label>
          <Switch
            id="openrgb-enabled"
            disabled={!loaded || busy}
            checked={draft.enabled}
            onCheckedChange={(enabled) => void save({ ...draft, enabled })}
          />
        </div>
      }
    >
      {status.state === "error" && (
        <p className="rounded-lg bg-destructive/10 px-3 py-2 text-xs text-destructive">{status.message}</p>
      )}

      <div className="grid gap-3 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="openrgb-port">{t("settings.openrgb.port")}</Label>
          <Input
            id="openrgb-port"
            type="number"
            min={1}
            max={65535}
            className="tabular-nums"
            value={draft.port}
            onChange={(e) =>
              setDraft((d) => ({ ...d, port: Math.max(1, Math.min(65535, Number(e.target.value) || DEFAULT_PORT)) }))
            }
          />
          <p className="text-xs text-muted-foreground">{t("settings.openrgb.portHint")}</p>
        </div>
        <div className="flex flex-col justify-start gap-3">
          <div className="flex flex-col gap-1">
            <div className="flex items-center justify-between gap-2">
              <Label htmlFor="openrgb-lan">{t("settings.openrgb.allowLan")}</Label>
              <Switch
                id="openrgb-lan"
                checked={draft.allow_lan}
                onCheckedChange={(allow_lan) => setDraft((d) => ({ ...d, allow_lan }))}
              />
            </div>
            <p className="text-xs text-muted-foreground">{t("settings.openrgb.allowLanHint")}</p>
          </div>
          <div className="flex flex-col gap-1">
            <div className="flex items-center justify-between gap-2">
              <Label htmlFor="openrgb-keep">{t("settings.openrgb.keepLast")}</Label>
              <Switch
                id="openrgb-keep"
                checked={draft.keep_last_colors}
                onCheckedChange={(keep_last_colors) => setDraft((d) => ({ ...d, keep_last_colors }))}
              />
            </div>
            <p className="text-xs text-muted-foreground">{t("settings.openrgb.keepLastHint")}</p>
          </div>
        </div>
      </div>

      {draft.allow_lan && (
        <p className="flex items-start gap-2 rounded-lg bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-400">
          <TriangleAlert className="mt-px size-3.5 shrink-0" />
          {t("settings.openrgb.lanWarning")}
        </p>
      )}

      <div className="flex flex-col gap-1.5">
        <Label>{t("settings.openrgb.clients", { count: clients.length })}</Label>
        {clients.length === 0 ? (
          <p className="text-xs text-muted-foreground">{t("settings.openrgb.noClients")}</p>
        ) : (
          <ul className="divide-y divide-border/60 rounded-lg ring-1 ring-foreground/10">
            {clients.map((c) => (
              <li key={c.id} className="flex items-center justify-between gap-3 px-3 py-1.5 text-sm">
                <span className="min-w-0 truncate">{c.name || t("settings.openrgb.unnamedClient")}</span>
                <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                  {c.addr} · v{c.protocol_version}
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>

      <div className="flex items-center justify-between gap-3">
        <a
          href={DOCS_URL}
          target="_blank"
          rel="noreferrer"
          className="text-xs text-muted-foreground underline underline-offset-2 hover:text-foreground"
        >
          {t("settings.openrgb.docs")}
        </a>
        <Button size="sm" disabled={!loaded || busy || !dirty} onClick={() => void save(draft)}>
          {t("settings.openrgb.save")}
        </Button>
      </div>
    </SectionCard>
  );
}
