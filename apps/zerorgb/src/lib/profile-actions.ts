import { open, save } from "@tauri-apps/plugin-dialog";
import {
  configExport,
  configImport,
  errorMessage,
  profileApply,
  profileDelete,
  profileExport,
  profileImport,
  profileRename,
  profileSave,
} from "@/lib/api";
import { notify } from "@/lib/notify";
import { t } from "@/lib/i18n";
import { refreshDevices } from "@/store/app-store";
import { refreshProfiles } from "@/store/runtime-sync";
import type { ProfileMeta } from "@/types/api";

const JSON_FILTER = [{ name: "JSON", extensions: ["json"] }];

/** Run an async action, notifying success or the error, then resync profile state. */
async function run(fn: () => Promise<string | void>): Promise<void> {
  try {
    const msg = await fn();
    if (msg) notify.success(msg);
  } catch (e) {
    notify.error(errorMessage(e));
  } finally {
    void refreshProfiles();
  }
}

export const profileActions = {
  apply: (p: ProfileMeta) =>
    run(async () => {
      await profileApply(p.id);
      await refreshDevices();
      return t("profileActions.applied", { name: p.name });
    }),
  saveNew: (name: string) =>
    run(async () => {
      const meta = await profileSave(name, null);
      return t("profileActions.saved", { name: meta.name });
    }),
  overwrite: (p: ProfileMeta) =>
    run(async () => {
      await profileSave(p.name, p.id);
      return t("profileActions.updated", { name: p.name });
    }),
  rename: (p: ProfileMeta, name: string) =>
    run(async () => {
      await profileRename(p.id, name);
      return t("profileActions.renamed");
    }),
  remove: (p: ProfileMeta) =>
    run(async () => {
      await profileDelete(p.id);
      return t("profileActions.deleted", { name: p.name });
    }),
  import: () =>
    run(async () => {
      const path = await open({ multiple: false, directory: false, title: t("profileActions.importTitle"), filters: JSON_FILTER });
      if (typeof path !== "string") return;
      const meta = await profileImport(path);
      return t("profileActions.imported", { name: meta.name });
    }),
  export: (p: ProfileMeta) =>
    run(async () => {
      const path = await save({ title: t("profileActions.exportTitle"), defaultPath: `${p.name}.json`, filters: JSON_FILTER });
      if (!path) return;
      await profileExport(p.id, path);
      return t("profileActions.exported", { name: p.name });
    }),
  importConfig: () =>
    run(async () => {
      const path = await open({ multiple: false, directory: false, title: t("profileActions.importConfigTitle"), filters: JSON_FILTER });
      if (typeof path !== "string") return;
      await configImport(path);
      await refreshDevices();
      return t("profileActions.configImported");
    }),
  exportConfig: () =>
    run(async () => {
      const path = await save({ title: t("profileActions.exportConfigTitle"), defaultPath: "zerorgb-config.json", filters: JSON_FILTER });
      if (!path) return;
      await configExport(path);
      return t("profileActions.configExported");
    }),
};
