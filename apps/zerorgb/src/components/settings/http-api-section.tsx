import { useEffect, useState } from "react";
import { Copy, Eye, EyeOff, Globe, RefreshCw, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { SectionCard } from "@/components/section-card";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { errorMessage, getHttpApi, onHttpApiStatus, regenerateHttpToken, setHttpApiConfig } from "@/lib/api";
import { notify } from "@/lib/notify";
import type { HttpApiConfig, HttpApiStatus } from "@/types/api";

const DOCS_URL = "https://github.com/sao-coding/zerorgb/blob/main/docs/api.md";

const DEFAULT_CONFIG: HttpApiConfig = { enabled: false, port: 6743, allow_lan: false, allowed_origins: [] };

export function HttpApiSection() {
  const { t } = useTranslation();
  const [saved, setSaved] = useState<HttpApiConfig>(DEFAULT_CONFIG);
  const [draft, setDraft] = useState<HttpApiConfig>(DEFAULT_CONFIG);
  const [status, setStatus] = useState<HttpApiStatus>({ state: "disabled" });
  const [token, setToken] = useState<string | null>(null);
  const [reveal, setReveal] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [confirmRegen, setConfirmRegen] = useState(false);

  useEffect(() => {
    let active = true;
    let un: (() => void) | undefined;
    void getHttpApi()
      .then((info) => {
        if (!active) return;
        setSaved(info.config);
        setDraft(info.config);
        setStatus(info.status);
        setToken(info.token);
        setLoaded(true);
      })
      .catch((e) => active && notify.error(errorMessage(e)));
    void onHttpApiStatus((s) => setStatus(s)).then((u) => {
      if (active) un = u;
      else u();
    });
    return () => {
      active = false;
      un?.();
    };
  }, []);

  const save = async (cfg: HttpApiConfig) => {
    setBusy(true);
    try {
      const info = await setHttpApiConfig(cfg);
      setSaved(info.config);
      setDraft(info.config);
      setStatus(info.status);
      setToken(info.token);
      notify.success(t("settings.httpApi.saved"));
    } catch (e) {
      notify.error(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const regenerate = async () => {
    try {
      setToken(await regenerateHttpToken());
      setReveal(true);
      notify.success(t("settings.httpApi.regenerated"));
    } catch (e) {
      notify.error(errorMessage(e));
    }
  };

  const copy = async () => {
    if (!token) return;
    try {
      await navigator.clipboard.writeText(token);
      notify.success(t("settings.httpApi.copied"));
    } catch (e) {
      notify.error(errorMessage(e));
    }
  };

  const dirty = draft.port !== saved.port || draft.allow_lan !== saved.allow_lan;

  const statusBadge =
    status.state === "listening" ? (
      <Badge variant="outline" className="gap-1.5">
        <span className="size-1.5 rounded-full bg-emerald-500" />
        {t("settings.httpApi.statusListening", { addr: status.addr })}
      </Badge>
    ) : status.state === "error" ? (
      <Badge variant="destructive">{t("settings.httpApi.statusError")}</Badge>
    ) : (
      <Badge variant="secondary">{t("settings.httpApi.statusDisabled")}</Badge>
    );

  return (
    <SectionCard
      title={t("settings.httpApi.title")}
      description={t("settings.httpApi.description")}
      icon={<Globe />}
      meta={statusBadge}
      actions={
        <div className="flex items-center gap-2">
          <Label htmlFor="http-api-enabled" className="text-xs font-normal text-muted-foreground">
            {t("settings.httpApi.enabled")}
          </Label>
          <Switch
            id="http-api-enabled"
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
          <Label htmlFor="http-api-port">{t("settings.httpApi.port")}</Label>
          <Input
            id="http-api-port"
            type="number"
            min={1}
            max={65535}
            className="tabular-nums"
            value={draft.port}
            onChange={(e) =>
              setDraft((d) => ({ ...d, port: Math.max(1, Math.min(65535, Number(e.target.value) || 6743)) }))
            }
          />
        </div>
        <div className="flex flex-col justify-end gap-1">
          <div className="flex items-center justify-between gap-2">
            <Label htmlFor="http-api-lan">{t("settings.httpApi.allowLan")}</Label>
            <Switch
              id="http-api-lan"
              checked={draft.allow_lan}
              onCheckedChange={(allow_lan) => setDraft((d) => ({ ...d, allow_lan }))}
            />
          </div>
          <p className="text-xs text-muted-foreground">{t("settings.httpApi.allowLanHint")}</p>
        </div>
      </div>

      {draft.allow_lan && (
        <p className="flex items-start gap-2 rounded-lg bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-400">
          <TriangleAlert className="mt-px size-3.5 shrink-0" />
          {t("settings.httpApi.lanWarning")}
        </p>
      )}

      <div className="flex flex-col gap-1.5">
        <Label htmlFor="http-api-token">{t("settings.httpApi.token")}</Label>
        {token ? (
          <div className="flex items-center gap-2">
            <Input
              id="http-api-token"
              readOnly
              type={reveal ? "text" : "password"}
              className="font-mono text-xs"
              value={token}
            />
            <Button
              variant="outline"
              size="icon"
              aria-label={reveal ? t("settings.httpApi.hide") : t("settings.httpApi.show")}
              onClick={() => setReveal((r) => !r)}
            >
              {reveal ? <EyeOff /> : <Eye />}
            </Button>
            <Button variant="outline" size="icon" aria-label={t("settings.httpApi.copy")} onClick={() => void copy()}>
              <Copy />
            </Button>
            <Button variant="outline" size="sm" onClick={() => setConfirmRegen(true)}>
              <RefreshCw /> {t("settings.httpApi.regenerate")}
            </Button>
          </div>
        ) : (
          <p className="text-xs text-muted-foreground">{t("settings.httpApi.tokenEmpty")}</p>
        )}
        <p className="text-xs text-muted-foreground">{t("settings.httpApi.tokenHint")}</p>
      </div>

      <div className="flex items-center justify-between gap-3">
        <a
          href={DOCS_URL}
          target="_blank"
          rel="noreferrer"
          className="text-xs text-muted-foreground underline underline-offset-2 hover:text-foreground"
        >
          {t("settings.httpApi.docs")}
        </a>
        <Button size="sm" disabled={!loaded || busy || !dirty} onClick={() => void save(draft)}>
          {t("settings.httpApi.save")}
        </Button>
      </div>

      <AlertDialog open={confirmRegen} onOpenChange={setConfirmRegen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("settings.httpApi.regenerateTitle")}</AlertDialogTitle>
            <AlertDialogDescription>{t("settings.httpApi.regenerateBody")}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("settings.httpApi.cancel")}</AlertDialogCancel>
            <AlertDialogAction onClick={() => void regenerate()}>
              {t("settings.httpApi.regenerateConfirm")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </SectionCard>
  );
}
