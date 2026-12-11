import { Link, useMatchRoute } from "@tanstack/react-router";
import { Blocks, Fan, Lightbulb, Monitor, Settings, type LucideIcon } from "lucide-react";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { ProfileSwitcher } from "@/components/layout/profile-switcher";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/store/app-store";
import { cn } from "@/lib/utils";

interface NavItem {
  to: "/" | "/fans" | "/displays" | "/plugins" | "/settings";
  label: string;
  icon: LucideIcon;
  fuzzy?: boolean;
}

export function AppSidebar() {
  const { t } = useTranslation();
  const devices = useAppStore((s) => s.devices);
  const matchRoute = useMatchRoute();

  const hasFans = devices.some((d) => d.info.fans.length > 0);
  const hasDisplays = devices.some((d) => (d.info.displays ?? []).length > 0);

  const items: NavItem[] = [
    { to: "/", label: t("nav.lighting"), icon: Lightbulb },
    ...(hasFans ? [{ to: "/fans" as const, label: t("nav.fans"), icon: Fan }] : []),
    ...(hasDisplays ? [{ to: "/displays" as const, label: t("nav.displays"), icon: Monitor }] : []),
    { to: "/plugins", label: t("nav.plugins"), icon: Blocks },
    { to: "/settings", label: t("nav.settings"), icon: Settings, fuzzy: true },
  ];

  return (
    <aside
      aria-label={t("nav.primary")}
      className="flex w-[72px] shrink-0 flex-col items-center border-r border-border bg-sidebar py-3 select-none"
    >
      <Link
        to="/"
        aria-label="ZeroRGB"
        className="mb-3 flex size-10 items-center justify-center rounded-lg outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <img src="/logo.svg" alt="ZeroRGB" className="size-8 rounded-md" />
      </Link>

      <nav className="flex flex-1 flex-col items-center gap-1.5">
        {items.map((item) => {
          const active = !!matchRoute({ to: item.to, fuzzy: item.fuzzy });
          const Icon = item.icon;
          return (
            <Tooltip key={item.to}>
              <TooltipTrigger
                render={
                  <Link
                    to={item.to}
                    aria-label={item.label}
                    aria-current={active ? "page" : undefined}
                    className={cn(
                      "flex size-12 items-center justify-center rounded-[10px] transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring",
                      active
                        ? "bg-accent text-foreground dark:bg-[#26262A] dark:text-white"
                        : "text-muted-foreground hover:bg-accent/50 hover:text-foreground",
                    )}
                  />
                }
              >
                <Icon className="size-5" />
              </TooltipTrigger>
              <TooltipContent side="right" sideOffset={8}>
                {item.label}
              </TooltipContent>
            </Tooltip>
          );
        })}
      </nav>

      <div className="mt-auto pt-2">
        <ProfileSwitcher />
      </div>
    </aside>
  );
}
