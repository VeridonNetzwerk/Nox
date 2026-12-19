//! Nox UI entrypoint (Leptos 0.8, CSR).
//!
//! Two entry points share the same binary:
//!   * main window  -> `App`
//!   * popup window -> `components::popup::Popup` (transparent, frameless)

mod artifact;
mod components;
mod i18n;
mod icons;
mod markdown;
mod state;
mod tauri;

use leptos::prelude::*;
use nox_shared::Theme;
use state::{AppState, Route};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;

fn main() {
    // Panic hook FIRST. In a release wasm build there is no panic message: the
    // abort shows up only as `RuntimeError: unreachable`. Keep the hook in
    // production too -- it is harmless and invaluable. It only logs; it never
    // catches or swallows the panic, so the default abort behavior still
    // happens naturally.
    install_panic_hook();

    let hash = web_sys::window()
        .and_then(|w| w.location().hash().ok())
        .unwrap_or_default();

    // Every reactive node (RwSignal, Memo, ...) must be created INSIDE a
    // reactive owner/scope. `AppState::new()` builds RwSignals, so it must run
    // inside `mount_to_body()`'s scope -- creating them in `main()` before the
    // mount runtime exists aborts inside the wasm start function, which is
    // exactly the blank-white window (`document.body` empty).
    if hash == "#/popup" {
        mount_to_body(move || {
            let app = start_app();
            provide_context(app);
            view! { <components::popup::Popup/> }
        });
    } else {
        let route = parse_hash(&hash);
        mount_to_body(move || {
            let app = start_app();
            provide_context(app);
            if route != Route::Home && app.route.get_untracked() != route {
                app.route.set(route);
            }
            view! { <App/> }
        });
    }
}

/// Build the reactive state and wire the whole-app-lifetime listeners.
/// Must be called inside a reactive scope (i.e. from within `mount_to_body`).
fn start_app() -> AppState {
    let app = AppState::new();
    app.init();

    // ---- listeners that live for the whole app lifetime -------------------
    register_theme_listener(app);
    register_hash_listener(app);
    register_keyboard_listener(app);

    app
}

// ---------------------------------------------------------------------------
// diagnostics
// ---------------------------------------------------------------------------

/// Log the panic message + location to the WebView console. Never catches the
/// panic.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info: &std::panic::PanicHookInfo<'_>| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".to_string());
        let msg = panic_message(info);
        let href = web_sys::window()
            .and_then(|w| w.location().href().ok())
            .unwrap_or_default();
        let frag = web_sys::window()
            .and_then(|w| w.location().hash().ok())
            .unwrap_or_default();
        let line = format!(
            "nox-ui panicked at {loc}: {msg} [href={href} hash={frag}]",
            msg = msg,
            loc = loc,
            href = href,
            frag = frag
        );
        web_sys::console::error_1(&JsValue::from_str(&line));
    }));
}

/// Extract whatever the panic payload carries (`&str` for constant messages,
/// `String` for formatted ones).
fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    if let Some(s) = payload.downcast_ref::<&str>() {
        return (*s).to_string();
    }
    if let Some(s) = payload.downcast_ref::<String>() {
        return s.clone();
    }
    "<no panic message>".to_string()
}

