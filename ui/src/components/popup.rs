//! Voice popup UI.
//!
//! This component is mounted *standalone* inside the transparent Tauri
//! "popup" window (`index.html#/popup`). It therefore has **no** `AppState`
//! context: it never calls `use_state`, it only listens to backend events and
//! talks to the three commands it needs (`voice_set_muted`, `popup_hide`).
//!
//! Rendering contract:
//! * the whole window is transparent and click-through,
//! * a layered blue glow in the bottom-right corner follows the mic level
//!   through the `--level` CSS custom property (written at most once per
//!   animation frame),
//! * a phase class (`popup--listening` / `--thinking` / `--speaking` /
//!   `--muted`) is kept on `<html>` and `<body>`,
//! * two 52px glassy round buttons (mic toggle + close).

use std::cell::Cell;
use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;

use crate::icons::icon;

const EVT_STATE: &str = "voice://state";

const CMD_SET_MUTED: &str = "voice_set_muted";
const CMD_POPUP_HIDE: &str = "popup_hide";

/// Level delta considered worth re-writing to the DOM.
const LEVEL_EPSILON: f32 = 0.004;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = requestAnimationFrame)]
    fn request_animation_frame(cb: &Closure<dyn FnMut()>) -> i32;
}

// ---------------------------------------------------------------------------
// Local Tauri bridge (kept here so the popup works even without the shared
// `crate::tauri` module).
// ---------------------------------------------------------------------------

mod popup_tauri {
    use serde::{Deserialize, Serialize};
    use wasm_bindgen::closure::Closure;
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

    /// Fire-and-forget invoke for commands returning `()`.
    pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
        invoke_raw(cmd, ser(args))
            .await
            .map(|_| ())
            .map_err(|e| e.as_string().unwrap_or_default())
    }

    /// Listen to a backend event for the whole app lifetime.
    pub fn listen<T: serde::de::DeserializeOwned + 'static>(
        event: &'static str,
        mut f: impl FnMut(T) + 'static,
    ) {
        let cb = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
            if let Ok(p) = js_sys::Reflect::get(&ev, &JsValue::from_str("payload")) {
                if let Ok(v) = serde_wasm_bindgen::from_value::<T>(p) {
                    f(v)
                }
            }
        });
        leptos::task::spawn_local(async move {
            listen_raw(event, &cb).await;
            cb.forget();
        });
    }

    #[derive(Serialize)]
    pub struct NoArgs {}
}

use popup_tauri as tauri;

// ---------------------------------------------------------------------------
// Event payloads (tolerant: the backend may name things `level`/`rms`/`volume`,
// `phase`/`state`).
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct VoiceStateEvent {
    #[serde(default)]
    level: Option<f32>,
    #[serde(default)]
    rms: Option<f32>,
    #[serde(default)]
    volume: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
    #[serde(default, alias = "is_muted")]
    is_muted: Option<bool>,
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

impl VoiceStateEvent {
    fn reported_level(&self) -> Option<f32> {
        self.level.or(self.rms).or(self.volume)
    }
    fn reported_muted(&self) -> Option<bool> {
        self.muted.or(self.is_muted)
    }
    fn reported_phase(&self) -> Option<&str> {
        self.phase.as_deref().or(self.state.as_deref())
    }
}

#[derive(Debug, Serialize)]
struct MuteArgs {
    muted: bool,
}

// ---------------------------------------------------------------------------
// Phase
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Phase {
    #[default]
    Listening,
    Thinking,
    Speaking,
}

impl Phase {
    fn class(self) -> &'static str {
        match self {
            Phase::Listening => "popup--listening",
            Phase::Thinking => "popup--thinking",
            Phase::Speaking => "popup--speaking",
        }
    }

    fn parse(raw: &str) -> Option<Phase> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "listening" | "idle" | "recording" | "mic" => Some(Phase::Listening),
            "thinking" | "processing" | "pending" | "busy" => Some(Phase::Thinking),
            "speaking" | "tts" | "reply" | "talking" => Some(Phase::Speaking),
            _ => None,
        }
    }
}

const MUTED_CLASS: &str = "popup--muted";
const ROOT_CLASS: &str = "popup-root";

// ---------------------------------------------------------------------------
// Tiny DOM helpers (no `web_sys` feature surface needed: `js_sys::Reflect` only)
// ---------------------------------------------------------------------------

fn global_document() -> Option<JsValue> {
    js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("document")).ok()
}

/// `obj.method(...args)` — returns false when the object is missing the method.
fn call_method(obj: &JsValue, method: &str, args: &[&JsValue]) -> bool {
    let Ok(func) = js_sys::Reflect::get(obj, &JsValue::from_str(method)) else {
        return false;
    };
    let Some(f) = func.dyn_ref::<js_sys::Function>() else {
        return false;
    };
    let argv = js_sys::Array::new();
    for a in args {
        argv.push(*a);
    }
    f.apply(obj, &argv).is_ok()
}

