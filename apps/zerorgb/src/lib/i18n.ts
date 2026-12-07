import i18n from "i18next";
import { initReactI18next, useTranslation } from "react-i18next";
import { useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAppStore } from "@/store/app-store";
import zhTW from "@/locales/zh-TW.json";
import en from "@/locales/en.json";
import zhCN from "@/locales/zh-CN.json";
import ja from "@/locales/ja.json";

/** Namespace of the application's own strings; plugins use `plugin:<id>`. */
export const APP_NS = "app";
export const pluginNs = (pluginId: string) => `plugin:${pluginId}`;

export interface Language {
  tag: string;
  name: string;
}
interface Catalog {
  languages: Language[];
  app_user: Record<string, Record<string, unknown>>;
  plugins: Record<string, Record<string, Record<string, unknown>>>;
}

type Bundle = Record<string, unknown> & { _meta?: { name?: string } };
const BUILTIN: Record<string, Bundle> = { "zh-TW": zhTW, en, "zh-CN": zhCN, ja };
const BUILTIN_LANGUAGES: Language[] = Object.entries(BUILTIN).map(([tag, b]) => ({ tag, name: b._meta?.name ?? tag }));
const FALLBACK = "en";

/** Bundles registered by the previous catalog load, so stale plugin/user data can be dropped. */
let loaded: { lng: string; ns: string }[] = [];

void i18n.use(initReactI18next).init({
  resources: Object.fromEntries(Object.entries(BUILTIN).map(([tag, b]) => [tag, { [APP_NS]: b }])),
  lng: FALLBACK,
  // zh-TW -> zh -> en (i18next tries the base language before the fallback list).
  fallbackLng: FALLBACK,
  defaultNS: APP_NS,
  ns: [APP_NS],
  // Keys may contain ':' (e.g. effect ids such as "hw:breathing"); namespaces are passed via `ns`.
  nsSeparator: false,
  interpolation: { escapeValue: false },
  returnNull: false,
  // Re-render components when catalog bundles are added after startup.
  react: { bindI18nStore: "added", useSuspense: false },
});

export default i18n;
export const t = i18n.t.bind(i18n);

/** Translate a plugin-provided label; falls back to the descriptor's own text. */
export function tp(
  pluginId: string | undefined,
  key: string,
  fallback: string,
  vars?: Record<string, unknown>,
): string {
  if (!pluginId) return fallback;
  return i18n.t(key, { ...vars, ns: pluginNs(pluginId), defaultValue: fallback }) as string;
}

/** `tp` bound to the current language: re-renders the caller when the language or catalog changes. */
export function useTp() {
  const { i18n: inst } = useTranslation();
  return useCallback(
    (pluginId: string | undefined, key: string, fallback: string, vars?: Record<string, unknown>) =>
      tp(pluginId, key, fallback, vars),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [inst.language],
  );
}

const baseOf = (tag: string) => tag.split(/[-_]/)[0].toLowerCase();

/** Best available tag for the browser's preferred languages. */
export function matchLanguage(preferred: readonly string[], available: readonly string[]): string {
  const lower = (s: string) => s.toLowerCase().replace("_", "-");
  for (const p of preferred) {
    const hit = available.find((a) => lower(a) === lower(p));
    if (hit) return hit;
    // Traditional Chinese variants without their own file.
    if (/^zh-(hant|hk|mo)/i.test(lower(p)) && available.includes("zh-TW")) return "zh-TW";
    const same = available.find((a) => baseOf(a) === baseOf(p));
    if (same) return same;
  }
  return FALLBACK;
}

function setLanguages(catalog: Language[]) {
  const map = new Map(BUILTIN_LANGUAGES.map((l) => [l.tag, l]));
  for (const l of catalog) {
    const prev = map.get(l.tag);
    // A file without `_meta.name` is reported with its tag as the name: keep the better name.
    map.set(l.tag, { tag: l.tag, name: l.name !== l.tag || !prev ? l.name : prev.name });
  }
  const languages = [...map.values()].sort((a, b) => a.tag.localeCompare(b.tag));
  useAppStore.setState({ languages });
  return languages;
}

function applyCatalog(c: Catalog) {
  // Drop what the previous scan added, then restore the built-ins, so a removed user file
  // stops overriding them.
  for (const { lng, ns } of loaded) i18n.removeResourceBundle(lng, ns);
  loaded = [];
  for (const [tag, b] of Object.entries(BUILTIN)) {
    i18n.removeResourceBundle(tag, APP_NS);
    i18n.addResourceBundle(tag, APP_NS, b, true, true);
  }
  for (const [tag, data] of Object.entries(c.app_user)) {
    i18n.addResourceBundle(tag, APP_NS, data, true, true);
    if (!(tag in BUILTIN)) loaded.push({ lng: tag, ns: APP_NS });
  }
  for (const [id, byTag] of Object.entries(c.plugins)) {
    for (const [tag, data] of Object.entries(byTag)) {
      const ns = pluginNs(id);
      i18n.addResourceBundle(tag, ns, data, true, true);
      loaded.push({ lng: tag, ns });
    }
  }
  return setLanguages(c.languages);
}

/** Re-scan user and plugin locale files (call after `reload_plugins`). */
export async function refreshCatalog(): Promise<void> {
  try {
    const c = await invoke<Catalog>("i18n_catalog");
    applyCatalog(c);
    // Re-render: bundles were replaced under the current language.
    await i18n.changeLanguage(i18n.language);
  } catch {
    /* backend unavailable (e.g. plain browser preview) */
  }
}

function applyLanguage(tag: string) {
  useAppStore.setState({ locale: tag });
  document.documentElement.lang = tag;
}

/** Initialise language state: saved locale, else the browser's, else English. */
export async function initI18n(): Promise<void> {
  let languages = setLanguages([]);
  let saved: string | null = null;
  try {
    const [c, s] = await Promise.all([invoke<Catalog>("i18n_catalog"), invoke<string | null>("i18n_get_locale")]);
    languages = applyCatalog(c);
    saved = s;
  } catch {
    /* use built-ins only */
  }
  const available = languages.map((l) => l.tag);
  const tag =
    saved && available.includes(saved) ? saved : matchLanguage(navigator.languages ?? [navigator.language], available);
  await i18n.changeLanguage(tag);
  applyLanguage(tag);
  // The tray follows the resolved language even when it is not saved (OS default).
  invoke("i18n_apply_tray", { tag }).catch(() => {});
  // Keep the store in sync with programmatic changes.
  i18n.on("languageChanged", applyLanguage);
}

/** Switch the UI language and persist the choice. */
export async function setLanguage(tag: string): Promise<void> {
  await i18n.changeLanguage(tag);
  try {
    await invoke("i18n_set_locale", { tag });
  } catch {
    /* the language still applies for this session */
  }
}
