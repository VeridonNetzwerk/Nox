//! Tiny flat-key i18n. Languages are embedded at compile time (`include_str!`),
//! parsed lazily once per instantiation, fallback chain: lang -> en -> key.

use std::collections::HashMap;

use leptos::prelude::*;

/// (code, native name, embedded json)
static LANGS: &[(&str, &str, &str)] = &[
    ("de", "Deutsch", include_str!("../lang/de.json")),
    ("en", "English", include_str!("../lang/en.json")),
    ("es", "Español", include_str!("../lang/es.json")),
    ("fr", "Français", include_str!("../lang/fr.json")),
    ("it", "Italiano", include_str!("../lang/it.json")),
    ("ja", "日本語", include_str!("../lang/ja.json")),
    ("ko", "한국어", include_str!("../lang/ko.json")),
    ("nl", "Nederlands", include_str!("../lang/nl.json")),
    ("pl", "Polski", include_str!("../lang/pl.json")),
    ("pt-BR", "Português (BR)", include_str!("../lang/pt-BR.json")),
    ("ru", "Русский", include_str!("../lang/ru.json")),
    ("tr", "Türkçe", include_str!("../lang/tr.json")),
    ("zh-CN", "中文", include_str!("../lang/zh-CN.json")),
    ("zh-TW", "繁體中文", include_str!("../lang/zh-TW.json")),
];
thread_local! {
    static MAPS: HashMap<&'static str, HashMap<String, String>> = build();
    static SYS_LANG: std::cell::OnceCell<String> = const { std::cell::OnceCell::new() };
}

fn build() -> HashMap<&'static str, HashMap<String, String>> {
    LANGS
        .iter()
        .map(|(code, _, raw)| (*code, serde_json::from_str(raw).unwrap_or_default()))
        .collect()
}

/// All supported languages as (code, native name) — for the settings picker.
pub fn langs() -> Vec<(&'static str, &'static str)> {
    LANGS.iter().map(|(c, n, _)| (*c, *n)).collect()
}

/// Reactive translation lookup: tracks `AppState::lang`.
pub fn t(key: &str) -> String {
    let lang = crate::state::use_state().lang.get();
    translate(&lang, key)
}

/// Non-reactive translation lookup (outside a reactive context).
pub fn t_static(key: &str) -> String {
    translate("", key)
}

fn translate(lang: &str, key: &str) -> String {
    let code = if lang.trim().is_empty() {
        system_lang()
    } else {
        lang.to_string()
    };
    MAPS.with(|maps| {
        if let Some(map) = maps.get(code.as_str()) {
            if let Some(v) = map.get(key) {
                return v.clone();
            }
        }
        if code != "en" {
            if let Some(map) = maps.get("en") {
                if let Some(v) = map.get(key) {
                    return v.clone();
                }
            }
        }
        key.to_string()
    })
}

/// Map `navigator.language` (e.g. "pt-BR", "zh", "de-AT") onto a supported code.
pub fn system_lang() -> String {
    SYS_LANG
        .with(|cell| {
            cell.get_or_init(|| {
                let raw = web_sys::window()
                    .map(|w| w.navigator().language())
                    .unwrap_or_default()
                    .unwrap_or_default();
                let lower = raw.to_lowercase();
                if lower.is_empty() {
                    return "en".to_string();
                }
                for (code, _, _) in LANGS {
                    if code.to_lowercase() == lower {
                        return (*code).to_string();
                    }
                }
                let base = lower.split('-').next().unwrap_or("").to_string();
                if !base.is_empty() {
                    for (code, _, _) in LANGS {
                        let c = code.to_lowercase();
                        if c.starts_with(&base) && c.len() > base.len() {
                            return (*code).to_string();
                        }
                    }
                }
                "en".to_string()
            })
            .clone()
        })
}
