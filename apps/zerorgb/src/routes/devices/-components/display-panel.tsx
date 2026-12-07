import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { FileImage, ImageIcon, Monitor, Palette, Power, RotateCw } from "lucide-react";
import { notify } from "@/lib/notify";
import { useTranslation } from "react-i18next";
import { t as tr, useTp } from "@/lib/i18n";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Segmented } from "@/components/ui/segmented";
import { ColorField } from "@/components/color-field";
import { EmptyState, SectionCard } from "@/components/section-card";
import { ValueSlider } from "@/components/value-slider";
import { displayPreview, errorMessage } from "@/lib/api";
import { useDebouncedCallback } from "@/hooks/use-debounced-callback";
import { useSyncedDraft } from "@/hooks/use-synced-draft";
import { send as sendCmd } from "@/store/app-store";
import type { DeviceSnapshot, DisplayInfo, DisplayState, DisplayStatus, FitMode } from "@/types/api";
import { cn } from "cn";

type Kind = "off" | "color" | "media";

interface Draft {
  kind: Kind;
  color: string;
  path: string;
  fit: FitMode;
  rotation: number;
  brightness: number;
}

/** Fit modes; label/hint are `displays.<labelKey>` / `displays.<labelKey>Hint`. */
const FITS: { value: FitMode; key: string }[] = [
  { value: "cover", key: "fitCover" },
  { value: "contain", key: "fitContain" },
  { value: "stretch", key: "fitStretch" },
];
const EXTENSIONS = ["png", "jpg", "jpeg", "gif"];

function toDraft(state: DisplayState | undefined): Draft {
  const d: Draft = { kind: "off", color: "#ffffff", path: "", fit: "cover", rotation: state?.rotation ?? 0, brightness: state?.brightness ?? 80 };
  if (state?.mode.mode === "color") return { ...d, kind: "color", color: state.mode.color };
  if (state?.mode.mode === "media") return { ...d, kind: "media", path: state.mode.path, fit: state.mode.fit ?? "cover" };
  return d;
}

function toState(d: Draft): DisplayState | null {
  const base = { brightness: d.brightness, rotation: d.rotation };
  if (d.kind === "off") return { mode: { mode: "off" }, ...base };
  if (d.kind === "color") return { mode: { mode: "color", color: d.color }, ...base };
  if (!d.path) return null; // nothing to show until a file is chosen
  return { mode: { mode: "media", path: d.path, fit: d.fit }, ...base };
}

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;
const isSupported = (path: string) => EXTENSIONS.includes(path.split(".").pop()?.toLowerCase() ?? "");

/** Little diagram of how the image sits inside the screen for each fit mode. */
function FitGlyph({ fit }: { fit: FitMode }) {
  return (
    <span className="relative flex h-8 w-12 items-center justify-center overflow-hidden rounded-sm border border-foreground/30 bg-black">
      <span
        className={cn(
          "bg-primary/70",
          fit === "cover" && "h-10 w-14 shrink-0 rounded-none",
          fit === "contain" && "h-4 w-6 rounded-[2px]",
          fit === "stretch" && "size-full rounded-none bg-gradient-to-r from-primary/40 to-primary/80"
        )}
      />
    </span>
  );
}

