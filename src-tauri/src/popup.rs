//! Frameless, transparent, always-on-top voice popup window + system tray.
//!
//! IMPORTANT (Tauri 2): `WebviewWindowBuilder::build()` dispatches the actual
//! window creation onto the main thread and *blocks* until it is done. Calling
//! it from a synchronous command (which Tauri runs on the main thread) or from
//! the tray / global-shortcut handlers therefore deadlocks the event loop:
//! the webview stays `about:blank` and the IPC promise never resolves.
//! Every window operation below is thus funnelled through
//! `AppHandle::run_on_main_thread`, which never blocks its caller, and the
//! commands themselves are `async` (Tauri 2 executes async commands on a worker
//! thread), so dispatching to the main thread is always safe.
//!
//! Note on clones: `run_on_main_thread(&self, ...)` borrows the handle, so the
//! `AppHandle` used inside each closure must be a separate clone of the receiver,
//! otherwise the move into the closure conflicts with the borrow (E0505).

use nox_shared::VoiceState;
use nox_shared::VoicePhase;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const POPUP_LABEL: &str = "popup";
/// Overlay mode: a glow that sits flush in the corner above the taskbar.
const OVERLAY_W: f64 = 380.0;
const OVERLAY_H: f64 = 260.0;
/// Conversation mode: a panel with the live chat (like the mobile voice mode).
const CONVO_W: f64 = 400.0;
const CONVO_H: f64 = 600.0;
const CONVO_MARGIN: f64 = 12.0;

/// The popup page reports its first paint; until then the window stays hidden
/// so no white/black rectangle ever flashes up.
static POPUP_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Cached voice mode (true = conversation). Updated on show_impl and by refresh_mode.
static CACHED_CONVERSATION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Refresh the cached conversation mode from the database.
/// Call this whenever settings change (e.g. from settings_save).
pub fn refresh_mode(state: &crate::AppState) {
    let conv = state.db.lock().settings_get().voice_mode == "conversation";
    CACHED_CONVERSATION.store(conv, std::sync::atomic::Ordering::SeqCst);
}

fn mode(app: &AppHandle) -> (f64, f64, f64) {
    let conversation = CACHED_CONVERSATION.load(std::sync::atomic::Ordering::SeqCst);
    if conversation {
        (CONVO_W, CONVO_H, CONVO_MARGIN)
    } else {
        (OVERLAY_W, OVERLAY_H, 0.0)
    }
}

/// URL of the popup route inside the embedded UI bundle.
/// The `#/popup` fragment is preserved by the custom protocol, so `ui/src/main.rs`
/// mounts the standalone `Popup` component (no transcript text) directly.
const POPUP_URL: &str = "index.html#/popup";

/// Show (or create + show) the popup window, positioned bottom-right of the
/// primary monitor.
///
/// Safe to call from any thread (including the main thread): the work is queued
/// onto the main event loop and this returns immediately, so IPC commands always
/// resolve quickly with `Ok`.
pub fn show(app: &AppHandle) -> Result<(), String> {
    let app_for_main = app.clone();
    let app2 = app.clone();
    app_for_main
        .run_on_main_thread(move || {
            let app = app2;
            if let Err(e) = show_impl(&app) {
                eprintln!("[nox] popup show failed: {e}");
            }
        })
        .map_err(|e| e.to_string())
}

