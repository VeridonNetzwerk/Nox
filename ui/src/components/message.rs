use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use nox_shared::{Message, Role};

use crate::artifact::{self, Segment};
use crate::i18n::t;
use crate::icons::icon;
use crate::markdown;
use crate::state::use_state;

/// Local replacement for `gloo_timers::future::TimeoutFuture` (no extra dep):
/// a one-shot future that resolves after `ms` milliseconds using `setTimeout`.
struct Timeout {
    ms: i32,
    done: bool,
}

impl Future for Timeout {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.done {
            return Poll::Ready(());
        }
        self.done = true;

        if let Some(window) = web_sys::window() {
            let waker = cx.waker().clone();
            let closure = wasm_bindgen::closure::Closure::once(move || waker.wake());
            let js: JsValue = closure.as_ref().clone();
            if let Ok(func) = js.dyn_into::<js_sys::Function>() {
                let _ = window.set_timeout_with_callback_and_timeout_and_arguments(
                    &func,
                    self.ms,
                    &js_sys::Array::new(),
                );
            }
            closure.forget();
        }

        Poll::Pending
    }
}

fn sleep_ms(ms: i32) -> Timeout {
    Timeout { ms, done: false }
}

/// Public entry point (signature unchanged). The `msg` argument is only used as
/// a *snapshot fallback*: the component immediately derives a live `Signal<Message>`
/// that reads the message from `state.current` by id, so streamed deltas
/// (`chat://delta` appending content/reasoning) reach the DOM without
/// recreating the item.
#[component]
pub fn MessageView(msg: Message, streaming: Signal<bool>) -> impl IntoView {
    let state = use_state();
    let msg_id = msg.id.clone();
    let fallback = msg.clone();

    // Memo over this one message: re-runs when `current` changes (rare -- not
    // per token) and only notifies when *this* message actually changed.
    let live: Signal<Message> = Memo::new(move |_| {
        state
            .current
            .with(|c| c.as_ref().and_then(|c| c.messages.iter().find(|m| m.id == msg_id).cloned()))
            .unwrap_or_else(|| fallback.clone())
    })
    .into();

    let is_user = msg.role == Role::User;

    if is_user {
        view! {
            <UserMessage msg=live />
        }
        .into_any()
    } else {
        view! {
            <AssistantMessage msg=live streaming=streaming />
        }
        .into_any()
    }
}

#[component]
fn UserMessage(msg: Signal<Message>) -> impl IntoView {
    let state = use_state();
    let editing = RwSignal::new(false);
    let edit_text = RwSignal::new(String::new());

    view! {
        <div class="message message--user">
            <div class="message__bubble">
                {move || {
                    if editing.get() {
                        view! {
                            <div class="message__edit">
                                <textarea
                                    class="composer__input"
                                    prop:value=move || edit_text.get()
                                    on:input=move |ev| {
                                        edit_text.set(event_target_value(&ev));
                                    }
                                />
                                <div class="message__edit-actions">
                                    <button
                                        class="message__edit-save"
                                        on:click={
                                            move |_| {
                                                let text = edit_text.get();
                                                editing.set(false);
                                                let id = msg.get_untracked().id.clone();
                                                state.edit_and_resend(id, text);
                                            }
                                        }
                                    >
                                        {t("message.save")}
                                    </button>
                                    <button
                                        class="message__edit-cancel"
                                        on:click={move |_| { editing.set(false); }}
                                    >
                                        {t("message.cancel")}
                                    </button>
                                </div>
                            </div>
                        }
                        .into_any()
                    } else {
                        view! {
                            <div class="message__content">
                                <span>{move || msg.get().content.clone()}</span>
                                {move || {
                                    if msg.get().attachments.is_empty() {
                                        ().into_any()
                                    } else {
                                        view! {
                                            <div class="message__attachments">
                                                <For
                                                    each=move || msg.get().attachments.clone()
                                                    key=|a| a.name.clone()
                                                    let:att
                                                >
                                                    <div class="chip">
                                                        {if att.mime.starts_with("image/") {
                                                            view! {
                                                                <img
                                                                    class="chip__thumb"
                                                                    src=att.data.clone()
                                                                    alt=att.name.clone()
                                                                />
                                                            }.into_any()
                                                        } else {
                                                            view! {
                                                                <span class="chip__label">{att.name.clone()}</span>
                                                            }.into_any()
                                                        }}
                                                    </div>
                                                </For>
                                            </div>
                                        }.into_any()
                                    }
                                }}
                            </div>
                        }
                        .into_any()
                    }
                }}
            </div>
            <div class="message__actions">
                <button
                    class="message__action"
                    title={t("message.copy")}
                    on:click={
                        move |_| {
                            let text = msg.get_untracked().content.clone();
                            spawn_local(async move {
                                if let Some(window) = web_sys::window() {
                                    let _ = window
                                        .navigator()
                                        .clipboard()
                                        .write_text(&text);
                                }
                            });
                        }
                    }
                >
                    {icon("copy")}
                </button>
                <button
                    class="message__action"
                    title={t("message.edit")}
                    on:click={
                        move |_| {
                            edit_text.set(msg.get_untracked().content.clone());
                            editing.set(true);
                        }
                    }
                >
                    {icon("edit")}
                </button>
            </div>
        </div>
    }
}

