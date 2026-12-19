//! LLM providers: model discovery, streaming chat completions (OpenAI-compatible SSE),
//! artifact extraction, auto title generation.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use nox_shared::{
    Artifact, Attachment, ChatRequest, Conversation, Message, ModelInfo, Provider, ResponseStyle,
    Role, StreamDelta,
};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{db, AppState};

const NOX_PROMPT: &str = "You are Nox, a fast, warm and precise desktop AI assistant.";

const ARTIFACT_INSTRUCTIONS: &str = r#"ARTIFACT INSTRUCTIONS
When you produce substantial standalone content — code longer than 15 lines, a complete document, an HTML page, an SVG graphic or a diagram — wrap it in an artifact block:

<artifact id="kebab-slug" type="html|svg|markdown|code|mermaid" language="rust" title="Short title">
...the content...
</artifact>

Rules:
- `id` is a short kebab-case slug, unique per artifact.
- `type` is exactly one of: html, svg, markdown, code, mermaid.
- `language` names the language of code artifacts (e.g. rust, python, typescript); omit it for html, svg, markdown and mermaid.
- `title` is a short human readable title.
- To revise an artifact, emit a block with the SAME id and the complete new content — the app stores it as a new version.
- Never nest artifact blocks inside each other.
- Keep ordinary prose outside artifact blocks."#;

// ---------------------------------------------------------------- helpers

pub fn trim_base(base: &str) -> String {
    base.trim().trim_end_matches('/').to_string()
}

fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", trim_base(base), path.trim_start_matches('/'))
}

pub fn provider_for(state: &AppState, provider_id: &str) -> Option<Provider> {
    let settings = state.db.lock().settings_get();
    settings
        .providers
        .iter()
        .find(|p| p.id == provider_id)
        .cloned()
        .or_else(|| {
            settings
                .providers
                .first()
                .filter(|p| !p.base_url.trim().is_empty())
                .cloned()
        })
}

fn style_suffix(style: ResponseStyle) -> &'static str {
    match style {
        ResponseStyle::Normal => "",
        ResponseStyle::Concise => "Response style: be concise. Short, direct answers; no filler.",
        ResponseStyle::Explanatory => "Response style: explain your reasoning briefly and teach the user something along the way.",
        ResponseStyle::Formal => "Response style: formal, polished and structured; avoid slang.",
    }
}

/// Days-since-epoch -> (year, month, day) — Howard Hinnant's civil_from_days.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn today() -> String {
    let days = db::now().div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Full system prompt: identity, date, user's name, occupation, preferences, style, project context, artifacts.
