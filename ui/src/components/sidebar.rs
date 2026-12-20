//! Sidebar: collapse toggle, "New chat", search, starred + recent chats with a
//! per-chat context menu, Projects / Artifacts navigation and the user menu.

use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use nox_shared::{ConversationMeta, DEFAULT_TITLE};
use serde::Serialize;
use wasm_bindgen::JsCast;

use crate::icons::icon;
use crate::i18n::t;
use crate::state::{use_state, AppState, Route};

// ---- command args ----------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MetaArgs {
    meta: ConversationMeta,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeleteArgs {
    id: String,
}

// ---- local bridge to Tauri -------------------------------------------------
// The crate-root `tauri` helper is not reachable from this module, so the small
// fire-and-forget invoke used here is implemented locally (same wire format).
mod bridge {
    use serde::Serialize;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(
            js_namespace = ["window", "__TAURI__", "core"],
            js_name = invoke,
            catch
        )]
        async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
    }

    fn ser<A: Serialize>(a: &A) -> JsValue {
        a.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
            .unwrap_or(JsValue::NULL)
    }

    /// Fire-and-forget invoke for commands returning `()`.
    pub async fn call<A: Serialize>(cmd: &str, args: &A) -> Result<(), String> {
        match invoke_raw(cmd, ser(args)).await {
            Ok(_) => Ok(()),
            Err(e) => Err(e.as_string().unwrap_or_default()),
        }
    }
}

// ---- title display ---------------------------------------------------------

/// Display title for a conversation row.
///
/// Empty titles and the backend placeholder (`nox_shared::DEFAULT_TITLE`, which
/// covers both old DB rows and newly created chats) render as the *localized*
/// label, so a German UI never shows the English "New chat". Everything else --
/// generated titles and user renames -- is shown verbatim.
fn display_title(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() || trimmed == DEFAULT_TITLE {
        t("sidebar.new_chat")
    } else {
        trimmed.to_string()
    }
}

// ---- menu model -----------------------------------------------------------

/// One entry of a context menu. Kept local to the sidebar so the menu can be
/// rendered without depending on any other component's API.
#[derive(Clone)]
struct MenuAction {
    label: String,
    icon: &'static str,
    danger: bool,
    run: Rc<dyn Fn()>,
}

impl MenuAction {
    fn new(label: String, icon: &'static str, run: impl Fn() + 'static) -> Self {
        Self {
            label,
            icon,
            danger: false,
            run: Rc::new(run),
        }
    }

    fn danger(label: String, icon: &'static str, run: impl Fn() + 'static) -> Self {
        Self {
            label,
            icon,
            danger: true,
            run: Rc::new(run),
        }
    }
}

// ---- menu anchors ----------------------------------------------------------

/// Which floating menu a popup renders.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    Chat,
    Move,
    User,
}

/// Chat context menu anchor.
#[derive(Clone)]
struct ChatMenu {
    chat: ConversationMeta,
    x: f64,
    y: f64,
}

/// "Move to project" submenu anchor.
#[derive(Clone)]
struct MoveMenu {
    chat_id: String,
    x: f64,
    y: f64,
}

// ---- backend helpers -------------------------------------------------------

fn update_meta(st: AppState, meta: ConversationMeta) {
    spawn_local(async move {
        if let Err(e) = bridge::call("conversation_update", &MetaArgs { meta }).await {
            eprintln!("nox: conversation_update failed: {e}");
            return;
        }
        st.reload_conversations();
    });
}

fn rename_chat(st: AppState, chat: &ConversationMeta) {
    let Some(win) = web_sys::window() else {
        return;
    };
    let Ok(Some(answer)) = win.prompt_with_message(&t("sidebar.rename_chat")) else {
        return;
    };
    let title = answer.trim().to_string();
    if title.is_empty() {
        return;
    }
    let mut meta = chat.clone();
    meta.title = title;
    update_meta(st, meta);
}

fn toggle_star(st: AppState, chat: ConversationMeta) {
    let mut meta = chat;
    meta.starred = !meta.starred;
    update_meta(st, meta);
}

