import { Outlet, createRootRoute } from "@tanstack/react-router";
import { ThemeProvider } from "next-themes";
import { TriangleAlert } from "lucide-react";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/toast";
import { AppSidebar } from "@/components/layout/app-sidebar";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/store/app-store";

export const Route = createRootRoute({ component: RootLayout });

function RootLayout() {
  const { t } = useTranslation();
  const startupError = useAppStore((s) => s.startupError);
  return (
    <ThemeProvider attribute="class" defaultTheme="dark" enableSystem disableTransitionOnChange>
      <TooltipProvider>
        <div className="flex h-screen w-screen overflow-hidden bg-background text-foreground">
          <AppSidebar />
          <main className="flex min-w-0 flex-1 flex-col overflow-hidden">
            {startupError && (
              <div
                role="alert"
                className="flex shrink-0 gap-2 border-b border-destructive bg-destructive/10 px-4 py-3 text-sm"
              >
                <TriangleAlert className="mt-0.5 size-4 shrink-0 text-destructive" />
                <div className="min-w-0">
                  <p className="font-medium">{t("startup.failed")}</p>
                  <p className="font-mono text-xs break-all text-muted-foreground">{startupError}</p>
                </div>
              </div>
            )}
            <Outlet />
          </main>
        </div>
        <Toaster />
      </TooltipProvider>
    </ThemeProvider>
  );
}
