//! Desktop integration settings: launch at login, keep the PC awake and hide
//! the Nox windows from screen capture. Windows only; no-ops elsewhere.

use nox_shared::Settings;
use tauri::AppHandle;

/// Argument used by the autostart entry: start in the tray without a window.
pub const HIDDEN_ARG: &str = "--hidden";

pub fn apply(app: &AppHandle, s: &Settings) {
    set_autostart(s.launch_at_startup);
    set_keep_awake(s.keep_awake);
    set_screen_protection(app, s.screen_protection);
}

pub fn started_hidden() -> bool {
    std::env::args().any(|a| a == HIDDEN_ARG)
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn set_autostart(enabled: bool) {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    };
    let path = wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let name = wide("Nox");
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), Some(0), KEY_SET_VALUE, &mut key).is_err() {
            eprintln!("[nox] autostart: cannot open Run key");
            return;
        }
        if enabled {
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            let value = wide(&format!("\"{exe}\" {HIDDEN_ARG}"));
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
            if RegSetValueExW(key, PCWSTR(name.as_ptr()), Some(0), REG_SZ, Some(bytes)).is_err() {
                eprintln!("[nox] autostart: cannot write Run value");
            }
        } else {
            let _ = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
        }
        let _ = RegCloseKey(key);
    }
}

/// SetThreadExecutionState is per thread, so one long-lived thread owns it.
#[cfg(windows)]
pub fn set_keep_awake(enabled: bool) {
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, OnceLock};
    static TX: OnceLock<Mutex<Sender<bool>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<bool>();
        std::thread::Builder::new()
            .name("nox-keep-awake".into())
            .spawn(move || {
                use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
                for on in rx {
                    unsafe {
                        if on {
                            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
                        } else {
                            SetThreadExecutionState(ES_CONTINUOUS);
                        }
                    }
                }
            })
            .ok();
        Mutex::new(tx)
    });
    if let Ok(tx) = tx.lock() {
        let _ = tx.send(enabled);
    }
}

#[cfg(windows)]
pub fn set_screen_protection(app: &AppHandle, enabled: bool) {
    use tauri::Manager;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};
    let affinity = if enabled { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    for label in ["main", "popup"] {
        if let Some(w) = app.get_webview_window(label) {
            if let Ok(h) = w.hwnd() {
                unsafe {
                    let _ = SetWindowDisplayAffinity(HWND(h.0 as _), affinity);
                }
            }
        }
    }
}

#[cfg(not(windows))]
pub fn set_autostart(_enabled: bool) {}
#[cfg(not(windows))]
pub fn set_keep_awake(_enabled: bool) {}
#[cfg(not(windows))]
pub fn set_screen_protection(_app: &AppHandle, _enabled: bool) {}
