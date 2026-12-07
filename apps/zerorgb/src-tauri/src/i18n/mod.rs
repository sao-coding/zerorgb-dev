//! Locale catalog: user-added app locales and plugin-shipped locales, scanned from disk.
//!
//! Layout: `<config dir>/locales/<tag>.json` (app) and `<plugin dir>/locales/<tag>.json`
//! (plugin). A file is a JSON object (flat or nested, i18next format) with an optional
//! `"_meta": {"name": "<language display name>"}`. See `docs/i18n.md`.
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type Bundles = BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Language {
    pub tag: String,
    pub name: String,
}

/// Result of `i18n_catalog`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Catalog {
    /// Languages found on disk (user + plugin files); the frontend adds its built-in ones.
    pub languages: Vec<Language>,
    /// User app locales: tag -> object.
    pub app_user: Bundles,
    /// Plugin locales: plugin id -> tag -> object.
    pub plugins: BTreeMap<String, Bundles>,
}

/// A plugin whose `locales/` directory should be scanned.
pub struct PluginDir {
    pub id: String,
    pub dir: PathBuf,
}

/// True for a plausible BCP-47-ish tag (`zh-TW`, `en`, `pt_BR`).
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 35
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Read every `<tag>.json` in `dir`. Invalid files are skipped with a warning.
/// Returns tag -> (language name from `_meta`, content without `_meta`).
fn scan_dir(dir: &Path) -> BTreeMap<String, (Option<String>, Value)> {
    let mut out = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") || !path.is_file() {
            continue;
        }
        let Some(tag) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
            continue;
        };
        if !valid_tag(&tag) {
            tracing::warn!("i18n: ignoring {} (not a language tag)", path.display());
            continue;
        }
        let parsed = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()));
        match parsed {
            Ok(Value::Object(mut obj)) => {
                let name = match obj.remove("_meta") {
                    Some(Value::Object(m)) => m
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    _ => None,
                };
                out.insert(tag, (name, Value::Object(obj)));
            }
            Ok(_) => tracing::warn!(
                "i18n: skipping {}: top level is not an object",
                path.display()
            ),
            Err(e) => tracing::warn!("i18n: skipping {}: {e}", path.display()),
        }
    }
    out
}

/// Scan the user locale directory and each plugin's `locales/` directory.
pub fn scan_catalog(user_dir: Option<&Path>, plugins: &[PluginDir]) -> Catalog {
    let mut names: BTreeMap<String, Option<String>> = BTreeMap::new();
    // Names from earlier (higher priority) sources win; user files first, then plugins.
    let mut note = |tag: &str, name: Option<String>| {
        let slot = names.entry(tag.to_owned()).or_insert(None);
        if slot.is_none() {
            *slot = name;
        }
    };
    let mut cat = Catalog::default();
    if let Some(dir) = user_dir {
        for (tag, (name, v)) in scan_dir(dir) {
            note(&tag, name);
            cat.app_user.insert(tag, v);
        }
    }
    for p in plugins {
        let found = scan_dir(&p.dir.join("locales"));
        if found.is_empty() {
            continue;
        }
        let slot: &mut Bundles = cat.plugins.entry(p.id.clone()).or_default();
        for (tag, (name, v)) in found {
            note(&tag, name);
            slot.insert(tag, v);
        }
    }
    cat.languages = names
        .into_iter()
        .map(|(tag, name)| Language {
            name: name.unwrap_or_else(|| tag.clone()),
            tag,
        })
        .collect();
    cat
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "zerorgb-i18n-{name}-{}",
            crate::profiles::store::now_ms()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn scans_user_and_plugin_locales_and_skips_bad_files() {
        let root = tmp("scan");
        let user = root.join("locales");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(
            user.join("fr.json"),
            r#"{"_meta":{"name":"Français"},"app":{"a":"b"}}"#,
        )
        .unwrap();
        std::fs::write(user.join("broken.json"), "{ not json").unwrap();
        std::fs::write(user.join("list.json"), "[1]").unwrap();
        std::fs::write(user.join("notes.txt"), "x").unwrap();

        let plugin = root.join("plug");
        std::fs::create_dir_all(plugin.join("locales")).unwrap();
        std::fs::write(
            plugin.join("locales/fr.json"),
            r#"{"_meta":{"name":"ignored"},"effect":{"x":{"name":"X"}}}"#,
        )
        .unwrap();
        std::fs::write(plugin.join("locales/de.json"), r#"{"zone.main":"Haupt"}"#).unwrap();

        let cat = scan_catalog(
            Some(&user),
            &[
                PluginDir {
                    id: "p.one".into(),
                    dir: plugin,
                },
                PluginDir {
                    id: "p.none".into(),
                    dir: root.join("missing"),
                },
            ],
        );
        assert_eq!(cat.app_user.len(), 1);
        assert_eq!(cat.app_user["fr"]["app"]["a"], "b");
        assert!(cat.app_user["fr"].get("_meta").is_none());
        assert_eq!(cat.plugins.len(), 1);
        assert_eq!(cat.plugins["p.one"].len(), 2);
        let langs: Vec<_> = cat
            .languages
            .iter()
            .map(|l| (l.tag.as_str(), l.name.as_str()))
            .collect();
        assert_eq!(langs, vec![("de", "de"), ("fr", "Français")]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn tag_validation() {
        assert!(valid_tag("zh-TW"));
        assert!(!valid_tag(""));
        assert!(!valid_tag("../x"));
    }
}
