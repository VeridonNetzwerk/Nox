//! `#[tauri::command]`s that only touch the database / filesystem.
//! Chat streaming lives in `providers`, popup + voice live in their own modules.

use std::path::Path;

use base64::Engine;
use nox_shared::{Artifact, Attachment, Conversation, ConversationMeta, Project, Settings};

use crate::{db, AppState};

fn db_err<E: ToString>(e: E) -> String {
    e.to_string()
}

#[tauri::command]
pub async fn settings_get(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.db.lock().settings_get())
}

#[tauri::command]
pub async fn settings_save(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    settings: Settings,
) -> Result<(), String> {
    state.db.lock().settings_save(&settings)?;
    crate::register_hotkeys(&app, &settings.hotkey, &settings.dictation_hotkey);
    crate::popup::refresh_mode(&state);
    crate::desktop::apply(&app, &settings);
    Ok(())
}

#[tauri::command]
pub async fn conversations_list(state: tauri::State<'_, AppState>) -> Result<Vec<ConversationMeta>, String> {
    Ok(state.db.lock().conv_list())
}

#[tauri::command]
pub async fn conversation_get(state: tauri::State<'_, AppState>, id: String) -> Result<Conversation, String> {
    state
        .db
        .lock()
        .conv_get(&id)
        .ok_or_else(|| format!("conversation {id} not found"))
}

#[tauri::command]
pub async fn conversation_create(
    state: tauri::State<'_, AppState>,
    project_id: Option<String>,
) -> Result<ConversationMeta, String> {
    Ok(state.db.lock().conv_create(project_id))
}

#[tauri::command]
pub async fn conversation_update(state: tauri::State<'_, AppState>, meta: ConversationMeta) -> Result<(), String> {
    state.db.lock().conv_update(&meta)
}

#[tauri::command]
pub async fn conversation_delete(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.db.lock().conv_delete(&id)
}

#[tauri::command]
pub async fn conversations_search(state: tauri::State<'_, AppState>, query: String) -> Result<Vec<ConversationMeta>, String> {
    if query.trim().is_empty() {
        return Ok(state.db.lock().conv_list());
    }
    Ok(state.db.lock().conv_search(&query))
}

#[tauri::command]
pub async fn messages_truncate(
    state: tauri::State<'_, AppState>,
    conversation_id: String,
    from_message_id: String,
) -> Result<(), String> {
    let db = state.db.lock();
    db.truncate_from(&conversation_id, &from_message_id)?;
    db.touch(&conversation_id)
}

#[tauri::command]
pub async fn projects_list(state: tauri::State<'_, AppState>) -> Result<Vec<Project>, String> {
    Ok(state.db.lock().projects_list())
}

#[tauri::command]
pub async fn project_save(state: tauri::State<'_, AppState>, project: Project) -> Result<(), String> {
    if project.name.trim().is_empty() {
        return Err("project name is required".into());
    }
    state.db.lock().project_save(&project)
}

#[tauri::command]
pub async fn project_delete(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.db.lock().project_delete(&id)
}

#[tauri::command]
pub async fn artifacts_list(state: tauri::State<'_, AppState>) -> Result<Vec<Artifact>, String> {
    Ok(state.db.lock().artifacts_list())
}

#[tauri::command]
pub async fn artifact_save(state: tauri::State<'_, AppState>, artifact: Artifact) -> Result<Artifact, String> {
    if artifact.id.trim().is_empty() {
        return Err("artifact id is required".into());
    }
    state.db.lock().artifact_save(&artifact)
}

#[tauri::command]
pub async fn artifact_versions(state: tauri::State<'_, AppState>, id: String) -> Result<Vec<Artifact>, String> {
    Ok(state.db.lock().artifact_versions(&id))
}

#[tauri::command]
pub async fn data_export(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let value = state.db.lock().export_all();
    serde_json::to_string_pretty(&value).map_err(db_err)
}

#[tauri::command]
pub async fn data_import(state: tauri::State<'_, AppState>, json: String) -> Result<String, String> {
    state.db.lock().import_all(&json)
}

#[tauri::command]
pub async fn data_delete_all(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.db.lock().delete_all()
}

#[tauri::command]
pub async fn usage_stats(state: tauri::State<'_, AppState>, days: Option<i64>) -> Result<String, String> {
    state.db.lock().usage_stats(days.unwrap_or(30))
}

#[tauri::command]
pub async fn attachment_read(path: String) -> Result<Attachment, String> {
    let p = Path::new(&path);
    let meta = std::fs::metadata(p).map_err(|e| format!("{}: {e}", path))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a file"));
    }

    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mime = mime_for(&ext);

    const MAX_FILE_SIZE: u64 = 20 * 1024 * 1024;
    if meta.len() > MAX_FILE_SIZE {
        return Err(format!("{}: file exceeds 20 MB limit", path));
    }

    let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", path))?;
    let size = bytes.len() as u64;

    let data = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => {
            format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes))
        }
        _ => match std::str::from_utf8(&bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => return Err(format!("{path}: unsupported binary file")),
        },
    };

    Ok(Attachment {
        name,
        mime: mime.to_string(),
        size,
        data,
    })
}

fn mime_for(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "rs" => "text/x-rust",
        "toml" => "text/x-toml",
        "json" => "application/json",
        "py" => "text/x-python",
        "js" => "text/javascript",
        "ts" => "text/x-typescript",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "csv" => "text/csv",
        "yaml" | "yml" => "text/yaml",
        "xml" => "application/xml",
        _ => "text/plain",
    }
}
