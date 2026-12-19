//! Syntax-highlighted code view backed by the `code_highlight` command.
//!
//! The backend returns an HTML fragment that is injected via `inner_html`;
//! until the first result arrives the raw content is shown as plain text.

use leptos::prelude::*;
use leptos::task::spawn_local;

use nox_shared::Theme;

use crate::state;

/// Minimal local Tauri 2 bridge (same pattern as settings.rs: `crate::tauri`
/// is not a module of this crate, so the helper lives next to its consumer).
mod tauri {
    use serde::{de::DeserializeOwned, Serialize};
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
}

/// Whether the OS prefers a dark color scheme.
fn prefers_dark() -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    let Some(mq) = win.match_media("(prefers-color-scheme: dark)").ok().flatten() else {
        return false;
    };
    mq.matches()
}

/// Resolve the dark flag from the configured theme setting.
fn is_dark(theme: Theme) -> bool {
    match theme {
        Theme::Dark => true,
        Theme::Light => false,
        // System follows the OS preference.
        Theme::System => prefers_dark(),
    }
}

#[component]
pub fn CodeView(language: Signal<String>, content: Signal<String>) -> impl IntoView {
    let st = state::use_state();

    // Recomputed whenever the settings signal changes. Settings may still be
    // None while the initial fetch is in flight — fall back to the system
    // theme and backend-default fonts.
    let dark = Signal::derive(move || {
        let theme = st.settings.get().map(|s| s.theme).unwrap_or(Theme::System);
        is_dark(theme)
    });

    // Empty theme name => backend default.
    let theme_name = Signal::derive(move || {
        let dark = dark.get();
        match st.settings.get() {
            Some(s) if dark => s.code_theme_dark,
            Some(s) => s.code_theme_light,
            None => String::new(),
        }
    });

    let container_style = move || {
        let (font, size) = match st.settings.get() {
            Some(s) => (s.code_font.trim().to_string(), s.code_font_size),
            None => (String::new(), 13u32),
        };
        let mut out = String::new();
        if !font.is_empty() {
            out.push_str(&format!("font-family:{font};"));
        }
        out.push_str(&format!("font-size:{size}px;"));
        out
    };

    let html = RwSignal::new(Option::<String>::None);
    let generation = StoredValue::new(0u64);

    Effect::new(move |_| {
        let lang = language.get();
        let body = content.get();
        let theme = theme_name.get();
        let dark = dark.get();

        let gen = {
            let g = generation.get_value();
            generation.set_value(g + 1);
            g + 1
        };

        let args = serde_json::json!({
            "language": lang,
            "code": body,
            "theme": theme,
            "dark": dark,
        });

        spawn_local(async move {
            match tauri::invoke::<serde_json::Value, String>("code_highlight", &args).await {
                Ok(fragment) => {
                    if generation.get_value() == gen {
                        html.set(Some(fragment));
                    }
                }
                Err(e) => {
                    eprintln!("nox: code_highlight failed: {e}");
                    if generation.get_value() == gen {
                        html.set(None);
                    }
                }
            }
        });
    });

    view! {
        <div class="code-view" style=container_style>
            <Show
                when=move || html.get().is_some()
                fallback=move || view! { <pre>{ content.get() }</pre> }
            >
                <div inner_html=move || html.get().unwrap_or_default() />
            </Show>
        </div>
    }
}
