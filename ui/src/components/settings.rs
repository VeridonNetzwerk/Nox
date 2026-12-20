//! Settings modal (SPEC §7): Claude-style sidebar navigation.
//! Everything is edited on a local draft copy of `Settings` and committed with
//! `AppState::save_settings`, so cancelling never mutates app state.

use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use nox_shared::*;
use serde::Serialize;
use wasm_bindgen::JsValue;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::i18n::t;
use crate::{icons, i18n, state};

/// Minimal local Tauri 2 bridge (`crate::tauri` is not reachable from this
/// module, so the two helpers used here live next to their only consumer).
mod tauri {
    use serde::{Serialize, de::DeserializeOwned};
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(
            js_namespace = ["window", "__TAURI__", "core"],
            js_name = invoke,
            catch
        )]
        async fn invoke_raw(
            cmd: &str,
            args: wasm_bindgen::JsValue,
        ) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue>;
    }

    #[derive(Serialize)]
    pub struct NoArgs {}

    #[derive(Serialize)]
    pub struct ImportArgs {
        pub json: String,
    }

    fn ser<A: Serialize>(a: &A) -> wasm_bindgen::JsValue {
        a.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
            .unwrap_or(wasm_bindgen::JsValue::NULL)
    }

    /// `args` must serialize to an object whose keys are the camelCase names.
    pub async fn invoke<A: Serialize, R: DeserializeOwned>(
        cmd: &str,
        args: &A,
    ) -> Result<R, String> {
        let payload = ser(args);
        match invoke_raw(cmd, payload).await {
            Ok(v) => serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string()),
            Err(e) => Err(e.as_string().unwrap_or_else(|| format!("{e:?}"))),
        }
    }

    /// Fire-and-forget invoke for commands returning `()`.
    pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
        let payload = ser(args);
        invoke_raw(cmd, payload)
            .await
            .map(|_| ())
            .map_err(|e| e.as_string().unwrap_or_default())
    }
}

// ---- wire shapes -----------------------------------------------------------

/// `provider_test(provider: Provider)` – one camelCase (== snake) key.
#[derive(Serialize)]
struct ProviderTestArgs {
    provider: Provider,
}

// ---- helpers ---------------------------------------------------------------

/// `web_sys` declares `FileReader::read_as_data_url` / `read_as_text` as
/// `Result<(), JsValue>` (the binding loses the `Promise`), so the method is
/// invoked through `js_sys` and the result is delivered via `onload`.
fn call_reader_method(
    reader: &web_sys::FileReader,
    file: &web_sys::File,
    method: &str,
) -> Result<(), wasm_bindgen::JsValue> {
    let reader_js = wasm_bindgen::JsValue::from(reader);
    let file_js = wasm_bindgen::JsValue::from(file);
    let f = js_sys::Reflect::get(&reader_js, &wasm_bindgen::JsValue::from_str(method))
        .map_err(|_| wasm_bindgen::JsValue::NULL)?;
    f.dyn_into::<js_sys::Function>()
        .map_err(|_| wasm_bindgen::JsValue::NULL)?
        .call1(&reader_js, &file_js)
        .map(|_| ())
}

static NEW_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// `"custom-<ms>-<n>"` – unique without pulling in a uuid crate.
fn custom_provider_id() -> String {
    let n = NEW_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("custom-{}-{}", js_sys::Date::now() as u64, n)
}

/// `window.confirm()` returns `Result<bool, JsValue>` – any non-confirmed
/// answer (or a JS error) means "no".
fn confirm(window: &web_sys::Window, message: &str) -> bool {
    window
        .confirm_with_message(message)
        .unwrap_or(false)
}

/// Blob + temporary `<a download>` click – the only way to get a file out of
/// the WebView without a `dialog` feature.
fn download_json(json: &str) {
    let Some(window) = web_sys::window() else { return };
    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(json));
    let Ok(blob) = web_sys::Blob::new_with_buffer_source_sequence(&parts) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    let Some(doc) = window.document() else { return };
    let Some(anchor) = doc
        .create_element("a")
        .ok()
        .and_then(|el| el.dyn_ref::<web_sys::HtmlAnchorElement>().cloned())
    else {
        web_sys::Url::revoke_object_url(&url);
        return;
    };
    anchor.set_href(&url);
    anchor.set_download("nox-export.json");
    anchor.click();
    web_sys::Url::revoke_object_url(&url);
}

/// `v["key"] as u64`, never panics on missing/wrongly typed fields.
fn j_u64(v: &serde_json::Value, key: &str) -> u64 {
    v.get(key).and_then(|x| x.as_u64()).unwrap_or(0)
}

/// `v["key"] as f64`, never panics on missing/wrongly typed fields.
fn j_f64(v: &serde_json::Value, key: &str) -> f64 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

/// `v["key"] as &str`, never panics on missing/wrongly typed fields.
fn j_str<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

// ---- navigation model ------------------------------------------------------

const PAGE_PROFILE: &str = "profile";
const PAGE_USAGE: &str = "usage";
const PAGE_DISPLAY: &str = "display";
const PAGE_CLAUDE: &str = "claude";
const PAGE_FEATURES: &str = "features";
const PAGE_NOTIFICATIONS: &str = "notifications";
const PAGE_PRIVACY: &str = "privacy";
const PAGE_MODELS: &str = "models";
const PAGE_CODE: &str = "code";
const PAGE_DESKTOP: &str = "desktop";
const PAGE_VOICE: &str = "voice";

#[derive(Clone, Copy)]
struct NavEntry {
    id: &'static str,
    icon: &'static str,
    label_key: &'static str,
}

const GROUP_ACCOUNT: &[NavEntry] = &[
    NavEntry { id: PAGE_PROFILE, icon: "person", label_key: "settings.nav.profile" },
    NavEntry { id: PAGE_USAGE, icon: "gauge", label_key: "settings.nav.usage" },
];

const GROUP_NOX: &[NavEntry] = &[
    NavEntry { id: PAGE_CLAUDE, icon: "bulb", label_key: "settings.nav.claude" },
    NavEntry { id: PAGE_FEATURES, icon: "sliders", label_key: "settings.nav.features" },
    NavEntry { id: PAGE_VOICE, icon: "mic", label_key: "settings.nav.voice" },
    NavEntry { id: PAGE_MODELS, icon: "box", label_key: "settings.nav.models" },
];

const GROUP_APP: &[NavEntry] = &[
    NavEntry { id: PAGE_DISPLAY, icon: "palette", label_key: "settings.nav.display" },
    NavEntry { id: PAGE_NOTIFICATIONS, icon: "bell", label_key: "settings.nav.notifications" },
    NavEntry { id: PAGE_PRIVACY, icon: "shield", label_key: "settings.nav.privacy" },
    NavEntry { id: PAGE_DESKTOP, icon: "monitor", label_key: "settings.nav.desktop" },
    NavEntry { id: PAGE_CODE, icon: "code", label_key: "settings.nav.code" },
];

const GROUPS: &[&[NavEntry]] = &[GROUP_ACCOUNT, GROUP_NOX, GROUP_APP];

/// Heading of the nav group that starts with page `first`.
fn group_label(first: &str) -> String {
    match first {
        PAGE_PROFILE => t("settings.group.account"),
        PAGE_CLAUDE => t("settings.group.nox"),
        _ => t("settings.group.app"),
    }
}

/// Label of a page id (used for the content heading).
fn nav_label(id: &str) -> String {
    GROUPS
        .iter()
        .flat_map(|g| g.iter())
        .find(|e| e.id == id)
        .map(|e| t(e.label_key))
        .unwrap_or_default()
}

// ---- component -------------------------------------------------------------

