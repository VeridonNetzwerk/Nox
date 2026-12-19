//! Code mode UI: sessions bound to a project folder, an agent timeline with
//! tool cards, approvals with a diff preview, and a composer.

use leptos::prelude::*;
use leptos::task::spawn_local;
use nox_shared::{CodeEvent, CodeItem, CodeSession, CodeSessionFull, ModelInfo, ToolView};
use serde::Serialize;

use crate::i18n::t;
use crate::icons::icon;
use crate::state::{use_state, Route};

mod tauri {
    use serde::{de::DeserializeOwned, Serialize};
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
        async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "event"], js_name = listen)]
        async fn listen_raw(event: &str, handler: &Closure<dyn FnMut(JsValue)>) -> JsValue;
    }

    fn ser<A: Serialize>(a: &A) -> JsValue {
        a.serialize(&serde_wasm_bindgen::Serializer::json_compatible()).unwrap_or(JsValue::NULL)
    }

    pub async fn invoke<A: Serialize, R: DeserializeOwned>(cmd: &str, args: &A) -> Result<R, String> {
        let v = invoke_raw(cmd, ser(args)).await.map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))?;
        serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string())
    }

    pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
        invoke_raw(cmd, ser(args)).await.map(|_| ()).map_err(|e| e.as_string().unwrap_or_default())
    }

    /// Listen while the returned guard lives; dropping it unlistens.
    pub fn listen<T: DeserializeOwned + 'static>(event: &'static str, mut f: impl FnMut(T) + 'static) -> Listener {
        let cb = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
            if let Ok(p) = js_sys::Reflect::get(&ev, &JsValue::from_str("payload")) {
                if let Ok(v) = serde_wasm_bindgen::from_value::<T>(p) {
                    f(v)
                }
            }
        });
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None::<js_sys::Function>));
        let slot2 = slot.clone();
        leptos::task::spawn_local(async move {
            let un = listen_raw(event, &cb).await;
            cb.forget();
            if let Ok(f) = un.dyn_into::<js_sys::Function>() {
                *slot2.borrow_mut() = Some(f);
            }
        });
        Listener(slot)
    }

    pub struct Listener(std::rc::Rc<std::cell::RefCell<Option<js_sys::Function>>>);
    impl Drop for Listener {
        fn drop(&mut self) {
            if let Some(f) = self.0.borrow_mut().take() {
                let _ = f.call0(&JsValue::NULL);
            }
        }
    }

    #[derive(Serialize)]
    pub struct NoArgs {}
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IdArg {
    id: String,
}

fn relative_time(ts: i64) -> String {
    let now = (js_sys::Date::now() / 1000.0) as i64;
    let d = (now - ts).max(0);
    match d {
        0..=59 => t("time.just_now"),
        60..=3599 => t("time.minutes_short").replace("{n}", &(d / 60).to_string()),
        3600..=86_399 => t("time.hours_short").replace("{n}", &(d / 3600).to_string()),
        _ => t("time.days_short").replace("{n}", &(d / 86_400).to_string()),
    }
}

// ---------------------------------------------------------------- overview