/** Drop target + file dialog. Uses Tauri's webview drag-drop (gives real file paths). */
function MediaPicker({ path, onPick }: { path: string; onPick: (p: string) => void }) {
  const { t } = useTranslation();
  const box = useRef<HTMLDivElement>(null);
  const [hover, setHover] = useState(false);
  const pickRef = useRef(onPick);
  pickRef.current = onPick;

  useEffect(() => {
    let off: (() => void) | undefined;
    let dead = false;
    const inside = (pos: { x: number; y: number }) => {
      const r = box.current?.getBoundingClientRect();
      if (!r) return false;
      const x = pos.x / window.devicePixelRatio;
      const y = pos.y / window.devicePixelRatio;
      return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
    };
    try {
      getCurrentWebview()
        .onDragDropEvent((e) => {
          const p = e.payload;
          if (p.type === "leave") setHover(false);
          else if (p.type === "over" || p.type === "enter") setHover(inside(p.position));
          else if (p.type === "drop") {
            setHover(false);
            if (!inside(p.position)) return;
            const f = p.paths.find(isSupported);
            if (f) pickRef.current(f);
            else notify.error(tr("displays.unsupportedFile"));
          }
        })
        .then((u) => (dead ? u() : (off = u)))
        .catch(() => {});
    } catch {
      /* not running inside Tauri */
    }
    return () => {
      dead = true;
      off?.();
    };
  }, []);

  const pick = async () => {
    try {
      const chosen = await open({
        multiple: false,
        directory: false,
        title: t("displays.pickTitle"),
        filters: [{ name: t("displays.pickFilter"), extensions: EXTENSIONS }],
      });
      if (typeof chosen === "string") onPick(chosen);
    } catch (e) {
      notify.error(errorMessage(e));
    }
  };

  return (
    <div
      ref={box}
      className={cn(
        "flex items-center gap-3 rounded-lg border border-dashed p-3 transition-colors",
        hover ? "border-primary bg-primary/10" : "bg-muted/30"
      )}
    >
      <span className="flex size-10 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground">
        {path ? <FileImage className="size-5" /> : <ImageIcon className="size-5" />}
      </span>
      <div className="min-w-0 flex-1">
        {path ? (
          <>
            <p className="truncate text-sm font-medium" title={path}>
              {fileName(path)}
            </p>
            <p className="text-xs text-muted-foreground">{t("displays.dropReplace")}</p>
          </>
        ) : (
          <>
            <p className="text-sm font-medium">{t("displays.noMedia")}</p>
            <p className="text-xs text-muted-foreground">{t("displays.dropHint")}</p>
          </>
        )}
      </div>
      <Button variant="outline" size="sm" onClick={() => void pick()}>
        {path ? t("displays.changeFile") : t("displays.chooseFile")}
      </Button>
    </div>
  );
}

