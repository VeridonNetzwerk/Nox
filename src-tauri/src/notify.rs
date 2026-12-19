//! "Reply finished" feedback while Nox is in the background: system
//! notification, taskbar flash and sound, each switchable in the settings.

use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

/// Called when a chat reply finished streaming. Does nothing while the main
/// window is focused, or for voice conversations (those are spoken aloud).
pub fn reply_done(app: &AppHandle, conversation_id: &str, title: &str, text: &str) {
    if crate::voice::is_voice_conversation(conversation_id) {
        return;
    }
    let Some(main) = app.get_webview_window("main") else { return };
    let focused = main.is_focused().unwrap_or(false) && main.is_visible().unwrap_or(false);
    if focused {
        return;
    }
    let s = app.state::<crate::AppState>().db.lock().settings_get();
    if s.notify_finished {
        let body = preview(text, 120);
        let title = if title.trim().is_empty() { "Nox" } else { title.trim() };
        if let Err(e) = app.notification().builder().title(title).body(body).show() {
            eprintln!("[nox] notification failed: {e}");
        }
    }
    if s.notify_flash_taskbar {
        let _ = main.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
    if s.notify_sound != "none" {
        beep();
    }
}

/// First `max` characters of the answer as one line, without tags/markdown noise.
fn preview(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(max + 1);
    let mut in_tag = false;
    let mut last_space = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            '#' | '*' | '`' | '_' => {}
            c if c.is_whitespace() => {
                if !last_space && !out.is_empty() {
                    out.push(' ');
                }
                last_space = true;
            }
            c => {
                out.push(c);
                last_space = false;
            }
        }
        if out.chars().count() >= max {
            out.push('…');
            break;
        }
    }
    out.trim().to_string()
}

#[cfg(windows)]
fn beep() {
    use windows::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows::Win32::UI::WindowsAndMessaging::MB_OK;
    unsafe {
        let _ = MessageBeep(MB_OK);
    }
}

#[cfg(not(windows))]
fn beep() {}

#[cfg(test)]
mod tests {
    #[test]
    fn preview_strips_noise() {
        assert_eq!(super::preview("## Hallo\n\n**Welt** <memory>x</memory>", 50), "Hallo Welt x");
    }
}
