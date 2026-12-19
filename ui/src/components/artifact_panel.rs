use std::cell::RefCell;
use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use nox_shared::*;
use serde::Serialize;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;

use crate::components::code_view::CodeView;
use crate::i18n::t;
use crate::icons::icon;
use crate::markdown;
use crate::state::use_state;

const STORAGE_KEY: &str = "nox.panel.w";
const DEFAULT_WIDTH_VW: f32 = 45.0;
const MIN_WIDTH_VW: f32 = 20.0;
const MAX_WIDTH_VW: f32 = 80.0;

/// Local (module-private) Tauri bridge so this component does not depend on a
/// `crate::tauri` module being present. Same semantics as the shared helper.
mod bridge {
    use serde::de::DeserializeOwned;
    use serde::Serialize;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
        async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
    }

    pub async fn invoke<A: Serialize, R: DeserializeOwned>(cmd: &str, args: &A) -> Result<R, String> {
        let ser = serde_wasm_bindgen::Serializer::json_compatible();
        let js = args.serialize(&ser).unwrap_or(JsValue::NULL);
        match invoke_raw(cmd, js).await {
            Ok(v) => serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string()),
            Err(e) => Err(e.as_string().unwrap_or_else(|| format!("{e:?}"))),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactVersionsArgs {
    id: String,
}

#[derive(Serialize)]
struct SaveArtifactArgs {
    artifact: Artifact,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PanelTab {
    Preview,
    Code,
}

type MouseClosure = wasm_bindgen::closure::Closure<dyn Fn(web_sys::MouseEvent)>;

/// Attach or detach a document level listener held in `cell`.
/// Kept as a free function so no borrow guard outlives the owning locals.
fn with_doc_listener(
    doc: &web_sys::Document,
    evt: &str,
    cell: &Rc<RefCell<Option<MouseClosure>>>,
    remove: bool,
) {
    let borrow = cell.borrow();
    let Some(c) = borrow.as_ref() else { return };
    let f: &js_sys::Function = c.as_ref().unchecked_ref();
    let res = if remove {
        doc.remove_event_listener_with_callback(evt, f)
    } else {
        doc.add_event_listener_with_callback(evt, f)
    };
    let _ = res;
}

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
}

fn load_panel_width() -> f32 {
    local_storage()
        .and_then(|ls| ls.get(STORAGE_KEY).ok().flatten())
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(DEFAULT_WIDTH_VW)
}

fn save_panel_width(vw: f32) {
    if let Some(ls) = local_storage() {
        let _ = ls.set(STORAGE_KEY, &format!("{:.1}", vw));
    }
}

#[component]
pub fn ArtifactPanel() -> impl IntoView {
    let state = use_state();
    let open_artifact = state.open_artifact;

    // Current artifact from state
    let artifact = Signal::derive(move || open_artifact.get());

    // Panel width
    let width_vw = RwSignal::new(load_panel_width());

    // Active tab
    let active_tab = RwSignal::new(PanelTab::Preview);

    // Version state
    let versions = RwSignal::new(Vec::<Artifact>::new());
    let selected_version = RwSignal::new(0u32); // 0 = current/latest

    // Edit mode for markdown/docs
    let edit_mode = RwSignal::new(false);
    let edit_content = RwSignal::new(String::new());

    // Load versions when artifact opens
    let versions_for_effect = open_artifact;
    Effect::new(move |_| {
        let art = versions_for_effect.get();
        if let Some(a) = art {
            let art_id = a.id.clone();
            selected_version.set(a.version);
            edit_mode.set(false);
            edit_content.set(a.content.clone());
            active_tab.set(PanelTab::Preview);
            spawn_local(async move {
                let result = bridge::invoke::<ArtifactVersionsArgs, Vec<Artifact>>(
                    "artifact_versions",
                    &ArtifactVersionsArgs { id: art_id.clone() },
                )
                .await;
                if open_artifact.get_untracked().map(|a| a.id == art_id) == Some(true) {
                    match result {
                        Ok(v) => versions.set(v),
                        Err(e) => {
                            eprintln!("nox: artifact_versions failed: {e}");
                            versions.set(Vec::new());
                        }
                    }
                }
            });
        }
    });

    // Resolve the displayed artifact (may be a specific version)
    let display_artifact = Signal::derive(move || {
        let art = artifact.get()?;
        let ver = selected_version.get();
        if ver == art.version || ver == 0 {
            Some(art)
        } else {
            versions
                .get()
                .into_iter()
                .find(|a| a.version == ver)
                .or(Some(art))
        }
    });

    // --- drag handle resizing ------------------------------------------------
    let dragging = RwSignal::new(false);
    let start_x = RwSignal::new(0i32);

    // Signal driven drag tracking: while `dragging` is true we attach document
    // listeners; the mouseup handler detaches them again.
    Effect::new(move |_| {
        if !dragging.get() {
            return;
        }
        let Some(win) = web_sys::window() else { return };
        let Some(doc) = win.document() else { return };

        let start_w = width_vw.get_untracked();
        let start_x0 = start_x.get_untracked();

        let move_cell: Rc<RefCell<Option<MouseClosure>>> = Rc::new(RefCell::new(None));
        let up_cell: Rc<RefCell<Option<MouseClosure>>> = Rc::new(RefCell::new(None));

        let mc = move_cell.clone();
        let uc = up_cell.clone();

        let move_cb: MouseClosure = wasm_bindgen::closure::Closure::new(
            move |ev: web_sys::MouseEvent| {
                if !dragging.get_untracked() {
                    return;
                }
                let dx = start_x0 - ev.client_x();
                let win_w: f64 = win.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1920.0);
                if win_w <= 0.0 {
                    return;
                }
                let dx_pct = (dx as f32) / (win_w as f32) * 100.0;
                let new_w = (start_w + dx_pct).clamp(MIN_WIDTH_VW, MAX_WIDTH_VW);
                width_vw.set(new_w);
            },
        );

        let up_cb: MouseClosure = wasm_bindgen::closure::Closure::new(move |_| {
            dragging.set(false);
            save_panel_width(width_vw.get_untracked());
            if let Some(d) = web_sys::window().and_then(|w| w.document()) {
                with_doc_listener(&d, "mousemove", &mc, true);
                with_doc_listener(&d, "mouseup", &uc, true);
            }
        });

        *move_cell.borrow_mut() = Some(move_cb);
        *up_cell.borrow_mut() = Some(up_cb);

        with_doc_listener(&doc, "mousemove", &move_cell, false);
        with_doc_listener(&doc, "mouseup", &up_cell, false);
    });

    let on_handle_mousedown = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        start_x.set(ev.client_x());
        dragging.set(true);
    };

    // --- close ---------------------------------------------------------------
    let close = move |_| {
        state.open_artifact.set(None);
    };

    // --- copy ---------------------------------------------------------------
    let copy_content = move |_| {
        if let Some(art) = display_artifact.get_untracked() {
            let content = art.content.clone();
            spawn_local(async move {
                if let Some(win) = web_sys::window() {
                    let _ = win.navigator().clipboard().write_text(&content);
                }
            });
        }
    };

    // --- download -----------------------------------------------------------
    let download_content = move |_| {
        if let Some(art) = display_artifact.get_untracked() {
            let content = art.content.clone();
            let filename = format!("{}.{}", art.id, ext_for_language(&art.language, &art.kind));
            spawn_local(async move {
                if let Some(win) = web_sys::window() {
                    if let Some(doc) = win.document() {
                        let parts = js_sys::Array::new();
                        parts.push(&JsValue::from_str(&content));
                        if let Ok(blob) = web_sys::Blob::new_with_str_sequence(&parts) {
                            let url = web_sys::Url::create_object_url_with_blob(&blob)
                                .unwrap_or_default();
                            if let Ok(anchor) = doc.create_element("a") {
                                let _ = anchor.set_attribute("href", &url);
                                let _ = anchor.set_attribute("download", &filename);
                                // Click without relying on optional web_sys features.
                                if let Ok(click) = js_sys::Reflect::get(
                                    &anchor,
                                    &JsValue::from_str("click"),
                                ) {
                                    if let Some(f) = click.dyn_ref::<js_sys::Function>() {
                                        let _ = f.call0(&anchor);
                                    }
                                }
                                let _ = web_sys::Url::revoke_object_url(&url);
                            }
                        }
                    }
                }
            });
        }
    };

    // --- version change ------------------------------------------------------
    let on_version_change = move |ev: web_sys::Event| {
        let val = event_target_value(&ev);
        if let Some(v) = val.parse::<u32>().ok() {
            selected_version.set(v);
            edit_mode.set(false);
        }
    };

    // --- markdown edit / save ------------------------------------------------
    let toggle_edit = move |_| {
        if let Some(art) = display_artifact.get_untracked() {
            edit_content.set(art.content.clone());
        }
        edit_mode.set(!edit_mode.get_untracked());
    };

    let save_docs = move |_| {
        let content = edit_content.get_untracked();
        let art = open_artifact.get_untracked();
        if let Some(mut a) = art {
            a.content = content;
            a.version = 0; // backend assigns next version
            spawn_local(async move {
                match bridge::invoke::<SaveArtifactArgs, Artifact>(
                    "artifact_save",
                    &SaveArtifactArgs { artifact: a },
                )
                .await
                {
                    Ok(saved) => {
                        state.open_artifact.set(Some(saved.clone()));
                        edit_mode.set(false);
                        // Reload versions
                        let art_id = saved.id.clone();
                        match bridge::invoke::<ArtifactVersionsArgs, Vec<Artifact>>(
                            "artifact_versions",
                            &ArtifactVersionsArgs { id: art_id },
                        )
                        .await
                        {
                            Ok(v) => versions.set(v),
                            Err(_) => {}
                        }
                    }
                    Err(e) => {
                        eprintln!("nox: artifact_save failed: {e}");
                    }
                }
            });
        }
    };

    // --- preview rendering ---------------------------------------------------
    let preview_html = Signal::derive(move || {
        let art = match display_artifact.get() {
            Some(a) => a,
            None => return String::new(),
        };
        match art.kind.as_str() {
            "html" => art.content.clone(),
            "svg" => {
                let csp = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: https:; style-src 'unsafe-inline'; script-src 'unsafe-inline' https://cdn.jsdelivr.net\">";
                format!(
                    "<!DOCTYPE html><html><head>{}</head><body style=\"margin:0;display:flex;justify-content:center;align-items:center;height:100vh;background:transparent\">{}</body></html>",
                    csp,
                    art.content
                )
            }
            "markdown" => {
                let content = if edit_mode.get() {
                    edit_content.get()
                } else {
                    art.content.clone()
                };
                markdown::render(&content)
            }
            "mermaid" => {
                let escaped_content = html_escape(&art.content);
                let csp = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: https:; style-src 'unsafe-inline'; script-src 'unsafe-inline' https://cdn.jsdelivr.net\">";
                format!(
                    r#"<!DOCTYPE html>
<html>
<head>
{csp}
<script src="https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.min.js"></script>
</head>
<body style="margin:0;padding:16px;background:#fff">
<pre class="mermaid">
{escaped_content}
</pre>
<script>mermaid.initialize({{startOnLoad:true,theme:'default'}});</script>
</body>
</html>"#
                )
            }
            _ => String::new(),
        }
    });

    let is_markdown = move || {
        artifact
            .get()
            .map(|a| a.kind == "markdown")
            .unwrap_or(false)
    };

    let is_code = move || {
        artifact
            .get()
            .map(|a| a.kind == "code")
            .unwrap_or(false)
    };

    let is_iframe_kind = move || {
        artifact
            .get()
            .map(|a| a.kind == "html" || a.kind == "svg" || a.kind == "mermaid")
            .unwrap_or(false)
    };

    // Reactive props for the code view (Signals are Copy, so closures and the
    // view can share them freely).
    let code_language: Signal<String> = Signal::derive(move || {
        display_artifact
            .get()
            .map(|a| a.language.clone())
            .unwrap_or_default()
    });
    let code_content: Signal<String> = Signal::derive(move || {
        display_artifact
            .get()
            .map(|a| a.content)
            .unwrap_or_default()
    });

    let panel_style = move || format!("{}.0vw", width_vw.get());

    view! {
        <div
            class="panel"
            style=move || format!("width:{}", panel_style())
        >
            <div
                class="panel__handle"
                on:mousedown=on_handle_mousedown
            />

            <div class="panel__header">
                <span class="panel__title">{move || display_artifact.get().map(|a| a.title).unwrap_or_default()}</span>

                <Show when=move || {
                    let v = versions.get();
                    v.len() > 1
                }>
                    <select
                        class="panel__version-select"
                        prop:value=move || selected_version.get().to_string()
                        on:change=on_version_change
                    >
                        <For
                            each=move || versions.get()
                            key=|a| a.version
                            let:v_art
                        >
                            <option
                                value=move || v_art.version.to_string()
                                selected=move || selected_version.get() == v_art.version
                            >
                                {format!("v{}", v_art.version)}
                            </option>
                        </For>
                    </select>
                </Show>

                <div class="panel__tabs">
                    <button
                        class=move || {
                            let base = "panel__tab";
                            if active_tab.get() == PanelTab::Preview {
                                format!("{base} panel__tab--active")
                            } else {
                                base.to_string()
                            }
                        }
                        on:click=move |_| { active_tab.set(PanelTab::Preview); }
                    >
                        {t("panel.tab.preview")}
                    </button>
                    <button
                        class=move || {
                            let base = "panel__tab";
                            if active_tab.get() == PanelTab::Code {
                                format!("{base} panel__tab--active")
                            } else {
                                base.to_string()
                            }
                        }
                        on:click=move |_| { active_tab.set(PanelTab::Code); }
                    >
                        {t("panel.tab.code")}
                    </button>
                </div>

                <Show when=move || !code_language.get().trim().is_empty()>
                    <span class="code-badge">{move || code_language.get()}</span>
                </Show>

                <Show when=move || is_markdown() && active_tab.get() == PanelTab::Preview>
                    <button
                        class="panel__btn"
                        title={move || if edit_mode.get() { t("panel.edit.discard") } else { t("panel.edit.edit") }}
                        on:click=toggle_edit
                    >
                        {move || if edit_mode.get() { icon("x") } else { icon("edit") }}
                    </button>
                    <Show when=move || edit_mode.get()>
                        <button
                            class="panel__btn panel__btn--save"
                            title={t("panel.edit.save")}
                            on:click=save_docs
                        >
                            {icon("check")}
                        </button>
                    </Show>
                </Show>

                <button
                    class="panel__btn"
                    title={t("panel.copy")}
                    on:click=copy_content
                >
                    {icon("copy")}
                </button>

                <button
                    class="panel__btn"
                    title={t("panel.download")}
                    on:click=download_content
                >
                    {icon("download")}
                </button>

                <button
                    class="panel__btn panel__btn--close"
                    title={t("panel.close")}
                    on:click=close
                >
                    {icon("x")}
                </button>
            </div>

            <div class="panel__body">
                <Show
                    when=move || active_tab.get() == PanelTab::Code
                    fallback=move || view! {
                        <div class="panel__preview">
                            <Show when=move || is_markdown() && edit_mode.get()>
                                <textarea
                                    class="panel__edit-area"
                                    prop:value=move || edit_content.get()
                                    on:input=move |ev| {
                                        edit_content.set(event_target_value(&ev));
                                    }
                                />
                            </Show>
                            <Show when=move || !(is_markdown() && edit_mode.get())>
                                <Show when=move || is_markdown()>
                                    <div
                                        class="panel__markdown"
                                        inner_html=move || preview_html.get()
                                    />
                                </Show>
                                <Show when=move || is_iframe_kind()>
                                    <iframe
                                        class="panel__iframe"
                                        sandbox="allow-scripts"
                                        srcdoc=move || preview_html.get()
                                    />
                                </Show>
                                <Show when=move || is_code()>
                                    <CodeView language=code_language content=code_content />
                                </Show>
                            </Show>
                        </div>
                    }
                >
                    <CodeView language=code_language content=code_content />
                </Show>
            </div>
        </div>
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn ext_for_language(language: &str, kind: &str) -> &'static str {
    match kind {
        "html" => "html",
        "svg" => "svg",
        "markdown" => "md",
        "mermaid" => "mmd",
        "code" => match language.to_lowercase().as_str() {
            "rust" | "rs" => "rs",
            "python" | "py" => "py",
            "javascript" | "js" => "js",
            "typescript" | "ts" => "ts",
            "html" => "html",
            "css" => "css",
            "json" => "json",
            "markdown" | "md" => "md",
            "bash" | "shell" | "sh" => "sh",
            "powershell" | "ps1" => "ps1",
            "java" => "java",
            "c" => "c",
            "c++" | "cpp" => "cpp",
            "go" | "golang" => "go",
            _ => "txt",
        },
        _ => "txt",
    }
}