#[component]
pub fn App() -> impl IntoView {
    let state = state::use_state();

    let collapsed = Memo::new(move |_| {
        state
            .settings
            .get()
            .map(|s| s.sidebar_collapsed)
            .unwrap_or(false)
    });

    // Route -> main area.
    //
    // The route is read through a `Memo` (a `Memo` does not propagate when its
    // value is `PartialEq`-equal to the previous one). Without it, any
    // `route.set(...)` -- even with an identical `Route::Chat(id)` -- wakes the
    // main-area scope, which rebuilds `<ChatView/>`; `ChatView`'s mount effect
    // then re-opens the conversation, re-setting the route, and so on forever.
    // `write_hash` also moves into the memo, so the hash is written exactly once
    // per real route change instead of on every re-render.
    let route = Memo::new(move |_| {
        let route = state.route.get();
        write_hash(&route);
        route
    });

    // Show the native window only once settings (theme!) are loaded and the
    // first frame with them is painted: no white/black flash at startup.
    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        if state.settings.with(|s| s.is_none()) {
            return false;
        }
        let cb = Closure::once_into_js(move || {
            let cb2 = Closure::once_into_js(move || state.signal_ready());
            if let Some(w) = web_sys::window() {
                let _ = w.request_animation_frame(cb2.unchecked_ref());
            }
        });
        if let Some(w) = web_sys::window() {
            let _ = w.request_animation_frame(cb.unchecked_ref());
        }
        true
    });

    view! {
        <div class="shell">
        <components::titlebar::Titlebar/>
        <div class="app" class:sidebar-collapsed=collapsed>
            <components::sidebar::Sidebar/>
            <main class="app__main">
                {move || {
                    let route = route.get();
                    match route {
                        Route::Home => view! { <components::home::Home/> }.into_any(),
                        Route::Chat(id) => view! { <components::chat::ChatView id=id.clone()/> }.into_any(),
                        Route::Projects => view! { <components::projects::Projects/> }.into_any(),
                        Route::Project(id) => view! { <components::projects::ProjectDetail id=id.clone()/> }.into_any(),
                        Route::Artifacts => view! { <components::artifacts_page::ArtifactsPage/> }.into_any(),
                        Route::Code => view! { <components::code_mode::CodeHome/> }.into_any(),
                        Route::CodeSession(id) => view! { <components::code_mode::CodeSessionView id=id.clone()/> }.into_any(),
                    }
                }}
            </main>
            {move || {
                // re-apply the theme whenever the settings change
                apply_theme(state.settings.get().map(|s| s.theme));
                if let Some(s) = state.settings.get() {
                    apply_appearance(&s);
                }
                ""
            }}
            <Show when=move || state.open_artifact.get().is_some()>
                <components::artifact_panel::ArtifactPanel/>
            </Show>
            <Show when=move || state.settings_open.get()>
                <components::settings::SettingsModal/>
            </Show>
        </div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// listeners (registered once, inside the mount scope)
// ---------------------------------------------------------------------------

/// `match_media` returns a `Result<Option<..>, JsValue>` on some `web_sys`
/// versions; normalise it to a plain `Option` here.
fn match_media(query: &str) -> Option<web_sys::MediaQueryList> {
    web_sys::window()
        .and_then(|w| w.match_media(query).ok())
        .flatten()
}

/// Re-apply when the OS colour scheme flips while theme = System.
fn register_theme_listener(app: AppState) {
    let Some(mql) = match_media("(prefers-color-scheme: dark)") else { return };
    let st = app;
    let cb = Closure::<dyn Fn(web_sys::Event)>::new(move |_| {
        let theme = st.settings.get_untracked().map(|s| s.theme);
        apply_theme(theme);
    });
    let _ = mql.add_event_listener_with_callback(
        "change",
        cb.as_ref().unchecked_ref::<js_sys::Function>(),
    );
    cb.forget(); // listener lives for the whole app lifetime
}

/// Follow back/forward navigation via `location.hash`.
fn register_hash_listener(app: AppState) {
    let Some(win) = web_sys::window() else { return };
    let st = app;
    let cb = Closure::<dyn Fn(web_sys::Event)>::new(move |_| {
        let hash = web_sys::window()
            .map(|w| w.location().hash().unwrap_or_default())
            .unwrap_or_default();
        let next = parse_hash(&hash);
        // Never re-set an identical route: that would rebuild the current view
        // (and re-run `ChatView`'s open effect).
        if st.route.get_untracked() == next {
            return;
        }
        st.route.set(next);
    });
    let _ = win.add_event_listener_with_callback(
        "hashchange",
        cb.as_ref().unchecked_ref::<js_sys::Function>(),
    );
    cb.forget();
}

/// Ctrl-based shortcuts: Ctrl+K (search), Ctrl+B (sidebar), Ctrl+O (new chat).
fn register_keyboard_listener(app: AppState) {
    let Some(win) = web_sys::window() else { return };
    let st = app;
    let cb = Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(move |ev: web_sys::KeyboardEvent| {
        // Escape closes the settings dialog (like Claude)
        if ev.key() == "Escape" && st.settings_open.get_untracked() {
            st.settings_open.set(false);
            return;
        }
        if ev.key() == "," && ev.ctrl_key() {
            ev.prevent_default();
            st.settings_open.set(true);
            return;
        }
        if !ev.ctrl_key() || ev.alt_key() || ev.meta_key() {
            return;
        }
        match ev.key().as_str() {
            "k" => {
                ev.prevent_default();
                if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                    if let Some(el) = doc.get_element_by_id("search-input") {
                        if let Ok(input) = el.dyn_into::<web_sys::HtmlElement>() {
                            let _ = input.focus();
                        }
                    }
                }
            }
            "b" => {
                ev.prevent_default();
                st.toggle_sidebar();
            }
            "o" => {
                if ev.shift_key() {
                    ev.prevent_default();
                    st.new_chat(None);
                }
            }
            _ => {}
        }
    });
    let _ = win.add_event_listener_with_callback(
        "keydown",
        cb.as_ref().unchecked_ref::<js_sys::Function>(),
    );
    cb.forget();
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn prefers_dark() -> bool {
    match match_media("(prefers-color-scheme: dark)") {
        Some(mql) => mql.matches(),
        None => false,
    }
}

fn apply_theme(theme: Option<Theme>) {
    let dark = match theme {
        Some(Theme::Dark) => true,
        Some(Theme::Light) => false,
        _ => prefers_dark(),
    };
    let Some(html) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    let list = html.class_list();
    if dark {
        let _ = list.remove_1("theme-light");
        let _ = list.add_1("theme-dark");
    } else {
        let _ = list.remove_1("theme-dark");
        let _ = list.add_1("theme-light");
    }
}

fn apply_appearance(s: &nox_shared::Settings) {
    let Some(html) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    let list = html.class_list();
    for cls in &[
        "font-system", "font-dyslexic", "font-atkinson",
        "resp-sans", "width-narrow", "width-medium", "width-wide",
        "motion-reduce", "contrast-high",
    ] {
        let _ = list.remove_1(cls);
    }
    match s.ui_font.as_str() {
        "system" => { let _ = list.add_1("font-system"); }
        "opendyslexic" => { let _ = list.add_1("font-dyslexic"); }
        "atkinson" => { let _ = list.add_1("font-atkinson"); }
        _ => {}
    }
    if s.response_font == "sans" {
        let _ = list.add_1("resp-sans");
    }
    match s.transcript_width.as_str() {
        "narrow" => { let _ = list.add_1("width-narrow"); }
        "medium" => { let _ = list.add_1("width-medium"); }
        "wide" => { let _ = list.add_1("width-wide"); }
        _ => {}
    }
    if s.motion == "reduce" {
        let _ = list.add_1("motion-reduce");
    }
    if s.contrast == "high" {
        let _ = list.add_1("contrast-high");
    }
    if s.zoom == 0 || s.zoom == 100 {
        let _ = html.dyn_ref::<web_sys::HtmlElement>().map(|e| e.style().remove_property("zoom"));
    } else {
        let _ = html.dyn_ref::<web_sys::HtmlElement>()
            .map(|e| e.style().set_property("zoom", &format!("{}%", s.zoom)));
    }
}

fn parse_hash(hash: &str) -> Route {
    let h = hash.trim_start_matches('#');
    let h = h.trim_start_matches('/');
    if h.is_empty() {
        return Route::Home;
    }
    if let Some(rest) = h.strip_prefix("chat/") {
        return if rest.is_empty() {
            Route::Home
        } else {
            Route::Chat(rest.to_string())
        };
    }
    if let Some(rest) = h.strip_prefix("code/") {
        if !rest.is_empty() {
            return Route::CodeSession(rest.to_string());
        }
    }
    match h {
        "code" => Route::Code,
        "projects" => Route::Projects,
        "artifacts" => Route::Artifacts,
        "home" => Route::Home,
        _ => Route::Home,
    }
}

fn write_hash(route: &Route) {
    let Some(win) = web_sys::window() else { return };
    let hash = match route {
        Route::Home => "#/".to_string(),
        Route::Chat(id) => format!("#/chat/{id}"),
        Route::Projects => "#/projects".to_string(),
        Route::Project(id) => format!("#/project/{id}"),
        Route::Artifacts => "#/artifacts".to_string(),
        Route::Code => "#/code".to_string(),
        Route::CodeSession(id) => format!("#/code/{id}"),
    };
    // avoid a redundant `set_hash` (and the resulting hashchange round-trip) on
    // every reactive re-render
    if win.location().hash().unwrap_or_default() == hash {
        return;
    }
    let _ = win.location().set_hash(&hash);
}

#[allow(dead_code)]
fn is_html_element(el: &web_sys::Element) -> bool {
    el.dyn_ref::<web_sys::HtmlElement>().is_some()
}