#[component]
pub fn CodeHome() -> impl IntoView {
    let st = use_state();
    let sessions = RwSignal::new(Vec::<CodeSession>::new());
    let error = RwSignal::new(String::new());
    let load = move || {
        spawn_local(async move {
            if let Ok(list) = tauri::invoke::<_, Vec<CodeSession>>("code_sessions", &tauri::NoArgs {}).await {
                sessions.set(list);
            }
        })
    };
    load();

    let new_session = move |_| {
        spawn_local(async move {
            let Ok(Some(folder)) = tauri::invoke::<_, Option<String>>("code_pick_folder", &tauri::NoArgs {}).await else {
                return;
            };
            #[derive(Serialize)]
            struct A {
                workspace: String,
            }
            match tauri::invoke::<_, CodeSession>("code_session_create", &A { workspace: folder }).await {
                Ok(s) => st.set_route(Route::CodeSession(s.id)),
                Err(e) => error.set(e),
            }
        });
    };

    view! {
        <div class="code-home">
            <div class="code-home__inner">
                <div class="code-home__head">
                    <div>
                        <h1 class="code-home__title">{move || t("code.title")}</h1>
                        <p class="code-home__sub">{move || t("code.subtitle")}</p>
                    </div>
                    <button type="button" class="btn btn--primary" on:click=new_session>
                        {icon("folder")}
                        <span>{move || t("code.new_session")}</span>
                    </button>
                </div>
                <Show when={move || !error.with(|e| e.is_empty())}>
                    <p class="code-error">{move || error.get()}</p>
                </Show>
                <Show
                    when=move || !sessions.with(|s| s.is_empty())
                    fallback=move || view! {
                        <div class="code-empty">
                            <div class="code-empty__icon">{icon("code")}</div>
                            <p>{move || t("code.empty")}</p>
                        </div>
                    }
                >
                    <ul class="code-list">
                        <For
                            each={move || sessions.get()}
                            key={|s: &CodeSession| (s.id.clone(), s.updated_at, s.title.clone())}
                            children=move |s| {
                                let id = s.id.clone();
                                let id_del = s.id.clone();
                                view! {
                                    <li class="code-list__item" on:click=move |_| st.set_route(Route::CodeSession(id.clone()))>
                                        <div class="code-list__main">
                                            <span class="code-list__title">{s.title.clone()}</span>
                                            <span class="code-list__path">{s.workspace.clone()}</span>
                                        </div>
                                        <span class="code-list__time">{relative_time(s.updated_at)}</span>
                                        <button type="button" class="code-list__del" title=move || t("common.delete")
                                            on:click=move |ev| {
                                                ev.stop_propagation();
                                                let id = id_del.clone();
                                                spawn_local(async move {
                                                    if tauri::call("code_session_delete", &IdArg { id: id.clone() }).await.is_ok() {
                                                        sessions.update(|l| l.retain(|x| x.id != id));
                                                    }
                                                });
                                            }>
                                            {icon("trash")}
                                        </button>
                                    </li>
                                }
                            }
                        />
                    </ul>
                </Show>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- session

#[component]
pub fn CodeSessionView(id: String) -> impl IntoView {
    let st = use_state();
    let session = RwSignal::new(None::<CodeSession>);
    let items = RwSignal::new(Vec::<CodeItem>::new());
    let running = RwSignal::new(false);
    let input = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());

    let sid = id.clone();
    let reload = move |sid: String| {
        spawn_local(async move {
            if let Ok(Some(full)) = tauri::invoke::<_, Option<CodeSessionFull>>("code_session_get", &IdArg { id: sid }).await {
                session.set(Some(full.session));
                items.set(full.items);
                running.set(full.running);
            }
        })
    };
    reload(sid.clone());

    let sid_ev = sid.clone();
    let listener = tauri::listen::<CodeEvent>("code://event", move |ev| {
        if ev.session_id != sid_ev {
            return;
        }
        match ev.kind.as_str() {
            "delta" => items.update(|l| {
                if let Some(it) = l.get_mut(ev.index) {
                    it.text.push_str(&ev.text);
                }
            }),
            "item" => {
                if let Some(item) = ev.item {
                    items.update(|l| {
                        if ev.index < l.len() {
                            l[ev.index] = item;
                        } else {
                            while l.len() < ev.index {
                                l.push(CodeItem::default());
                            }
                            l.push(item);
                        }
                    });
                }
            }
            "running" => running.set(ev.running),
            "auto" => session.update(|s| {
                if let Some(s) = s.as_mut() {
                    s.auto_approve = true;
                }
            }),
            "title" => session.update(|s| {
                if let Some(s) = s.as_mut() {
                    s.title = ev.text.clone();
                }
            }),
            _ => {}
        }
    });
    // owned by this view: dropped (= unlistened) when the view goes away
    let _listener = StoredValue::new_local(listener);

    // auto-scroll while the agent works
    let scroller = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        items.track();
        if let Some(el) = scroller.get() {
            let near = el.scroll_height() - el.scroll_top() - el.client_height() < 160;
            if near {
                el.set_scroll_top(el.scroll_height());
            }
        }
    });

    let sid_send = sid.clone();
    let send = move || {
        let text = input.get_untracked().trim().to_string();
        if text.is_empty() || running.get_untracked() {
            return;
        }
        let Some(model) = st.selected_model.get_untracked() else {
            error.set(t("code.no_model"));
            return;
        };
        error.set(String::new());
        input.set(String::new());
        running.set(true);
        let id = sid_send.clone();
        spawn_local(async move {
            #[derive(Serialize)]
            struct A {
                id: String,
                text: String,
                model: ModelInfo,
            }
            if let Err(e) = tauri::call("code_send", &A { id, text, model }).await {
                error.set(e);
                running.set(false);
            }
        });
    };
    let send2 = send.clone();

    let sid_stop = sid.clone();
    let stop = move |_| {
        let id = sid_stop.clone();
        spawn_local(async move {
            let _ = tauri::call("code_stop", &IdArg { id }).await;
        });
    };

    let sid_auto = sid.clone();
    let toggle_auto = move |ev| {
        let on = event_target_checked(&ev);
        session.update(|s| {
            if let Some(s) = s.as_mut() {
                s.auto_approve = on;
            }
        });
        let id = sid_auto.clone();
        spawn_local(async move {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct A {
                id: String,
                auto_approve: bool,
            }
            let _ = tauri::call("code_session_update", &A { id, auto_approve: on }).await;
        });
    };

    let sid_items = sid.clone();
    view! {
        <div class="agent-view">
            <div class="agent-view__head">
                <button type="button" class="agent-view__back" title=move || t("code.all_sessions") on:click=move |_| st.set_route(Route::Code)>
                    {icon("chevron-left")}
                </button>
                <div class="agent-view__titles">
                    <span class="agent-view__title">{move || session.with(|s| s.as_ref().map(|s| s.title.clone()).unwrap_or_default())}</span>
                    <span class="agent-view__path">{icon("folder")}{move || session.with(|s| s.as_ref().map(|s| s.workspace.clone()).unwrap_or_default())}</span>
                </div>
                <label class="agent-view__auto" title=move || t("code.auto_approve_desc")>
                    <input type="checkbox" class="toggle" prop:checked=move || session.with(|s| s.as_ref().map(|s| s.auto_approve).unwrap_or(false)) on:change=toggle_auto/>
                    <span>{move || t("code.auto_approve")}</span>
                </label>
            </div>

            <div class="agent-view__scroll" node_ref=scroller>
                <div class="agent-view__timeline">
                    <Show when={move || items.with(|i| i.is_empty())}>
                        <div class="code-hint">
                            <p class="code-hint__title">{move || t("code.hint_title")}</p>
                            <p>{move || t("code.hint")}</p>
                        </div>
                    </Show>
                    <For
                        each={move || (0..items.with(|i| i.len())).collect::<Vec<_>>()}
                        key={|i: &usize| *i}
                        children=move |i| {
                            let item = Memo::new(move |_| items.with(|l| l.get(i).cloned().unwrap_or_default()));
                            let sid = sid_items.clone();
                            view! { <TimelineItem item=item session_id=sid/> }
                        }
                    />
                    <Show when={move || running.get() && items.with(|l| l.last().map(|i| i.kind == "user" || i.tool.as_ref().map(|t| t.status != "approval").unwrap_or(false)).unwrap_or(true))}>
                        <div class="message__typing"><span></span><span></span><span></span></div>
                    </Show>
                </div>
            </div>

            <div class="agent-view__composer">
                <Show when={move || !error.with(|e| e.is_empty())}>
                    <p class="code-error">{move || error.get()}</p>
                </Show>
                <div class="code-composer">
                    <textarea
                        class="code-composer__input"
                        rows="2"
                        placeholder=move || t("code.placeholder")
                        prop:value=move || input.get()
                        on:input=move |ev| input.set(event_target_value(&ev))
                        on:keydown=move |ev: web_sys::KeyboardEvent| {
                            if ev.key() == "Enter" && !ev.shift_key() {
                                ev.prevent_default();
                                send2();
                            }
                        }
                    ></textarea>
                    <div class="code-composer__bar">
                        <span class="code-composer__model">{icon("spark")}{move || st.selected_model.with(|m| m.as_ref().map(|m| m.name.clone()).unwrap_or_default())}</span>
                        <Show
                            when=move || running.get()
                            fallback=move || {
                                let send = send.clone();
                                view! {
                                    <button type="button" class="composer__btn composer__btn--send" prop:disabled=move || input.with(|i| i.trim().is_empty()) on:click=move |_| send()>
                                        {icon("arrow-up")}
                                    </button>
                                }
                            }
                        >
                            <button type="button" class="composer__btn composer__btn--send" title=move || t("composer.stop") on:click=stop.clone()>
                                {icon("stop")}
                            </button>
                        </Show>
                    </div>
                </div>
            </div>
        </div>
    }
}