function DisplayCard({
  device,
  pluginId,
  info,
  status,
}: {
  device: string;
  pluginId: string;
  info: DisplayInfo;
  status?: DisplayStatus;
}) {
  const { t } = useTranslation();
  const tp = useTp();
  const [draft, setDraft] = useSyncedDraft(toDraft(status?.state));
  const [preview, setPreview] = useState<{ url?: string; error?: string }>({});

  const send = (d: Draft) => {
    const state = toState(d);
    if (state) void sendCmd({ cmd: "set_display", device, display: info.id, state }, device);
  };
  const sendDebounced = useDebouncedCallback(send, 150);

  const update = (patch: Partial<Draft>, debounce = false) => {
    const next = { ...draft, ...patch };
    // A media draft without a file is not sent, so keep it until the user picks one.
    setDraft(next, { settle: toState(next) !== null });
    if (debounce) sendDebounced(next);
    else {
      sendDebounced.cancel();
      send(next);
    }
  };

  const { kind, path, fit, rotation } = draft;
  useEffect(() => {
    if (kind !== "media" || !path) return;
    let cancelled = false;
    setPreview({});
    displayPreview(device, info.id, path, fit, rotation)
      .then((url) => !cancelled && setPreview({ url }))
      .catch((e) => !cancelled && setPreview({ error: errorMessage(e) }));
    return () => {
      cancelled = true;
    };
  }, [device, info.id, kind, path, fit, rotation]);

  const round = info.shape === "circle";
  const screenBg = kind === "color" ? draft.color : "#000";

  return (
    <SectionCard
      title={tp(pluginId, `display.${info.id}`, info.name)}
      icon={<Monitor />}
      meta={
        <>
          <span className="text-xs font-normal text-muted-foreground tabular-nums">
            {info.width}×{info.height}
          </span>
          {status?.overridden && <Badge variant="outline">{t("common.overridden")}</Badge>}
        </>
      }
      bodyClassName="gap-6 md:grid md:grid-cols-[minmax(0,17rem)_minmax(0,1fr)]"
    >
      <div className="flex flex-col items-center gap-2">
        <div className="flex w-full items-center justify-center rounded-lg bg-muted/40 p-4">
          <div
            className={cn(
              "flex max-h-64 w-full items-center justify-center overflow-hidden bg-black text-xs text-muted-foreground shadow-lg ring-2 ring-foreground/20",
              round ? "rounded-full" : "rounded-md"
            )}
            style={{ aspectRatio: `${info.width} / ${info.height}`, background: screenBg }}
          >
            {kind === "media" && path && preview.url ? (
              <img src={preview.url} alt={t("displays.preview")} className="size-full object-contain" />
            ) : kind === "media" ? (
              <span className="px-2 text-center">{!path ? t("displays.noMedia") : preview.error ? t("displays.previewFailed") : t("common.loading")}</span>
            ) : kind === "off" ? (
              <Power className="size-5 opacity-40" />
            ) : null}
          </div>
        </div>
        <p className="text-xs text-muted-foreground">
          {t("displays.previewInfo", { width: info.width, height: info.height, shape: round ? t("displays.circle") : "", rotation })}
        </p>
        {preview.error && path && <p className="text-xs text-destructive">{preview.error}</p>}
      </div>

      <div className="flex min-w-0 flex-col gap-5">
        <div className="flex flex-col gap-2">
          <span className="text-sm font-medium">{t("displays.content")}</span>
          <Segmented<Kind>
            ariaLabel={t("displays.source")}
            value={kind}
            onChange={(k) => update({ kind: k })}
            fill
            options={[
              { value: "off", label: t("displays.off"), icon: <Power /> },
              { value: "color", label: t("displays.color"), icon: <Palette /> },
              { value: "media", label: t("displays.media"), icon: <ImageIcon /> },
            ]}
          />
        </div>

        {kind === "off" && <p className="text-sm text-muted-foreground">{t("displays.offHint")}</p>}

        {kind === "color" && (
          <div className="flex flex-col gap-2">
            <span className="text-sm font-medium">{t("displays.colorLabel")}</span>
            <ColorField size="lg" label={t("displays.screenColor")} className="w-fit" value={draft.color} onChange={(c) => update({ color: c }, true)} />
          </div>
        )}

        {kind === "media" && (
          <>
            <MediaPicker path={path} onPick={(p) => update({ kind: "media", path: p })} />
            <div className="flex flex-col gap-2">
              <span className="text-sm font-medium">{t("displays.fit")}</span>
              <div role="radiogroup" aria-label={t("displays.fit")} className="grid grid-cols-3 gap-2">
                {FITS.map((f) => (
                  <button
                    key={f.value}
                    type="button"
                    role="radio"
                    aria-checked={fit === f.value}
                    title={t(`displays.${f.key}Hint`)}
                    onClick={() => update({ fit: f.value })}
                    className={cn(
                      "flex flex-col items-center gap-1.5 rounded-lg border bg-background p-2 text-xs outline-none transition-colors hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50 dark:bg-input/20",
                      fit === f.value && "border-primary ring-1 ring-primary"
                    )}
                  >
                    <FitGlyph fit={f.value} />
                    <span className="font-medium">{t(`displays.${f.key}`)}</span>
                  </button>
                ))}
              </div>
              <p className="text-xs text-muted-foreground">{t("displays.fitNote", { hint: t(`displays.${FITS.find((f) => f.value === fit)?.key ?? "fitCover"}Hint`) })}</p>
            </div>
            <div className="flex flex-col gap-2">
              <span className="flex items-center gap-1.5 text-sm font-medium">
                <RotateCw className="size-3.5 text-muted-foreground" /> {t("displays.rotation")}
              </span>
              <Segmented<number>
                ariaLabel={t("displays.rotationAngle")}
                value={rotation}
                onChange={(r) => update({ rotation: r })}
                options={[0, 90, 180, 270].map((r) => ({ value: r, label: `${r}°` }))}
                className="w-fit"
              />
            </div>
          </>
        )}

        {info.has_brightness && (
          <ValueSlider label={t("displays.brightness")} value={draft.brightness} onChange={(v) => update({ brightness: v }, true)} />
        )}
      </div>
    </SectionCard>
  );
}

export function DisplayPanel({ device }: { device: DeviceSnapshot }) {
  const { t } = useTranslation();
  const displays = device.info.displays ?? [];
  if (displays.length === 0) return <EmptyState icon={<Monitor />} title={t("displays.empty")} />;
  return (
    <div className="flex flex-col gap-4">
      {displays.map((d) => (
        <DisplayCard key={d.id} device={device.info.id} pluginId={device.info.plugin_id} info={d} status={device.displays?.[d.id]} />
      ))}
    </div>
  );
}
