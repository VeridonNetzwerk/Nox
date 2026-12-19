//! Fine-grained reactive app state + every backend interaction.
//! All commands go through the local `tauri` bridge module below; arg structs
//! use camelCase keys.

use std::sync::atomic::{AtomicU32, Ordering};

use leptos::prelude::*;
use leptos::task::spawn_local;
use nox_shared::*;
use serde::Serialize;

/// Minimal bridge to Tauri 2 (`withGlobalTauri: true`).
/// Defined locally so this module has no dependency on the crate root's module
/// layout (the same helpers are re-used by the rest of the UI crate).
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
        async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(
            js_namespace = ["window", "__TAURI__", "event"],
            js_name = listen
        )]
        async fn listen_raw(event: &str, handler: &Closure<dyn FnMut(JsValue)>) -> JsValue;
    }

    fn ser<A: Serialize>(a: &A) -> JsValue {
        a.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
            .unwrap_or(JsValue::NULL)
    }

    /// `args` must serialize to an object whose keys are the camelCase command
    /// arg names.
    pub async fn invoke<A: Serialize, R: DeserializeOwned>(
        cmd: &str,
        args: &A,
    ) -> Result<R, String> {
        match invoke_raw(cmd, ser(args)).await {
            Ok(v) => serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string()),
            Err(e) => Err(e.as_string().unwrap_or_else(|| format!("{e:?}"))),
        }
    }

    /// Fire-and-forget invoke for commands returning `()`.
    pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
        invoke_raw(cmd, ser(args))
            .await
            .map(|_| ())
            .map_err(|e| e.as_string().unwrap_or_default())
    }

    /// Listen to a backend event for the whole app lifetime.
    pub fn listen<T: DeserializeOwned + 'static>(
        event: &'static str,
        mut f: impl FnMut(T) + 'static,
    ) {
        let cb = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
            if let Ok(p) = js_sys::Reflect::get(&ev, &"payload".into()) {
                if let Ok(v) = serde_wasm_bindgen::from_value::<T>(p) {
                    f(v)
                }
            }
        });
        wasm_bindgen_futures::spawn_local(async move {
            listen_raw(event, &cb).await;
            cb.forget();
        });
    }

    #[derive(Serialize)]
    pub struct NoArgs {}
}

/// UI route. No router crate: a signal + `location.hash` mirror.
#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Home,
    Chat(String),
    Projects,
    Project(String),
    Artifacts,
    Code,
    CodeSession(String),
}

