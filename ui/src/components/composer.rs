use leptos::prelude::*;
use nox_shared::*;
use wasm_bindgen::{JsCast, closure::Closure};

use crate::i18n::t;
use crate::icons::icon;
use crate::state::use_state;

const FILE_INPUT_ID: &str = "nox-composer-file-input";

/// Grouped models for the dropdown display.
#[derive(Clone)]
struct ModelGroup {
    provider_name: String,
    models: Vec<ModelInfo>,
}

fn group_models(models: &[ModelInfo], settings: &Option<Settings>) -> Vec<ModelGroup> {
    let mut groups: Vec<ModelGroup> = Vec::new();
    for m in models {
        let provider_name = settings
            .as_ref()
            .and_then(|s| s.providers.iter().find(|p| p.id == m.provider_id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| m.provider_id.clone());

        if let Some(g) = groups.iter_mut().find(|g| g.provider_name == provider_name) {
            g.models.push(m.clone());
        } else {
            groups.push(ModelGroup {
                provider_name,
                models: vec![m.clone()],
            });
        }
    }
    groups
}

/// Fully-qualified style setter (avoids clashing with `ElementExt::style`).
fn set_style_prop(el: &web_sys::HtmlTextAreaElement, prop: &str, value: &str) {
    let _ = web_sys::HtmlElement::style(el).set_property(prop, value);
}

/// Autosize a textarea: start from `auto`, then clamp to 40vh.
fn autosize_element(el: &web_sys::HtmlTextAreaElement) {
    set_style_prop(el, "height", "auto");
    let scroll = el.scroll_height();
    if let Some(win) = web_sys::window() {
        let vh = win.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(800.0);
        let max_px = (vh * 0.4) as i32;
        let clamped = scroll.min(max_px);
        set_style_prop(el, "height", &format!("{}px", clamped));
    }
}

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

#[component]
pub fn Composer() -> impl IntoView {
    let state = use_state();

    let text = RwSignal::new(String::new());

    // ---- dictation (push-to-talk, transcribed locally or by the provider)
    let dictating = RwSignal::new(false);
    let transcribing = RwSignal::new(false);
    let toggle_dictation = move || {
        if transcribing.get_untracked() {
            return;
        }
        if !dictating.get_untracked() {
            leptos::task::spawn_local(async move {
                match crate::tauri::call("dictation_start", &serde_json::json!({})).await {
                    Ok(()) => dictating.set(true),
                    Err(e) => web_sys::console::error_1(&format!("dictation_start: {e}").into()),
                }
            });
        } else {
            dictating.set(false);
            transcribing.set(true);
            leptos::task::spawn_local(async move {
                let res = crate::tauri::invoke::<_, String>("dictation_stop", &serde_json::json!({})).await;
                transcribing.set(false);
                match res {
                    Ok(t) if !t.trim().is_empty() => {
                        text.update(|cur| {
                            if !cur.is_empty() && !cur.ends_with(char::is_whitespace) {
                                cur.push(' ');
                            }
                            cur.push_str(t.trim());
                        });
                        if let Some(el) = web_sys::window()
                            .and_then(|w| w.document())
                            .and_then(|d| d.query_selector(".composer__input").ok().flatten())
                            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
                        {
                            let _ = el.focus();
                        }
                    }
                    Ok(_) => {}
                    Err(e) => web_sys::console::error_1(&format!("dictation_stop: {e}").into()),
                }
            });
        }
    };
    crate::tauri::listen::<serde_json::Value>("dictation://toggle", move |_| toggle_dictation());
    let attachments: RwSignal<Vec<Attachment>> = RwSignal::new(Vec::new());

    // IME composition guard
    let composing = RwSignal::new(false);

    // Dropdown open state
    let style_open = RwSignal::new(false);
    let model_open = RwSignal::new(false);

    let style = state.style;
    let thinking = state.extended_thinking;
    let streaming = state.streaming;
    let selected_model = state.selected_model;

    // --- send ----------------------------------------------------------------
    let send_now = move || {
        if streaming.get_untracked().is_some() {
            return;
        }
        let content = text.get_untracked();
        let atts = attachments.get_untracked();
        if content.trim().is_empty() && atts.is_empty() {
            return;
        }
        text.set(String::new());
        attachments.set(Vec::new());
        // reset the textarea via the DOM (no node ref needed)
        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            if let Ok(Some(node)) = doc.query_selector(".composer__input") {
                if let Ok(el) = node.dyn_into::<web_sys::HtmlTextAreaElement>() {
                    el.set_value("");
                    set_style_prop(&el, "height", "auto");
                }
            }
        }
        state.send(content, atts);
    };

    let do_send = move |_| {
        send_now();
    };

    let do_stop = move |_| {
        state.stop();
    };

    let is_streaming = move || streaming.get().is_some();

    // --- file attachment helpers ---------------------------------------------
    let add_file = move |file: web_sys::File| {
        let attachments = attachments;
        let is_image = file.type_().starts_with("image/");
        let name = file.name();
        let mime = file.type_();
        let size = file.size() as u64;

        let reader = match web_sys::FileReader::new() {
            Ok(r) => std::rc::Rc::new(r),
            Err(_) => return,
        };

        let reader_for_load = reader.clone();
        let on_load = Closure::wrap(Box::new(move |_ev: web_sys::Event| {
            let data = reader_for_load
                .result()
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            let mime_final = if mime.is_empty() && !is_image {
                "text/plain".to_string()
            } else {
                mime.clone()
            };
            let att = Attachment {
                name: name.clone(),
                mime: mime_final,
                size,
                data,
            };
            attachments.update(|v| v.push(att));
        }) as Box<dyn FnMut(web_sys::Event)>);
        reader.set_onload(Some(on_load.as_ref().unchecked_ref()));
        on_load.forget();

        let on_error = Closure::wrap(Box::new(move |_ev: web_sys::Event| {}) as Box<dyn FnMut(web_sys::Event)>);
        reader.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        on_error.forget();

        let method = if is_image { "readAsDataURL" } else { "readAsText" };
        let _ = call_reader_method(&reader, &file, method);
    };

    let handle_file_input = move |ev: web_sys::Event| {
        let input = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok());
        if let Some(ref input) = input {
            if let Some(files) = input.files() {
                for i in 0..files.length() {
                    if let Some(file) = files.item(i) {
                        add_file(file);
                    }
                }
            }
            let _ = input.set_value("");
        }
    };

    // --- paste images --------------------------------------------------------
    let handle_paste = move |ev: web_sys::ClipboardEvent| {
        if let Some(dt) = ev.clipboard_data() {
            if let Some(files) = dt.files() {
                for i in 0..files.length() {
                    if let Some(file) = files.item(i) {
                        add_file(file);
                    }
                }
            }
        }
    };

    // --- drag & drop ---------------------------------------------------------
    let drag_over = move |ev: web_sys::DragEvent| {
        ev.prevent_default();
    };

    let handle_drop = move |ev: web_sys::DragEvent| {
        ev.prevent_default();
        ev.stop_propagation();
        if let Some(dt) = ev.data_transfer() {
            if let Some(files) = dt.files() {
                for i in 0..files.length() {
                    if let Some(file) = files.item(i) {
                        add_file(file);
                    }
                }
            }
        }
    };

    // --- key handler ---------------------------------------------------------
    let handle_keydown = move |ev: web_sys::KeyboardEvent| {
        if ev.key().as_str() == "Enter" && !ev.shift_key() && !composing.get_untracked() {
            ev.prevent_default();
            send_now();
        }
    };

    // --- style labels --------------------------------------------------------
    let style_label = move || match style.get() {
        ResponseStyle::Normal => t("composer.style.normal"),
        ResponseStyle::Concise => t("composer.style.concise"),
        ResponseStyle::Explanatory => t("composer.style.explanatory"),
        ResponseStyle::Formal => t("composer.style.formal"),
    };

    let set_style = move |s: ResponseStyle| {
        style.set(s);
        style_open.set(false);
    };

    // --- model picker --------------------------------------------------------
    let model_groups = Signal::derive(move || {
        let models = state.models.get();
        let settings = state.settings.get();
        group_models(&models, &settings)
    });

    let current_model_name = move || {
        selected_model
            .get()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| t("composer.model.select"))
    };

    let select_model = move |model: ModelInfo| {
        selected_model.set(Some(model));
        model_open.set(false);
    };

    let send_disabled = move || {
        let t_val = text.get();
        let a = attachments.get();
        t_val.trim().is_empty() && a.is_empty()
    };

    view! {
        <div
            class="composer"
            on:dragover=drag_over
            on:drop=handle_drop
        >
            <Show when=move || { !attachments.get().is_empty() }>
                <div class="composer__chips">
                    <For
                        each=move || attachments.get()
                        key=|att| att.name.clone()
                        let:att
                    >
                        <div class="chip">
                            {if att.mime.starts_with("image/") {
                                view! {
                                    <img class="chip__thumb" src=att.data.clone() alt=att.name.clone() />
                                }.into_any()
                            } else {
                                view! {
                                    <span class="chip__label">{att.name.clone()}</span>
                                }.into_any()
                            }}
                            <button
                                class="chip__remove"
                                title={t("composer.attachment.remove")}
                                on:click={
                                    let name = att.name.clone();
                                    move |_| {
                                        attachments.update(|v| {
                                            if let Some(pos) = v.iter().position(|a| a.name == name) {
                                                v.remove(pos);
                                            }
                                        });
                                    }
                                }
                            >
                                {icon("x")}
                            </button>
                        </div>
                    </For>
                </div>
            </Show>

            <textarea
                class="composer__input"
                rows="1"
                placeholder={t("composer.placeholder")}
                prop:value=move || text.get()
                on:input=move |ev| {
                    text.set(event_target_value(&ev));
                    if let Some(el) = ev
                        .target()
                        .and_then(|t| t.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
                    {
                        autosize_element(&el);
                    }
                }
                on:keydown=handle_keydown
                on:paste=handle_paste
                on:compositionstart=move |_| { composing.set(true); }
                on:compositionend=move |_| { composing.set(false); }
            />

            <input
                id=FILE_INPUT_ID
                type="file"
                multiple
                style="display:none"
                on:change=handle_file_input
            />

            <div class="composer__bar">
                <label
                    class="composer__btn"
                    for=FILE_INPUT_ID
                    title={t("composer.attach")}
                >
                    {icon("paperclip")}
                </label>

                <div class="composer__dropdown">
                    <button
                        class="composer__btn composer__btn--style"
                        title={t("composer.style.title")}
                        on:click=move |_| { style_open.update(|v| *v = !*v); model_open.set(false); }
                    >
                        <span>{move || style_label()}</span>
                        {icon("chevron-down")}
                    </button>
                    <Show when=move || style_open.get()>
                        <div class="menu-backdrop" on:click=move |_| style_open.set(false)></div>
                        <div class="dropdown">
                            <button
                                class="dropdown__item"
                                on:click=move |_| { set_style(ResponseStyle::Normal); }
                            >
                                {t("composer.style.normal")}
                            </button>
                            <button
                                class="dropdown__item"
                                on:click=move |_| { set_style(ResponseStyle::Concise); }
                            >
                                {t("composer.style.concise")}
                            </button>
                            <button
                                class="dropdown__item"
                                on:click=move |_| { set_style(ResponseStyle::Explanatory); }
                            >
                                {t("composer.style.explanatory")}
                            </button>
                            <button
                                class="dropdown__item"
                                on:click=move |_| { set_style(ResponseStyle::Formal); }
                            >
                                {t("composer.style.formal")}
                            </button>
                        </div>
                    </Show>
                </div>

                <button
                    class={move || {
                        let base = "composer__btn composer__btn--thinking";
                        if thinking.get() {
                            format!("{base} composer__btn--active")
                        } else {
                            base.to_string()
                        }
                    }}
                    title={t("composer.thinking")}
                    on:click=move |_| { thinking.update(|v| *v = !*v); }
                >
                    {icon("thinking")}
                </button>

                <span class="composer__spacer" />

                <div class="composer__dropdown">
                    <button
                        class="composer__btn composer__btn--model"
                        title={t("composer.model.title")}
                        on:click=move |_| { model_open.update(|v| *v = !*v); style_open.set(false); }
                    >
                        <span class="composer__model-name">{move || current_model_name()}</span>
                        {icon("chevron-down")}
                    </button>
                    <Show when=move || model_open.get()>
                        <div class="menu-backdrop" on:click=move |_| model_open.set(false)></div>
                        <div class="dropdown dropdown--right">
                            <For
                                each=move || model_groups.get()
                                key=|g| g.provider_name.clone()
                                let:group
                            >
                                <div class="dropdown__group">
                                    <div class="dropdown__group-label">{group.provider_name.clone()}</div>
                                    <For
                                        each=move || group.models.clone()
                                        key=|m| m.id.clone()
                                        let:model
                                    >
                                        <button
                                            class="dropdown__item"
                                            on:click={
                                                move |_| { select_model(model.clone()); }
                                            }
                                        >
                                            {model.name.clone()}
                                        </button>
                                    </For>
                                </div>
                            </For>
                        </div>
                    </Show>
                </div>

                <button
                    type="button"
                    class=move || if dictating.get() { "composer__btn composer__mic composer__mic--on" } else { "composer__btn composer__mic" }
                    title=move || if dictating.get() { t("composer.dictate_stop") } else { t("composer.dictate") }
                    disabled=move || transcribing.get()
                    on:click=move |_| toggle_dictation()
                >
                    {move || if transcribing.get() { view! { <span class="tool-spinner"></span> }.into_any() } else { icon("mic").into_any() }}
                </button>

                <Show
                    when=move || is_streaming()
                    fallback=move || view! {
                        <button
                            class="composer__btn composer__btn--send"
                            title={t("composer.send")}
                            disabled=move || send_disabled()
                            on:click=do_send
                        >
                            {icon("send")}
                        </button>
                    }
                >
                    <button
                        class="composer__btn composer__btn--stop"
                        title={t("composer.stop")}
                        on:click=do_stop
                    >
                        {icon("stop")}
                    </button>
                </Show>
            </div>
        </div>
    }
}