fn delete_chat(st: AppState, chat: ConversationMeta) {
    let Some(win) = web_sys::window() else {
        return;
    };
    if !win
        .confirm_with_message(&t("sidebar.delete_chat_confirm"))
        .unwrap_or(false)
    {
        return;
    }
    let id = chat.id.clone();
    spawn_local(async move {
        if let Err(e) = bridge::call("conversation_delete", &DeleteArgs { id: id.clone() }).await {
            eprintln!("nox: conversation_delete failed: {e}");
            return;
        }
        st.conversations.update(|v| v.retain(|c| c.id != id));
        let was_open = matches!(st.route.get_untracked(), Route::Chat(cid) if cid == id);
        if was_open {
            st.current.set(None);
            st.route.set(Route::Home);
        }
    });
}

fn apply_move(st: AppState, chat_id: String, project_id: Option<String>) {
    if let Some(chat) = st.conversations.get().into_iter().find(|c| c.id == chat_id) {
        let mut meta = chat;
        meta.project_id = project_id;
        update_meta(st, meta);
    }
}


// ---- reactive lists --------------------------------------------------------

fn starred_chats(st: AppState) -> Vec<ConversationMeta> {
    st.conversations.with(|v| v.iter().filter(|c| c.starred).cloned().collect())
}

fn recent_chats(st: AppState) -> Vec<ConversationMeta> {
    st.conversations.with(|v| v.iter().filter(|c| !c.starred).cloned().collect())
}