fn root_elements() -> impl Iterator<Item = JsValue> {
    let doc = global_document();
    let keys = ["documentElement", "body"];
    keys.into_iter().filter_map(move |key| {
        let doc = doc.clone()?;
        let el = js_sys::Reflect::get(&doc, &JsValue::from_str(key)).ok()?;
        if el.is_undefined() || el.is_null() {
            None
        } else {
            Some(el)
        }
    })
}

/// Adds `popup-root` to `<html>` and `<body>` so the window is transparent.
/// Returns true when at least one element took the class (body may not exist
/// yet on the very first frame).
fn mark_popup_root() -> bool {
    let name = JsValue::from_str(ROOT_CLASS);
    let mut ok = false;
    for el in root_elements() {
        if let Some(list) = js_sys::Reflect::get(&el, &JsValue::from_str("classList")).ok() {
            if call_method(&list, "add", &[&name]) {
                ok = true;
            }
        }
    }
    ok
}

/// Swaps the phase class on the roots.
fn set_root_classes(prev: Option<&'static str>, next: &'static str) {
    let prev_name = prev.map(JsValue::from_str);
    let next_name = JsValue::from_str(next);
    for el in root_elements() {
        if let Some(list) = js_sys::Reflect::get(&el, &JsValue::from_str("classList")).ok() {
            if let Some(p) = prev_name.as_ref() {
                if p.as_string().as_deref() != Some(next) {
                    call_method(&list, "remove", &[p]);
                }
            }
            call_method(&list, "add", &[&next_name]);
        }
    }
}

/// Writes `--level` on the document root; the glow reads it from CSS.
fn set_root_level(level: f32) {
    let doc = match global_document() {
        Some(d) => d,
        None => return,
    };
    let Ok(el) = js_sys::Reflect::get(&doc, &JsValue::from_str("documentElement")) else {
        return;
    };
    let Ok(style) = js_sys::Reflect::get(&el, &JsValue::from_str("style")) else {
        return;
    };
    let value = JsValue::from_str(&format!("{level:.3}"));
    call_method(
        &style,
        "setProperty",
        &[&JsValue::from_str("--level"), &value],
    );
}

#[derive(Default)]
struct RefCellSlot(std::cell::RefCell<Option<Closure<dyn FnMut()>>>);

/// Self-rescheduling animation-frame loop with a single, reused closure.
fn start_frame_loop(mut tick: impl FnMut() + 'static) {
    let slot: Rc<RefCellSlot> = Rc::new(RefCellSlot::default());
    let slot_for_cb = Rc::clone(&slot);
    let closure = Closure::<dyn FnMut()>::new(move || {
        tick();
        if let Some(cb) = slot_for_cb.0.borrow().as_ref() {
            request_animation_frame(cb);
        }
    });
    *slot.0.borrow_mut() = Some(closure);
    {
        let guard = slot.0.borrow();
        if let Some(cb) = guard.as_ref() {
            request_animation_frame(cb);
        }
    }
}

// ---------------------------------------------------------------------------
// Component
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct Turn {
    user: String,
    reply: String,
}

#[derive(Debug, Deserialize)]
struct DeltaEvent {
    conversation_id: String,
    content: String,
    #[serde(default)]
    done: bool,
}

