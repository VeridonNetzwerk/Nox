//! Nox backend core: state, database, global shortcut, tray.

pub mod commands;
pub mod db;
pub mod highlight;
pub mod paths;
pub mod popup;
pub mod providers;
pub mod voice;
pub mod agent;
mod desktop;
mod notify;
pub mod intent;
pub mod memory;
pub mod tts;
pub mod whisper;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use tauri::{AppHandle, Manager};
use tauri::Emitter;
use tauri_plugin_global_shortcut::GlobalShortcutExt;

/// Shared state for all commands / background tasks.
#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Mutex<db::Db>>,
    /// conversation_id -> cancel flag, toggled by `chat_stop`.
    pub cancels: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    pub http: reqwest::Client,
}

impl AppState {
    pub fn new(db: db::Db) -> Self {
        Self {
            db: Arc::new(Mutex::new(db)),
            cancels: Arc::new(Mutex::new(HashMap::new())),
            http: reqwest::Client::builder()
                .user_agent(concat!("Nox/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("failed to build reqwest client"),
        }
    }

    /// Get (or create) the cancel token for a conversation.
    pub fn cancel_token(&self, conversation_id: &str) -> Arc<AtomicBool> {
        let mut map = self.cancels.lock();
        map.entry(conversation_id.to_string())
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone()
    }

    /// Signal a running chat stream to stop. Returns true if it existed.
    pub fn request_stop(&self, conversation_id: &str) -> bool {
        let mut map = self.cancels.lock();
        match map.get_mut(conversation_id) {
            Some(flag) => {
                flag.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// Clear the flag so a new stream can start.
    pub fn reset_cancel(&self, conversation_id: &str) {
        if let Some(flag) = self.cancels.lock().get(conversation_id) {
            flag.store(false, Ordering::SeqCst);
        }
    }

    pub fn is_cancelled(&self, conversation_id: &str) -> bool {
        self.cancels
            .lock()
            .get(conversation_id)
            .map(|f| f.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    /// Forget the cancel entry for a finished conversation.
    pub fn forget_cancel(&self, conversation_id: &str) {
        self.cancels.lock().remove(conversation_id);
    }
}

fn open_db() -> db::Db {
    let path = paths::db_path();
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!("[nox] failed to create directory {}: {e}", parent.display());
        }
    }
    let db = match db::Db::open(&path) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("[nox] fatal: cannot open database at {}: {e}", path.display());
            std::process::exit(1);
        }
    };
    memory::ensure_schema(&db);
    agent::ensure_schema(&db);
    db
}

/// (Re-)registers the global voice and dictation hotkeys; called at startup and after settings_save.
static DICTATION_SHORTCUT: Mutex<Option<tauri_plugin_global_shortcut::Shortcut>> = Mutex::new(None);

pub(crate) fn register_hotkeys(app: &AppHandle, voice_spec: &str, dictation_spec: &str) {
    let voice_spec = if voice_spec.trim().is_empty() { "Ctrl+Alt+Space" } else { voice_spec.trim() };
    let manager = app.global_shortcut();
    let _ = manager.unregister_all();
    match voice_spec.parse::<tauri_plugin_global_shortcut::Shortcut>() {
        Ok(shortcut) => {
            if let Err(e) = manager.register(shortcut) {
                eprintln!("[nox] could not register voice hotkey {voice_spec:?}: {e}");
            }
        }
        Err(e) => eprintln!("[nox] invalid voice hotkey {voice_spec:?}: {e}"),
    }
    if !dictation_spec.trim().is_empty() {
        let dictation_spec = dictation_spec.trim();
        match dictation_spec.parse::<tauri_plugin_global_shortcut::Shortcut>() {
            Ok(shortcut) => {
                if let Err(e) = manager.register(shortcut) {
                    eprintln!("[nox] could not register dictation hotkey {dictation_spec:?}: {e}");
                }
                *DICTATION_SHORTCUT.lock() = Some(shortcut);
            }
            Err(e) => eprintln!("[nox] invalid dictation hotkey {dictation_spec:?}: {e}"),
        }
    } else {
        *DICTATION_SHORTCUT.lock() = None;
    }
}

static MAIN_SHOWN: AtomicBool = AtomicBool::new(false);

/// Show the (initially hidden) main window exactly once at startup.
fn show_main_once(app: &AppHandle) {
    if MAIN_SHOWN.swap(true, Ordering::SeqCst) {
        return;
    }
    // started by the autostart entry: stay in the tray
    if desktop::started_hidden() {
        return;
    }
    popup::show_main(app);
}

/// Called by the UI once settings are loaded, the theme is applied and the
/// first frame is painted -> no white/black flash while WebView2 boots.
#[tauri::command]
fn app_ready(app: AppHandle) {
    show_main_once(&app);
}

pub fn run() {
    if let Err(e) = paths::ensure_dirs() {
        eprintln!("[nox] could not create data directories: {e}");
    }
    let db = open_db();
    let state = AppState::new(db);

    let mut builder = tauri::Builder::default();
    // Must be the first plugin: a second launch focuses the running window
    // instead of crashing on the shared WebView2 data folder. Dev builds may
    // opt out (NOX_DEV_MULTI=1, with their own WEBVIEW2_USER_DATA_FOLDER) to
    // run next to an installed Nox.
    if !(cfg!(debug_assertions) && std::env::var_os("NOX_DEV_MULTI").is_some()) {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            popup::show_main(app);
        }));
    }
    builder
        .manage(state)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app: &AppHandle, shortcut, event| {
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        let dict_sc = DICTATION_SHORTCUT.lock().as_ref().map(|s| *s);
                        if dict_sc.as_ref() == Some(shortcut) {
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                            let _ = app.emit("dictation://toggle", ());
                        } else {
                            popup::toggle(app);
                        }
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            commands::settings_get,
            commands::settings_save,
            commands::conversations_list,
            commands::conversation_get,
            commands::conversation_create,
            commands::conversation_update,
            commands::conversation_delete,
            commands::conversations_search,
            commands::messages_truncate,
            commands::projects_list,
            commands::project_save,
            commands::project_delete,
            commands::artifacts_list,
            commands::artifact_save,
            commands::artifact_versions,
            commands::attachment_read,
            commands::data_export,
            commands::data_import,
            commands::data_delete_all,
            commands::usage_stats,
            paths::nox_data_dir,
            providers::chat_send,
            providers::chat_stop,
            providers::chat_generate_title,
            providers::providers_models,
            providers::provider_test,
            popup::popup_show,
            popup::popup_hide,
            popup::popup_ready,
            app_ready,
            voice::voice_set_muted,
            voice::voice_send_text,
            voice::dictation_start,
            voice::dictation_stop,
            voice::voice_close,
            voice::voice_stop_speaking,
            whisper::whisper_status,
            tts::tts_voices,
            agent::code_sessions,
            agent::code_session_get,
            agent::code_session_create,
            agent::code_session_delete,
            agent::code_session_update,
            agent::code_pick_folder,
            agent::code_approve,
            agent::code_stop,
            agent::code_send,
            memory::memory_list,
            memory::memory_add,
            memory::memory_delete,
            memory::memory_clear,
            whisper::whisper_install,
            highlight::code_highlight,
        ])
        .setup(move |app| {
            let settings = app.state::<AppState>().db.lock().settings_get();
            register_hotkeys(app.handle(), &settings.hotkey, &settings.dictation_hotkey);
            desktop::apply(app.handle(), &settings);
            popup::setup_tray(app.handle().clone());
            voice::start(app.handle().clone());
            voice::start_session_watchers(app.handle().clone());
            popup::start_click_through(app.handle().clone());
            // Safety net: show the window even if the UI never reports ready.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(6));
                show_main_once(&handle);
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the main window hides it to the tray ("keep in tray"), else quits.
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    let keep = window.state::<AppState>().db.lock().settings_get().keep_in_tray;
                    if keep {
                        api.prevent_close();
                        let _ = window.hide();
                    } else {
                        window.app_handle().exit(0);
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Nox")
        .run(|_app, _event| {
            // Tauri 2 performs the resource cleanup itself once `RunEvent::Exit`
            // has been emitted, so there is nothing left to do here.
        });
}
