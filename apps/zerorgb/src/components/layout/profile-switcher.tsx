import { useState } from "react";
import { Link } from "@tanstack/react-router";
import { Check, Layers, Plus, Settings2 } from "lucide-react";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { NameDialog } from "@/components/name-dialog";
import { useTranslation } from "react-i18next";
import { profileActions } from "@/lib/profile-actions";
import { useAppStore } from "@/store/app-store";

export function ProfileSwitcher() {
  const { t } = useTranslation();
  const profiles = useAppStore((s) => s.profiles);
  const activeId = useAppStore((s) => s.activeProfile);
  const active = profiles.find((p) => p.id === activeId);
  const [creating, setCreating] = useState(false);

  const displayName = active?.name ?? t("switcher.noneShort");

  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger
          aria-label={`${t("switcher.label")}: ${active?.name ?? t("switcher.none")}`}
          title={active?.name ?? t("switcher.none")}
          className="flex size-12 flex-col items-center justify-center gap-0.5 rounded-[10px] px-1 text-muted-foreground transition-colors outline-none hover:bg-accent/50 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring data-popup-open:bg-accent data-popup-open:text-foreground dark:data-popup-open:bg-[#26262A] dark:data-popup-open:text-white"
        >
          <Layers className="size-4 shrink-0" />
          <span className="w-full truncate text-center text-[10px] leading-tight">{displayName}</span>
        </DropdownMenuTrigger>
        <DropdownMenuContent className="min-w-60 rounded-lg" side="right" align="end" sideOffset={8}>
          <DropdownMenuGroup>
            <DropdownMenuLabel className="text-xs text-muted-foreground">{t("switcher.label")}</DropdownMenuLabel>
            {profiles.length === 0 && (
              <div className="px-2 py-1.5 text-xs text-muted-foreground">{t("switcher.empty")}</div>
            )}
            {profiles.map((p) => (
              <DropdownMenuItem key={p.id} onClick={() => void profileActions.apply(p)}>
                <Check className={p.id === activeId ? "opacity-100" : "opacity-0"} />
                <span className="truncate">{p.name}</span>
              </DropdownMenuItem>
            ))}
          </DropdownMenuGroup>
          <DropdownMenuSeparator />
          <DropdownMenuItem onClick={() => setCreating(true)}>
            <Plus /> {t("switcher.saveNew")}
          </DropdownMenuItem>
          <DropdownMenuItem render={<Link to="/profiles" />}>
            <Settings2 /> {t("switcher.manage")}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>

      <NameDialog
        key={creating ? "open" : "closed"}
        open={creating}
        title={t("profiles.saveNewTitle")}
        description={t("profiles.saveNewDescription")}
        initial=""
        onClose={() => setCreating(false)}
        onSubmit={(n) => {
          void profileActions.saveNew(n);
          setCreating(false);
        }}
      />
    </>
  );
}