#[component]
pub fn Popup() -> impl IntoView {
    let st = crate::state::use_state();
    // Latest level reported by the backend; consumed by the frame loop.
    let pending_level = RwSignal::new(0.0f32);
    let phase = RwSignal::new(Phase::Listening);
    let muted = RwSignal::new(false);
    let turns = RwSignal::new(Vec::<Turn>::new());
    let voice_conv = RwSignal::new(String::new());
    let conversation_mode = Memo::new(move |_| {
        st.settings.with(|s| s.as_ref().map(|s| s.voice_mode == "conversation").unwrap_or(false))
    });

    // Frame loop: level throttling + "first frame painted" -> show the window.
    let last_applied = Rc::new(Cell::new(0.0f32));
    let marked = Rc::new(Cell::new(false));
    let last_applied_for_tick = Rc::clone(&last_applied);
    let marked_for_tick = Rc::clone(&marked);
    start_frame_loop(move || {
        if !marked_for_tick.get() && mark_popup_root() {
            marked_for_tick.set(true);
            spawn_local(async move {
                let _ = tauri::call("popup_ready", &tauri::NoArgs {}).await;
            });
        }
        let level = pending_level.get_untracked();
        if (level - last_applied_for_tick.get()).abs() > LEVEL_EPSILON {
            last_applied_for_tick.set(level);
            set_root_level(level);
        }
    });

    // Phase / muted class on <html> + <body>.
    let applied_class: Cell<Option<&'static str>> = Cell::new(None);
    Effect::new(move |_| {
        let next: &'static str = if muted.get() { MUTED_CLASS } else { phase.get().class() };
        set_root_classes(applied_class.get(), next);
        applied_class.set(Some(next));
    });

    // voice://state — level, phase and mute state.
    tauri::listen::<VoiceStateEvent>(EVT_STATE, move |ev| {
        if let Some(level) = ev.reported_level() {
            pending_level.set(level.clamp(0.0, 1.0));
        }
        if let Some(m) = ev.reported_muted() {
            muted.set(m);
        }
        if let Some(p) = ev.reported_phase().and_then(Phase::parse) {
            phase.set(p);
        }
    });

    // A new voice session: settings may have changed in the main window.
    tauri::listen::<serde_json::Value>("voice://opened", move |_| {
        turns.set(Vec::new());
        voice_conv.set(String::new());
        muted.set(false);
        phase.set(Phase::Listening);
        st.reload_settings();
    });
    tauri::listen::<String>("voice://transcript", move |text| {
        turns.update(|t| t.push(Turn { user: text, reply: String::new() }));
    });
    tauri::listen::<(String, String)>("voice://local", move |(user, reply)| {
        turns.update(|t| t.push(Turn { user, reply }));
    });
    tauri::listen::<String>("voice://conversation", move |id| voice_conv.set(id));
    tauri::listen::<DeltaEvent>("chat://delta", move |d| {
        if d.conversation_id != voice_conv.get_untracked() || d.content.is_empty() {
            return;
        }
        let _ = d.done;
        turns.update(|t| {
            if let Some(last) = t.last_mut() {
                last.reply.push_str(&d.content);
            }
        });
    });

    // keep the transcript scrolled to the newest line
    let scroller = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        turns.track();
        if let Some(el) = scroller.get() {
            el.set_scroll_top(el.scroll_height());
        }
    });

    let toggle_mute = move |_| {
        let next = !muted.get();
        muted.set(next);
        phase.set(Phase::Listening);
        let args = MuteArgs { muted: next };
        spawn_local(async move {
            if let Err(e) = tauri::call(CMD_SET_MUTED, &args).await {
                eprintln!("voice_set_muted failed: {e}");
                muted.set(!next);
            }
        });
    };

    let close = move |_| {
        spawn_local(async move {
            if tauri::call("voice_close", &tauri::NoArgs {}).await.is_err() {
                let _ = tauri::call(CMD_POPUP_HIDE, &tauri::NoArgs {}).await;
            }
        });
    };

    let status = move || {
        if muted.get() {
            crate::i18n::t("voice.muted")
        } else {
            crate::i18n::t(match phase.get() {
                Phase::Listening => "voice.listening",
                Phase::Thinking => "voice.thinking",
                Phase::Speaking => "voice.speaking",
            })
        }
    };

    let controls = move || {
        view! {
            <div class="popup__controls">
                <button
                    type="button"
                    class="popup__btn"
                    class:popup__btn--off=move || muted.get()
                    title=move || crate::i18n::t(if muted.get() { "voice.unmute" } else { "voice.mute" })
                    aria-pressed=move || muted.get().to_string()
                    on:click=toggle_mute
                >
                    {move || icon(if muted.get() { "mic-off" } else { "mic" })}
                </button>
                <button
                    type="button"
                    class="popup__btn popup__btn--close"
                    title=move || crate::i18n::t("voice.close")
                    on:click=close
                >
                    {icon("x")}
                </button>
            </div>
        }
    };

    view! {
        <Show
            when=move || conversation_mode.get()
            fallback=move || view! {
                <div class="popup">
                    <div class="popup__glow" aria-hidden="true">
                        <span class="popup__blob popup__blob--halo"></span>
                        <span class="popup__blob popup__blob--mid"></span>
                        <span class="popup__blob popup__blob--core"></span>
                    </div>
                    {controls}
                </div>
            }
        >
            <div class="vpanel">
                <div class="vpanel__head">
                    <span class="vpanel__logo">{crate::icons::logo_mark()}</span>
                    <span class="vpanel__title">"Nox"</span>
                    <span class="vpanel__status">{status}</span>
                </div>
                <div class="vpanel__log" node_ref=scroller>
                    <Show when={move || turns.with(|t| t.is_empty())}>
                        <p class="vpanel__hint">{move || crate::i18n::t("voice.hint")}</p>
                    </Show>
                    <For
                        each={move || turns.get().into_iter().enumerate().collect::<Vec<_>>()}
                        key={|(i, t): &(usize, Turn)| (*i, t.reply.len(), t.user.len())}
                        children=move |(_, turn)| {
                            let html = crate::markdown::render(&crate::components::message::strip_memory_tags(turn.reply.clone()));
                            let has_reply = !turn.reply.trim().is_empty();
                            view! {
                                <div class="vpanel__turn">
                                    <div class="vpanel__user">{turn.user}</div>
                                    <Show when=move || has_reply>
                                        <div class="vpanel__reply" inner_html=html.clone()></div>
                                    </Show>
                                </div>
                            }
                        }
                    />
                </div>
                <div class="vpanel__foot">
                    <div class="vpanel__orb" aria-hidden="true">
                        <span class="vpanel__orb-glow"></span>
                        <span class="vpanel__orb-core"></span>
                    </div>
                    {controls}
                </div>
            </div>
        </Show>
    }
}
