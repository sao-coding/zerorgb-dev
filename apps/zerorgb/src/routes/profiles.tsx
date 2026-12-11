import { useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { Download, Layers, MoreHorizontal, Pencil, Play, Plus, RefreshCw, Trash2, Upload } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { NameDialog } from "@/components/name-dialog";
import { PageHeader } from "@/components/layout/page-header";
import { useTranslation } from "react-i18next";
import i18n from "@/lib/i18n";
import { profileActions } from "@/lib/profile-actions";
import { useAppStore } from "@/store/app-store";
import type { ProfileMeta } from "@/types/api";

export const Route = createFileRoute("/profiles")({ component: ProfilesPage });

type Dlg =
  | { kind: "new" }
  | { kind: "rename"; p: ProfileMeta }
  | { kind: "overwrite"; p: ProfileMeta }
  | { kind: "delete"; p: ProfileMeta };

function formatTime(v: unknown): string {
  if (v == null || v === "") return "—";
  const d = new Date(typeof v === "number" && v < 1e11 ? v * 1000 : (v as string | number));
  if (Number.isNaN(d.getTime())) return "—";
  try {
    return new Intl.DateTimeFormat(i18n.language, { dateStyle: "medium", timeStyle: "short" }).format(d);
  } catch {
    return d.toLocaleString();
  }
}

function ProfilesPage() {
  const { t } = useTranslation();
  const profiles = useAppStore((s) => s.profiles);
  const activeId = useAppStore((s) => s.activeProfile);
  const [dlg, setDlg] = useState<Dlg | null>(null);
  const close = () => setDlg(null);

  return (
    <>
      <PageHeader
        title={t("profiles.title")}
        subtitle={t("profiles.count", { count: profiles.length })}
        actions={
          <>
            <Button size="sm" variant="outline" onClick={() => void profileActions.import()}>
              <Download /> {t("profiles.import")}
            </Button>
            <Button size="sm" onClick={() => setDlg({ kind: "new" })}>
              <Plus /> {t("profiles.saveCurrent")}
            </Button>
          </>
        }
      />
      <div className="flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-4xl p-6">
        {profiles.length === 0 ? (
          <div className="flex flex-col items-center gap-3 rounded-lg border border-dashed py-16 text-center">
            <Layers className="size-8 text-muted-foreground" />
            <p className="text-sm text-muted-foreground">{t("profiles.empty")}</p>
            <Button size="sm" onClick={() => setDlg({ kind: "new" })}>
              <Plus /> {t("profiles.saveCurrent")}
            </Button>
          </div>
        ) : (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("profiles.name")}</TableHead>
                <TableHead>{t("profiles.updated")}</TableHead>
                <TableHead className="w-0 text-right">{t("profiles.actions")}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {profiles.map((p) => (
                <TableRow key={p.id}>
                  <TableCell className="font-medium">
                    <span className="flex items-center gap-2">
                      {p.name}
                      {p.id === activeId && <Badge variant="secondary">{t("profiles.active")}</Badge>}
                    </span>
                  </TableCell>
                  <TableCell className="text-muted-foreground">{formatTime(p.updated_at)}</TableCell>
                  <TableCell>
                    <div className="flex items-center justify-end gap-1">
                      <Button size="sm" variant="outline" onClick={() => void profileActions.apply(p)}>
                        <Play /> {t("profiles.apply")}
                      </Button>
                      <DropdownMenu>
                        <DropdownMenuTrigger render={<Button size="icon-sm" variant="ghost" aria-label={t("profiles.more", { name: p.name })} />}>
                          <MoreHorizontal />
                        </DropdownMenuTrigger>
                        <DropdownMenuContent align="end">
                          <DropdownMenuItem onClick={() => setDlg({ kind: "rename", p })}>
                            <Pencil /> {t("profiles.rename")}
                          </DropdownMenuItem>
                          <DropdownMenuItem onClick={() => setDlg({ kind: "overwrite", p })}>
                            <RefreshCw /> {t("profiles.overwrite")}
                          </DropdownMenuItem>
                          <DropdownMenuItem onClick={() => void profileActions.export(p)}>
                            <Upload /> {t("profiles.export")}
                          </DropdownMenuItem>
                          <DropdownMenuSeparator />
                          <DropdownMenuItem variant="destructive" onClick={() => setDlg({ kind: "delete", p })}>
                            <Trash2 /> {t("profiles.delete")}
                          </DropdownMenuItem>
                        </DropdownMenuContent>
                      </DropdownMenu>
                    </div>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
        </div>
      </div>

      <NameDialog
        key={dlg?.kind === "rename" ? dlg.p.id : dlg?.kind === "new" ? "new" : "none"}
        open={dlg?.kind === "new" || dlg?.kind === "rename"}
        title={dlg?.kind === "rename" ? t("profiles.renameTitle") : t("profiles.saveNewTitle")}
        description={dlg?.kind === "rename" ? undefined : t("profiles.saveNewDescription")}
        initial={dlg?.kind === "rename" ? dlg.p.name : ""}
        onClose={close}
        onSubmit={(n) => {
          if (dlg?.kind === "rename") void profileActions.rename(dlg.p, n);
          else void profileActions.saveNew(n);
          close();
        }}
      />
      <AlertDialog open={dlg?.kind === "delete" || dlg?.kind === "overwrite"} onOpenChange={(o) => !o && close()}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{dlg?.kind === "delete" ? t("profiles.deleteTitle") : t("profiles.overwriteTitle")}</AlertDialogTitle>
            <AlertDialogDescription>
              {dlg?.kind === "delete"
                ? t("profiles.deleteConfirm", { name: dlg.p.name })
                : dlg?.kind === "overwrite"
                  ? t("profiles.overwriteConfirm", { name: dlg.p.name })
                  : ""}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                if (dlg?.kind === "delete") void profileActions.remove(dlg.p);
                else if (dlg?.kind === "overwrite") void profileActions.overwrite(dlg.p);
              }}
            >
              {t("common.ok")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
