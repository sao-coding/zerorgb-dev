import { Link, Outlet, createFileRoute, useMatchRoute } from "@tanstack/react-router";
import { Info, SlidersHorizontal } from "lucide-react";
import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/layout/page-header";
import { cn } from "cn";

export const Route = createFileRoute("/settings")({ component: SettingsLayout });

function SettingsLayout() {
  const { t } = useTranslation();
  const matchRoute = useMatchRoute();
  const isAbout = !!matchRoute({ to: "/settings/about" });

  return (
    <>
      <PageHeader
        title={t("settings.title")}
        actions={
          <nav aria-label={t("settings.title")} className="flex items-center gap-1 rounded-lg bg-muted p-0.5">
            <Link
              to="/settings"
              className={cn(
                "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition-colors",
                !isAbout ? "bg-card text-foreground" : "text-muted-foreground hover:text-foreground",
              )}
            >
              <SlidersHorizontal className="size-3.5" />
              {t("nav.general")}
            </Link>
            <Link
              to="/settings/about"
              className={cn(
                "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition-colors",
                isAbout ? "bg-card text-foreground" : "text-muted-foreground hover:text-foreground",
              )}
            >
              <Info className="size-3.5" />
              {t("nav.about")}
            </Link>
          </nav>
        }
      />
      <div className="flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-4xl p-6">
          <Outlet />
        </div>
      </div>
    </>
  );
}
