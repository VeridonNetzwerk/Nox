use leptos::prelude::*;
use nox_shared::*;

use leptos::task::spawn_local;
use wasm_bindgen::JsCast;
use serde::{Deserialize, Serialize};

use crate::i18n::t;
use crate::icons::icon;
use crate::state::{use_state, Route};
use crate::components::composer::Composer;
use crate::components::message::MessageView;


/// Local equivalent of `crate::tauri::call` (the crate does not expose a
/// `tauri` module), implemented directly against the global Tauri bridge.
mod tauri_bridge {
    use serde::Serialize;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
        async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
    }

    /// Fire-and-forget invoke for commands returning `()`.
    pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
        let value = args
            .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
            .unwrap_or(JsValue::NULL);
        match invoke_raw(cmd, value).await {
            Ok(_) => Ok(()),
            Err(e) => Err(e.as_string().unwrap_or_else(|| format!("{e:?}"))),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateMetaArgs {
    meta: ConversationMeta,
}

/// Display title for the chat header: empty or the backend placeholder
/// (`DEFAULT_TITLE`, covering old DB rows and fresh chats) renders localized,
/// generated titles and user renames are shown verbatim.
fn display_title(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() || trimmed == DEFAULT_TITLE {
        t("sidebar.new_chat")
    } else {
        trimmed.to_string()
    }
}

fn scroll_el() -> Option<web_sys::HtmlDivElement> {
    let doc = web_sys::window()?.document()?;
    doc.get_element_by_id("chat-messages")?
        .dyn_into::<web_sys::HtmlDivElement>()
        .ok()
}

#[component]
pub fn ChatView(id: String) -> impl IntoView {
    let state = use_state();

    // Open the conversation for this route -- but only if it is not already the
    // active one. Every read here is *untracked* so the effect runs once per
    // mount: the previous version re-ran whenever `current`/`route` changed and
    // `open_chat` re-set the route, which re-mounted this very component, i.e.
    // an infinite mount -> load -> route -> re-mount cycle (continuous DOM
    // mutations, Composer value reset to "", disabled Send button).
    {
        let state = state;
        let id = id.clone();
        Effect::new(move |_| {
            let target = Route::Chat(id.clone());
            if state.is_open_chat(&id) && state.route.get_untracked() == target {
                return;
            }
            state.open_chat(id.clone());
        });
    }

    // Inline title editing
    let editing_title = RwSignal::new(false);
    let title_draft = RwSignal::new(String::new());

    // Memo: only notifies when the message list really changed (not per token).
    let messages = Memo::new(move |_| {
        state
            .current
            .with(|c| c.as_ref().map(|c| c.messages.clone()))
            .unwrap_or_default()
    });

    // Raw title as stored (placeholder included) -- used as the rename draft.
    let title = Memo::new(move |_| {
        state
            .current
            .with(|c| c.as_ref().map(|c| c.meta.title.clone()))
            .unwrap_or_default()
    });

    // Localized title as shown in the header.
    let title_display = Signal::derive(move || display_title(&title.get()));

    let starred = Memo::new(move |_| {
        state
            .current
            .with(|c| c.as_ref().map(|c| c.meta.starred))
            .unwrap_or(false)
    });

    let streaming = state.streaming;

    // --- scroll management ---------------------------------------------------
    let near_bottom = RwSignal::new(true);
    let show_scroll_btn = RwSignal::new(false);
    let was_near_bottom = RwSignal::new(true);

    // Stick to the bottom while new content arrives, unless the user scrolled up.
    Effect::new(move |_| {
        messages.track();
        state.stream_text.track();
        state.stream_reasoning.track();
        if near_bottom.get_untracked() {
            if let Some(el) = scroll_el() {
                el.set_scroll_top(el.scroll_height());
            }
        }
    });
    let _ = was_near_bottom;

    // Long chats: render only the newest messages ("show earlier" loads more).
    const PAGE: usize = 60;
    let shown = RwSignal::new(PAGE);
    let virtualize = move || state.settings.with(|s| s.as_ref().map(|s| s.virtualize_chats).unwrap_or(true));
    let conv_id = Memo::new(move |_| state.current.with(|c| c.as_ref().map(|c| c.meta.id.clone())));
    Effect::new(move |_| {
        conv_id.track();
        shown.set(PAGE);
    });

    // A message the user just sent: jump to the bottom if "scroll on send" is on.
    let last_count = StoredValue::new(0usize);
    Effect::new(move |_| {
        let (len, last_is_user) = messages.with(|m| (m.len(), m.last().map(|x| x.role == Role::User).unwrap_or(false)));
        let grew = len > last_count.get_value();
        last_count.set_value(len);
        let on = state.settings.with_untracked(|s| s.as_ref().map(|s| s.scroll_on_send).unwrap_or(true));
        if grew && last_is_user && on {
            near_bottom.set(true);
            if let Some(el) = scroll_el() {
                el.set_scroll_top(el.scroll_height());
            }
        }
    });

    let handle_scroll = move |_: web_sys::Event| {
        if let Some(el) = scroll_el() {
            let dist = el.scroll_height() - el.scroll_top() - el.client_height();
            let is_near = dist <= 120;
            if near_bottom.get_untracked() != is_near {
                near_bottom.set(is_near);
                show_scroll_btn.set(!is_near);
            }
        }
    };

    let scroll_to_bottom = move |_| {
        if let Some(el) = scroll_el() {
            el.set_scroll_top(el.scroll_height());
            near_bottom.set(true);
            show_scroll_btn.set(false);
        }
    };

    // --- title rename --------------------------------------------------------
    let begin_rename = move |_| {
        title_draft.set(title.get_untracked());
        editing_title.set(true);
    };

    let do_commit = move || {
        editing_title.set(false);
        let new_title = title_draft.get_untracked().trim().to_string();
        if new_title.is_empty() {
            return;
        }
        if let Some(mut conv) = state.current.get_untracked() {
            conv.meta.title = new_title;
            let meta = conv.meta.clone();
            state.current.set(Some(conv));
            spawn_local(async move {
                let _ = tauri_bridge::call("conversation_update", &UpdateMetaArgs { meta }).await;
                state.reload_conversations();
            });
        }
    };

    let do_cancel = move || {
        editing_title.set(false);
    };

    // Claude commits a rename when the field loses focus.
    let commit_rename = move |_: web_sys::FocusEvent| {
        if editing_title.get_untracked() {
            do_commit()
        }
    };

    let focus_title_input = move |ev: web_sys::Event| {
        if let Some(target) = ev.target() {
            if let Ok(el) = target.dyn_into::<web_sys::HtmlInputElement>() {
                let _ = el.focus();
            }
        }
    };

    // --- star toggle ---------------------------------------------------------
    let toggle_star = move |_| {
        if let Some(mut conv) = state.current.get_untracked() {
            conv.meta.starred = !conv.meta.starred;
            let meta = conv.meta.clone();
            state.current.set(Some(conv));
            spawn_local(async move {
                let _ = tauri_bridge::call("conversation_update", &UpdateMetaArgs { meta }).await;
                state.reload_conversations();
            });
        }
    };

    view! {
        <div class="chat">
            <div class="chat__main">
                <header class="chat__header">
                    <Show
                        when=move || editing_title.get()
                        fallback=move || view! {
                            <h2
                                class="chat__title"
                                on:click=begin_rename
                            >
                                {move || title_display.get()}
                            </h2>
                        }
                    >
                        <input
                            class="chat__title-input"
                            type="text"
                            prop:value=move || title_draft.get()
                            on:input=move |ev| {
                                title_draft.set(event_target_value(&ev));
                            }
                            on:keydown={
                                move |ev: web_sys::KeyboardEvent| {
                                    match ev.key().as_str() {
                                        "Enter" => do_commit(),
                                        "Escape" => do_cancel(),
                                        _ => {}
                                    }
                                }
                            }
                            on:blur=commit_rename
                            on:mounted=focus_title_input
                        />
                    </Show>
                    <button
                        class=move || {
                            let base = "chat__star";
                            if starred.get() {
                                format!("{base} chat__star--active")
                            } else {
                                base.to_string()
                            }
                        }
                        title={move || if starred.get() { t("chat.unstar") } else { t("chat.star") }}
                        on:click=toggle_star
                    >
                        {move || {
                            if starred.get() { icon("star-filled") } else { icon("star") }
                        }}
                    </button>
                </header>

                <div
                    id="chat-messages"
                    class="chat__messages"
                    on:scroll=handle_scroll
                >
                    <div class="chat__messages-inner">
                        <Show when=move || virtualize() && messages.with(|m| m.len() > shown.get())>
                            <button type="button" class="chat__more" on:click=move |_| shown.update(|n| *n += PAGE)>
                                {move || t("chat.show_earlier")}
                            </button>
                        </Show>
                        <For
                            each=move || {
                                let all = messages.get();
                                let n = shown.get();
                                if virtualize() && all.len() > n { all[all.len() - n..].to_vec() } else { all }
                            }
                            key=|m: &Message| m.id.clone()
                            let:msg
                        >
                            {
                                let streaming_for_msg = streaming;
                                let msg_id = msg.id.clone();
                                let is_streaming: Signal<bool> = Signal::derive(move || {
                                    streaming_for_msg
                                        .get()
                                        .map(|sid| sid == msg_id)
                                        .unwrap_or(false)
                                });
                                view! { <MessageView msg=msg streaming=is_streaming /> }
                            }
                        </For>
                    </div>
                    <Show when=move || show_scroll_btn.get()>
                        <button
                            class="chat__scroll-btn"
                            title={t("chat.scroll-to-bottom")}
                            on:click=scroll_to_bottom
                        >
                            {icon("chevron-down")}
                        </button>
                    </Show>
                </div>

                <div class="chat__composer">
                    <Composer />
                </div>
            </div>

        </div>
    }
}
