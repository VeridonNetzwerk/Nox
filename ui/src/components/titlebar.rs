//! Integrated title bar (frameless window, like the Claude desktop app):
//! sidebar toggle + brand on the left, drag region in the middle and the
//! Windows caption buttons (minimize / maximize / close) on the right.

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::i18n::t;
use crate::icons::icon;
use crate::state::use_state;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "window"], js_name = getCurrentWindow)]
    fn current_window() -> JsValue;
}

/// Call a method on the current Tauri window, returning its promise result.
async fn win_call(method: &str) -> Option<JsValue> {
    let win = current_window();
    let f = js_sys::Reflect::get(&win, &JsValue::from_str(method)).ok()?;
    let f: js_sys::Function = f.dyn_into().ok()?;
    let ret = f.call0(&win).ok()?;
    match ret.dyn_into::<js_sys::Promise>() {
        Ok(p) => wasm_bindgen_futures::JsFuture::from(p).await.ok(),
        Err(v) => Some(v),
    }
}

fn caption(method: &'static str) {
    spawn_local(async move {
        let _ = win_call(method).await;
    });
}

#[component]
pub fn Titlebar() -> impl IntoView {
    let st = use_state();
    let maximized = RwSignal::new(false);

    let refresh = move || {
        spawn_local(async move {
            if let Some(v) = win_call("isMaximized").await {
                let m = v.as_bool().unwrap_or(false);
                if maximized.get_untracked() != m {
                    maximized.set(m);
                }
            }
        });
    };
    refresh();
    // keep the maximize/restore glyph in sync (snap, double-click, Win+Up …)
    let _ = window_event_listener(leptos::ev::resize, move |_| refresh());

    let collapsed = move || st.settings.with(|s| s.as_ref().map(|s| s.sidebar_collapsed).unwrap_or(false));

    view! {
        <header class="titlebar" data-tauri-drag-region>
            <div class="titlebar__left" class:titlebar__left--collapsed=collapsed data-tauri-drag-region>
                <button
                    type="button"
                    class="titlebar__icon-btn"
                    title=move || t("sidebar.collapse")
                    on:click=move |_| st.toggle_sidebar()
                >
                    {icon("sidebar")}
                </button>
                <span class="titlebar__brand" data-tauri-drag-region>
                    <span class="titlebar__logo">{crate::icons::logo_mark()}</span>
                    "Nox"
                </span>
            </div>
            <div class="titlebar__drag" data-tauri-drag-region></div>
            <div class="titlebar__caption">
                <button type="button" class="titlebar__cap" title=move || t("window.minimize") on:click=move |_| caption("minimize")>
                    <svg viewBox="0 0 10 10" width="10" height="10"><path d="M0 5h10" stroke="currentColor" stroke-width="1"/></svg>
                </button>
                <button type="button" class="titlebar__cap" title=move || if maximized.get() { t("window.restore") } else { t("window.maximize") } on:click=move |_| caption("toggleMaximize")>
                    {move || if maximized.get() {
                        view! { <svg viewBox="0 0 10 10" width="10" height="10" fill="none" stroke="currentColor" stroke-width="1"><path d="M2.5 0.5h7v7M0.5 2.5h7v7h-7z"/></svg> }.into_any()
                    } else {
                        view! { <svg viewBox="0 0 10 10" width="10" height="10" fill="none" stroke="currentColor" stroke-width="1"><path d="M0.5 0.5h9v9h-9z"/></svg> }.into_any()
                    }}
                </button>
                <button type="button" class="titlebar__cap titlebar__cap--close" title=move || t("window.close") on:click=move |_| caption("close")>
                    <svg viewBox="0 0 10 10" width="10" height="10"><path d="M0 0l10 10M10 0 0 10" stroke="currentColor" stroke-width="1"/></svg>
                </button>
            </div>
        </header>
    }
}