fn build_system_prompt(state: &AppState, conv: &Conversation, style: ResponseStyle) -> String {
    let settings = state.db.lock().settings_get();
    let mut p = String::with_capacity(1024);

    p.push_str(NOX_PROMPT);
    p.push_str("\n\nToday's date: ");
    p.push_str(&today());

    let name = settings.full_name.trim();
    if !name.is_empty() {
        p.push_str("\nThe user's name is ");
        p.push_str(name);
        p.push('.');
    }
    let occupation = settings.occupation.trim();
    if !occupation.is_empty() {
        p.push_str("\nThe user's occupation: ");
        p.push_str(occupation);
        p.push('.');
    }
    let call_me = settings.call_me.trim();
    if !call_me.is_empty() {
        p.push_str("\nAlways call the user \"");
        p.push_str(call_me);
        p.push_str("\".");
    }
    let lang = settings.language.trim();
    if !lang.is_empty() && !lang.eq_ignore_ascii_case("en") {
        p.push_str("\nAlways answer in language code `");
        p.push_str(lang);
        p.push_str("`.");
    }
    let prefs = settings.personal_preferences.trim();
    if !prefs.is_empty() {
        p.push_str("\n\nUser preferences (follow them):\n");
        p.push_str(prefs);
    }
    let custom = settings.custom_instructions.trim();
    if !custom.is_empty() {
        p.push_str("\n\nCustom instructions from the user (follow them):\n");
        p.push_str(custom);
    }
    {
        let db = state.db.lock();
        p.push_str(&crate::memory::prompt_block(&db, &settings));
        if let Some(last) = conv.messages.iter().rev().find(|m| m.role == Role::User) {
            p.push_str(&crate::memory::recall_block(&db, &settings, &conv.meta.id, &last.content));
        }
    }
    let suffix = style_suffix(style);
    if !suffix.is_empty() {
        p.push_str("\n\n");
        p.push_str(suffix);
    }

    if let Some(project_id) = conv.meta.project_id.as_deref() {
        let project = state.db.lock().project_get(project_id); // lock released here
        if let Some(project) = project {
            p.push_str("\n\n# Project: ");
            p.push_str(&project.name);
            if !project.description.trim().is_empty() {
                p.push_str("\n");
                p.push_str(project.description.trim());
            }
            if !project.instructions.trim().is_empty() {
                p.push_str("\n\nProject instructions:\n");
                p.push_str(project.instructions.trim());
            }
            for file in &project.knowledge {
                let name = if file.name.trim().is_empty() {
                    "knowledge.txt".to_string()
                } else {
                    file.name.clone()
                };
                p.push_str("\n\nProject knowledge file `");
                p.push_str(&name);
                p.push_str("`:\n```\n");
                p.push_str(&file.data);
                p.push_str("\n```");
            }
        }
    }

    if crate::voice::is_voice_conversation(&conv.meta.id) {
        p.push_str("\n\n");
        p.push_str(VOICE_INSTRUCTIONS);
        return p;
    }

    let artifacts_enabled = settings.artifacts_enabled;
    let charts_enabled = settings.charts_enabled;
    drop(settings);

    if artifacts_enabled {
        p.push_str("\n\n");
        p.push_str(ARTIFACT_INSTRUCTIONS);
        if charts_enabled {
            p.push_str("\n\nCHART INSTRUCTIONS\nWhen the user asks for a data visualisation, chart, graph, diagram or any visual representation of data, create an artifact of type \"html\" containing a self-contained page with an inline SVG or a plain-JS drawing (e.g. Canvas API). Do NOT reference any external CDN, library or resource — everything must be inline. Use clean, readable colours and axes. The chart should render correctly when the artifact HTML is displayed in a browser.");
        } else {
            p.push_str("\n\nDo NOT create charts, diagrams or visualisations. Describe data or trends in plain text instead.");
        }
    } else {
        p.push_str("\n\nIMPORTANT: Artifact tags are disabled. Never use <artifact> tags. Always answer inline — put all content directly in your response text without wrapping it in artifact blocks.");
    }

    p
}

const VOICE_INSTRUCTIONS: &str = "# Voice mode\n\
The user talks to you through the microphone and your answer is read aloud. \
Always answer in the language the user speaks. \
Answer short and conversational (1-3 sentences unless asked for more), plain text only: \
no markdown, no lists, no code blocks, no emojis, no artifacts. \
The transcript comes from speech recognition and may contain small errors: infer what was meant. \
If the utterance is clearly NOT addressed to you (background talk, TV, someone else in the room), \
reply with exactly [[ignore]] and nothing else.";

/// Map stored messages to the OpenAI wire format.
fn wire_messages(messages: &[Message], system: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len() + 1);
    if !system.is_empty() {
        out.push(json!({ "role": "system", "content": system }));
    }
    for m in messages {
        match m.role {
            Role::System => {
                if !m.content.trim().is_empty() {
                    out.push(json!({ "role": "system", "content": m.content }));
                }
            }
            Role::Assistant => {
                // skip empty replies and stored error notices
                if !m.content.trim().is_empty() && !m.content.starts_with("⚠️ ") {
                    out.push(json!({ "role": "assistant", "content": m.content }));
                }
            }
            Role::User => {
                let mut text = m.content.clone();
                let mut images: Vec<String> = Vec::new();
                for a in &m.attachments {
                    if a.mime.starts_with("image/") && !a.data.is_empty() {
                        images.push(a.data.clone());
                    } else if !a.data.is_empty() {
                        let label = if a.name.trim().is_empty() {
                            a.mime.clone()
                        } else {
                            a.name.clone()
                        };
                        text.push_str("\n\n```");
                        text.push_str(&label);
                        text.push('\n');
                        text.push_str(&a.data);
                        text.push_str("\n```");
                    }
                }
                if images.is_empty() {
                    out.push(json!({ "role": "user", "content": text }));
                } else {
                    let mut parts: Vec<Value> = vec![json!({ "type": "text", "text": text })];
                    for url in images {
                        parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                    }
                    out.push(json!({ "role": "user", "content": parts }));
                }
            }
        }
    }
    out
}