/// Actual window creation / positioning / show. Must only run on the main thread.
fn show_impl(app: &AppHandle) -> Result<(), String> {
    refresh_mode(&app.state::<crate::AppState>());
    let (w, h, margin) = mode(app);
    let mut created = false;
    let win: WebviewWindow = match app.get_webview_window(POPUP_LABEL) {
        Some(w) => w,
        None => {
            created = true;
            POPUP_READY.store(false, std::sync::atomic::Ordering::SeqCst);
            WebviewWindowBuilder::new(app, POPUP_LABEL, WebviewUrl::App(POPUP_URL.into()))
                .inner_size(w, h)
                .transparent(true)
                .background_color(tauri::window::Color(0, 0, 0, 0))
                .decorations(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .resizable(false)
                .shadow(false)
                // an overlay: never takes the keyboard focus from the app you work in
                .focused(false)
                .focusable(false)
                .visible(false)
                .build()
                .map_err(|e| e.to_string())?
        }
    };
    let _ = win.set_size(tauri::LogicalSize::new(w, h));
    position_bottom_right(app, &win, w, h, margin);
    crate::voice::touch_activity(); // restart the idle timer for every opening
    let _ = app.emit_to(POPUP_LABEL, "voice://opened", ());

    // Defensive: if the fragment was dropped while resolving the asset URL, make
    // sure the popup route is requested before the page scripts run. This is a
    // no-op when the URL already carries `#/popup`.
    let _ = win.eval(
        "if (!location.hash || location.hash.indexOf('#/popup') !== 0) { \
         location.replace(location.pathname + location.search + '#/popup'); }",
    );

    if created {
        let protect = app.state::<crate::AppState>().db.lock().settings_get().screen_protection;
        crate::desktop::set_screen_protection(app, protect);
    }
    if created || !POPUP_READY.load(std::sync::atomic::Ordering::SeqCst) {
        // shown by `popup_ready` after the first paint; safety net if that never comes
        let app2 = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            let app3 = app2.clone();
            let _ = app2.run_on_main_thread(move || {
                if let Some(w) = app3.get_webview_window(POPUP_LABEL) {
                    if !w.is_visible().unwrap_or(true) {
                        let _ = w.show();
                    }
                } else {
                    eprintln!("[nox] popup safety-net: window not found");
                }
            }).map_err(|e| eprintln!("[nox] popup safety-net dispatch failed: {e}"));
        });
        return Ok(());
    }
    win.show().map_err(|e| e.to_string())?;
    Ok(())
}

/// Overlay mode: the glow must not block the desktop. The window ignores the
/// mouse everywhere except over the two buttons; a light 25 Hz poll of the
/// cursor position flips that only when the cursor crosses the button area.
pub fn start_click_through(app: AppHandle) {
    std::thread::Builder::new()
        .name("nox-popup-hit".into())
        .spawn(move || {
            let mut ignoring: Option<bool> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(40));
                let Some(win) = app.get_webview_window(POPUP_LABEL) else {
                    ignoring = None;
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    continue;
                };
                if !win.is_visible().unwrap_or(false) {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    continue;
                }
                let (_, _, margin) = mode(&app);
                let want_ignore = if margin > 0.0 {
                    false // conversation panel: fully interactive
                } else {
                    let (Ok(cursor), Ok(pos), Ok(size), Ok(scale)) =
                        (app.cursor_position(), win.outer_position(), win.outer_size(), win.scale_factor())
                    else {
                        continue;
                    };
                    // buttons: 2 x 52 px + 10 px gap, 20 px from the right/bottom edge (+ slack)
                    let right = f64::from(pos.x) + f64::from(size.width) - 12.0 * scale;
                    let bottom = f64::from(pos.y) + f64::from(size.height) - 12.0 * scale;
                    let left = right - 130.0 * scale;
                    let top = bottom - 68.0 * scale;
                    !(cursor.x >= left && cursor.x <= right && cursor.y >= top && cursor.y <= bottom)
                };
                if ignoring != Some(want_ignore) {
                    if win.set_ignore_cursor_events(want_ignore).is_ok() {
                        ignoring = Some(want_ignore);
                    }
                }
            }
        })
        .ok();
}

/// Called by the popup page once it has painted its first (transparent) frame.
#[tauri::command]
pub async fn popup_ready(app: AppHandle) -> Result<(), String> {
    POPUP_READY.store(true, std::sync::atomic::Ordering::SeqCst);
    let app2 = app.clone();
    app.run_on_main_thread(move || {
        if let Some(w) = app2.get_webview_window(POPUP_LABEL) {
            let _ = w.show();
        }
    })
    .map_err(|e| e.to_string())
}