#[component]
fn TimelineItem(item: Memo<CodeItem>, session_id: String) -> impl IntoView {
    let kind = move || item.with(|i| i.kind.clone());
    view! {
        {move || match kind().as_str() {
            "user" => view! { <div class="code-msg code-msg--user">{item.with(|i| i.text.clone())}</div> }.into_any(),
            "assistant" => view! {
                <div class="code-msg code-msg--assistant markdown" inner_html=move || crate::markdown::render(&item.with(|i| i.text.clone()))></div>
            }.into_any(),
            "error" => view! { <div class="code-msg code-msg--error">{"⚠️ "}{item.with(|i| i.text.clone())}</div> }.into_any(),
            "tool" => {
                let tool = Memo::new(move |_| item.with(|i| i.tool.clone().unwrap_or_default()));
                view! { <ToolCard tool=tool session_id=session_id.clone()/> }.into_any()
            }
            _ => ().into_any(),
        }}
    }
}

fn tool_icon(name: &str) -> &'static str {
    match name {
        "read_file" => "file",
        "list_dir" => "folder",
        "glob" | "grep" => "search",
        "write_file" | "edit_file" => "edit",
        "shell" => "code",
        _ => "box",
    }
}

#[component]
fn ToolCard(tool: Memo<ToolView>, session_id: String) -> impl IntoView {
    let open = RwSignal::new(false);
    let status = move || tool.with(|t| t.status.clone());
    let is_approval = move || status() == "approval";
    let decided = RwSignal::new(false);
    let sid = StoredValue::new(session_id);
    let decide = move |decision: &'static str| {
        decided.set(true);
        let call_id = tool.with_untracked(|t| t.call_id.clone());
        let id = sid.get_value();
        spawn_local(async move {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct A {
                id: String,
                call_id: String,
                decision: String,
            }
            let _ = tauri::call("code_approve", &A { id, call_id, decision: decision.into() }).await;
        });
    };

    view! {
        <div class=move || format!("tool-card tool-card--{}", status())>
            <button type="button" class="tool-card__head" on:click=move |_| open.update(|o| *o = !*o)>
                <span class="tool-card__icon">{move || icon(tool_icon(&tool.with(|t| t.name.clone())))}</span>
                <span class="tool-card__name">{move || t(&format!("code.tool.{}", tool.with(|t| t.name.clone())))}</span>
                <span class="tool-card__summary">{move || tool.with(|t| t.summary.clone())}</span>
                <span class="tool-card__status">{move || match status().as_str() {
                    "running" => view! { <span class="tool-spinner"></span> }.into_any(),
                    "ok" => icon("check").into_any(),
                    "error" | "denied" => icon("x").into_any(),
                    _ => ().into_any(),
                }}</span>
            </button>
            <Show when={move || is_approval() || open.get()}>
                <Show when={move || tool.with(|t| !t.diff.is_empty())}>
                    <pre class="tool-card__diff">{move || diff_view(&tool.with(|t| t.diff.clone()))}</pre>
                </Show>
                <Show when={move || tool.with(|t| t.name == "shell")}>
                    <pre class="tool-card__cmd">{move || format!("> {}", tool.with(|t| t.summary.clone()))}</pre>
                </Show>
                <Show when={move || tool.with(|t| !t.output.is_empty())}>
                    <pre class="tool-card__out">{move || tool.with(|t| t.output.clone())}</pre>
                </Show>
            </Show>
            <Show when=is_approval>
                <div class="tool-card__approve">
                    <span class="tool-card__ask">{move || t("code.approve_ask")}</span>
                    <button type="button" class="btn" prop:disabled=move || decided.get() on:click=move |_| decide("deny")>{move || t("code.deny")}</button>
                    <button type="button" class="btn" prop:disabled=move || decided.get() on:click=move |_| decide("always")>{move || t("code.allow_always")}</button>
                    <button type="button" class="btn btn--primary" prop:disabled=move || decided.get() on:click=move |_| decide("allow")>{move || t("code.allow")}</button>
                </div>
            </Show>
        </div>
    }
}

/// Colour the unified diff line by line.
fn diff_view(diff: &str) -> impl IntoView {
    diff.lines()
        .map(|l| {
            let class = if l.starts_with("+++") || l.starts_with("---") {
                "diff-file"
            } else if l.starts_with('+') {
                "diff-add"
            } else if l.starts_with('-') {
                "diff-del"
            } else if l.starts_with("@@") {
                "diff-hunk"
            } else {
                "diff-ctx"
            };
            view! { <span class=class>{format!("{l}\n")}</span> }
        })
        .collect::<Vec<_>>()
}