// --------------------------------------------------------------- artifacts

struct ParsedArtifact {
    id: String,
    kind: String,
    language: String,
    title: String,
    content: String,
}

fn parse_attrs(tag: &str) -> Vec<(String, String)> {
    let b = tag.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && !(b[i].is_ascii_alphabetic() || b[i] == b'_') {
            i += 1;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'-' || b[i] == b'_') {
            i += 1;
        }
        if i == start {
            continue;
        }
        let key = tag[start..i].to_ascii_lowercase();
        while i < b.len() && (b[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            continue;
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
            let q = b[i];
            i += 1;
            let s = i;
            while i < b.len() && b[i] != q {
                i += 1;
            }
            out.push((key, tag[s..i.min(b.len())].to_string()));
            if i < b.len() {
                i += 1;
            }
        } else {
            let s = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                i += 1;
            }
            out.push((key, tag[s..i].to_string()));
        }
    }
    out
}

fn extract_artifacts(content: &str) -> Vec<ParsedArtifact> {
    const CLOSE: &str = "</artifact>";
    let mut out = Vec::new();
    let mut rest: &str = content;
    let mut n = 0usize;
    while let Some(start) = rest.find("<artifact") {
        let tag_region = &rest[start..];
        let Some(gt) = tag_region.find('>') else { break };
        let tag = &tag_region[..=gt];
        let body_start = start + gt + 1;
        let Some(close) = rest[body_start..].find(CLOSE) else { break };
        let body = &rest[body_start..body_start + close];
        let attrs = parse_attrs(tag);
        let get = |k: &str| -> String {
            attrs
                .iter()
                .find(|(a, _)| a == k)
                .map(|(_, v)| v.trim().to_string())
                .unwrap_or_default()
        };
        n += 1;
        let mut id = get("id");
        if id.is_empty() {
            let title = get("title");
            id = if title.is_empty() {
                format!("artifact-{n}")
            } else {
                slugify(&title)
            };
        } else {
            id = slugify(&id);
        }
        let kind_raw = get("type").to_ascii_lowercase();
        let kind = match kind_raw.as_str() {
            "html" | "svg" | "markdown" | "code" | "mermaid" => kind_raw,
            _ => "code".to_string(),
        };
        out.push(ParsedArtifact {
            id,
            kind,
            language: get("language"),
            title: get("title"),
            content: body.to_string(),
        });
        rest = &rest[body_start + close + CLOSE.len()..];
    }
    out
}

fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_dash = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("artifact");
    }
    out
}

fn save_artifacts(state: &AppState, conversation_id: &str, content: &str) {
    for a in extract_artifacts(content) {
        let artifact = Artifact {
            id: a.id,
            version: 0, // assigned by db (same id => new version)
            kind: a.kind,
            language: a.language,
            title: a.title,
            content: a.content,
            conversation_id: Some(conversation_id.to_string()),
            created_at: 0,
        };
        if let Err(e) = state.db.lock().artifact_save(&artifact) {
            eprintln!("[nox] artifact save failed: {e}");
        }
    }
}

// ------------------------------------------------------------------ models

pub async fn fetch_models(state: &AppState, provider: &Provider) -> Result<Vec<ModelInfo>, String> {
    let base = trim_base(&provider.base_url);
    if base.is_empty() {
        return Err(format!("provider `{}` has no base URL", provider.id));
    }
    let client = state.http.clone();
    let url = format!("{base}/models");
    let mut req = client.get(&url).timeout(Duration::from_secs(5));
    let key = provider.api_key.trim();
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| format!("{base}/models: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("{base}/models -> HTTP {status}: {}", text.trim()));
    }
    let value: Value = resp.json().await.map_err(|e| e.to_string())?;
    let data = value
        .get("data")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();
    Ok(data
        .iter()
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let name = m
                .get("name")
                .and_then(|n| n.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| id.to_string());
            Some(ModelInfo {
                provider_id: provider.id.clone(),
                id: id.to_string(),
                name,
            })
        })
        .collect())
}

