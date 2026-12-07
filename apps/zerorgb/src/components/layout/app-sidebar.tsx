import { Link, useMatchRoute } from "@tanstack/react-router";
import { Blocks, Layers, LayoutGrid, Settings } from "lucide-react";
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSub,
  SidebarMenuSubButton,
  SidebarMenuSubItem,
  SidebarRail,
  SidebarSeparator,
} from "@/components/ui/sidebar";
import { ProfileSwitcher } from "@/components/layout/profile-switcher";
import { useTranslation } from "react-i18next";
import { useTp } from "@/lib/i18n";
import { useAppStore } from "@/store/app-store";
import { deviceIcon, deviceName } from "@/utils/device";
import { cn } from "@/lib/utils";

const SETTINGS_NAV = [
  { to: "/settings", label: "nav.general" },
  { to: "/settings/about", label: "nav.about" },
] as const;

export function AppSidebar() {
  const { t } = useTranslation();
  const tp = useTp();
  const devices = useAppStore((s) => s.devices);
  const matchRoute = useMatchRoute();
  const settingsOpen = !!matchRoute({ to: "/settings", fuzzy: true });

  return (
    <Sidebar collapsible="icon">
      <SidebarHeader>
        <div className="flex h-10 items-center gap-2 px-2">
          <img src="/logo.svg" alt="" className="size-7 shrink-0 rounded-md" />
          <span className="truncate text-sm font-semibold tracking-tight group-data-[collapsible=icon]:hidden">
            ZeroRGB
          </span>
        </div>
      </SidebarHeader>
      <SidebarContent>
        <SidebarGroup>
          <SidebarGroupContent>
            <SidebarMenu>
              <SidebarMenuItem>
                <SidebarMenuButton tooltip={t("nav.overview")} isActive={!!matchRoute({ to: "/" })} render={<Link to="/" />}>
                  <LayoutGrid /> <span>{t("nav.overview")}</span>
                </SidebarMenuButton>
                <SidebarMenuBadge>{devices.length}</SidebarMenuBadge>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton tooltip={t("nav.profiles")} isActive={!!matchRoute({ to: "/profiles" })} render={<Link to="/profiles" />}>
                  <Layers /> <span>{t("nav.profiles")}</span>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton tooltip={t("nav.plugins")} isActive={!!matchRoute({ to: "/plugins" })} render={<Link to="/plugins" />}>
                  <Blocks /> <span>{t("nav.plugins")}</span>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton tooltip={t("nav.settings")} isActive={settingsOpen} render={<Link to="/settings" />}>
                  <Settings /> <span>{t("nav.settings")}</span>
                </SidebarMenuButton>
                {settingsOpen && (
                  <SidebarMenuSub>
                    {SETTINGS_NAV.map((n) => (
                      <SidebarMenuSubItem key={n.to}>
                        <SidebarMenuSubButton isActive={!!matchRoute({ to: n.to })} render={<Link to={n.to} />}>
                          <span>{t(n.label)}</span>
                        </SidebarMenuSubButton>
                      </SidebarMenuSubItem>
                    ))}
                  </SidebarMenuSub>
                )}
              </SidebarMenuItem>
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
        <SidebarSeparator />
        <SidebarGroup>
          <SidebarGroupLabel>{t("nav.devices")}</SidebarGroupLabel>
          <SidebarGroupContent>
            <SidebarMenu>
              {devices.length === 0 && (
                <p className="px-2 py-1 text-xs text-muted-foreground group-data-[collapsible=icon]:hidden">
                  {t("nav.noDevices")}
                </p>
              )}
              {devices.map((d) => {
                const Icon = deviceIcon(d);
                const online = d.status.state === "online";
                const name = deviceName(tp, d.info);
                return (
                  <SidebarMenuItem key={d.info.id}>
                    <SidebarMenuButton
                      tooltip={name}
                      isActive={!!matchRoute({ to: "/devices/$deviceId", params: { deviceId: d.info.id } })}
                      render={<Link to="/devices/$deviceId" params={{ deviceId: d.info.id }} />}
                    >
                      <Icon />
                        <span>{name}</span>
                    </SidebarMenuButton>
                    <SidebarMenuBadge>
                      <span
                        title={online ? t("common.online") : t("common.error")}
                        className={cn("size-2 rounded-full", online ? "bg-emerald-500" : "bg-destructive")}
                      />
                    </SidebarMenuBadge>
                  </SidebarMenuItem>
                );
              })}
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
      </SidebarContent>
      <SidebarFooter>
        <ProfileSwitcher />
      </SidebarFooter>
      <SidebarRail />
    </Sidebar>
  );
}