/// Flush into the bottom-right corner of the primary monitor's *work area*
/// (the screen minus the taskbar), computed in physical pixels so it is exact
/// at any DPI scaling (the old logical math drifted upwards at 125/150 %).
fn position_bottom_right(app: &AppHandle, win: &WebviewWindow, w: f64, h: f64, margin: f64) {
    let monitor = match app.primary_monitor() {
        Ok(Some(m)) => m,
        _ => return,
    };
    let scale = monitor.scale_factor().max(0.5);
    let area = monitor.work_area();
    let pw = (w * scale).round() as i32;
    let ph = (h * scale).round() as i32;
    let m = (margin * scale).round() as i32;
    let x = area.position.x + area.size.width as i32 - pw - m;
    let y = area.position.y + area.size.height as i32 - ph - m;
    let _ = win.set_position(tauri::PhysicalPosition::new(x.max(area.position.x), y.max(area.position.y)));
}

/// Hide the popup (no-op if it does not exist). Never blocks the caller.
pub fn hide(app: &AppHandle) -> Result<(), String> {
    let app_for_main = app.clone();
    let app2 = app.clone();
    app_for_main
        .run_on_main_thread(move || {
            let app = app2;
            if let Err(e) = hide_impl(&app) {
                eprintln!("[nox] popup hide failed: {e}");
            }
        })
        .map_err(|e| e.to_string())
}

/// Actual hide. Must only run on the main thread.
fn hide_impl(app: &AppHandle) -> Result<(), String> {
    match app.get_webview_window(POPUP_LABEL) {
        Some(w) => w.hide().map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// Hotkey / tray toggle: hide when visible, show otherwise.
///
/// Runs entirely inside one main-thread closure, so it is safe from both the
/// global-shortcut handler and the tray menu (both of which execute on the main
/// thread) as well as from background threads.
pub fn toggle(app: &AppHandle) {
    let app_for_main = app.clone();
    let app2 = app.clone();
    if let Err(e) = app_for_main.run_on_main_thread(move || {
        let app = app2;
        let visible = app
            .get_webview_window(POPUP_LABEL)
            .map(|w| w.is_visible().unwrap_or(false))
            .unwrap_or(false);
        let result = if visible {
            hide_impl(&app)
        } else {
            show_impl(&app)
        };
        if let Err(e) = result {
            eprintln!("[nox] popup toggle failed: {e}");
        }
    }) {
        eprintln!("[nox] popup toggle dispatch failed: {e}");
    }
}

/// Emit a voice state for the popup UI (used by the voice module).
pub fn emit_state(app: &AppHandle, phase: VoicePhase, level: f32) {
    let _ = app.emit(
        "voice://state",
        VoiceState {
            phase,
            muted: crate::voice::is_muted(),
            level,
        },
    );
}

/// Whether the popup window currently exists and is visible.
pub fn popup_visible(app: &AppHandle) -> bool {
    app.get_webview_window(POPUP_LABEL)
        .map(|w| w.is_visible().unwrap_or(false))
        .unwrap_or(false)
}

#[tauri::command]
pub async fn popup_show(app: AppHandle) -> Result<(), String> {
    show(&app)
}

#[tauri::command]
pub async fn popup_hide(app: AppHandle) -> Result<(), String> {
    hide(&app)
}

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Build the tray icon: "Open Nox", "Voice", "Quit". Left click focuses the main window.
pub fn setup_tray(app: AppHandle) {
    let open = match tauri::menu::MenuItemBuilder::with_id("open", "Open Nox").build(&app) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("[nox] tray menu item failed: {e}");
            return;
        }
    };
    let voice = match tauri::menu::MenuItemBuilder::with_id("voice", "Voice").build(&app) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("[nox] tray menu item failed: {e}");
            return;
        }
    };
    let quit = match tauri::menu::MenuItemBuilder::with_id("quit", "Quit").build(&app) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("[nox] tray menu item failed: {e}");
            return;
        }
    };

    let menu = match tauri::menu::MenuBuilder::new(&app)
        .items(&[&open, &voice, &quit])
        .build()
    {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[nox] tray menu build failed: {e}");
            return;
        }
    };

    let mut builder = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("Nox")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "voice" => toggle(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Down,
                ..
            } = event
            {
                let app = tray.app_handle();
                show_main(app);
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    if let Err(e) = builder.build(&app) {
        eprintln!("[nox] tray icon failed: {e}");
    }
}