thread_local! {
    static LAST_OPEN_REQUEST: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

impl Route {
    pub fn as_chat(&self) -> Option<&str> {
        match self {
            Route::Chat(id) => Some(id),
            _ => None,
        }
    }
}

/// Copyable bundle of signals. Cloning is free; provide it via context once.
#[derive(Clone, Copy)]
pub struct AppState {
    pub route: RwSignal<Route>,
    pub settings: RwSignal<Option<Settings>>,
    pub conversations: RwSignal<Vec<ConversationMeta>>,
    pub projects: RwSignal<Vec<Project>>,
    pub models: RwSignal<Vec<ModelInfo>>,
    pub selected_model: RwSignal<Option<ModelInfo>>,
    pub current: RwSignal<Option<Conversation>>,
    /// id of the message currently being streamed (drives the stop button)
    pub streaming: RwSignal<Option<String>>,
    /// Live text of the message being streamed. Deltas only touch these two
    /// signals, never `current`, so a token costs O(1) instead of cloning and
    /// re-rendering the whole conversation.
    pub stream_text: RwSignal<String>,
    pub stream_reasoning: RwSignal<String>,
    pub open_artifact: RwSignal<Option<Artifact>>,
    pub settings_open: RwSignal<bool>,
    pub search_query: RwSignal<String>,
    pub style: RwSignal<ResponseStyle>,
    pub extended_thinking: RwSignal<bool>,
    pub lang: RwSignal<String>,
}

pub fn use_state() -> AppState {
    expect_context::<AppState>()
}

// ---- command arg shapes (camelCase over the wire) ---------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IdArgs {
    id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateArgs {
    project_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderArgs {
    provider_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsArgs {
    settings: Settings,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReqArgs {
    req: ChatRequest,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConvArgs {
    conversation_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TruncArgs {
    conversation_id: String,
    from_message_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchArgs {
    query: String,
}

// ---- ids / clocks ----------------------------------------------------------

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn uid() -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("msg-{}-{}", js_sys::Date::now() as u64, n)
}

fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

async fn load_conversation(id: &str) -> Result<Conversation, String> {
    tauri::invoke::<IdArgs, Conversation>("conversation_get", &IdArgs { id: id.to_string() }).await
}

/// Is this title still the backend placeholder (old rows or fresh chats)?
/// Only then is automatic title generation allowed -- renames and already
/// generated titles are left alone.
fn is_placeholder_title(title: &str) -> bool {
    title.trim().is_empty() || title.trim() == DEFAULT_TITLE
}

// ---- AppState -------------------------------------------------------------

impl AppState {
    pub fn new() -> Self {
        Self {
            route: RwSignal::new(Route::Home),
            settings: RwSignal::new(None),
            conversations: RwSignal::new(Vec::new()),
            projects: RwSignal::new(Vec::new()),
            models: RwSignal::new(Vec::new()),
            selected_model: RwSignal::new(None),
            current: RwSignal::new(None),
            streaming: RwSignal::new(None),
            stream_text: RwSignal::new(String::new()),
            stream_reasoning: RwSignal::new(String::new()),
            open_artifact: RwSignal::new(None),
            settings_open: RwSignal::new(false),
            search_query: RwSignal::new(String::new()),
            style: RwSignal::new(ResponseStyle::Normal),
            extended_thinking: RwSignal::new(false),
            lang: RwSignal::new(crate::i18n::system_lang()),
        }
    }

    // ---- route / current bookkeeping --------------------------------------
    //
    // Setting a `RwSignal` wakes every dependent reactive scope *even when the
    // new value equals the old one*. `App` renders the main area from `route`,
    // so `route.set(Route::Chat(id))` with an identical `id` re-mounts
    // `ChatView`; `ChatView`'s mount effect calls `open_chat()`, which re-set
    // the route again -- an endless mount -> load -> route -> re-mount cycle
    // (the "17 000 mutations / textarea emptied" storm). Every route transition
    // therefore goes through `set_route`, and `current` is only written when it
    // actually holds a different conversation.

    /// Set the route only when it really changes (never a redundant notify).
    pub fn set_route(self, route: Route) {
        if self.route.get_untracked() == route {
            return;
        }
        self.route.set(route);
    }

    /// Is `id` the conversation currently loaded into `current`?
    pub fn is_open_chat(self, id: &str) -> bool {
        self.current
            .get_untracked()
            .map(|c| c.meta.id == id)
            .unwrap_or(false)
    }

    /// Load everything once and subscribe to `chat://delta`. Call exactly once
    /// (before mounting), for both the main window and the popup window.
    pub fn init(self) {
        let st = self;
        spawn_local(async move {
            let mut default_model: Option<ModelInfo> = None;
            if let Ok(settings) =
                tauri::invoke::<tauri::NoArgs, Settings>("settings_get", &tauri::NoArgs {}).await
            {
                if !settings.language.is_empty() {
                    st.lang.set(settings.language.clone());
                }
                default_model = settings.default_model.clone();
                st.settings.set(Some(settings));
            } else {
                eprintln!("nox: settings_get failed");
            }

            st.load_models(default_model);

            match tauri::invoke::<tauri::NoArgs, Vec<Project>>("projects_list", &tauri::NoArgs {})
                .await
            {
                Ok(ps) => st.projects.set(ps),
                Err(e) => eprintln!("nox: projects_list failed: {e}"),
            }

            st.reload_conversations();
        });

        let listener_state = st;
        tauri::listen::<StreamDelta>("chat://delta", move |delta| {
            let st = listener_state;
            let is_current = st
                .current
                .with_untracked(|c| c.as_ref().map(|c| c.meta.id == delta.conversation_id))
                .unwrap_or(false);
            if !is_current {
                if delta.done {
                    // the user switched chats mid-stream: release the stop button
                    if st.streaming.get_untracked().as_deref() == Some(delta.message_id.as_str()) {
                        st.streaming.set(None);
                        st.stream_text.set(String::new());
                        st.stream_reasoning.set(String::new());
                    }
                    st.reload_conversations();
                }
                return;
            }
            // The first delta can arrive before `chat_send` resolved: adopt the
            // local placeholder so no tokens are lost.
            st.adopt_stream_id(&delta.message_id);
            if st.streaming.get_untracked().as_deref() == Some(delta.message_id.as_str()) {
                if !delta.content.is_empty() {
                    st.stream_text.update(|t| t.push_str(&delta.content));
                }
                if !delta.reasoning.is_empty() {
                    st.stream_reasoning.update(|t| t.push_str(&delta.reasoning));
                }
            }
            if delta.done {
                st.finish_stream(delta.conversation_id.clone());
            }
        });
    }

    /// Replace a local placeholder id (`msg-…`) of the streaming message by the
    /// backend id.
    fn adopt_stream_id(self, real_id: &str) {
        let Some(cur) = self.streaming.get_untracked() else { return };
        if cur == real_id || !cur.starts_with("msg-") {
            return;
        }
        self.current.update(|c| {
            if let Some(cc) = c.as_mut() {
                if let Some(m) = cc.messages.iter_mut().find(|m| m.id == cur) {
                    m.id = real_id.to_string();
                }
            }
        });
        self.streaming.set(Some(real_id.to_string()));
    }

    /// Stream ended (done or error): reload the conversation from the DB so ids,
    /// final content and a persisted error text are authoritative, then title it.
    fn finish_stream(self, conv_id: String) {
        let st = self;
        spawn_local(async move {
            if let Ok(fresh) = load_conversation(&conv_id).await {
                if st.is_open_chat(&conv_id) {
                    st.current.set(Some(fresh));
                }
            }
            st.streaming.set(None);
            st.stream_text.set(String::new());
            st.stream_reasoning.set(String::new());
            st.reload_conversations();

            let needs_title = st
                .current
                .with_untracked(|c| {
                    c.as_ref().map(|c| {
                        c.meta.id == conv_id
                            && is_placeholder_title(&c.meta.title)
                            && c.messages.iter().any(|m| m.role == Role::Assistant && !m.content.is_empty())
                    })
                })
                .unwrap_or(false);
            if !needs_title {
                return;
            }
            if let Ok(title) =
                tauri::invoke::<ConvArgs, String>("chat_generate_title", &ConvArgs { conversation_id: conv_id.clone() })
                    .await
            {
                let title = title.trim().to_string();
                if title.is_empty() || is_placeholder_title(&title) {
                    return;
                }
                st.current.update(|c| {
                    if let Some(cc) = c.as_mut() {
                        if cc.meta.id == conv_id {
                            cc.meta.title = title.clone();
                        }
                    }
                });
                st.reload_conversations();
            }
        });
    }

    /// Reload the models list from enabled providers. If `preferred` exists in
    /// the result, select it; otherwise pick the first model.
    fn load_models(self, preferred: Option<ModelInfo>) {
        let st = self;
        spawn_local(async move {
            let providers = st
                .settings
                .get_untracked()
                .map(|s| s.providers)
                .unwrap_or_default();
            let mut models: Vec<ModelInfo> = Vec::new();
            for p in providers.iter().filter(|p| p.enabled) {
                match tauri::invoke::<ProviderArgs, Vec<ModelInfo>>(
                    "providers_models",
                    &ProviderArgs { provider_id: p.id.clone() },
                )
                .await
                {
                    Ok(mut ms) => models.append(&mut ms),
                    Err(_) => {}
                }
            }
            // preferred (new default) > current selection > first model
            let current = st.selected_model.get_untracked();
            let pick = preferred
                .filter(|m| models.iter().any(|x| x == m))
                .or_else(|| current.filter(|m| models.iter().any(|x| x == m)))
                .or_else(|| models.first().cloned());
            st.models.set(models);
            st.selected_model.set(pick);
        });
    }

    fn begin_stream(self, placeholder: &str) {
        self.stream_text.set(String::new());
        self.stream_reasoning.set(String::new());
        self.streaming.set(Some(placeholder.to_string()));
    }

    /// Make `id` the active conversation. Idempotent: a `ChatView` that is
    /// already showing this conversation (loaded + routed) does nothing, which
    /// is what breaks the mount -> open -> route -> re-mount loop.
    pub fn open_chat(self, id: String) {
        let st = self;
        if st.is_open_chat(&id) && st.route.get_untracked() == Route::Chat(id.clone()) {
            return;
        }
        // the most recent request wins when chats are clicked quickly (A -> B -> C)
        LAST_OPEN_REQUEST.with(|r| *r.borrow_mut() = id.clone());
        spawn_local(async move {
            let loaded = load_conversation(&id).await;
            if LAST_OPEN_REQUEST.with(|r| *r.borrow() != id) {
                return;
            }
            match loaded {
                Ok(conv) => {
                    if !st.is_open_chat(&id) {
                        st.current.set(Some(conv));
                    }
                }
                Err(e) => eprintln!("nox: conversation_get failed: {e}"),
            }
            st.set_route(Route::Chat(id));
        });
    }

    pub fn new_chat(self, project_id: Option<String>) {
        let st = self;
        // Like Claude: a plain "new chat" is just the home composer; the
        // conversation row is created with the first message.
        if project_id.is_none() {
            st.current.set(None);
            st.open_artifact.set(None);
            st.set_route(Route::Home);
            return;
        }
        spawn_local(async move {
            match tauri::invoke::<CreateArgs, ConversationMeta>(
                "conversation_create",
                &CreateArgs { project_id },
            )
            .await
            {
                Ok(meta) => {
                    st.conversations.update(|v| {
                        v.retain(|m| m.id != meta.id);
                        v.insert(0, meta.clone());
                    });
                    let id = meta.id.clone();
                    if let Ok(conv) = load_conversation(&id).await {
                        st.current.set(Some(conv));
                    } else {
                        st.current.set(None);
                    }
                    st.streaming.set(None);
                    st.set_route(Route::Chat(id));
                }
                Err(e) => eprintln!("nox: conversation_create failed: {e}"),
            }
        });
    }

    pub fn reload_conversations(self) {
        let st = self;
        spawn_local(async move {
            let q = st.search_query.get_untracked();
            let res = if q.trim().is_empty() {
                tauri::invoke::<tauri::NoArgs, Vec<ConversationMeta>>(
                    "conversations_list",
                    &tauri::NoArgs {},
                )
                .await
            } else {
                tauri::invoke::<SearchArgs, Vec<ConversationMeta>>(
                    "conversations_search",
                    &SearchArgs { query: q },
                )
                .await
            };
            match res {
                Ok(list) => st.conversations.set(list),
                Err(e) => eprintln!("nox: conversations load failed: {e}"),
            }
        });
    }

    /// Send a user message. Creates the conversation when on Home.
    pub fn send(self, content: String, attachments: Vec<Attachment>) {
        let st = self;
        if st.streaming.get_untracked().is_some() {
            return;
        }
        spawn_local(async move {
            if content.trim().is_empty() && attachments.is_empty() {
                return;
            }
            let route = st.route.get_untracked();
            let mut conv_id = match &route {
                Route::Chat(id) => Some(id.clone()),
                _ => None,
            };
            if conv_id.is_none() {
                let project_id = match &route {
                    Route::Project(id) => Some(id.clone()),
                    _ => None,
                };
                match tauri::invoke::<CreateArgs, ConversationMeta>(
                    "conversation_create",
                    &CreateArgs { project_id },
                )
                .await
                {
                    Ok(meta) => {
                        st.conversations.update(|v| {
                            v.retain(|m| m.id != meta.id);
                            v.insert(0, meta.clone());
                        });
                        conv_id = Some(meta.id.clone());
                    }
                    Err(e) => {
                        eprintln!("nox: conversation_create failed: {e}");
                        return;
                    }
                }
            }
            let id = match conv_id {
                Some(id) => id,
                None => return,
            };
            let model = match st.selected_model.get_untracked() {
                Some(m) => m,
                None => {
                    st.settings_open.set(true);
                    return;
                }
            };

            let mut conv = match st.current.get_untracked() {
                Some(c) if c.meta.id == id => c,
                _ => match load_conversation(&id).await {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("nox: conversation_get failed: {e}");
                        return;
                    }
                },
            };

            let placeholder = uid();
            conv.messages.push(Message {
                id: uid(),
                role: Role::User,
                content: content.clone(),
                reasoning: String::new(),
                attachments: attachments.clone(),
                created_at: now_ms(),
            });
            conv.messages.push(Message {
                id: placeholder.clone(),
                role: Role::Assistant,
                content: String::new(),
                reasoning: String::new(),
                attachments: Vec::new(),
                created_at: now_ms(),
            });
            st.current.set(Some(conv));
            st.begin_stream(&placeholder);
            // Already routed here in the common case -> no redundant notify.
            st.set_route(Route::Chat(id.clone()));

            let req = ChatRequest {
                conversation_id: id.clone(),
                content,
                attachments,
                model,
                extended_thinking: st.extended_thinking.get_untracked(),
                style: st.style.get_untracked(),
                regenerate: false,
            };
            match tauri::invoke::<ReqArgs, String>("chat_send", &ReqArgs { req }).await {
                Ok(assistant_id) => st.adopt_stream_id(&assistant_id),
                Err(e) => st.fail_placeholder(&placeholder, e),
            }
        });
    }

    /// Re-run the reply for the last user message (backend: regenerate = true).
    pub fn regenerate(self) {
        let st = self;
        spawn_local(async move {
            let conv = match st.current.get_untracked() {
                Some(c) => c,
                None => return,
            };
            let model = match st.selected_model.get_untracked() {
                Some(m) => m,
                None => {
                    eprintln!("nox: no model selected");
                    return;
                }
            };
            let last_user = match conv.messages.iter().rev().find(|m| m.role == Role::User) {
                Some(m) => m.clone(),
                None => return,
            };

            let placeholder = uid();
            st.current.update(|c| {
                if let Some(cc) = c.as_mut() {
                    while cc.messages.last().map(|m| m.role == Role::Assistant).unwrap_or(false) {
                        cc.messages.pop();
                    }
                    cc.messages.push(Message {
                        id: placeholder.clone(),
                        role: Role::Assistant,
                        content: String::new(),
                        reasoning: String::new(),
                        attachments: Vec::new(),
                        created_at: now_ms(),
                    });
                }
            });
            st.begin_stream(&placeholder);

            let req = ChatRequest {
                conversation_id: conv.meta.id.clone(),
                content: last_user.content,
                attachments: last_user.attachments,
                model,
                extended_thinking: st.extended_thinking.get_untracked(),
                style: st.style.get_untracked(),
                regenerate: true,
            };
            match tauri::invoke::<ReqArgs, String>("chat_send", &ReqArgs { req }).await {
                Ok(assistant_id) => st.adopt_stream_id(&assistant_id),
                Err(e) => st.fail_placeholder(&placeholder, e),
            }
        });
    }

    /// `chat_send` itself failed (no provider, no base URL …): keep the bubble
    /// and show the reason in it.
    fn fail_placeholder(self, placeholder: &str, err: String) {
        self.current.update(|c| {
            if let Some(cc) = c.as_mut() {
                if let Some(m) = cc.messages.iter_mut().find(|m| m.id == placeholder) {
                    m.content = format!("⚠️ {err}");
                }
            }
        });
        self.streaming.set(None);
        self.stream_text.set(String::new());
        self.stream_reasoning.set(String::new());
    }

    pub fn stop(self) {
        let st = self;
        let conv_id = st.current.get_untracked().map(|c| c.meta.id);
        spawn_local(async move {
            if let Some(id) = conv_id {
                if let Err(e) =
                    tauri::call("chat_stop", &ConvArgs { conversation_id: id }).await
                {
                    eprintln!("nox: chat_stop failed: {e}");
                }
            }
            st.streaming.set(None);
            st.stream_text.set(String::new());
            st.stream_reasoning.set(String::new());
        });
    }

    /// Branch: drop the edited message and everything after it, then resend.
    pub fn edit_and_resend(self, msg_id: String, new_text: String) {
        let st = self;
        spawn_local(async move {
            let conv = match st.current.get_untracked() {
                Some(c) => c,
                None => return,
            };
            let id = conv.meta.id.clone();
            if let Err(e) = tauri::call(
                "messages_truncate",
                &TruncArgs {
                    conversation_id: id.clone(),
                    from_message_id: msg_id,
                },
            )
            .await
            {
                eprintln!("nox: messages_truncate failed: {e}");
                return;
            }
            if let Ok(fresh) = load_conversation(&id).await {
                st.current.set(Some(fresh));
            }
            st.send(new_text, Vec::new());
        });
    }

    /// Collapse/expand the sidebar instantly and persist the choice.
    pub fn toggle_sidebar(self) {
        let mut next = None;
        self.settings.update(|s| {
            if let Some(set) = s.as_mut() {
                set.sidebar_collapsed = !set.sidebar_collapsed;
                next = Some(set.clone());
            }
        });
        if let Some(s) = next {
            spawn_local(async move {
                let _ = tauri::call("settings_save", &SettingsArgs { settings: s }).await;
            });
        }
    }

    /// Re-read the settings from the backend (the popup window keeps living
    /// while settings change in the main window).
    pub fn reload_settings(self) {
        spawn_local(async move {
            if let Ok(s) = tauri::invoke::<tauri::NoArgs, Settings>("settings_get", &tauri::NoArgs {}).await {
                self.settings.set(Some(s));
            }
        });
    }

    /// Tell the backend the first frame is painted so it can show the window.
    pub fn signal_ready(self) {
        spawn_local(async move {
            let _ = tauri::call("app_ready", &tauri::NoArgs {}).await;
        });
    }

    pub fn save_settings(self, s: Settings) {
        let st = self;
        spawn_local(async move {
            if let Err(e) = tauri::call("settings_save", &SettingsArgs { settings: s.clone() }).await
            {
                eprintln!("nox: settings_save failed: {e}");
                return;
            }
            if !s.language.is_empty() {
                st.lang.set(s.language.clone());
            }
            let old_default = st.settings.get_untracked().and_then(|o| o.default_model);
            st.settings.set(Some(s.clone()));
            // only force the default when the user changed it in the settings
            let preferred = if s.default_model != old_default { s.default_model.clone() } else { None };
            st.load_models(preferred);
        });
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