#[tauri::command]
pub async fn providers_models(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<Vec<ModelInfo>, String> {
    let provider = provider_for(&state, &provider_id).ok_or_else(|| format!("unknown provider {provider_id:?}"))?;
    fetch_models(&state, &provider).await
}

#[tauri::command]
pub async fn provider_test(provider: Provider, state: State<'_, AppState>) -> Result<usize, String> {
    Ok(fetch_models(&state, &provider).await?.len())
}

// -------------------------------------------------------------------- chat

fn emit_delta(
    app: &AppHandle,
    conversation_id: &str,
    message_id: &str,
    content: &str,
    reasoning: &str,
    done: bool,
    error: Option<String>,
) {
    let _ = app.emit(
        "chat://delta",
        StreamDelta {
            conversation_id: conversation_id.to_string(),
            message_id: message_id.to_string(),
            content: content.to_string(),
            reasoning: reasoning.to_string(),
            done,
            error,
        },
    );
}

/// Collected usage/timing data for a single streamed request.
/// Created in `send_internal`, filled while the SSE stream runs, recorded at stream end.
struct UsageSample {
    started: Instant,
    first_token_at: Option<Instant>,
    completion_chars: usize,
    prompt_chars: usize,
    usage_prompt: Option<i64>,
    usage_completion: Option<i64>,
    model: String,
    conversation_id: String,
}

/// Rough token estimate from a character count (~4 chars per token), rounded up.
fn estimate_tokens(chars: usize) -> i64 {
    if chars == 0 {
        return 0;
    }
    let est = (chars + 3) / 4;
    if est == 0 {
        1
    } else {
        est as i64
    }
}

/// Write one usage event to the database. Never panics, never blocks the UI.
fn record_usage(state: &AppState, s: &UsageSample, ok: bool) {
    let latency_ms = s.started.elapsed().as_millis() as i64;
    let first_token_ms = s.first_token_at.map(|t| t.elapsed().as_millis() as i64).unwrap_or(0);

    let completion_tokens = match s.usage_completion {
        Some(v) if v > 0 => v,
        _ => estimate_tokens(s.completion_chars),
    };
    let prompt_tokens = match s.usage_prompt {
        Some(v) if v > 0 => v,
        _ => estimate_tokens(s.prompt_chars),
    };

    let tokens_per_s = if latency_ms > 0 && completion_tokens > 0 {
        (((completion_tokens as f64) / (latency_ms as f64 / 1000.0) * 10.0).round()) / 10.0
    } else {
        0.0
    };

    let ev = db::UsageEvent {
        conversation_id: s.conversation_id.clone(),
        model: s.model.clone(),
        prompt_tokens,
        completion_tokens,
        latency_ms,
        first_token_ms,
        tokens_per_s,
        ok,
    };

    let db = state.db.lock();
    let _ = db.record_usage(&ev);
}

/// Shared implementation used by the `chat_send` command and the voice pipeline.
/// Returns the assistant message id immediately; the reply streams via `chat://delta`.
pub async fn send_internal(app: &AppHandle, req: ChatRequest) -> Result<String, String> {
    // ---- usage measurement bookkeeping --------------------------------
    let t_start = Instant::now();
    let mut first_token_at: Option<Instant> = None;
    let mut completion_chars: usize = 0;
    let mut usage_prompt: Option<i64> = None;
    let mut usage_completion: Option<i64> = None;

    // Prompt size in characters for the token estimate: the request content plus any
    // attachment payloads (robust against different content structures).
    let mut prompt_chars: usize = req.content.chars().count();
    for a in &req.attachments {
        if !a.data.is_empty() {
            prompt_chars += a.data.chars().count();
        }
    }
    let model = req.model.id.trim().to_string();

    let state = app.state::<AppState>();
    state.reset_cancel(&req.conversation_id);

    let provider = provider_for(&state, &req.model.provider_id)
        .ok_or_else(|| format!("unknown provider `{}`", req.model.provider_id))?;
    if provider.base_url.trim().is_empty() {
        return Err(format!("provider `{}` has no base URL", provider.id));
    }

    // "Merk dir …" / "Vergiss …": handled locally, no model call needed
    if !req.regenerate && req.attachments.is_empty() {
        if let Some(cmd) = crate::memory::local_command(&req.content) {
            let lang = state.db.lock().settings_get().language;
            let db = state.db.lock();
            let changed = match &cmd {
                crate::memory::MemCmd::Remember(f) => crate::memory::add(&db, f, "user").is_some(),
                crate::memory::MemCmd::Forget(w) => crate::memory::forget_matching(&db, w) > 0,
            };
            let reply = crate::memory::confirmation(&cmd, changed, &lang);
            db.insert_message(&req.conversation_id, Role::User, &req.content, "", &[]);
            let msg = db.insert_message(&req.conversation_id, Role::Assistant, &reply, "", &[]);
            let _ = db.touch(&req.conversation_id);
            drop(db);
            emit_delta(app, &req.conversation_id, &msg.id, &reply, "", false, None);
            emit_delta(app, &req.conversation_id, &msg.id, "", "", true, None);
            return Ok(msg.id);
        }
    }

    if req.regenerate {
        // drop the previous reply (everything after the last user message)
        let db = state.db.lock();
        if let Some(conv) = db.conv_get(&req.conversation_id) {
            let last_user = conv.messages.iter().rposition(|m| m.role == Role::User);
            if let Some(first_old) = last_user.and_then(|i| conv.messages.get(i + 1)) {
                let _ = db.truncate_from(&req.conversation_id, &first_old.id);
            }
        }
    } else {
        state
            .db
            .lock()
            .insert_message(&req.conversation_id, Role::User, &req.content, "", &req.attachments);
    }

    let conv = state
        .db
        .lock()
        .conv_get(&req.conversation_id)
        .ok_or_else(|| format!("conversation {} not found", req.conversation_id))?;

    // remember which model produced this conversation
    {
        let db = state.db.lock();
        let mut meta = conv.meta.clone();
        meta.model = Some(req.model.clone());
        meta.updated_at = db::now();
        let _ = db.conv_update(&meta);
        let _ = db.touch(&req.conversation_id);
    }

    let system = build_system_prompt(&state, &conv, req.style);
    let wire = wire_messages(&conv.messages, &system);

    let assistant = state
        .db
        .lock()
        .insert_message(&req.conversation_id, Role::Assistant, "", "", &[]);
    let message_id = assistant.id;

    let mut body = json!({
        "model": req.model.id,
        "messages": wire,
        "stream": true,
    });
    if req.extended_thinking {
        body["reasoning_effort"] = json!("high");
    } else if crate::voice::is_voice_conversation(&req.conversation_id) {
        // spoken answers must start fast: no hidden reasoning phase
        body["reasoning_effort"] = json!("none");
        body["think"] = json!(false);
    }

    let usage = UsageSample {
        started: t_start,
        first_token_at,
        completion_chars,
        prompt_chars,
        usage_prompt,
        usage_completion,
        model,
        conversation_id: req.conversation_id.clone(),
    };

    tokio::spawn(run_stream(
        app.clone(),
        state.inner().clone(),
        req.conversation_id,
        message_id.clone(),
        provider,
        body,
        usage,
    ));

    Ok(message_id)
}

async fn run_stream(
    app: AppHandle,
    state: AppState,
    conversation_id: String,
    message_id: String,
    provider: Provider,
    body: Value,
    mut usage: UsageSample,
) {
    let cancel = state.cancel_token(&conversation_id);
    let url = join_url(&provider.base_url, "chat/completions");

    let mut req = state.http.clone().post(&url).json(&body);
    let key = provider.api_key.trim();
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }

    // Request could not even be sent => no usage event (nothing was streamed).
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("request failed: {e}");
            persist_error(&state, &message_id, "", "", &msg);
            emit_delta(&app, &conversation_id, &message_id, "", "", true, Some(msg));
            state.forget_cancel(&conversation_id);
            return;
        }
    };

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        let trimmed = text.trim();
        let msg = if trimmed.is_empty() {
            format!("HTTP {status}")
        } else if trimmed.chars().count() > 400 {
            format!("HTTP {status}: {}…", trimmed.chars().take(400).collect::<String>())
        } else {
            format!("HTTP {status}: {trimmed}")
        };
        record_usage(&state, &usage, false);
        persist_error(&state, &message_id, "", "", &msg);
        emit_delta(&app, &conversation_id, &message_id, "", "", true, Some(msg));
        state.forget_cancel(&conversation_id);
        return;
    }

    const MAX_BUF: usize = 8 * 1024 * 1024;
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut pending_content = String::new();
    let mut pending_reasoning = String::new();
    let mut last_emit = Instant::now();
    let mut last_save = Instant::now();
    let mut finished = false;
    let mut http_error: Option<String> = None;

    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        match stream.next().await {
            None => {
                finished = true;
                break;
            }
            Some(Err(e)) => {
                http_error = Some(format!("stream error: {e}"));
                break;
            }
            Some(Ok(chunk)) => {
                buf.extend_from_slice(&chunk);
                if buf.len() > MAX_BUF {
                    http_error = Some("stream buffer exceeded 8 MB".to_string());
                    finished = true;
                    break;
                }
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line);
                    let line = line.trim_end();
                    if cancel.load(Ordering::SeqCst) {
                        finished = true;
                        break;
                    }
                    let Some(data) = line.strip_prefix("data:").map(|d| d.trim()) else {
                        continue;
                    };
                    if data.is_empty() {
                        continue;
                    }
                    if data == "[DONE]" {
                        finished = true;
                        break;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(data) {
                        // usage block (last valid one wins)
                        if let Some(u) = v.get("usage") {
                            if let Some(p) = u.get("prompt_tokens").and_then(|p| p.as_i64()) {
                                usage.usage_prompt = Some(p);
                            }
                            if let Some(c) = u
                                .get("completion_tokens")
                                .and_then(|c| c.as_i64())
                                .or_else(|| u.get("output_tokens").and_then(|c| c.as_i64()))
                            {
                                usage.usage_completion = Some(c);
                            }
                        }
                        if let Some(delta) = v.get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("delta")) {
                            if let Some(c) = delta.get("content").and_then(|c| c.as_str()) {
                                if !c.is_empty() {
                                    if usage.first_token_at.is_none() {
                                        usage.first_token_at = Some(Instant::now());
                                    }
                                    usage.completion_chars += c.chars().count();
                                }
                                content.push_str(c);
                                pending_content.push_str(c);
                            }
                            let r = delta
                                .get("reasoning_content")
                                .or_else(|| delta.get("reasoning"))
                                .and_then(|r| r.as_str());
                            if let Some(r) = r {
                                reasoning.push_str(r);
                                pending_reasoning.push_str(r);
                            }
                        }
                        if let Some(err) = v.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
                            http_error = Some(err.to_string());
                            finished = true;
                            break;
                        }
                    }
                }
                if finished {
                    break;
                }
            }
        }

        // batch deltas: at most one emit every 33 ms (~30 fps)
        if (pending_content.len() + pending_reasoning.len()) > 0 && last_emit.elapsed() >= Duration::from_millis(33) {
            emit_delta(
                &app,
                &conversation_id,
                &message_id,
                &pending_content,
                &pending_reasoning,
                false,
                None,
            );
            pending_content.clear();
            pending_reasoning.clear();
            last_emit = Instant::now();
        }

        // persist periodically (~1 s) so a crash never loses the reply
        if last_save.elapsed() >= Duration::from_secs(1) {
            let db = state.db.lock();
            let _ = db.update_message_content(&message_id, &content, &reasoning);
            last_save = Instant::now();
        }
    }

    // flush whatever is still pending
    if !pending_content.is_empty() || !pending_reasoning.is_empty() {
        emit_delta(&app, &conversation_id, &message_id, &pending_content, &pending_reasoning, false, None);
    }

    match &http_error {
        Some(err) => persist_error(&state, &message_id, &content, &reasoning, err),
        None => {
            // memories the model picked up: store them, keep them out of the reply
            let (clean, facts) = crate::memory::extract_tags(&content);
            let db = state.db.lock();
            if !facts.is_empty() && db.settings_get().memory_from_chats {
                for f in &facts {
                    let _ = crate::memory::add(&db, f, "chat");
                }
            }
            let _ = db.update_message_content(&message_id, &clean, &reasoning);
        }
    }
    let _ = state.db.lock().touch(&conversation_id);

    // usage measurement: the HTTP request was actually sent, so record the result
    record_usage(&state, &usage, http_error.is_none());

    if http_error.is_none() && !content.trim().is_empty() && !cancel.load(Ordering::SeqCst) {
        let artifacts_enabled = state.db.lock().settings_get().artifacts_enabled;
        let (clean, _) = crate::memory::extract_tags(&content);
        if artifacts_enabled {
            save_artifacts(&state, &conversation_id, &clean);
        }
        crate::notify::reply_done(&app, &conversation_id, "", &clean);
    }

    emit_delta(
        &app,
        &conversation_id,
        &message_id,
        "",
        "",
        true,
        http_error,
    );
    state.forget_cancel(&conversation_id);
}

