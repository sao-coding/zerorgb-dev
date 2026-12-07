//! Tray menu labels. Built-in strings for the bundled languages; a user locale file
//! (`<config dir>/locales/<tag>.json`, keys `tray.open` / `tray.quit`, flat or nested) wins.
use serde_json::Value;

const BUILTIN: &[(&str, &str, &str)] = &[
    ("zh-TW", "開啟 zerorgb", "結束"),
    ("zh-CN", "打开 zerorgb", "退出"),
    ("ja", "zerorgb を開く", "終了"),
    ("en", "Open zerorgb", "Quit"),
];

pub struct TrayLabels {
    pub open: String,
    pub quit: String,
}

/// Fallback chain: tag -> base language (`zh-TW` -> `zh`) -> `en`.
fn chain(tag: &str) -> Vec<String> {
    let mut out = vec![tag.to_owned()];
    if let Some(base) = tag.split(['-', '_']).next() {
        if base != tag {
            out.push(base.to_owned());
        }
    }
    if !out.iter().any(|t| t == "en") {
        out.push("en".into());
    }
    out
}

fn lookup(v: &Value, key: &str) -> Option<String> {
    if let Some(s) = v.get(key).and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    key.split('.')
        .try_fold(v, |cur, part| cur.get(part))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn user_file(tag: &str) -> Option<Value> {
    if !crate::i18n::valid_tag(tag) {
        return None;
    }
    let path = super::config_dir()?
        .join("locales")
        .join(format!("{tag}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn builtin(tag: &str, open: bool) -> Option<String> {
    BUILTIN
        .iter()
        .find(|(t, ..)| t.eq_ignore_ascii_case(tag))
        .or_else(|| {
            // `zh` alone: prefer Traditional, matching the app's source language.
            (tag == "zh").then(|| &BUILTIN[0])
        })
        .map(|(_, o, q)| if open { o } else { q }.to_string())
}

fn resolve(tag: &str, key: &str, open: bool) -> String {
    for t in chain(tag) {
        if let Some(s) = user_file(&t).and_then(|v| lookup(&v, key)) {
            return s;
        }
        if let Some(s) = builtin(&t, open) {
            return s;
        }
    }
    unreachable!("en is always in the chain")
}

pub fn labels(tag: Option<&str>) -> TrayLabels {
    let tag = tag.unwrap_or("en");
    TrayLabels {
        open: resolve(tag, "tray.open", true),
        quit: resolve(tag, "tray.quit", false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_through_chain() {
        assert_eq!(builtin("zh-TW", false).as_deref(), Some("結束"));
        assert_eq!(chain("pt-BR"), vec!["pt-BR", "pt", "en"]);
        let l = labels(Some("xx-YY"));
        assert!(!l.open.is_empty());
    }

    #[test]
    fn nested_and_flat_keys() {
        let flat = serde_json::json!({"tray.open": "A"});
        let nested = serde_json::json!({"tray": {"open": "B"}});
        assert_eq!(lookup(&flat, "tray.open").as_deref(), Some("A"));
        assert_eq!(lookup(&nested, "tray.open").as_deref(), Some("B"));
    }
}
