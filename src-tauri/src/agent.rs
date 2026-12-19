//! Code mode: an agent that works inside a project folder (OpenCode-style).
//!
//! The model gets file and shell tools through the OpenAI `tools` API
//! (Magnitude, Ollama and most OpenAI-compatible servers support it). Reading
//! is free; writing, editing and shell commands wait for the user's approval
//! unless the session runs with auto-approve. Every path is confined to the
//! session's workspace.
//!
//! Storage: one row per session with the wire history (what the model sees)
//! and the timeline (what the UI shows) as JSON, so a session can be resumed.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use nox_shared::{CodeEvent, CodeItem, CodeSession, CodeSessionFull, ModelInfo, ToolView};
use parking_lot::Mutex;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;

use crate::db::{self, Db};
use crate::{providers, AppState};

const MAX_STEPS: usize = 40;
const MAX_SCAN_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TOOL_RESULT: usize = 30_000;
const MAX_UI_OUTPUT: usize = 6_000;
const SHELL_TIMEOUT: Duration = Duration::from_secs(120);

/// Ensure every `tool_call` id from the last assistant message has a
/// corresponding `{"role":"tool","tool_call_id":…}` message.  When a run is
/// cancelled mid-tool-execution some tool results are missing, which makes
/// the next request invalid.  This fills the gaps with a cancellation stub.
fn repair_wire(wire: &mut Vec<Value>) {
    let last_asst = wire.iter().rposition(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant"));
    let Some(last_asst) = last_asst else { return };

    let ids: Vec<String> = wire[last_asst]
        .get("tool_calls")
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|tc| tc.get("id").and_then(|i| i.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();

    if ids.is_empty() {
        return;
    }

    let answered: std::collections::HashSet<String> = wire[last_asst + 1..]
        .iter()
        .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
        .filter_map(|m| m.get("tool_call_id").and_then(|i| i.as_str()).map(String::from))
        .collect();

    for id in ids {
        if !answered.contains(&id) {
            wire.push(json!({"role": "tool", "tool_call_id": id, "content": "cancelled by the user"}));
        }
    }
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS code_sessions (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    workspace TEXT NOT NULL,
    auto_approve INTEGER NOT NULL DEFAULT 0,
    wire_json TEXT NOT NULL DEFAULT '[]',
    items_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);";

pub fn ensure_schema(db: &Db) {
    let _ = db.0.execute_batch(SCHEMA);
}

// ------------------------------------------------------------------ runtime state

#[derive(Debug, Clone, Copy)]
enum Decision {
    Allow,
    AllowAlways,
    Deny,
}

fn approvals() -> &'static Mutex<HashMap<String, oneshot::Sender<Decision>>> {
    static M: OnceLock<Mutex<HashMap<String, oneshot::Sender<Decision>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

fn running() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    static M: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_running(id: &str) -> bool {
    running().lock().contains_key(id)
}

// ------------------------------------------------------------------ storage

fn row_session(r: &rusqlite::Row) -> rusqlite::Result<CodeSession> {
    Ok(CodeSession {
        id: r.get(0)?,
        title: r.get(1)?,
        workspace: r.get(2)?,
        auto_approve: r.get::<_, i64>(3)? != 0,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

fn load(db: &Db, id: &str) -> Option<(CodeSession, Vec<Value>, Vec<CodeItem>)> {
    db.0.query_row(
        "SELECT id, title, workspace, auto_approve, created_at, updated_at, wire_json, items_json FROM code_sessions WHERE id = ?1",
        params![id],
        |r| {
            let s = row_session(r)?;
            let wire: String = r.get(6)?;
            let items: String = r.get(7)?;
            Ok((s, serde_json::from_str(&wire).unwrap_or_default(), serde_json::from_str(&items).unwrap_or_default()))
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn save(db: &Db, s: &CodeSession, wire: &[Value], items: &[CodeItem]) {
    let _ = db.0.execute(
        "UPDATE code_sessions SET title = ?2, auto_approve = ?3, wire_json = ?4, items_json = ?5, updated_at = ?6 WHERE id = ?1",
        params![
            s.id,
            s.title,
            s.auto_approve as i64,
            serde_json::to_string(wire).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(items).unwrap_or_else(|_| "[]".into()),
            db::now()
        ],
    );
}

// ------------------------------------------------------------------ commands

#[tauri::command]
pub fn code_sessions(state: State<'_, AppState>) -> Vec<CodeSession> {
    let db = state.db.lock();
    db.0.prepare("SELECT id, title, workspace, auto_approve, created_at, updated_at FROM code_sessions ORDER BY updated_at DESC")
        .and_then(|mut st| st.query_map([], row_session)?.collect::<rusqlite::Result<Vec<_>>>())
        .unwrap_or_default()
}

#[tauri::command]
pub fn code_session_get(state: State<'_, AppState>, id: String) -> Option<CodeSessionFull> {
    let db = state.db.lock();
    let (session, _, mut items) = load(&db, &id)?;
    let running = is_running(&id);
    if !running {
        // left over from an interrupted run (app closed while waiting)
        for it in items.iter_mut() {
            if let Some(t) = it.tool.as_mut() {
                match t.status.as_str() {
                    "approval" => t.status = "denied".into(),
                    "running" => t.status = "error".into(),
                    _ => {}
                }
            }
        }
    }
    Some(CodeSessionFull { running, session, items })
}

#[tauri::command]
pub fn code_session_create(state: State<'_, AppState>, workspace: String) -> Result<CodeSession, String> {
    let ws = PathBuf::from(workspace.trim());
    if !ws.is_dir() {
        return Err(format!("not a folder: {}", ws.display()));
    }
    let name = ws.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| ws.display().to_string());
    let now = db::now();
    let s = CodeSession {
        id: db::new_id(),
        title: name,
        workspace: ws.display().to_string(),
        auto_approve: false,
        created_at: now,
        updated_at: now,
    };
    state
        .db
        .lock()
        .0
        .execute(
            "INSERT INTO code_sessions (id, title, workspace, auto_approve, created_at, updated_at) VALUES (?1, ?2, ?3, 0, ?4, ?4)",
            params![s.id, s.title, s.workspace, now],
        )
        .map_err(|e| e.to_string())?;
    Ok(s)
}

#[tauri::command]
pub fn code_session_delete(state: State<'_, AppState>, id: String) {
    if let Some(flag) = running().lock().get(&id) {
        flag.store(true, Ordering::Relaxed);
    }
    let _ = state.db.lock().0.execute("DELETE FROM code_sessions WHERE id = ?1", params![id]);
}

#[tauri::command]
pub fn code_session_update(state: State<'_, AppState>, id: String, title: Option<String>, auto_approve: Option<bool>) {
    let db = state.db.lock();
    if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
        let _ = db.0.execute("UPDATE code_sessions SET title = ?2 WHERE id = ?1", params![id, t.trim()]);
    }
    if let Some(a) = auto_approve {
        let _ = db.0.execute("UPDATE code_sessions SET auto_approve = ?2 WHERE id = ?1", params![id, a as i64]);
    }
}

/// Native folder picker (no JS permission surface needed).
#[tauri::command]
pub async fn code_pick_folder(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = oneshot::channel();
    app.dialog().file().pick_folder(move |p| {
        let _ = tx.send(p.and_then(|p| p.into_path().ok()).map(|p| p.display().to_string()));
    });
    rx.await.ok().flatten()
}

#[tauri::command]
pub fn code_approve(id: String, call_id: String, decision: String) {
    if let Some(tx) = approvals().lock().remove(&format!("{id}:{call_id}")) {
        let d = match decision.as_str() {
            "always" => Decision::AllowAlways,
            "allow" => Decision::Allow,
            _ => Decision::Deny,
        };
        let _ = tx.send(d);
    }
}

#[tauri::command]
pub fn code_stop(id: String) {
    if let Some(flag) = running().lock().get(&id) {
        flag.store(true, Ordering::Relaxed);
    }
    // unblock a pending approval of this session
    let keys: Vec<String> = approvals().lock().keys().filter(|k| k.starts_with(&format!("{id}:"))).cloned().collect();
    for k in keys {
        if let Some(tx) = approvals().lock().remove(&k) {
            let _ = tx.send(Decision::Deny);
        }
    }
}

#[tauri::command]
pub async fn code_send(app: AppHandle, id: String, text: String, model: ModelInfo) -> Result<(), String> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Ok(());
    }
    let cancel = {
        let mut r = running().lock();
        if r.contains_key(&id) {
            return Err("session is busy".into());
        }
        let flag = Arc::new(AtomicBool::new(false));
        r.insert(id.clone(), flag.clone());
        flag
    };
    let app2 = app.clone();
    tokio::spawn(async move {
        emit(&app2, &id, "running", 0, "", None, true);
        if let Err(e) = run(&app2, &id, &text, &model, &cancel).await {
            let state = app2.state::<AppState>();
            let db = state.db.lock();
            if let Some((s, wire, mut items)) = load(&db, &id) {
                items.push(CodeItem { kind: "error".into(), text: e, tool: None });
                let idx = items.len() - 1;
                save(&db, &s, &wire, &items);
                drop(db);
                emit(&app2, &id, "item", idx, "", items.get(idx).cloned(), true);
            }
        }
        running().lock().remove(&id);
        emit(&app2, &id, "running", 0, "", None, false);
    });
    Ok(())
}

fn emit(app: &AppHandle, id: &str, kind: &str, index: usize, text: &str, item: Option<CodeItem>, running: bool) {
    let _ = app.emit(
        "code://event",
        CodeEvent { session_id: id.to_string(), kind: kind.into(), index, text: text.into(), item, running },
    );
}

// ------------------------------------------------------------------ agent loop

fn system_prompt(ws: &Path) -> String {
    let mut p = format!(
        "You are Nox Code, an expert software engineer working as an agent inside the user's project.\n\
         Workspace (all paths are relative to it): {}\n\
         Operating system: {}. The shell tool runs {}.\n\n\
         How to work:\n\
         - Explore first (list_dir, glob, grep, read_file) before changing code. Never guess file contents.\n\
         - Prefer edit_file for targeted changes; old_string must match the file exactly and be unique.\n\
         - Use write_file only for new files or full rewrites.\n\
         - Run builds/tests with the shell tool to verify your work when it makes sense.\n\
         - Keep the user informed with short messages; be concise, no filler. Use markdown.\n\
         - When the task is done, finish with a brief summary of what changed.\n",
        ws.display(),
        std::env::consts::OS,
        if cfg!(windows) { "Windows PowerShell" } else { "sh" }
    );
    for name in ["AGENTS.md", "NOX.md", "CLAUDE.md"] {
        if let Ok(text) = std::fs::read_to_string(ws.join(name)) {
            let text: String = text.chars().take(12_000).collect();
            p.push_str(&format!("\nProject instructions from {name}:\n{text}\n"));
            break;
        }
    }
    p
}

fn tools_schema() -> Value {
    let f = |name: &str, desc: &str, props: Value, req: &[&str]| {
        json!({"type": "function", "function": {"name": name, "description": desc,
            "parameters": {"type": "object", "properties": props, "required": req}}})
    };
    json!([
        f("list_dir", "List files and folders of a directory (relative path, '.' for the root).",
          json!({"path": {"type": "string"}}), &["path"]),
        f("read_file", "Read a text file. Returns numbered lines. Use offset/limit (1-based line numbers) for big files.",
          json!({"path": {"type": "string"}, "offset": {"type": "integer"}, "limit": {"type": "integer"}}), &["path"]),
        f("glob", "Find files by glob pattern, e.g. **/*.rs or src/**/test_*.py. Respects .gitignore.",
          json!({"pattern": {"type": "string"}}), &["pattern"]),
        f("grep", "Search file contents with a regular expression. Returns path:line: text. Optional glob filter.",
          json!({"pattern": {"type": "string"}, "glob": {"type": "string"}}), &["pattern"]),
        f("write_file", "Create or overwrite a file with the full content.",
          json!({"path": {"type": "string"}, "content": {"type": "string"}}), &["path", "content"]),
        f("edit_file", "Replace old_string with new_string in a file. old_string must be unique unless replace_all is true.",
          json!({"path": {"type": "string"}, "old_string": {"type": "string"}, "new_string": {"type": "string"}, "replace_all": {"type": "boolean"}}),
          &["path", "old_string", "new_string"]),
        f("shell", "Run a shell command in the workspace (timeout 120 s). Use for builds, tests, git.",
          json!({"command": {"type": "string"}}), &["command"]),
    ])
}

#[derive(Default, Clone)]
struct PendingCall {
    id: String,
    name: String,
    args: String,
}

async fn run(app: &AppHandle, id: &str, text: &str, model: &ModelInfo, cancel: &AtomicBool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (mut session, mut wire, mut items) = load(&state.db.lock(), id).ok_or("session not found")?;
    let ws = PathBuf::from(&session.workspace);
    if !ws.is_dir() {
        return Err(format!("workspace folder is missing: {}", ws.display()));
    }
    let provider = providers::provider_for(&state, &model.provider_id).ok_or("unknown provider")?;
    let url = format!("{}/chat/completions", providers::trim_base(&provider.base_url));

    // first message names the session
    if items.is_empty() {
        let t: String = text.lines().next().unwrap_or("").chars().take(60).collect();
        if !t.trim().is_empty() {
            session.title = t;
            emit(app, id, "title", 0, &session.title, None, true);
        }
    }
    items.push(CodeItem { kind: "user".into(), text: text.to_string(), tool: None });
    emit(app, id, "item", items.len() - 1, "", items.last().cloned(), true);
    repair_wire(&mut wire);
    wire.push(json!({"role": "user", "content": text}));
    save(&state.db.lock(), &session, &wire, &items);

    let system = system_prompt(&ws);
    let tools = tools_schema();

    for _step in 0..MAX_STEPS {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let mut messages = vec![json!({"role": "system", "content": system})];
        messages.extend(wire.iter().cloned());
        let body = json!({"model": model.id, "messages": messages, "tools": tools, "stream": true});
        let mut req = state.http.clone().post(&url).json(&body);
        if !provider.api_key.trim().is_empty() {
            req = req.bearer_auth(provider.api_key.trim());
        }
        let resp = req.send().await.map_err(|e| format!("request failed: {e}"))?;
        if !resp.status().is_success() {
            let code = resp.status();
            let t = resp.text().await.unwrap_or_default();
            return Err(format!("HTTP {code}: {}", t.chars().take(400).collect::<String>()));
        }

        // ---- stream one assistant turn
        let mut content = String::new();
        let mut calls: Vec<PendingCall> = Vec::new();
        let mut text_index: Option<usize> = None;
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();
        let mut pending = String::new();
        let mut last_emit = std::time::Instant::now();
        'outer: while let Some(chunk) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let chunk = chunk.map_err(|e| format!("stream error: {e}"))?;
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line: String = buf.drain(..=pos).collect();
                let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else { continue };
                if data == "[DONE]" {
                    break 'outer;
                }
                let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                if let Some(msg) = v.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
                    return Err(msg.to_string());
                }
                let Some(delta) = v.pointer("/choices/0/delta") else { continue };
                if let Some(c) = delta.get("content").and_then(|c| c.as_str()) {
                    if !c.is_empty() {
                        content.push_str(c);
                        pending.push_str(c);
                        if text_index.is_none() {
                            items.push(CodeItem { kind: "assistant".into(), text: String::new(), tool: None });
                            text_index = Some(items.len() - 1);
                            emit(app, id, "item", items.len() - 1, "", items.last().cloned(), true);
                        }
                    }
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                    for tc in tcs {
                        let idx = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(calls.len() as u64) as usize;
                        while calls.len() <= idx {
                            calls.push(PendingCall::default());
                        }
                        let c = &mut calls[idx];
                        if let Some(i) = tc.get("id").and_then(|i| i.as_str()) {
                            c.id = i.to_string();
                        }
                        if let Some(n) = tc.pointer("/function/name").and_then(|n| n.as_str()) {
                            c.name.push_str(n);
                        }
                        if let Some(a) = tc.pointer("/function/arguments").and_then(|a| a.as_str()) {
                            c.args.push_str(a);
                        }
                    }
                }
            }
            if let Some(ti) = text_index {
                if !pending.is_empty() && last_emit.elapsed() >= Duration::from_millis(40) {
                    emit(app, id, "delta", ti, &pending, None, true);
                    pending.clear();
                    last_emit = std::time::Instant::now();
                }
            }
        }
        if let Some(ti) = text_index {
            if !pending.is_empty() {
                emit(app, id, "delta", ti, &pending, None, true);
            }
            items[ti].text = content.clone();
        }

        let calls: Vec<PendingCall> = calls
            .into_iter()
            .filter(|c| !c.name.is_empty())
            .enumerate()
            .map(|(i, mut c)| {
                if c.id.is_empty() {
                    c.id = format!("call_{}_{i}", db::now());
                }
                c
            })
            .collect();

        let mut assistant = json!({"role": "assistant", "content": content});
        if !calls.is_empty() {
            assistant["tool_calls"] = Value::Array(
                calls
                    .iter()
                    .map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": if c.args.trim().is_empty() { "{}".to_string() } else { c.args.clone() }}}))
                    .collect(),
            );
        }
        wire.push(assistant);
        save(&state.db.lock(), &session, &wire, &items);

        if calls.is_empty() || cancel.load(Ordering::Relaxed) {
            break;
        }

        // ---- run the tools of this turn
        for call in calls {
            let args: Value = serde_json::from_str(&call.args).unwrap_or(json!({}));
            let mut view = ToolView {
                call_id: call.id.clone(),
                name: call.name.clone(),
                summary: summary(&call.name, &args),
                args: call.args.clone(),
                status: "running".into(),
                ..Default::default()
            };
            let needs_ok = matches!(call.name.as_str(), "write_file" | "edit_file" | "shell");
            if needs_ok {
                view.diff = preview_diff(&ws, &call.name, &args);
            }
            items.push(CodeItem { kind: "tool".into(), text: String::new(), tool: Some(view.clone()) });
            let ti = items.len() - 1;

            let mut allowed = true;
            if needs_ok && !session.auto_approve {
                view.status = "approval".into();
                items[ti].tool = Some(view.clone());
                emit(app, id, "item", ti, "", items.get(ti).cloned(), true);
                save(&state.db.lock(), &session, &wire, &items); // a reloaded UI still shows the card
                let (tx, rx) = oneshot::channel();
                approvals().lock().insert(format!("{id}:{}", call.id), tx);
                let decision = rx.await.unwrap_or(Decision::Deny);
                match decision {
                    Decision::Allow => {}
                    Decision::AllowAlways => {
                        session.auto_approve = true;
                        emit(app, id, "auto", 0, "", None, true);
                    }
                    Decision::Deny => allowed = false,
                }
            }

            let result = if !allowed {
                view.status = "denied".into();
                "The user denied this action. Do not retry it; ask what they want instead.".to_string()
            } else {
                view.status = "running".into();
                items[ti].tool = Some(view.clone());
                emit(app, id, "item", ti, "", items.get(ti).cloned(), true);
                match exec_tool(&ws, &call.name, &args).await {
                    Ok(out) => {
                        view.status = "ok".into();
                        out
                    }
                    Err(e) => {
                        view.status = "error".into();
                        format!("Error: {e}")
                    }
                }
            };
            view.output = truncate(&result, MAX_UI_OUTPUT);
            items[ti].tool = Some(view);
            emit(app, id, "item", ti, "", items.get(ti).cloned(), true);
            wire.push(json!({"role": "tool", "tool_call_id": call.id, "content": truncate(&result, MAX_TOOL_RESULT)}));
            save(&state.db.lock(), &session, &wire, &items);
            if cancel.load(Ordering::Relaxed) {
                break;
            }
        }
    }
    repair_wire(&mut wire);
    save(&state.db.lock(), &session, &wire, &items);
    Ok(())
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n… ({} more bytes truncated)", &s[..cut], s.len() - cut)
}

fn arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn summary(name: &str, args: &Value) -> String {
    match name {
        "shell" => arg(args, "command").chars().take(120).collect(),
        "glob" | "grep" => arg(args, "pattern").to_string(),
        _ => arg(args, "path").to_string(),
    }
}

// ------------------------------------------------------------------ tools

/// Resolve a model-supplied path inside the workspace; refuses escapes.
fn resolve(ws: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim();
    let p = Path::new(rel);
    let joined = if p.is_absolute() { p.to_path_buf() } else { ws.join(p) };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    let ws_norm: PathBuf = ws.components().collect();
    if !out.starts_with(&ws_norm) {
        return Err(format!("path is outside the workspace: {rel}"));
    }
    Ok(out)
}

fn rel_display(ws: &Path, p: &Path) -> String {
    p.strip_prefix(ws).unwrap_or(p).display().to_string().replace('\\', "/")
}

fn preview_diff(ws: &Path, name: &str, args: &Value) -> String {
    let Ok(path) = resolve(ws, arg(args, "path")) else { return String::new() };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let new = match name {
        "write_file" => arg(args, "content").to_string(),
        "edit_file" => {
            let (o, n) = (arg(args, "old_string"), arg(args, "new_string"));
            if o.is_empty() || !old.contains(o) {
                return String::new();
            }
            if args.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false) {
                old.replace(o, n)
            } else {
                old.replacen(o, n, 1)
            }
        }
        _ => return String::new(),
    };
    let rel = rel_display(ws, &path);
    similar::TextDiff::from_lines(&old, &new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{rel}"), &format!("b/{rel}"))
        .to_string()
}

async fn exec_tool(ws: &Path, name: &str, args: &Value) -> Result<String, String> {
    match name {
        "list_dir" => {
            let dir = resolve(ws, if arg(args, "path").is_empty() { "." } else { arg(args, "path") })?;
            let mut entries: Vec<String> = std::fs::read_dir(&dir)
                .map_err(|e| e.to_string())?
                .flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    if matches!(n.as_str(), ".git" | "node_modules" | "target" | ".venv" | "__pycache__") {
                        return None;
                    }
                    let dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                    Some(if dir { format!("{n}/") } else { n })
                })
                .collect();
            entries.sort_by_key(|e| (!e.ends_with('/'), e.to_lowercase()));
            Ok(if entries.is_empty() { "(empty)".into() } else { entries.join("\n") })
        }
        "read_file" => {
            let path = resolve(ws, arg(args, "path"))?;
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            if bytes.iter().take(8000).any(|b| *b == 0) {
                return Err("binary file".into());
            }
            let text = String::from_utf8_lossy(&bytes);
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(1).max(1) as usize;
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(2000) as usize;
            let total = text.lines().count();
            let mut out = String::new();
            for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
                let line: String = line.chars().take(2000).collect();
                out.push_str(&format!("{:>5}\t{line}\n", i + 1));
            }
            if offset - 1 + limit < total {
                out.push_str(&format!("… {} more lines (use offset)\n", total - (offset - 1 + limit)));
            }
            Ok(if out.is_empty() { "(empty file)".into() } else { out })
        }
        "glob" => {
            let pattern = arg(args, "pattern");
            let glob = globset::GlobBuilder::new(pattern).literal_separator(false).build().map_err(|e| e.to_string())?.compile_matcher();
            let mut hits = Vec::new();
            for e in ignore::WalkBuilder::new(ws).hidden(false).build().flatten() {
                if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    if e.metadata().map(|m| m.len()).unwrap_or(0) > MAX_SCAN_BYTES {
                        continue;
                    }
                    let rel = rel_display(ws, e.path());
                    if glob.is_match(&rel) {
                        hits.push(rel);
                        if hits.len() >= 500 {
                            break;
                        }
                    }
                }
            }
            Ok(if hits.is_empty() { "no files found".into() } else { hits.join("\n") })
        }
        "grep" => {
            let re = regex::Regex::new(arg(args, "pattern")).map_err(|e| e.to_string())?;
            let filter = match arg(args, "glob") {
                "" => None,
                g => Some(globset::Glob::new(g).map_err(|e| e.to_string())?.compile_matcher()),
            };
            let mut hits = Vec::new();
            'files: for e in ignore::WalkBuilder::new(ws).build().flatten() {
                if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    continue;
                }
                if e.metadata().map(|m| m.len()).unwrap_or(0) > MAX_SCAN_BYTES {
                    continue;
                }
                let rel = rel_display(ws, e.path());
                if let Some(f) = &filter {
                    if !f.is_match(&rel) && !f.is_match(e.file_name()) {
                        continue;
                    }
                }
                let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
                for (i, line) in text.lines().enumerate() {
                    if re.is_match(line) {
                        hits.push(format!("{rel}:{}: {}", i + 1, line.trim().chars().take(240).collect::<String>()));
                        if hits.len() >= 200 {
                            break 'files;
                        }
                    }
                }
            }
            Ok(if hits.is_empty() { "no matches".into() } else { hits.join("\n") })
        }
        "write_file" => {
            let path = resolve(ws, arg(args, "path"))?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let content = arg(args, "content");
            std::fs::write(&path, content).map_err(|e| e.to_string())?;
            Ok(format!("wrote {} ({} lines)", rel_display(ws, &path), content.lines().count()))
        }
        "edit_file" => {
            let path = resolve(ws, arg(args, "path"))?;
            let old = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let (o, n) = (arg(args, "old_string"), arg(args, "new_string"));
            if o.is_empty() {
                return Err("old_string is empty".into());
            }
            let count = old.matches(o).count();
            let all = args.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);
            let new = match (count, all) {
                (0, _) => return Err("old_string not found in the file (read it again, whitespace must match)".into()),
                (1, _) | (_, true) => old.replace(o, n),
                (c, false) => return Err(format!("old_string occurs {c} times; add more context or set replace_all")),
            };
            std::fs::write(&path, new).map_err(|e| e.to_string())?;
            Ok(format!("edited {} ({} replacement{})", rel_display(ws, &path), if all { count } else { 1 }, if all && count != 1 { "s" } else { "" }))
        }
        "shell" => {
            let command = arg(args, "command");
            if command.trim().is_empty() {
                return Err("empty command".into());
            }
            #[cfg(windows)]
            let mut cmd = {
                use std::os::windows::process::CommandExt as _;
                let mut c = std::process::Command::new("powershell");
                c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                c.creation_flags(0x0800_0000);
                tokio::process::Command::from(c)
            };
            #[cfg(not(windows))]
            let mut cmd = {
                let mut c = tokio::process::Command::new("sh");
                c.args(["-c", command]);
                c
            };
            cmd.current_dir(ws).kill_on_drop(true).stdin(std::process::Stdio::null());
            let out = tokio::time::timeout(SHELL_TIMEOUT, cmd.output())
                .await
                .map_err(|_| "command timed out after 120 s".to_string())?
                .map_err(|e| e.to_string())?;
            let mut text = String::from_utf8_lossy(&out.stdout).to_string();
            let err = String::from_utf8_lossy(&out.stderr);
            if !err.trim().is_empty() {
                text.push_str("\n[stderr]\n");
                text.push_str(&err);
            }
            let code = out.status.code().unwrap_or(-1);
            Ok(format!("{}\n[exit code {code}]", text.trim_end()))
        }
        other => Err(format!("unknown tool `{other}`")),
    }
}
