import { useRef, useState } from "react";
import { HexColorInput, HexColorPicker } from "react-colorful";
import { useTranslation } from "react-i18next";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "cn";

const RECENT_KEY = "zerorgb.recent-colors";
const RECENT_MAX = 8;

function loadRecent(): string[] {
  try {
    const raw = JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
    return Array.isArray(raw) ? raw.filter((c) => typeof c === "string").slice(0, RECENT_MAX) : [];
  } catch {
    return [];
  }
}
function pushRecent(c: string): string[] {
  const next = [c, ...loadRecent().filter((x) => x.toLowerCase() !== c.toLowerCase())].slice(0, RECENT_MAX);
  try {
    localStorage.setItem(RECENT_KEY, JSON.stringify(next));
  } catch {
    /* storage unavailable */
  }
  return next;
}

/** Colour swatch that opens a popover with a picker, hex input and recently used colours. */
export function ColorField({
  value,
  onChange,
  label,
  showHex = true,
  size = "default",
  className,
}: {
  value: string;
  onChange: (hex: string) => void;
  /** Accessible name / caption of the colour (e.g. "Color 1"). */
  label?: string;
  showHex?: boolean;
  size?: "default" | "lg";
  className?: string;
}) {
  const { t } = useTranslation();
  const [recent, setRecent] = useState<string[]>([]);
  const latest = useRef(value);
  latest.current = value;

  return (
    <Popover
      onOpenChange={(open) => {
        if (open) setRecent(loadRecent());
        else setRecent(pushRecent(latest.current));
      }}
    >
      <PopoverTrigger
        aria-label={label ? t("color.labelled", { label, value }) : t("color.pick", { value })}
        className={cn(
          "group inline-flex items-center gap-2 rounded-lg border bg-background p-1 pr-2.5 text-xs outline-none transition-colors hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50 aria-expanded:bg-muted dark:bg-input/30",
          !showHex && "pr-1",
          className
        )}
      >
        <span
          className={cn("rounded-md ring-1 ring-foreground/20", size === "lg" ? "size-9" : "size-6")}
          style={{ background: value }}
        />
        {showHex && <span className="font-mono uppercase tabular-nums">{value}</span>}
      </PopoverTrigger>
      <PopoverContent className="flex w-52 flex-col gap-3">
        <HexColorPicker color={value} onChange={onChange} style={{ width: "100%", height: 150 }} />
        <div className="flex items-center gap-2">
          <span className="size-6 shrink-0 rounded-md ring-1 ring-foreground/20" style={{ background: value }} />
          <HexColorInput
            prefixed
            color={value}
            onChange={onChange}
            aria-label={t("color.hex")}
            className="h-7 min-w-0 flex-1 rounded-md border bg-background px-2 font-mono text-xs uppercase outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 dark:bg-input/30"
          />
        </div>
        {recent.length > 0 && (
          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">{t("color.recent")}</span>
            <div className="flex flex-wrap gap-1.5">
              {recent.map((c) => (
                <button
                  key={c}
                  type="button"
                  title={c}
                  aria-label={t("color.use", { value: c })}
                  onClick={() => onChange(c)}
                  className="size-5 rounded-md ring-1 ring-foreground/20 outline-none hover:scale-110 focus-visible:ring-2 focus-visible:ring-ring"
                  style={{ background: c }}
                />
              ))}
            </div>
          </div>
        )}
      </PopoverContent>
    </Popover>
  );
}
