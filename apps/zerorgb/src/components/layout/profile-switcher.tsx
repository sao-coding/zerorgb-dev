import { useState } from "react";
import { Link } from "@tanstack/react-router";
import { Check, ChevronsUpDown, Layers, Plus, Settings2 } from "lucide-react";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { SidebarMenu, SidebarMenuButton, SidebarMenuItem, useSidebar } from "@/components/ui/sidebar";
import { NameDialog } from "@/components/name-dialog";
import { useTranslation } from "react-i18next";
import { profileActions } from "@/lib/profile-actions";
import { useAppStore } from "@/store/app-store";

export function ProfileSwitcher() {
  const { t } = useTranslation();
  const { isMobile } = useSidebar();
  const profiles = useAppStore((s) => s.profiles);
  const activeId = useAppStore((s) => s.activeProfile);
  const active = profiles.find((p) => p.id === activeId);
  const [creating, setCreating] = useState(false);

  return (
    <>
      <SidebarMenu>
        <SidebarMenuItem>
          <DropdownMenu>
            <DropdownMenuTrigger
              render={
                <SidebarMenuButton
                  size="lg"
                  className="data-popup-open:bg-sidebar-accent data-popup-open:text-sidebar-accent-foreground"
                />
              }
            >
                <div className="flex size-8 items-center justify-center rounded-lg bg-sidebar-primary/15 text-sidebar-primary">
                  <Layers className="size-4" />
                </div>
                <div className="grid flex-1 text-left text-sm leading-tight">
                  <span className="text-xs text-muted-foreground">{t("switcher.label")}</span>
                  <span className="truncate font-medium">{active?.name ?? t("switcher.none")}</span>
                </div>
                <ChevronsUpDown className="ml-auto size-4" />
              </DropdownMenuTrigger>
            <DropdownMenuContent
              className="min-w-60 rounded-lg"
              side={isMobile ? "bottom" : "right"}
              align="end"
              sideOffset={4}
            >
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
        </SidebarMenuItem>
      </SidebarMenu>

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
