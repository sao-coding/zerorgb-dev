import { Outlet, createFileRoute } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/layout/page-header";

export const Route = createFileRoute("/settings")({ component: SettingsLayout });

function SettingsLayout() {
  const { t } = useTranslation();
  return (
    <>
      <PageHeader title={t("settings.title")} />
      <div className="mx-auto w-full max-w-4xl p-6">
        <Outlet />
      </div>
    </>
  );
}