/// Store a failed reply so the user sees why (also after a restart).
fn persist_error(state: &AppState, message_id: &str, content: &str, reasoning: &str, err: &str) {
    let text = if content.trim().is_empty() {
        format!("⚠️ {err}")
    } else {
        format!("{content}\n\n⚠️ {err}")
    };
    let _ = state.db.lock().update_message_content(message_id, &text, reasoning);
}

#[tauri::command]
pub async fn chat_send(
    app: AppHandle,
    state: State<'_, AppState>,
    req: ChatRequest,
) -> Result<String, String> {
    send_internal(&app, req).await
}

#[tauri::command]
pub fn chat_stop(state: State<'_, AppState>, conversation_id: String) -> Result<(), String> {
    state.request_stop(&conversation_id);
    Ok(())
}

#[tauri::command]
pub async fn chat_generate_title(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<String, String> {
    let provider = {
        let db = state.db.lock();
        let conv = db
            .conv_get(&conversation_id)
            .ok_or_else(|| format!("conversation {conversation_id} not found"))?;
        let first_user = conv
            .messages
            .iter()
            .find(|m| m.role == Role::User && !m.content.trim().is_empty())
            .ok_or_else(|| "no user message yet".to_string())?;
        let seed = first_user.content.clone();
        let pid = conv.meta.model.as_ref().map(|m| m.provider_id.clone());
        let model_id = conv.meta.model.as_ref().map(|m| m.id.clone());
        // release the DB lock first: provider_for locks it again (parking_lot
        // mutexes are not reentrant -> this used to deadlock the whole backend)
        drop(db);
        let provider = provider_for(&state, pid.as_deref().unwrap_or_default())
            .ok_or_else(|| "no provider configured".to_string())?;
        (provider, seed, model_id)
    };

    let (provider, seed, model_id) = provider;
    let body = json!({
        "model": model_id.unwrap_or_else(|| provider.id.clone()),
        "messages": [
            {
                "role": "system",
                "content": "You generate chat titles. Reply with ONLY the title: 2 to 6 words, in the same language as the user's message, no quotes, no trailing punctuation."
            },
            {
                "role": "user",
                "content": format!("Message:\n{}\n\nTitle:", seed)
            }
        ],
        "stream": false,
        // reasoning models (Qwen etc.) would otherwise spend a tiny budget on thinking
        // and return an empty title
        "max_tokens": 256,
        "reasoning_effort": "none",
        "think": false,
    });

    let url = join_url(&provider.base_url, "chat/completions");
    let mut req = state.http.clone().post(&url).json(&body).timeout(Duration::from_secs(30));
    let key = provider.api_key.trim();
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }

    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {}", text.trim()));
    }
    let value: Value = resp.json().await.map_err(|e| e.to_string())?;
    let raw = value
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or_default();

    let title = clean_title(raw);
    if title.is_empty() {
        return Err("provider returned an empty title".into());
    }

    let db = state.db.lock();
    if let Some(conv) = db.conv_get(&conversation_id) {
        let mut meta = conv.meta.clone();
        meta.title = title.clone();
        meta.updated_at = db::now();
        let _ = db.conv_update(&meta);
    }
    Ok(title)
}

fn clean_title(raw: &str) -> String {
    // drop an inline <think>…</think> block some local models emit
    let raw = match raw.rfind("</think>") {
        Some(i) => &raw[i + "</think>".len()..],
        None => raw,
    };
    let raw = raw.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut t = raw.trim().to_string();
    for quote in ['"', '\'', '«', '»', '“', '”', '`'] {
        t = t.replace(quote, "");
    }
    let t = t.trim().trim_end_matches(['.', ',', ':', ';', '!', '?']).trim().to_string();
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() > 6 {
        return words[..6].join(" ");
    }
    t
}
