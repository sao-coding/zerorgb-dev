import { useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { LayoutGrid, RefreshCw, TriangleAlert, type LucideIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "cn";

const DEFAULT_LIST_WIDTH = 320;
const MIN_LIST_WIDTH = 240;
const MAX_LIST_WIDTH = 480;
const LIST_WIDTH_STORAGE_KEY = "zerorgb:master-detail-width";

function clampListWidth(width: number): number {
  return Math.min(MAX_LIST_WIDTH, Math.max(MIN_LIST_WIDTH, Math.round(width)));
}

function readStoredListWidth(): number {
  try {
    const raw = window.localStorage.getItem(LIST_WIDTH_STORAGE_KEY);
    if (!raw) return DEFAULT_LIST_WIDTH;
    const parsed = Number(raw);
    return Number.isFinite(parsed) ? clampListWidth(parsed) : DEFAULT_LIST_WIDTH;
  } catch {
    return DEFAULT_LIST_WIDTH;
  }
}

function writeStoredListWidth(width: number): void {
  try {
    window.localStorage.setItem(LIST_WIDTH_STORAGE_KEY, String(clampListWidth(width)));
  } catch {
    /* ignore storage failures */
  }
}

export interface MasterDetailItem {
  key: string;
  label: string;
  sublabel: string;
  icon: LucideIcon;
  trailing?: ReactNode;
  errorMessage?: string;
}

/**
 * Shared two-column master-detail workspace layout.
 * Collapses the resizable left list (default 320px, 240..480px) into a horizontal strip below 900px.
 */
export function MasterDetail({
  title,
  loaded,
  rescanning,
  onRescan,
  listHeaderExtra,
  allLabel,
  allCountText,
  items,
  selectedKey,
  onSelect,
  detailTitle,
  detailSubtitle,
  detailIcon: DetailIcon,
  detailError,
  emptyState,
  controls,
  infoSections,
}: {
  title: string;
  loaded: boolean;
  rescanning: boolean;
  onRescan: () => void;
  listHeaderExtra?: ReactNode;
  allLabel: string;
  allCountText: string;
  items: MasterDetailItem[];
  selectedKey: string;
  onSelect: (key: string) => void;
  detailTitle: string;
  detailSubtitle: ReactNode;
  detailIcon: LucideIcon;
  detailError?: string;
  emptyState?: ReactNode;
  controls: ReactNode;
  infoSections?: ReactNode;
}) {
  const { t } = useTranslation();
  const optionRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const [listWidth, setListWidth] = useState<number>(readStoredListWidth);
  const listWidthRef = useRef(listWidth);
  listWidthRef.current = listWidth;
  const [dragging, setDragging] = useState(false);

  const isAll = selectedKey === "all";
  const allKeys = ["all", ...items.map((x) => x.key)];
  const selectedIndex = Math.max(0, allKeys.indexOf(selectedKey));

  const updateWidth = useCallback((next: number, persist: boolean) => {
    const clamped = clampListWidth(next);
    setListWidth(clamped);
    if (persist) writeStoredListWidth(clamped);
  }, []);

  useEffect(() => {
    if (!dragging) return;
    const prevSelect = document.body.style.userSelect;
    const prevCursor = document.body.style.cursor;
    document.body.style.userSelect = "none";
    document.body.style.cursor = "col-resize";
    return () => {
      document.body.style.userSelect = prevSelect;
      document.body.style.cursor = prevCursor;
    };
  }, [dragging]);

  const startResize = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const startX = e.clientX;
    const startWidth = listWidthRef.current;
    setDragging(true);

    const onMove = (ev: PointerEvent) => {
      updateWidth(startWidth + (ev.clientX - startX), false);
    };
    const onEnd = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
      setDragging(false);
      updateWidth(startWidth + (ev.clientX - startX), true);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
  };

  const handleDividerKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    switch (e.key) {
      case "ArrowLeft":
        e.preventDefault();
        updateWidth(listWidth - 16, true);
        break;
      case "ArrowRight":
        e.preventDefault();
        updateWidth(listWidth + 16, true);
        break;
      case "Home":
        e.preventDefault();
        updateWidth(MIN_LIST_WIDTH, true);
        break;
      case "End":
        e.preventDefault();
        updateWidth(MAX_LIST_WIDTH, true);
        break;
    }
  };

  const moveFocus = (index: number) => {
    const total = allKeys.length;
    if (total === 0) return;
    const target = ((index % total) + total) % total;
    optionRefs.current[target]?.focus();
  };

  const handleKeyDown = (e: React.KeyboardEvent, index: number, key: string) => {
    switch (e.key) {
      case "ArrowDown":
      case "ArrowRight":
        e.preventDefault();
        moveFocus(index + 1);
        break;
      case "ArrowUp":
      case "ArrowLeft":
        e.preventDefault();
        moveFocus(index - 1);
        break;
      case "Home":
        e.preventDefault();
        moveFocus(0);
        break;
      case "End":
        e.preventDefault();
        moveFocus(allKeys.length - 1);
        break;
      case "Enter":
      case " ":
        e.preventDefault();
        onSelect(key);
        break;
    }
  };

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[900px]:flex-row">
      {/* Left column: resizable list on desktop (>=900px), horizontal strip < 900px */}
      <aside
        style={{ "--master-width": `${listWidth}px` } as CSSProperties}
        className="flex shrink-0 flex-col border-b border-border bg-sidebar min-[900px]:h-full min-[900px]:w-[var(--master-width)] min-[900px]:border-b-0"
      >
        <div className="flex shrink-0 items-center justify-between gap-2 px-4 pt-4 pb-3">
          <h1 className="min-w-0 break-words text-base font-semibold tracking-tight text-foreground">
            {title}
          </h1>
          <Button
            variant="outline"
            size="icon-sm"
            className="shrink-0"
            onClick={onRescan}
            disabled={rescanning}
            aria-label={t("overview.rescan")}
            title={t("overview.rescan")}
          >
            <RefreshCw className={cn("size-4", rescanning && "animate-spin")} />
          </Button>
        </div>

        {listHeaderExtra && <div className="shrink-0 px-3 pb-3">{listHeaderExtra}</div>}

        {!loaded ? (
          <div className="flex gap-2 overflow-x-auto px-3 pb-3 min-[900px]:flex-col min-[900px]:overflow-x-hidden min-[900px]:overflow-y-auto">
            <Skeleton className="h-[52px] w-44 shrink-0 rounded-[8px] min-[900px]:w-full" />
            <Skeleton className="h-[52px] w-44 shrink-0 rounded-[8px] min-[900px]:w-full" />
            <Skeleton className="h-[52px] w-44 shrink-0 rounded-[8px] min-[900px]:w-full" />
          </div>
        ) : items.length === 0 ? null : (
          <div
            role="listbox"
            aria-label={title}
            className="flex flex-row gap-1.5 overflow-x-auto px-3 pb-3 min-[900px]:flex-1 min-[900px]:flex-col min-[900px]:gap-1 min-[900px]:overflow-x-hidden min-[900px]:overflow-y-auto min-[900px]:pb-4"
          >
            {/* Row 0: All */}
            <button
              ref={(el) => {
                optionRefs.current[0] = el;
              }}
              type="button"
              role="option"
              aria-selected={isAll}
              tabIndex={selectedIndex === 0 ? 0 : -1}
              onClick={() => onSelect("all")}
              onKeyDown={(e) => handleKeyDown(e, 0, "all")}
              className={cn(
                "flex min-h-[52px] shrink-0 items-center gap-3 rounded-[8px] px-3 py-2 text-left transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring min-w-[180px] max-w-[260px] min-[900px]:w-full min-[900px]:min-w-0 min-[900px]:max-w-none",
                isAll
                  ? "bg-sidebar-accent text-sidebar-accent-foreground dark:bg-[#26262A] dark:text-white"
                  : "text-sidebar-foreground hover:bg-sidebar-accent/50 dark:hover:bg-[#1E1E21]",
              )}
            >
              <LayoutGrid
                className={cn(
                  "size-4 shrink-0",
                  isAll ? "text-sidebar-accent-foreground dark:text-white" : "text-muted-foreground",
                )}
              />
              <div className="min-w-0 flex-1">
                <div className="line-clamp-2 break-words text-sm font-medium" title={allLabel}>
                  {allLabel}
                </div>
                <div
                  title={allCountText}
                  className={cn(
                    "break-words text-xs",
                    isAll ? "text-sidebar-accent-foreground/75 dark:text-white/70" : "text-muted-foreground",
                  )}
                >
                  {allCountText}
                </div>
              </div>
            </button>

            {/* Item rows */}
            {items.map((item, idx) => {
              const optionIndex = idx + 1;
              const selected = selectedKey === item.key;
              const Icon = item.icon;
              return (
                <button
                  key={item.key}
                  ref={(el) => {
                    optionRefs.current[optionIndex] = el;
                  }}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  tabIndex={selectedIndex === optionIndex ? 0 : -1}
                  onClick={() => onSelect(item.key)}
                  onKeyDown={(e) => handleKeyDown(e, optionIndex, item.key)}
                  className={cn(
                    "flex min-h-[52px] shrink-0 items-center gap-3 rounded-[8px] px-3 py-2 text-left transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring min-w-[210px] max-w-[280px] min-[900px]:w-full min-[900px]:min-w-0 min-[900px]:max-w-none",
                    selected
                      ? "bg-sidebar-accent text-sidebar-accent-foreground dark:bg-[#26262A] dark:text-white"
                      : "text-sidebar-foreground hover:bg-sidebar-accent/50 dark:hover:bg-[#1E1E21]",
                  )}
                >
                  <Icon
                    className={cn(
                      "size-4 shrink-0",
                      selected ? "text-sidebar-accent-foreground dark:text-white" : "text-muted-foreground",
                    )}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-start gap-1.5">
                      <span className="min-w-0 flex-1 line-clamp-2 break-words text-sm font-medium" title={item.label}>
                        {item.label}
                      </span>
                      {item.errorMessage && (
                        <span
                          className="mt-1.5 size-2 shrink-0 rounded-full bg-destructive"
                          title={item.errorMessage}
                          aria-label={t("common.error")}
                        />
                      )}
                    </div>
                    <div
                      title={item.sublabel}
                      className={cn(
                        "break-words text-xs",
                        selected ? "text-sidebar-accent-foreground/75 dark:text-white/70" : "text-muted-foreground",
                      )}
                    >
                      {item.sublabel}
                    </div>
                  </div>
                  {item.trailing && <div className="shrink-0">{item.trailing}</div>}
                </button>
              );
            })}
          </div>
        )}
      </aside>

      {/* Resizable divider (desktop >= 900px only) */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label={t("workspace.resizeSidebar")}
        aria-valuemin={MIN_LIST_WIDTH}
        aria-valuemax={MAX_LIST_WIDTH}
        aria-valuenow={listWidth}
        tabIndex={0}
        onPointerDown={startResize}
        onDoubleClick={() => updateWidth(DEFAULT_LIST_WIDTH, true)}
        onKeyDown={handleDividerKeyDown}
        className="group relative hidden w-1.5 shrink-0 cursor-col-resize items-stretch justify-center outline-none select-none focus-visible:bg-ring/30 min-[900px]:flex -ml-px"
      >
        <span
          className={cn(
            "w-px bg-border transition-colors group-hover:bg-border-subtle group-focus-visible:bg-ring",
            dragging && "bg-ring",
          )}
        />
      </div>

      {/* Right column: detail + controls + info sections */}
      <div className="min-w-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex w-full max-w-3xl flex-col gap-5 p-5 min-[900px]:p-7">
          {!loaded ? (
            <div className="flex flex-col gap-5">
              <Skeleton className="h-12 w-64 rounded-lg" />
              <Skeleton className="h-64 w-full rounded-[12px]" />
            </div>
          ) : items.length === 0 ? (
            emptyState
          ) : (
            <>
              <header className="flex items-start gap-3">
                <span className="flex size-10 shrink-0 items-center justify-center rounded-lg border border-border bg-panel text-foreground">
                  <DetailIcon className="size-5" />
                </span>
                <div className="min-w-0 flex-1">
                  <h2 className="break-words text-lg font-semibold tracking-tight text-foreground">{detailTitle}</h2>
                  <p className="break-words text-xs text-muted-foreground">{detailSubtitle}</p>
                </div>
              </header>

              {detailError && (
                <div
                  role="alert"
                  className="flex items-start gap-2 rounded-[12px] border border-destructive/60 bg-destructive/10 px-4 py-3 text-xs text-destructive"
                >
                  <TriangleAlert className="mt-0.5 size-4 shrink-0" />
                  <span className="min-w-0 break-words">{detailError}</span>
                </div>
              )}

              <section className="rounded-[12px] bg-panel p-5">{controls}</section>

              {!isAll && infoSections}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