/// Recent chats bucketed like Claude: today, yesterday, last 7 days, last 30 days, older.
fn recent_groups(st: AppState) -> Vec<(&'static str, Vec<ConversationMeta>)> {
    let now = js_sys::Date::new_0();
    let midnight = js_sys::Date::new_with_year_month_day(now.get_full_year(), now.get_month() as i32, now.get_date() as i32)
        .get_time() as i64;
    const DAY: i64 = 86_400_000;
    let bounds: [(&'static str, i64); 4] = [
        ("sidebar.group.today", midnight),
        ("sidebar.group.yesterday", midnight - DAY),
        ("sidebar.group.week", midnight - 7 * DAY),
        ("sidebar.group.month", midnight - 30 * DAY),
    ];
    let mut groups: Vec<(&'static str, Vec<ConversationMeta>)> = Vec::new();
    for c in recent_chats(st) {
        let key = bounds
            .iter()
            .find(|(_, from)| c.updated_at >= *from)
            .map(|(k, _)| *k)
            .unwrap_or("sidebar.group.older");
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(c),
            None => groups.push((key, vec![c])),
        }
    }
    groups
}

// ---- menu item builders ----------------------------------------------------

fn chat_menu_items(
    st: AppState,
    menu: RwSignal<Option<ChatMenu>>,
    move_menu: RwSignal<Option<MoveMenu>>,
) -> Vec<MenuAction> {
    let Some(cm) = menu.get() else {
        return Vec::new();
    };
    let chat = cm.chat;
    let x = cm.x;
    let y = cm.y;
    let chat_id = chat.id.clone();

    let star_label = if chat.starred { t("sidebar.unstar") } else { t("sidebar.star") };
    let star_icon: &'static str = if chat.starred { "star-filled" } else { "star" };

    let star_target = chat.clone();
    let rename_target = chat.clone();
    let delete_target = chat.clone();
    let move_target_id = chat_id.clone();

    vec![
        MenuAction::new(star_label, star_icon, move || toggle_star(st, star_target.clone())),
        MenuAction::new(
            t("sidebar.rename_chat"),
            "edit",
            move || rename_chat(st, &rename_target),
        ),
        MenuAction::new(t("sidebar.move_to_project"), "folder", move || {
            move_menu.set(Some(MoveMenu {
                chat_id: move_target_id.clone(),
                x,
                y,
            }));
        }),
        MenuAction::danger(
            t("sidebar.delete_chat"),
            "trash",
            move || delete_chat(st, delete_target.clone()),
        ),
    ]
}

fn move_menu_items(st: AppState, move_menu: RwSignal<Option<MoveMenu>>) -> Vec<MenuAction> {
    let Some(mm) = move_menu.get() else {
        return Vec::new();
    };
    let chat_id = mm.chat_id;
    let first_target = chat_id.clone();
    let mut items = vec![MenuAction::new(t("sidebar.move.no_project"), "folder", move || {
        apply_move(st, first_target.clone(), None);
    })];
    for project in st.projects.get() {
        let target = chat_id.clone();
        let pid = project.id.clone();
        let name = project.name.clone();
        items.push(MenuAction::new(name, "folder", move || {
            apply_move(st, target.clone(), Some(pid.clone()));
        }));
    }
    items
}

fn user_menu_items(st: AppState) -> Vec<MenuAction> {
    vec![
        MenuAction::new(t("sidebar.new_chat"), "plus", move || st.new_chat(None)),
        MenuAction::new(t("sidebar.settings"), "settings", move || st.settings_open.set(true)),
    ]
}

// ---- menu popup -----------------------------------------------------------

/// Renders a small floating menu at the anchor position, or nothing at all when
/// no anchor is set. The entries are re-evaluated whenever an anchor changes.
fn popup_menu(
    st: AppState,
    kind: MenuKind,
    chat_menu: RwSignal<Option<ChatMenu>>,
    move_menu: RwSignal<Option<MoveMenu>>,
    user_menu: RwSignal<Option<(f64, f64)>>,
) -> impl IntoView {
    view! {
        {move || {
            let pos: Option<(f64, f64)> = match kind {
                MenuKind::Chat => chat_menu.get().map(|c| (c.x, c.y)),
                MenuKind::Move => move_menu.get().map(|m| (m.x, m.y)),
                MenuKind::User => user_menu.get(),
            };
            let Some((x, y)) = pos else {
                return None;
            };
            let entries: Vec<MenuAction> = match kind {
                MenuKind::Chat => chat_menu_items(st, chat_menu, move_menu),
                MenuKind::Move => move_menu_items(st, move_menu),
                MenuKind::User => user_menu_items(st),
            };
            let (vw, vh) = web_sys::window()
                .map(|w| {
                    (
                        w.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1200.0),
                        w.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(800.0),
                    )
                })
                .unwrap_or((1200.0, 800.0));
            let left = x.min(vw - 232.0).max(8.0);
            // the user menu opens upwards from the footer, the others downwards
            let style = if matches!(kind, MenuKind::User) {
                format!("left:{left}px;bottom:{}px", (vh - y).max(8.0))
            } else {
                let top = y.min(vh - 8.0 - 44.0 * entries.len() as f64).max(8.0);
                format!("left:{left}px;top:{top}px")
            };
            let close = move || match kind {
                MenuKind::Chat => chat_menu.set(None),
                MenuKind::Move => move_menu.set(None),
                MenuKind::User => user_menu.set(None),
            };
            Some(view! {
                <div
                    class="menu-backdrop"
                    on:click=move |_| close()
                    on:contextmenu=move |ev: web_sys::MouseEvent| { ev.prevent_default(); close(); }
                ></div>
                <div class="menu menu--ctx" style=style>
                    {entries
                        .into_iter()
                        .map(|a| {
                            let run = a.run.clone();
                            let label = a.label.clone();
                            let glyph = a.icon;
                            let danger = a.danger;
                            view! {
                                <button
                                    type="button"
                                    class=move || {
                                        if danger {
                                            "menu__item menu__item--danger"
                                        } else {
                                            "menu__item"
                                        }
                                    }
                                    on:click=move |_| {
                                        (run)();
                                        match kind {
                                            MenuKind::Chat => chat_menu.set(None),
                                            MenuKind::Move => move_menu.set(None),
                                            MenuKind::User => user_menu.set(None),
                                        };
                                    }
                                >
                                    <span class="menu__icon">{icon(glyph)}</span>
                                    <span class="menu__label">{label}</span>
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            })
        }}
    }
}

// ---- one chat row ----------------------------------------------------------

fn chat_row(st: AppState, chat: ConversationMeta, menu: RwSignal<Option<ChatMenu>>) -> impl IntoView {
    let id = chat.id.clone();
    // Placeholder ("New chat" / empty) titles render localized; real titles do not.
    let title = display_title(&chat.title);
    let title_attr = title.clone();
    let starred = chat.starred;

    let row_st = st;
    let row_menu = menu;
    let class_id = id.clone();
    let click_id = id.clone();

    let more_chat = chat.clone();
    view! {
        <div
            class=move || {
                let active = match row_st.route.get() {
                    Route::Chat(cid) => cid == class_id,
                    _ => false,
                };
                if active { "sidebar__chat sidebar__chat--active" } else { "sidebar__chat" }
            }
            title=title_attr
            on:click=move |_| {
                row_menu.set(None);
                row_st.open_chat(click_id.clone());
            }
            on:contextmenu=move |ev: web_sys::MouseEvent| {
                ev.prevent_default();
                row_menu.set(Some(ChatMenu {
                    chat: chat.clone(),
                    x: ev.client_x() as f64,
                    y: ev.client_y() as f64,
                }));
            }
        >
            <span class="sidebar__chat-title">{title}</span>
            {starred.then(|| view! { <span class="sidebar__chat-star">{icon("star-filled")}</span> })}
            <button
                type="button"
                class="sidebar__chat-more"
                title=t("sidebar.more")
                on:click=move |ev: web_sys::MouseEvent| {
                    ev.stop_propagation();
                    let r = event_target::<web_sys::Element>(&ev).get_bounding_client_rect();
                    row_menu.set(Some(ChatMenu {
                        chat: more_chat.clone(),
                        x: r.left(),
                        y: r.bottom() + 4.0,
                    }));
                }
            >
                {icon("more")}
            </button>
        </div>
    }
}

// ---- sidebar ---------------------------------------------------------------

#[component]
pub fn Sidebar() -> impl IntoView {
    let st = use_state();

    // Local toggle wins over the persisted flag, so collapsing works instantly
    // and the choice is written back to settings.
    let is_collapsed = move || st.settings.with(|s| s.as_ref().map(|s| s.sidebar_collapsed).unwrap_or(false));

    let chat_menu = RwSignal::new(None::<ChatMenu>);
    let move_menu = RwSignal::new(None::<MoveMenu>);
    let user_menu = RwSignal::new(None::<(f64, f64)>);

    let close_all = move || {
        chat_menu.set(None);
        move_menu.set(None);
    };

    let projects_route = move || matches!(st.route.get(), Route::Projects | Route::Project(_));
    let artifacts_route = move || matches!(st.route.get(), Route::Artifacts);
    let code_route = move || matches!(st.route.get(), Route::Code | Route::CodeSession(_));

    let chat_menu_popup =
        popup_menu(st, MenuKind::Chat, chat_menu, move_menu, user_menu);
    let move_menu_popup =
        popup_menu(st, MenuKind::Move, chat_menu, move_menu, user_menu);
    let user_menu_popup =
        popup_menu(st, MenuKind::User, chat_menu, move_menu, user_menu);

    let initials = move || {
        let name = st.settings.with(|s| s.as_ref().map(|s| s.full_name.clone()).unwrap_or_default());
        let letters: String = name
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect::<String>()
            .to_uppercase();
        if letters.is_empty() { "N".to_string() } else { letters }
    };
    let user_name = move || {
        let name = st.settings.with(|s| s.as_ref().map(|s| s.full_name.clone()).unwrap_or_default());
        if name.trim().is_empty() { t("sidebar.user") } else { name }
    };
    let has_starred = move || st.conversations.with(|c| c.iter().any(|c| c.starred));
    let model_name = move || st.selected_model.with(|m| m.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| "Nox".into()));

    view! {
        <aside class=move || if is_collapsed() { "sidebar sidebar--collapsed" } else { "sidebar" }>
            <nav class="sidebar__nav">
                <button
                    type="button"
                    class="sidebar__row sidebar__row--new"
                    title=t("sidebar.new_chat")
                    on:click=move |_| {
                        close_all();
                        st.new_chat(None);
                    }
                >
                    <span class="sidebar__row-icon sidebar__row-icon--accent">{icon("plus")}</span>
                    <span class="sidebar__row-label">{t("sidebar.new_chat")}</span>
                    <kbd class="sidebar__kbd">"Ctrl ⇧ O"</kbd>
                </button>
                <label class="sidebar__row sidebar__search" title=t("sidebar.search")>
                    <span class="sidebar__row-icon">{icon("search")}</span>
                    <input
                        id="search-input"
                        class="sidebar__search-input"
                        type="search"
                        placeholder=t("sidebar.search")
                        prop:value=move || st.search_query.get()
                        on:input=move |ev: web_sys::Event| {
                            st.search_query.set(event_target_value(&ev));
                            st.reload_conversations();
                        }
                    />
                </label>
                <button
                    type="button"
                    class=move || if projects_route() { "sidebar__row sidebar__row--active" } else { "sidebar__row" }
                    title=t("sidebar.projects")
                    on:click=move |_| {
                        close_all();
                        st.set_route(Route::Projects);
                    }
                >
                    <span class="sidebar__row-icon">{icon("folder")}</span>
                    <span class="sidebar__row-label">{t("sidebar.projects")}</span>
                </button>
                <button
                    type="button"
                    class=move || if artifacts_route() { "sidebar__row sidebar__row--active" } else { "sidebar__row" }
                    title=t("sidebar.artifacts")
                    on:click=move |_| {
                        close_all();
                        st.set_route(Route::Artifacts);
                    }
                >
                    <span class="sidebar__row-icon">{icon("box")}</span>
                    <span class="sidebar__row-label">{t("sidebar.artifacts")}</span>
                </button>
                <button
                    type="button"
                    class=move || if code_route() { "sidebar__row sidebar__row--active" } else { "sidebar__row" }
                    title=t("sidebar.code")
                    on:click=move |_| {
                        close_all();
                        st.set_route(Route::Code);
                    }
                >
                    <span class="sidebar__row-icon">{icon("terminal")}</span>
                    <span class="sidebar__row-label">{t("sidebar.code")}</span>
                </button>
            </nav>

            <div class="sidebar__scroll">
                <Show when=has_starred>
                    <div class="sidebar__section">
                        <div class="sidebar__section-title">{t("sidebar.starred")}</div>
                        {move || starred_chats(st).into_iter().map(|c| chat_row(st, c, chat_menu)).collect_view()}
                    </div>
                </Show>
                {move || {
                    let groups = recent_groups(st);
                    if groups.is_empty() && !has_starred() {
                        view! {
                            <div class="sidebar__section">
                                <div class="sidebar__empty">{t("sidebar.no_chats")}</div>
                            </div>
                        }.into_any()
                    } else {
                        groups.into_iter().map(|(key, list)| view! {
                            <div class="sidebar__section">
                                <div class="sidebar__section-title">{t(key)}</div>
                                {list.into_iter().map(|c| chat_row(st, c, chat_menu)).collect_view()}
                            </div>
                        }).collect_view().into_any()
                    }
                }}
            </div>

            <div class="sidebar__footer">
                <button
                    type="button"
                    class="sidebar__user"
                    title=t("sidebar.user_menu")
                    on:click=move |ev: web_sys::MouseEvent| {
                        let r = event_target::<web_sys::Element>(&ev).get_bounding_client_rect();
                        user_menu.set(Some((r.left(), r.top() - 8.0)));
                    }
                >
                    <span class="sidebar__avatar">{initials}</span>
                    <span class="sidebar__user-text">
                        <span class="sidebar__user-name">{user_name}</span>
                        <span class="sidebar__user-sub">{model_name}</span>
                    </span>
                </button>
                <button
                    type="button"
                    class="sidebar__gear"
                    title=move || t("sidebar.settings")
                    on:click=move |_| st.settings_open.set(true)
                >
                    {icon("settings")}
                </button>
            </div>
        </aside>

        {chat_menu_popup}
        {move_menu_popup}
        {user_menu_popup}
    }
}