#[component]
fn AssistantMessage(msg: Signal<Message>, streaming: Signal<bool>) -> impl IntoView {
    let state = use_state();
    let msg_id = msg.get_untracked().id.clone();
    let is_last = Memo::new(move |_| {
        state
            .current
            .with(|c| c.as_ref().and_then(|c| c.messages.last().map(|m| m.id == msg_id)))
            .unwrap_or(false)
    });

    // While streaming, read the dedicated stream signals (cheap per token);
    // otherwise the stored message.
    let content = Memo::new(move |_| {
        let raw = if streaming.get() {
            state.stream_text.get()
        } else {
            msg.with(|m| m.content.clone())
        };
        strip_memory_tags(raw)
    });
    let reasoning = Memo::new(move |_| {
        if streaming.get() {
            state.stream_reasoning.get()
        } else {
            msg.with(|m| m.reasoning.clone())
        }
    });
    let thinking_open = RwSignal::new(false);
    let has_reasoning = Memo::new(move |_| reasoning.with(|r| !r.trim().is_empty()));

    // Segments (text / artifact). Keys are positional + kind, so a growing text
    // segment keeps its DOM node and only its innerHTML is replaced.
    let segments = Memo::new(move |_| content.with(|c| artifact::split(c)));
    let keys = Memo::new(move |_| {
        segments.with(|segs| {
            segs.iter()
                .enumerate()
                .map(|(i, seg)| match seg {
                    Segment::Text(_) => (i, format!("t{i}")),
                    Segment::Artifact { id, .. } => (i, format!("a{i}-{id}")),
                })
                .collect::<Vec<_>>()
        })
    });

    let conversation_id = move || {
        state
            .current
            .with_untracked(|c| c.as_ref().map(|c| c.meta.id.clone()))
            .unwrap_or_default()
    };

    view! {
        <div
            class="message message--assistant"
            on:click={
                move |ev| {
                    let target: web_sys::Element = event_target(&ev);
                    if let Some(el) = target.dyn_ref::<web_sys::Element>() {
                        if let Ok(Some(btn)) = el.closest("[data-copy]") {
                            if let Ok(Some(code_div)) = btn.closest(".code") {
                                if let Ok(Some(code_el)) = code_div.query_selector("code") {
                                    let text = code_el.text_content().unwrap_or_default();
                                    spawn_local(async move {
                                        if let Some(window) = web_sys::window() {
                                            let _ = window
                                                .navigator()
                                                .clipboard()
                                                .write_text(&text);
                                        }
                                    });
                                    // Show "Copied" feedback
                                    let btn_html: web_sys::HtmlElement = btn.unchecked_into();
                                    let original = btn_html.text_content();
                                    btn_html.set_text_content(Some("Copied"));
                                    wasm_bindgen_futures::spawn_local(async move {
                                        sleep_ms(1500).await;
                                        btn_html.set_text_content(original.as_deref());
                                    });
                                }
                            }
                        }
                    }
                }
            }
        >
            <Show when=move || has_reasoning.get()>
                <div class="thinking" class:thinking--open=move || thinking_open.get()>
                    <button
                        class="thinking__toggle"
                        on:click=move |_| thinking_open.update(|v| *v = !*v)
                    >
                        {icon("thinking")}
                        <span>
                            {move || if streaming.get() && content.with(|c| c.is_empty()) {
                                t("message.thinking")
                            } else {
                                t("message.thought")
                            }}
                        </span>
                        <span class="thinking__chevron">{icon("chevron-down")}</span>
                    </button>
                    <Show when=move || thinking_open.get()>
                        <div
                            class="thinking__content"
                            inner_html=move || reasoning.with(|r| markdown::render(r))
                        ></div>
                    </Show>
                </div>
            </Show>
            <div class="message__content">
                <Show when=move || streaming.get() && content.with(|c| c.is_empty()) && !has_reasoning.get()>
                    <div class="message__typing"><span></span><span></span><span></span></div>
                </Show>
                <For each=move || keys.get() key=|(_, k)| k.clone() let:entry>
                    {
                        let i = entry.0;
                        let seg = Memo::new(move |_| segments.with(|s| s.get(i).cloned()));
                        let is_text = matches!(seg.get_untracked(), Some(Segment::Text(_)));
                        if is_text {
                            view! {
                                <div
                                    class="message__markdown"
                                    inner_html=move || seg.with(|s| match s {
                                        Some(Segment::Text(t)) => markdown::render(t),
                                        _ => String::new(),
                                    })
                                ></div>
                            }.into_any()
                        } else {
                            let title = move || seg.with(|s| match s {
                                Some(Segment::Artifact { id, title, .. }) => {
                                    if title.is_empty() { id.clone() } else { title.clone() }
                                }
                                _ => String::new(),
                            });
                            let complete = move || seg.with(|s| matches!(s, Some(Segment::Artifact { complete: true, .. })));
                            view! {
                                <button
                                    class="artifact-card"
                                    class:artifact-card--pending=move || !complete()
                                    on:click=move |_| {
                                        if let Some(s) = seg.get_untracked() {
                                            let conv_id = conversation_id();
                                            state.open_artifact.set(Some(artifact::to_artifact(&s, &conv_id)));
                                        }
                                    }
                                >
                                    <div class="artifact-card__icon">{icon("box")}</div>
                                    <div class="artifact-card__info">
                                        <span class="artifact-card__title">{title}</span>
                                        <span class="artifact-card__kind">
                                            {move || if complete() { t("artifact.click-to-open") } else { t("artifact.generating") }}
                                        </span>
                                    </div>
                                </button>
                            }.into_any()
                        }
                    }
                </For>
            </div>
            <div class="message__actions">
                <button
                    class="message__action"
                    title={t("message.copy")}
                    on:click={
                        move |_| {
                            let text = msg.get_untracked().content.clone();
                            spawn_local(async move {
                                if let Some(window) = web_sys::window() {
                                    let _ = window
                                        .navigator()
                                        .clipboard()
                                        .write_text(&text);
                                }
                            });
                        }
                    }
                >
                    {icon("copy")}
                </button>
                <Show when=move || is_last.get() && !streaming.get()>
                    <button
                        class="message__action"
                        title={t("message.retry")}
                        on:click={move |_| { state.regenerate(); }}
                    >
                        {icon("retry")}
                    </button>
                </Show>
            </div>
        </div>
    }
}

/// `<memory>…</memory>` is bookkeeping for the backend (it saves the fact and
/// removes the tag when the reply is done); never show it, not even half-streamed.
pub fn strip_memory_tags(mut s: String) -> String {
    while let Some(start) = s.find("<memory>") {
        match s[start..].find("</memory>") {
            Some(end) => s.replace_range(start..start + end + 9, ""),
            None => s.truncate(start),
        }
    }
    // a tag that is still arriving: "<mem", "<memo" ...
    if let Some(lt) = s.rfind('<') {
        if "<memory>".starts_with(&s[lt..]) {
            s.truncate(lt);
        }
    }
    s
}