#[component]
pub fn SettingsModal() -> impl IntoView {
    let st = state::use_state();
    let open = st.settings_open;

    // Local draft: nothing is written back until Save.
    let draft: RwSignal<Option<Settings>> = RwSignal::new(None);
    let page: RwSignal<&'static str> = RwSignal::new(PAGE_PROFILE);
    let query: RwSignal<String> = RwSignal::new(String::new());

    // usage statistics (fetched once when the modal opens; None == pending)
    let stats: RwSignal<Option<serde_json::Value>> = RwSignal::new(None);

    // provider id -> test outcome (None == not yet tested)
    let results: RwSignal<HashMap<String, Option<Result<usize, String>>>> =
        RwSignal::new(HashMap::new());
    let testing: RwSignal<Vec<String>> = RwSignal::new(Vec::new());

    // (Re)seed the draft every time the modal opens, discarding stale unsaved edits.
    Effect::new(move |_| {
        if open.get() {
            if let Some(s) = st.settings.get_untracked() {
                draft.set(Some(s));
            }
        }
    });

    // Load usage stats each time the modal opens (`days = 30`).
    Effect::new(move |_| {
        if open.get() {
            spawn_local(async move {
                let res: Result<String, String> =
                    tauri::invoke::<serde_json::Value, String>(
                        "usage_stats",
                        &serde_json::json!({ "days": 30 }),
                    )
                    .await;
                if let Ok(raw) = res {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                        stats.set(Some(v));
                    }
                }
            });
        }
    });

    // `open` is a `Copy` signal, so every handler below stays `FnMut`/`Copy`
    // and can be reused (or moved) inside nested view closures.
    let close = move |_| open.set(false);

    let set_theme = move |theme: Theme| {
        draft.update(|d| {
            if let Some(s) = d.as_mut() {
                s.theme = theme;
            }
        });
    };

    let set_language = move |code: &'static str| {
        draft.update(|d| {
            if let Some(s) = d.as_mut() {
                s.language = code.to_string();
            }
        });
    };

    // Sidebar entry. `page` is `Copy` (`&'static str`), so this closure stays
    // `Fn` and can be used for every rendered entry.
    let nav_item = move |id: &'static str, icon_name: &'static str, label: String| -> AnyView {
        let class = move || {
            if page.get() == id {
                "settings-nav__item settings-nav__item--active"
            } else {
                "settings-nav__item"
            }
        };
        let on_click = move |_| page.set(id);
        view! {
            <button class=class on:click=on_click>
                { icons::icon(icon_name) }
                <span>{ label }</span>
            </button>
        }
            .into_any()
    };

    let add_provider = move |_| {
        draft.update(|d| {
            if let Some(s) = d.as_mut() {
                s.providers.push(Provider {
                    id: custom_provider_id(),
                    kind: ProviderKind::Custom,
                    name: t("settings.provider_custom"),
                    base_url: String::new(),
                    api_key: String::new(),
                    enabled: true,
                });
            }
        });
    };

    let export = move |_| {
        spawn_local(async move {
            match tauri::invoke::<tauri::NoArgs, String>("data_export", &tauri::NoArgs {}).await {
                Ok(json) => download_json(&json),
                Err(e) => web_sys::console::error_1(&JsValue::from_str(&e)),
            }
        });
    };

    let import_file = move |ev: web_sys::Event| {
        let file = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
            .and_then(|input| input.files())
            .and_then(|files| {
                if files.length() > 0 {
                    files.item(0)
                } else {
                    None
                }
            });
        let file = match file {
            Some(f) => f,
            None => return,
        };
        let reader = match web_sys::FileReader::new() {
            Ok(r) => r,
            Err(_) => return,
        };
        let reader_for_load = reader.clone();
        let on_load = Closure::wrap(Box::new(move |_ev: web_sys::Event| {
            let text = reader_for_load
                .result()
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            spawn_local(async move {
                match tauri::invoke::<tauri::ImportArgs, String>(
                    "data_import",
                    &tauri::ImportArgs { json: text },
                )
                .await
                {
                    Ok(_) => {
                        if let Some(w) = web_sys::window() {
                            let _ = w.location().reload();
                        }
                    }
                    Err(e) => web_sys::console::error_1(&JsValue::from_str(&e)),
                }
            });
        }) as Box<dyn FnMut(web_sys::Event)>);
        reader.set_onload(Some(on_load.as_ref().unchecked_ref()));
        on_load.forget();
        let _ = call_reader_method(&reader, &file, "readAsText");
    };

    let delete_all = move |_| {
        // Resolved inside the closure (i18n is a plain fn) so nothing non-`Copy`
        // is captured; `msg` is a local and is the only value moved into the task.
        let msg = t("settings.delete_all_confirm");
        spawn_local(async move {
            if web_sys::window().is_none_or(|w| !confirm(&w, &msg)) {
                return;
            }
            if let Err(e) = tauri::call::<tauri::NoArgs>("data_delete_all", &tauri::NoArgs {})
                .await
            {
                web_sys::console::error_1(&JsValue::from_str(&e));
                return;
            }
            open.set(false);
            if let Some(w) = web_sys::window() {
                let _ = w.location().reload();
            }
        });
    };

    let theme_buttons = move || {
        let current = move || draft.get().map(|d| d.theme).unwrap_or(Theme::System);
        let btn = move |theme: Theme, label: String| {
            let class = move || {
                if current() == theme {
                    "btn btn--primary"
                } else {
                    "btn btn--ghost"
                }
            };
            view! { <button class=class on:click=move |_| set_theme(theme)>{ label }</button> }
        };
        view! {
            <div style="display:flex;gap:0.5rem;flex-wrap:wrap;">
                { btn(Theme::System, t("settings.theme_system")) }
                { btn(Theme::Light, t("settings.theme_light")) }
                { btn(Theme::Dark, t("settings.theme_dark")) }
            </div>
        }
    };

    let language_buttons = move || {
        // Fetched here (not captured) so this closure only holds `Copy` state.
        let langs: Vec<(&'static str, &'static str)> = i18n::langs();
        let current = move || draft.get().map(|d| d.language).unwrap_or_default();
        let btn = move |code: &'static str, label: String| {
            let class = move || {
                if current() == code {
                    "btn btn--primary"
                } else {
                    "btn btn--ghost"
                }
            };
            view! { <button class=class on:click=move |_| set_language(code)>{ label }</button> }
        };
        let lang_btns: Vec<AnyView> = langs
            .iter()
            .map(|(code, name)| btn(*code, name.to_string()).into_any())
            .collect();
        view! {
            <div style="display:flex;gap:0.5rem;flex-wrap:wrap;">
                { btn("", t("settings.system_language")) }
                { lang_btns }
            </div>
        }
    };

    let provider_row = move |p: Provider| {
        let pid = p.id.clone();
        let outcome_pid = pid.clone();
        let outcome = move || results.get().get(&outcome_pid).cloned().flatten();
        let is_testing_pid = pid.clone();
        let is_testing = move || testing.get().contains(&is_testing_pid);
        let name_label = t("settings.provider_name");
        let url_label = t("settings.base_url");
        let key_label = t("settings.api_key");
        let enabled_label = t("settings.enabled");
        let delete_label = t("settings.delete");
        let test_label = t("settings.test");
        let testing_label = t("settings.testing");

        let toggle = {
            let pid = pid.clone();
            move |ev| {
                let on = event_target_checked(&ev);
                draft.update(|d| {
                    if let Some(s) = d.as_mut() {
                        if let Some(p) = s.providers.iter_mut().find(|p| p.id == pid) {
                            p.enabled = on;
                        }
                    }
                });
            }
        };
        let edit_name = {
            let pid = pid.clone();
            move |ev| {
                let v = event_target_value(&ev);
                draft.update(|d| {
                    if let Some(s) = d.as_mut() {
                        if let Some(p) = s.providers.iter_mut().find(|p| p.id == pid) {
                            p.name = v;
                        }
                    }
                });
            }
        };
        let edit_url = {
            let pid = pid.clone();
            move |ev| {
                let v = event_target_value(&ev);
                draft.update(|d| {
                    if let Some(s) = d.as_mut() {
                        if let Some(p) = s.providers.iter_mut().find(|p| p.id == pid) {
                            p.base_url = v;
                        }
                    }
                });
            }
        };
        let edit_key = {
            let pid = pid.clone();
            move |ev| {
                let v = event_target_value(&ev);
                draft.update(|d| {
                    if let Some(s) = d.as_mut() {
                        if let Some(p) = s.providers.iter_mut().find(|p| p.id == pid) {
                            p.api_key = v;
                        }
                    }
                });
            }
        };
        let run_test = {
            let pid = pid.clone();
            let provider = p.clone();
            move |_| {
                // Clone *inside* the handler: the outer `provider` stays in the
                // closure environment, so the handler remains `FnMut`.
                let provider = provider.clone();
                let pid_for_test = pid.clone();
                testing.update(|v| {
                    if !v.contains(&pid_for_test) {
                        v.push(pid_for_test.clone());
                    }
                });
                results.update(|m| {
                    m.insert(pid_for_test.clone(), None);
                });
                let pid_for_task = pid_for_test.clone();
                spawn_local(async move {
                    let res =
                        tauri::invoke::<ProviderTestArgs, usize>("provider_test", &ProviderTestArgs {
                            provider,
                        })
                        .await;
                    testing.update(|v| v.retain(|id| *id != pid_for_task));
                    results.update(|m| {
                        m.insert(pid_for_task, Some(res));
                    });
                });
            }
        };
        let remove = {
            let pid = pid.clone();
            move |_| {
                if let Some(w) = web_sys::window() {
                    if !confirm(&w, &t("settings.delete_provider_confirm")) {
                        return;
                    }
                    draft.update(|d| {
                        if let Some(s) = d.as_mut() {
                            s.providers.retain(|p| p.id != pid);
                        }
                    });
                    results.update(|m| {
                        m.remove(&pid);
                    });
                    testing.update(|v| v.retain(|id| *id != pid));
                }
            }
        };

        view! {
            <div
                class="field"
                style="border:1px solid var(--border,#3a3a44);border-radius:10px;padding:0.75rem;"
            >
                <label class="toggle" style="display:flex;align-items:center;gap:0.5rem;">
                    <input type="checkbox" class="toggle" prop:checked=p.enabled on:change=toggle />
                    <span>{ enabled_label }</span>
                </label>
                <div class="field" style="margin-top:0.5rem;">
                    <label class="field__label">{ name_label }</label>
                    <input
                        class="input"
                        prop:value=p.name.clone()
                        on:input=edit_name
                    />
                </div>
                <div class="field" style="margin-top:0.5rem;">
                    <label class="field__label">{ url_label }</label>
                    <input
                        class="input"
                        prop:value=p.base_url.clone()
                        on:input=edit_url
                    />
                </div>
                <div class="field" style="margin-top:0.5rem;">
                    <label class="field__label">{ key_label }</label>
                    <input
                        class="input"
                        type="password"
                        prop:value=p.api_key.clone()
                        on:input=edit_key
                    />
                </div>
                <div style="display:flex;gap:0.5rem;align-items:center;flex-wrap:wrap;margin-top:0.75rem;">
                    <button class="btn btn--ghost" on:click=run_test>
                        { move || if is_testing() { testing_label.clone() } else { test_label.clone() } }
                    </button>
                    <button class="btn btn--danger" on:click=remove>{ delete_label }</button>
                    { move || match outcome() {
                        Some(Ok(n)) => view! {
                            <span style="font-size:0.85rem;">
                                { format!("{}: {}", t("settings.models_found"), n) }
                            </span>
                        }
                            .into_any(),
                        Some(Err(e)) => view! {
                            <span style="font-size:0.85rem;color:var(--danger,#e05555);">{ e }</span>
                        }
                            .into_any(),
                        None => view! { <></> }.into_any(),
                    } }
                </div>
            </div>
        }
        .into_any()
    };

    // --- page bodies (unchanged logic, only re-assigned to the new pages) ----

    let display_body = move || {
        let ui_font = move || draft.get().map(|d| d.ui_font.clone()).unwrap_or_default();
        let response_font = move || draft.get().map(|d| d.response_font.clone()).unwrap_or_default();
        let transcript_width = move || draft.get().map(|d| d.transcript_width.clone()).unwrap_or_default();
        let zoom_cur = move || draft.get().map(|d| d.zoom).unwrap_or(100);
        let motion = move || draft.get().map(|d| d.motion.clone()).unwrap_or_default();
        let contrast = move || draft.get().map(|d| d.contrast.clone()).unwrap_or_default();
        let scroll_on_send = move || draft.get().map(|d| d.scroll_on_send).unwrap_or(true);
        let virtualize = move || draft.get().map(|d| d.virtualize_chats).unwrap_or(true);

        let set_ui_font = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.ui_font = v;
                }
            });
        };
        let set_response_font = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.response_font = v;
                }
            });
        };
        let set_transcript_width = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.transcript_width = v;
                }
            });
        };
        let set_zoom = move |ev| {
            let v = event_target_value(&ev);
            let parsed: u32 = v.parse::<u32>().unwrap_or(100);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.zoom = parsed;
                }
            });
        };
        let set_motion = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.motion = v;
                }
            });
        };
        let set_contrast = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.contrast = v;
                }
            });
        };
        let toggle_scroll_on_send = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.scroll_on_send = on;
                }
            });
        };
        let toggle_virtualize = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.virtualize_chats = on;
                }
            });
        };

        // zoom options: value == "<n>", label == "<n> %"
        let zooms: &[&str] = &["50", "67", "75", "80", "90", "100", "110", "125", "150", "175", "200"];

        view! {
            <div class="settings-section">{ t("settings.general") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.theme") }</span>
                </div>
                <div>{ theme_buttons }</div>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.language") }</span>
                </div>
                <div>{ language_buttons }</div>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.ui_font") }</span>
                </div>
                <select class="input settings-select" on:change=set_ui_font>
                    <option value="" prop:selected={move || ui_font().is_empty()}>
                        { t("settings.display.ui_font.default") }
                    </option>
                    <option value="system" prop:selected={move || ui_font() == "system"}>
                        { t("settings.display.ui_font.system") }
                    </option>
                    <option value="opendyslexic" prop:selected={move || ui_font() == "opendyslexic"}>
                        { "OpenDyslexic" }
                    </option>
                    <option value="atkinson" prop:selected={move || ui_font() == "atkinson"}>
                        { "Atkinson Hyperlegible Next" }
                    </option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.response_font") }</span>
                </div>
                <select class="input settings-select" on:change=set_response_font>
                    <option value="" prop:selected={move || response_font() != "sans"}>
                        { t("settings.display.response_font.serif") }
                    </option>
                    <option value="sans" prop:selected={move || response_font() == "sans"}>
                        { t("settings.display.response_font.match") }
                    </option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.width") }</span>
                </div>
                <select class="input settings-select" on:change=set_transcript_width>
                    <option value="" prop:selected={move || transcript_width().is_empty()}>
                        { t("settings.display.width.narrow") }
                    </option>
                    <option value="narrow" prop:selected={move || transcript_width() == "narrow"}>
                        { t("settings.display.width.narrow") }
                    </option>
                    <option value="medium" prop:selected={move || transcript_width() == "medium"}>
                        { t("settings.display.width.medium") }
                    </option>
                    <option value="wide" prop:selected={move || transcript_width() == "wide"}>
                        { t("settings.display.width.wide") }
                    </option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.zoom") }</span>
                </div>
                <select class="input settings-select" on:change=set_zoom>
                    { zooms.iter().map(|v| view! {
                        <option value={*v} prop:selected={move || zoom_cur() == v.parse::<u32>().unwrap_or(100)}>
                            { format!("{} %", v) }
                        </option>
                    }.into_any()).collect::<Vec<AnyView>>() }
                </select>
            </div>

            <div class="settings-section">{ t("settings.display.a11y") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.motion") }</span>
                </div>
                <select class="input settings-select" on:change=set_motion>
                    <option value="" prop:selected={move || motion().is_empty()}>
                        { t("settings.display.motion.system") }
                    </option>
                    <option value="system" prop:selected={move || motion() == "system"}>
                        { t("settings.display.motion.system") }
                    </option>
                    <option value="reduced" prop:selected={move || motion() == "reduced"}>
                        { t("settings.display.motion.reduced") }
                    </option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.contrast") }</span>
                </div>
                <select class="input settings-select" on:change=set_contrast>
                    <option value="" prop:selected={move || contrast().is_empty()}>
                        { t("settings.display.contrast.system") }
                    </option>
                    <option value="system" prop:selected={move || contrast() == "system"}>
                        { t("settings.display.contrast.system") }
                    </option>
                    <option value="enhanced" prop:selected={move || contrast() == "enhanced"}>
                        { t("settings.display.contrast.enhanced") }
                    </option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.scroll_on_send") }</span>
                    <span class="settings-row__desc">{ t("settings.display.scroll_on_send_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=scroll_on_send on:change=toggle_scroll_on_send />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.display.virtualize") }</span>
                    <span class="settings-row__desc">{ t("settings.display.virtualize_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=virtualize on:change=toggle_virtualize />
                </label>
            </div>
        }
        .into_any()
    };

    let profile_body = move || {
        let name = move || draft.get().map(|d| d.full_name).unwrap_or_default();
        let call_me = move || draft.get().map(|d| d.call_me).unwrap_or_default();
        let prefs = move || draft.get().map(|d| d.personal_preferences).unwrap_or_default();
        let greet = move || draft.get().map(|d| d.greet_by_name).unwrap_or(true);
        let occupation = move || draft.get().map(|d| d.occupation.clone()).unwrap_or_default();
        let prefs_hint = t("settings.personal_preferences_hint");
        let edit_name = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.full_name = v;
                }
            });
        };
        let edit_call_me = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.call_me = v;
                }
            });
        };
        let edit_prefs = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.personal_preferences = v;
                }
            });
        };
        let toggle_greet = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.greet_by_name = on;
                }
            });
        };
        let set_occupation = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.occupation = v;
                }
            });
        };

        view! {
            <div class="field">
                <label class="field__label">{ t("settings.name") }</label>
                <input class="input" prop:value=name on:input=edit_name />
            </div>
            <div class="field" style="margin-top:0.75rem;">
                <label class="field__label">{ t("settings.call_me") }</label>
                <input class="input" prop:value=call_me on:input=edit_call_me />
            </div>
            <div class="field" style="margin-top:0.75rem;">
                <label class="field__label">{ t("settings.personal_preferences") }</label>
                <textarea
                    class="input input--area"
                    placeholder=prefs_hint
                    prop:value=prefs
                    on:input=edit_prefs
                ></textarea>
            </div>

            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.profile.greet") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=greet on:change=toggle_greet />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.profile.occupation") }</span>
                </div>
                <select class="input settings-select" on:change=set_occupation>
                    <option value="" prop:selected={move || occupation().is_empty()}>
                        { t("settings.profile.occ.select") }
                    </option>
                    <option value="product" prop:selected={move || occupation() == "product"}>
                        { t("settings.profile.occ.product") }
                    </option>
                    <option value="engineering" prop:selected={move || occupation() == "engineering"}>
                        { t("settings.profile.occ.engineering") }
                    </option>
                    <option value="hr" prop:selected={move || occupation() == "hr"}>
                        { t("settings.profile.occ.hr") }
                    </option>
                    <option value="finance" prop:selected={move || occupation() == "finance"}>
                        { t("settings.profile.occ.finance") }
                    </option>
                    <option value="marketing" prop:selected={move || occupation() == "marketing"}>
                        { t("settings.profile.occ.marketing") }
                    </option>
                    <option value="sales" prop:selected={move || occupation() == "sales"}>
                        { t("settings.profile.occ.sales") }
                    </option>
                    <option value="operations" prop:selected={move || occupation() == "operations"}>
                        { t("settings.profile.occ.operations") }
                    </option>
                    <option value="datascience" prop:selected={move || occupation() == "datascience"}>
                        { t("settings.profile.occ.datascience") }
                    </option>
                    <option value="design" prop:selected={move || occupation() == "design"}>
                        { t("settings.profile.occ.design") }
                    </option>
                    <option value="legal" prop:selected={move || occupation() == "legal"}>
                        { t("settings.profile.occ.legal") }
                    </option>
                    <option value="science" prop:selected={move || occupation() == "science"}>
                        { t("settings.profile.occ.science") }
                    </option>
                    <option value="student" prop:selected={move || occupation() == "student"}>
                        { t("settings.profile.occ.student") }
                    </option>
                    <option value="founder" prop:selected={move || occupation() == "founder"}>
                        { t("settings.profile.occ.founder") }
                    </option>
                    <option value="health" prop:selected={move || occupation() == "health"}>
                        { t("settings.profile.occ.health") }
                    </option>
                    <option value="writer" prop:selected={move || occupation() == "writer"}>
                        { t("settings.profile.occ.writer") }
                    </option>
                    <option value="teacher" prop:selected={move || occupation() == "teacher"}>
                        { t("settings.profile.occ.teacher") }
                    </option>
                    <option value="consultant" prop:selected={move || occupation() == "consultant"}>
                        { t("settings.profile.occ.consultant") }
                    </option>
                    <option value="researcher" prop:selected={move || occupation() == "researcher"}>
                        { t("settings.profile.occ.researcher") }
                    </option>
                    <option value="software" prop:selected={move || occupation() == "software"}>
                        { t("settings.profile.occ.software") }
                    </option>
                    <option value="other" prop:selected={move || occupation() == "other"}>
                        { t("settings.profile.occ.other") }
                    </option>
                </select>
            </div>
        }
        .into_any()
    };

    let usage_body = move || {
        // `stats` is a `Copy` signal, so the body stays `Fn` and re-renders on set.
        let Some(v) = stats.get() else {
            // fetch runs on open; None is only a transient state
            return view! { <></> }.into_any();
        };

        let total_messages: u64 = j_u64(&v, "total_messages");

        if total_messages == 0 {
            return view! {
                <p class="settings-row__desc">{ t("settings.usage.empty") }</p>
            }
            .into_any();
        }

        let total_tokens: u64 = j_u64(&v, "total_tokens");
        let avg_tok_s: f64 = j_f64(&v, "avg_tok_s");
        let avg_latency_ms: f64 = j_f64(&v, "avg_latency_ms");

        let latency_text = if avg_latency_ms >= 1000.0 {
            format!("{:.1} s", avg_latency_ms / 1000.0)
        } else {
            format!("{:.0} ms", avg_latency_ms)
        };

        let card = move |value: String, label: String| -> AnyView {
            view! {
                <div class="usage-card">
                    <div class="usage-card__value">{ value }</div>
                    <div class="usage-card__label">{ label }</div>
                </div>
            }
            .into_any()
        };

        let cards: Vec<AnyView> = vec![
            card(format!("{}", total_messages), t("settings.usage.total_messages")),
            card(format!("{}", total_tokens), t("settings.usage.total_tokens")),
            card(format!("{:.1}", avg_tok_s), t("settings.usage.avg_tok_s")),
            card(latency_text, t("settings.usage.avg_latency")),
        ];

        let model_rows: Vec<AnyView> = v
            .get("models")
            .and_then(|m| m.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|m| {
                        let name = j_str(m, "model").to_string();
                        let messages = j_u64(m, "messages");
                        let tokens = j_u64(m, "tokens");
                        let tok_s = j_f64(m, "avg_tok_s");
                        view! {
                            <div class="usage-model-row">
                                <b>{ name }</b>
                                <span>{ format!("{} · {} tok · {:.1} tok/s", messages, tokens, tok_s) }</span>
                            </div>
                        }
                        .into_any()
                    })
                    .collect::<Vec<AnyView>>()
            })
            .unwrap_or_default();

        // days: ascending by ISO date string, bar width relative to the max
        let mut days: Vec<(String, u64)> = v
            .get("days")
            .and_then(|d| d.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|d| (j_str(d, "day").to_string(), j_u64(d, "messages")))
                    .collect::<Vec<(String, u64)>>()
            })
            .unwrap_or_default();
        days.sort_by(|a, b| a.0.cmp(&b.0));
        // Only show days that actually have activity — a list of 30 zero
        // rows is noise; the empty state is handled by the total_messages==0 branch.
        days.retain(|(_, m)| *m > 0);
        let max_messages = days.iter().map(|(_, m)| *m).max().unwrap_or(0);

        let day_rows: Vec<AnyView> = days
            .into_iter()
            .map(|(day, messages)| {
                let pct = if max_messages == 0 {
                    0.0
                } else {
                    messages as f64 / max_messages as f64 * 100.0
                };
                let width = format!("{:.0}%", pct);
                view! {
                    <div class="usage-day-row">
                        <span class="usage-day">{ day }</span>
                        <div class="usage-bar" style=format!("width:{}", width)></div>
                        <span class="usage-day-val">{ messages }</span>
                    </div>
                }
                .into_any()
            })
            .collect::<Vec<AnyView>>();

        view! {
            <div class="usage-grid">{ cards }</div>
            <div class="settings-section">{ t("settings.usage.models") }</div>
            { model_rows }
            <div class="settings-section">{ t("settings.usage.days") }</div>
            { day_rows }
        }
        .into_any()
    };

    let models_body = move || {
        let each = move || draft.get().map(|d| d.providers).unwrap_or_default();
        view! {
            <div style="display:flex;flex-direction:column;gap:0.75rem;">
                <For each=each key=|p| p.id.clone() let:p>
                    { provider_row(p) }
                </For>
                <div>
                    <button class="btn btn--ghost" on:click=add_provider>
                        { icons::icon("plus") }
                        <span>{ t("settings.add_provider") }</span>
                    </button>
                </div>
            </div>
        }
        .into_any()
    };

    let features_body = move || {
        let wake = move || draft.get().map(|d| d.wake_word_enabled).unwrap_or(false);
        let sensitivity = move || draft.get().map(|d| d.wake_sensitivity).unwrap_or(0.5);
        let tts = move || draft.get().map(|d| d.tts_enabled).unwrap_or(false);
        let tts_voice = move || draft.get().map(|d| d.tts_voice.clone()).unwrap_or_default();
        let hotkey = move || draft.get().map(|d| d.hotkey).unwrap_or_default();
        let artifacts = move || draft.get().map(|d| d.artifacts_enabled).unwrap_or(true);
        let charts = move || draft.get().map(|d| d.charts_enabled).unwrap_or(true);
        let voice_language = move || draft.get().map(|d| d.voice_language.clone()).unwrap_or_default();
        let voice_mode = move || draft.with(|d| d.as_ref().map(|d| d.voice_mode.clone()).unwrap_or_default());
        let idle_timeout = move || draft.with(|d| d.as_ref().map(|d| d.voice_idle_timeout).unwrap_or(30));
        let stt = move || draft.with(|d| d.as_ref().map(|d| d.stt_backend.clone()).unwrap_or_default());
        let whisper_model = move || draft.with(|d| d.as_ref().map(|d| d.whisper_model.clone()).unwrap_or_default());

        // local whisper status, polled while the settings page is open
        let whisper = RwSignal::new(None::<WhisperStatus>);
        let refresh = move || spawn_local(async move {
            match tauri::invoke::<tauri::NoArgs, WhisperStatus>("whisper_status", &tauri::NoArgs {}).await {
                Ok(w) => whisper.set(Some(w)),
                Err(e) => web_sys::console::error_1(&format!("whisper_status: {e}").into()),
            }
        });
        let voices: RwSignal<Vec<String>> = RwSignal::new(Vec::new());
        spawn_local(async move {
            if let Ok(v) = tauri::invoke::<tauri::NoArgs, Vec<String>>("tts_voices", &tauri::NoArgs {}).await {
                voices.set(v);
            }
        });
        let set_tts_voice = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| if let Some(s) = d.as_mut() { s.tts_voice = v; });
        };
        refresh();
        let handle = leptos::prelude::set_interval_with_handle(
            move || if whisper.get_untracked().map(|w| w.installing).unwrap_or(false) { refresh() },
            std::time::Duration::from_millis(600),
        ).ok();
        on_cleanup(move || if let Some(h) = handle { h.clear() });
        let whisper_ready = move || whisper.with(|w| w.as_ref().map(|w| w.binary && w.model && w.model_name == {
            let m = whisper_model(); if m.is_empty() { "base".to_string() } else { m }
        }).unwrap_or(false));
        let whisper_line = move || {
            let Some(w) = whisper.get() else { return String::new() };
            if w.installing {
                let pct = if w.total > 0 { w.done * 100 / w.total } else { 0 };
                let what = if w.stage == "binary" { "whisper.cpp" } else { "Model" };
                format!("{} {what} … {pct} %", t("settings.whisper_downloading"))
            } else if let Some(e) = w.error.clone().filter(|_| w.stage == "error") {
                format!("{}: {e}", t("settings.whisper_failed"))
            } else if whisper_ready() {
                t("settings.whisper_ready")
            } else {
                t("settings.whisper_missing")
            }
        };
        let install_whisper = move |_| {
            let model = { let m = whisper_model(); if m.is_empty() { "base".to_string() } else { m } };
            whisper.update(|w| if let Some(w) = w.as_mut() { w.installing = true; w.done = 0; w.total = 0; });
            spawn_local(async move {
                #[derive(Serialize)]
                struct A { model: String }
                let result = tauri::invoke::<A, serde_json::Value>("whisper_install", &A { model }).await;
                if result.is_err() {
                    whisper.update(|w| if let Some(w) = w.as_mut() { w.installing = false; });
                }
                refresh();
            });
        };
        let voice_speed = move || draft.get().map(|d| d.voice_speed.clone()).unwrap_or_default();
        let hint = t("settings.wake_word_hint");

        // Fetched here (not captured) so the body closure only holds `Copy` state.
        let langs: Vec<(&'static str, &'static str)> = i18n::langs();

        let toggle_artifacts = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.artifacts_enabled = on;
                }
            });
        };
        let toggle_charts = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.charts_enabled = on;
                }
            });
        };
        let toggle_wake = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.wake_word_enabled = on;
                }
            });
        };
        let edit_sensitivity = move |ev| {
            let v: f32 = event_target_value(&ev).parse().unwrap_or(0.5);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.wake_sensitivity = v;
                }
            });
        };
        let toggle_tts = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.tts_enabled = on;
                }
            });
        };
        let edit_hotkey = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.hotkey = v;
                }
            });
        };
        let set_voice_language = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.voice_language = v;
                }
            });
        };
        let set_voice_speed = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.voice_speed = v;
                }
            });
        };

        view! {
            <div class="settings-part" style:display=move || if page.get() == PAGE_VOICE { "none" } else { "contents" }>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.features.artifacts") }</span>
                    <span class="settings-row__desc">{ t("settings.features.artifacts_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=artifacts on:change=toggle_artifacts />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.features.charts") }</span>
                    <span class="settings-row__desc">{ t("settings.features.charts_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=charts on:change=toggle_charts />
                </label>
            </div>
            </div>
            <div class="settings-part" style:display=move || if page.get() == PAGE_VOICE { "contents" } else { "none" }>
            <div class="settings-section">{ t("settings.voice.wake") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.wake_word") }</span>
                    <span class="settings-row__desc">{ hint }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=wake on:change=toggle_wake />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.sensitivity") }</span>
                </div>
                <input type="range" class="settings-range" min="0.0" max="1.0" step="0.05"
                    prop:value=sensitivity on:input=edit_sensitivity />
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.voice_mode") }</span>
                    <span class="settings-row__desc">{ t("settings.voice_mode_desc") }</span>
                </div>
                <select class="input settings-select" on:change=move |ev| set_str(draft, |s, v| s.voice_mode = v, event_target_value(&ev))>
                    <option value="overlay" prop:selected={move || voice_mode() != "conversation"}>{ t("settings.voice_mode.overlay") }</option>
                    <option value="conversation" prop:selected={move || voice_mode() == "conversation"}>{ t("settings.voice_mode.conversation") }</option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.voice_idle") }</span>
                    <span class="settings-row__desc">{ t("settings.voice_idle_desc") }</span>
                </div>
                <input type="number" class="input settings-number" min="0" max="600" step="5"
                    prop:value=move || idle_timeout().to_string()
                    on:change=move |ev| {
                        let v: u32 = event_target_value(&ev).parse().unwrap_or(30);
                        draft.update(|d| if let Some(s) = d.as_mut() { s.voice_idle_timeout = v.min(600); });
                    } />
            </div>
            <div class="settings-section">{ t("settings.voice.recognition") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.stt") }</span>
                    <span class="settings-row__desc">{ t("settings.stt_desc") }</span>
                </div>
                <select class="input settings-select" on:change=move |ev| set_str(draft, |s, v| s.stt_backend = v, event_target_value(&ev))>
                    <option value="local" prop:selected={move || stt() != "provider"}>{ t("settings.stt.local") }</option>
                    <option value="provider" prop:selected={move || stt() == "provider"}>{ t("settings.stt.provider") }</option>
                </select>
            </div>
            <Show when=move || stt() != "provider">
                <div class="settings-row">
                    <div class="settings-row__labels">
                        <span class="settings-row__label">{ t("settings.whisper_model") }</span>
                        <span class="settings-row__desc">{ move || whisper_line() }</span>
                    </div>
                    <div class="settings-inline">
                        <select class="input settings-select" on:change=move |ev| set_str(draft, |s, v| s.whisper_model = v, event_target_value(&ev))>
                            <option value="tiny" prop:selected={move || whisper_model() == "tiny"}>"Tiny · 31 MB"</option>
                            <option value="base" prop:selected={move || whisper_model() == "base" || whisper_model().is_empty()}>"Base · 142 MB"</option>
                            <option value="small" prop:selected={move || whisper_model() == "small"}>"Small · 466 MB"</option>
                        </select>
                        <Show when=move || !whisper_ready()>
                            <button type="button" class="btn btn--primary" prop:disabled=move || whisper.get().map(|w| w.installing).unwrap_or(false) on:click=install_whisper>
                                { t("settings.whisper_install") }
                            </button>
                        </Show>
                    </div>
                </div>
            </Show>
            <div class="settings-section">{ t("settings.voice.output") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.tts") }</span>
                    <span class="settings-row__desc">{ t("settings.tts_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=tts on:change=toggle_tts />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.tts_voice") }</span>
                </div>
                <select class="input settings-select" on:change=set_tts_voice>
                    <option value="" prop:selected={move || tts_voice().is_empty()}>
                        { t("settings.tts_voice_default") }
                    </option>
                    { move || voices.get().into_iter().map(|name| {
                        let val = name.clone();
                        let sel = name.clone();
                        let display = name.clone();
                        view! {
                            <option value={val} prop:selected={move || tts_voice() == sel}>
                                { display }
                            </option>
                        }.into_any()
                    }).collect::<Vec<AnyView>>() }
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.features.voice_language") }</span>
                </div>
                <select class="input settings-select" on:change=set_voice_language>
                    <option value="" prop:selected={move || voice_language().is_empty()}>
                        { t("settings.system_language") }
                    </option>
                    { langs.iter().map(|(code, name)| {
                        let code: &'static str = *code;
                        let name = name.to_string();
                        view! {
                            <option value={code} prop:selected={move || voice_language() == code}>
                                { name }
                            </option>
                        }.into_any()
                    }).collect::<Vec<AnyView>>() }
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.features.voice_speed") }</span>
                </div>
                <select class="input settings-select" on:change=set_voice_speed>
                    <option value="slow" prop:selected={move || voice_speed() == "slow"}>
                        { t("settings.features.speed.slow") }
                    </option>
                    <option value="normal" prop:selected={move || voice_speed() != "slow" && voice_speed() != "fast"}>
                        { t("settings.features.speed.normal") }
                    </option>
                    <option value="fast" prop:selected={move || voice_speed() == "fast"}>
                        { t("settings.features.speed.fast") }
                    </option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.hotkey") }</span>
                </div>
                <input class="input settings-text" prop:value=hotkey on:input=edit_hotkey />
            </div>
            </div>
        }
        .into_any()
    };

    let privacy_body = move || {
        view! {
            <p style="font-size:0.85rem;opacity:0.75;margin:0 0 0.75rem;">{ t("settings.data_hint") }</p>
            <div style="display:flex;gap:0.5rem;flex-wrap:wrap;">
                <button class="btn btn--ghost" on:click=export>
                    { icons::icon("download") }
                    <span>{ t("settings.export") }</span>
                </button>
                <label class="btn btn--ghost" style="cursor:pointer;">
                    <input
                        type="file"
                        accept=".json,application/json"
                        style="display:none;"
                        on:change=import_file
                    />
                    { icons::icon("upload") }
                    <span>{ t("settings.import") }</span>
                </label>
                <button class="btn btn--danger" on:click=delete_all>
                    { icons::icon("trash") }
                    <span>{ t("settings.delete_all") }</span>
                </button>
            </div>
            <p style="font-size:0.78rem;opacity:0.65;margin:0.6rem 0 0;">
                { t("settings.import_confirm") }
            </p>
        }
        .into_any()
    };

    let claude_body = move || {
        let instructions = move || draft.get().map(|d| d.custom_instructions.clone()).unwrap_or_default();
        let mem_search = move || draft.get().map(|d| d.memory_search_chats).unwrap_or(false);
        let mem_from = move || draft.get().map(|d| d.memory_from_chats).unwrap_or(true);
        let mem_sensitive = move || draft.get().map(|d| d.memory_sensitive).unwrap_or(false);

        let edit_instructions = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.custom_instructions = v;
                }
            });
        };
        let toggle_search = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.memory_search_chats = on;
                }
            });
        };
        let toggle_from = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.memory_from_chats = on;
                }
            });
        };
        // saved memories (live from the backend, not part of the draft)
        let memories = RwSignal::new(Vec::<Memory>::new());
        let load_memories = move || spawn_local(async move {
            if let Ok(list) = tauri::invoke::<tauri::NoArgs, Vec<Memory>>("memory_list", &tauri::NoArgs {}).await {
                memories.set(list);
            }
        });
        load_memories();
        let new_memory = RwSignal::new(String::new());
        let add_memory = move || {
            let content = new_memory.get_untracked().trim().to_string();
            if content.is_empty() {
                return;
            }
            let input_backup = new_memory.get_untracked();
            new_memory.set(String::new());
            spawn_local(async move {
                #[derive(Serialize)]
                struct A { content: String }
                let result = tauri::invoke::<A, Option<Memory>>("memory_add", &A { content }).await;
                match result {
                    Ok(Some(_)) => { load_memories(); }
                    _ => { new_memory.set(input_backup); }
                }
            });
        };
        let delete_memory = move |id: String| {
            memories.update(|m| m.retain(|x| x.id != id));
            spawn_local(async move {
                #[derive(Serialize)]
                struct A { id: String }
                let _ = tauri::call("memory_delete", &A { id }).await;
            });
        };
        let clear_memories = move |_| {
            memories.set(Vec::new());
            spawn_local(async move {
                let _ = tauri::call("memory_clear", &tauri::NoArgs {}).await;
            });
        };

        let toggle_sensitive = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.memory_sensitive = on;
                }
            });
        };

        view! {
            <div class="settings-section">{ t("settings.claude.instructions") }</div>
            <p class="settings-row__desc">{ t("settings.claude.instructions_desc") }</p>
            <textarea
                class="input settings-textarea"
                rows="4"
                placeholder=t("settings.claude.instructions_placeholder")
                prop:value=instructions
                on:input=edit_instructions
            ></textarea>

            <div class="settings-section">{ t("settings.claude.memory") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.claude.memory_search") }</span>
                    <span class="settings-row__desc">{ t("settings.claude.memory_search_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=mem_search on:change=toggle_search />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.claude.memory_from") }</span>
                    <span class="settings-row__desc">{ t("settings.claude.memory_from_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=mem_from on:change=toggle_from />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.claude.memory_sensitive") }</span>
                    <span class="settings-row__desc">{ t("settings.claude.memory_sensitive_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=mem_sensitive on:change=toggle_sensitive />
                </label>
            </div>

            <div class="settings-section">{ t("settings.memories") }</div>
            <p class="settings-row__desc">{ t("settings.memories_desc") }</p>
            <div class="memory-add">
                <input
                    class="input"
                    placeholder=t("settings.memories_placeholder")
                    prop:value=move || new_memory.get()
                    on:input=move |ev| new_memory.set(event_target_value(&ev))
                    on:keydown=move |ev: web_sys::KeyboardEvent| if ev.key() == "Enter" { ev.prevent_default(); add_memory(); }
                />
                <button type="button" class="btn" on:click=move |_| add_memory()>{ t("settings.memories_add") }</button>
            </div>
            <ul class="memory-list">
                <For
                    each=move || memories.get()
                    key=|m| m.id.clone()
                    children=move |m| {
                        let id = m.id.clone();
                        let auto = m.source == "chat";
                        view! {
                            <li class="memory-item">
                                <span class="memory-item__text">{m.content.clone()}</span>
                                <Show when=move || auto>
                                    <span class="memory-item__tag">{ t("settings.memories_auto") }</span>
                                </Show>
                                <button type="button" class="memory-item__del" title=t("common.delete")
                                    on:click=move |_| delete_memory(id.clone())>
                                    {icons::icon("x")}
                                </button>
                            </li>
                        }
                    }
                />
            </ul>
            <Show when=move || memories.with(|m| m.is_empty())>
                <p class="memory-empty">{ t("settings.memories_empty") }</p>
            </Show>
            <Show when=move || memories.with(|m| m.len() > 1)>
                <button type="button" class="btn btn--danger memory-clear" on:click=clear_memories>{ t("settings.memories_clear") }</button>
            </Show>
        }
        .into_any()
    };

    let notifications_body = move || {
        let finished = move || draft.get().map(|d| d.notify_finished).unwrap_or(true);
        let flash = move || draft.get().map(|d| d.notify_flash_taskbar).unwrap_or(false);
        let sound = move || draft.get().map(|d| d.notify_sound.clone()).unwrap_or_default();

        let toggle_finished = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.notify_finished = on;
                }
            });
        };
        let toggle_flash = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.notify_flash_taskbar = on;
                }
            });
        };
        let set_sound = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.notify_sound = v;
                }
            });
        };

        view! {
            <div class="settings-section">{ t("settings.notif.section") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.notif.finished") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=finished on:change=toggle_finished />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.notif.flash") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=flash on:change=toggle_flash />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.notif.sound") }</span>
                </div>
                <select class="input settings-select" on:change=set_sound>
                    <option value="system" prop:selected={move || sound() == "system"}>
                        { t("settings.notif.sound.system") }
                    </option>
                    <option value="none" prop:selected={move || sound() == "none"}>
                        { t("settings.notif.sound.none") }
                    </option>
                </select>
            </div>
        }
        .into_any()
    };

    let code_body = move || {
        let font = move || draft.get().map(|d| d.code_font.clone()).unwrap_or_default();
        let font_size = move || draft.get().map(|d| d.code_font_size).unwrap_or(13);
        let theme_light = move || draft.get().map(|d| d.code_theme_light.clone()).unwrap_or_default();
        let theme_dark = move || draft.get().map(|d| d.code_theme_dark.clone()).unwrap_or_default();

        let edit_font = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.code_font = v;
                }
            });
        };
        let set_font_size = move |ev| {
            let v = event_target_value(&ev);
            let parsed: u32 = v.parse::<u32>().unwrap_or(13);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.code_font_size = parsed;
                }
            });
        };
        let set_theme_light = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.code_theme_light = v;
                }
            });
        };
        let set_theme_dark = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.code_theme_dark = v;
                }
            });
        };

        // size options: value == label
        let sizes: &[&str] = &["11", "12", "13", "14", "16", "18", "20"];

        view! {
            <div class="settings-section">{ t("settings.code.section") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.code.font") }</span>
                </div>
                <input class="input settings-input-sm" prop:value=font on:input=edit_font />
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.code.font_size") }</span>
                </div>
                <select class="input settings-select" on:change=set_font_size>
                    { sizes.iter().map(|v| {
                        view! {
                            <option value={*v} prop:selected={move || font_size() == v.parse::<u32>().unwrap_or(13)}>
                                { *v }
                            </option>
                        }
                        .into_any()
                    }).collect::<Vec<AnyView>>() }
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.code.theme_light") }</span>
                </div>
                <select class="input settings-select" on:change=set_theme_light>
                    <option value="" prop:selected={move || theme_light().is_empty()}>
                        { t("settings.code.theme_default") }
                    </option>
                    <option value="base16-ocean.light" prop:selected={move || theme_light() == "base16-ocean.light"}>
                        { "base16-ocean.light" }
                    </option>
                    <option value="Solarized (light)" prop:selected={move || theme_light() == "Solarized (light)"}>
                        { "Solarized (light)" }
                    </option>
                    <option value="InspiredGitHub" prop:selected={move || theme_light() == "InspiredGitHub"}>
                        { "InspiredGitHub" }
                    </option>
                </select>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.code.theme_dark") }</span>
                </div>
                <select class="input settings-select" on:change=set_theme_dark>
                    <option value="" prop:selected={move || theme_dark().is_empty()}>
                        { t("settings.code.theme_default") }
                    </option>
                    <option value="base16-ocean.dark" prop:selected={move || theme_dark() == "base16-ocean.dark"}>
                        { "base16-ocean.dark" }
                    </option>
                    <option value="Solarized (dark)" prop:selected={move || theme_dark() == "Solarized (dark)"}>
                        { "Solarized (dark)" }
                    </option>
                    <option value="Monokai" prop:selected={move || theme_dark() == "Monokai"}>
                        { "Monokai" }
                    </option>
                    <option value="Nord" prop:selected={move || theme_dark() == "Nord"}>
                        { "Nord" }
                    </option>
                </select>
            </div>
        }
        .into_any()
    };

    let desktop_body = move || {
        let version_label = t("settings.desktop.version");
        let startup = move || draft.get().map(|d| d.launch_at_startup).unwrap_or(false);
        let hotkey = move || draft.get().map(|d| d.dictation_hotkey.clone()).unwrap_or_default();
        let tray = move || draft.get().map(|d| d.keep_in_tray).unwrap_or(true);
        let awake = move || draft.get().map(|d| d.keep_awake).unwrap_or(false);
        let protection = move || draft.get().map(|d| d.screen_protection).unwrap_or(false);

        let toggle_startup = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.launch_at_startup = on;
                }
            });
        };
        let edit_hotkey = move |ev| {
            let v = event_target_value(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.dictation_hotkey = v;
                }
            });
        };
        let toggle_tray = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.keep_in_tray = on;
                }
            });
        };
        let toggle_awake = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.keep_awake = on;
                }
            });
        };
        let toggle_protection = move |ev| {
            let on = event_target_checked(&ev);
            draft.update(|d| {
                if let Some(s) = d.as_mut() {
                    s.screen_protection = on;
                }
            });
        };

        view! {
            <div class="settings-section">{ t("settings.nav.desktop") }</div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ version_label }</span>
                </div>
                <span class="settings-row__desc">{ env!("CARGO_PKG_VERSION") }</span>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.desktop.startup") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=startup on:change=toggle_startup />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.desktop.dictation_hotkey") }</span>
                </div>
                <input class="input settings-input-sm" prop:value=hotkey on:input=edit_hotkey />
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.desktop.tray") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=tray on:change=toggle_tray />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.desktop.keep_awake") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=awake on:change=toggle_awake />
                </label>
            </div>
            <div class="settings-row">
                <div class="settings-row__labels">
                    <span class="settings-row__label">{ t("settings.desktop.screen_protection") }</span>
                    <span class="settings-row__desc">{ t("settings.desktop.screen_protection_desc") }</span>
                </div>
                <label class="toggle">
                    <input type="checkbox" class="toggle" prop:checked=protection on:change=toggle_protection />
                </label>
            </div>
        }
        .into_any()
    };

    let save = move |_| {
        if let Some(s) = draft.get() {
            st.save_settings(s);
            open.set(false);
        }
    };

    let body = move || {
        if !open.get() {
            return view! { <></> }.into_any();
        }
        view! {
            <div class="modal__backdrop" on:click=close>
                <div class="modal settings-modal" on:click=move |ev| ev.stop_propagation()>
                    <div class="settings-head">
                        <h2>{ t("settings.title") }</h2>
                        <button
                            class="btn btn--icon"
                            aria-label={ t("settings.close") }
                            on:click=close
                        >
                            { icons::icon("x") }
                        </button>
                    </div>

                    <div class="settings-layout">
                        <nav class="settings-nav">
                            <div class="settings-nav__search">
                                { icons::icon("search") }
                                <input
                                    class="settings-nav__search-input"
                                    type="text"
                                    placeholder=t("settings.nav.search")
                                    on:input=move |ev| query.set(event_target_value(&ev))
                                />
                            </div>
                            <For
                                each=move || {
                                    let q = query.get().to_lowercase();
                                    let visible: Vec<Vec<NavEntry>> = GROUPS
                                        .iter()
                                        .filter(|g| {
                                            g.iter().any(|e| t(e.label_key).to_lowercase().contains(&q))
                                        })
                                        .map(|g| g.to_vec())
                                        .collect();
                                    let visible: Vec<Vec<NavEntry>> = visible
                                        .into_iter()
                                        .filter(|g| !g.is_empty())
                                        .collect();
                                    let last_idx = visible.len().saturating_sub(1);
                                    visible
                                        .into_iter()
                                        .enumerate()
                                        .map(|(idx, g)| (g, idx == last_idx))
                                        .collect::<Vec<(Vec<NavEntry>, bool)>>()
                                }
                                key=|item| item.0.first().map(|e| e.id.clone()).unwrap_or_default()
                                let((group, is_last))
                            >
                                <div class="settings-nav__group">
                                    <div class="settings-nav__label">{ group.first().map(|e| group_label(e.id)).unwrap_or_default() }</div>
                                    <For each=move || group.clone() key=|e| e.id.clone() let:e>
                                        { nav_item(e.id, e.icon, t(e.label_key)) }
                                    </For>
                                </div>
                                { move || if is_last {
                                    view! { <></> }.into_any()
                                } else {
                                    view! { <div class="settings-nav__sep"></div> }.into_any()
                                } }
                            </For>
                        </nav>

                        <div class="settings-content">
                            <div class="settings-content__head">
                                <h3 class="settings-content__title">{ move || nav_label(page.get()) }</h3>
                                <p class="settings-content__desc">{ move || t(&format!("settings.desc.{}", page.get())) }</p>
                            </div>
                            { move || match page.get() {
                                PAGE_PROFILE => if draft.get().is_some() { profile_body() } else { view! { <></> }.into_any() },
                                PAGE_USAGE => usage_body(),
                                PAGE_DISPLAY => if draft.get().is_some() { display_body() } else { view! { <></> }.into_any() },
                                PAGE_FEATURES | PAGE_VOICE => if draft.get().is_some() { features_body() } else { view! { <></> }.into_any() },
                                PAGE_PRIVACY => if draft.get().is_some() { privacy_body() } else { view! { <></> }.into_any() },
                                PAGE_MODELS => if draft.get().is_some() { models_body() } else { view! { <></> }.into_any() },
                                PAGE_CLAUDE => if draft.get().is_some() { claude_body() } else { view! { <></> }.into_any() },
                                PAGE_NOTIFICATIONS => if draft.get().is_some() { notifications_body() } else { view! { <></> }.into_any() },
                                PAGE_CODE => if draft.get().is_some() { code_body() } else { view! { <></> }.into_any() },
                                PAGE_DESKTOP => if draft.get().is_some() { desktop_body() } else { view! { <></> }.into_any() },
                                _ => view! { <></> }.into_any(),
                            } }
                        </div>
                    </div>

                    <div class="settings-foot">
                        <button class="btn btn--ghost" on:click=close>{ t("settings.cancel") }</button>
                        <button class="btn btn--primary" on:click=save>{ t("settings.save") }</button>
                    </div>
                </div>
            </div>
        }
        .into_any()
    };

    view! { { body } }.into_any()
}

#[derive(Clone, Debug, serde::Deserialize)]
struct WhisperStatus {
    binary: bool,
    model: bool,
    model_name: String,
    #[allow(dead_code)]
    running: bool,
    installing: bool,
    stage: String,
    done: u64,
    total: u64,
    error: Option<String>,
}

fn set_str(draft: RwSignal<Option<Settings>>, f: impl Fn(&mut Settings, String), v: String) {
    draft.update(|d| if let Some(s) = d.as_mut() { f(s, v) });
}
