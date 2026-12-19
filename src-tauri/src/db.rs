//! SQLite persistence layer (WAL, single connection behind `parking_lot::Mutex`).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, LocalResult, TimeZone, Utc};
use nox_shared::{Attachment, Artifact, Conversation, ConversationMeta, DEFAULT_TITLE, Message, ModelInfo, Project, Provider, ProviderKind, Role, Settings, Theme};
use rusqlite::{params, Connection, Row};
use serde_json::{json, Value};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key  TEXT PRIMARY KEY,
    json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS conversations (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    project_id TEXT,
    starred    INTEGER NOT NULL DEFAULT 0,
    model_json TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_conversations_updated ON conversations(updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_conversations_project ON conversations(project_id);

CREATE TABLE IF NOT EXISTS messages (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    role            TEXT NOT NULL,
    content         TEXT NOT NULL,
    reasoning       TEXT NOT NULL DEFAULT '',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    created_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_messages_conversation ON messages(conversation_id, created_at);

CREATE TABLE IF NOT EXISTS projects (
    id         TEXT PRIMARY KEY,
    json       TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS artifacts (
    id         TEXT NOT NULL,
    version    INTEGER NOT NULL,
    json       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (id, version)
);

CREATE INDEX IF NOT EXISTS idx_artifacts_created ON artifacts(created_at DESC);

CREATE TABLE IF NOT EXISTS usage_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL,
    model TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    latency_ms INTEGER NOT NULL DEFAULT 0,
    first_token_ms INTEGER NOT NULL DEFAULT 0,
    tokens_per_s REAL NOT NULL DEFAULT 0,
    ok INTEGER NOT NULL DEFAULT 1
);
"#;

pub const SETTINGS_KEY: &str = "settings";

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Helper for wrapping serde errors into `rusqlite::Error` inside row mappers.
fn json_err(idx: usize, e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        idx,
        rusqlite::types::Type::Text,
        Box::new(e),
    )
}

pub fn default_providers() -> Vec<Provider> {
    vec![
        Provider {
            id: "magnitude".into(),
            kind: ProviderKind::Magnitude,
            name: "Magnitude".into(),
            base_url: "http://localhost:10100/inference/v1".into(),
            api_key: String::new(),
            enabled: true,
        },
        Provider {
            id: "ollama".into(),
            kind: ProviderKind::Ollama,
            name: "Ollama".into(),
            base_url: "http://localhost:11434/v1".into(),
            api_key: String::new(),
            enabled: true,
        },
    ]
}

pub fn default_settings() -> Settings {
    Settings {
        providers: default_providers(),
        default_model: None,
        language: String::new(),
        theme: Theme::System,
        full_name: String::new(),
        call_me: String::new(),
        personal_preferences: String::new(),
        wake_word_enabled: true,
        wake_sensitivity: 0.5,
        input_device: None,
        hotkey: "Ctrl+Alt+Space".into(),
        tts_enabled: true,
        sidebar_collapsed: false,
        occupation: String::new(),
        greet_by_name: true,
        ui_font: "default".into(),
        response_font: "serif".into(),
        transcript_width: "medium".into(),
        zoom: 100,
        motion: "system".into(),
        contrast: "system".into(),
        scroll_on_send: true,
        virtualize_chats: true,
        custom_instructions: String::new(),
        memory_search_chats: false,
        memory_from_chats: true,
        memory_sensitive: false,
        artifacts_enabled: true,
        charts_enabled: true,
        voice_language: String::new(),
        voice_speed: "normal".into(),
        notify_finished: true,
        notify_sound: "system".into(),
        notify_flash_taskbar: false,
        launch_at_startup: false,
        dictation_hotkey: String::new(),
        keep_in_tray: true,
        keep_awake: false,
        screen_protection: false,
        code_font: String::new(),
        code_font_size: 13,
        code_theme_light: String::new(),
        code_theme_dark: String::new(),
        voice_mode: "overlay".into(),
        voice_idle_timeout: 30,
        stt_backend: "local".into(),
        whisper_model: "base".into(),
        tts_voice: String::new(),
    }
}

fn opt_str(row: &Row, idx: usize) -> rusqlite::Result<Option<String>> {
    match row.get_ref(idx)? {
        rusqlite::types::ValueRef::Null => Ok(None),
        _ => Ok(row.get(idx)?),
    }
}

fn parse_model(raw: Option<String>) -> Option<ModelInfo> {
    let raw = raw?;
    if raw.is_empty() || raw == "null" {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

fn parse_attachments(raw: &str) -> Vec<Attachment> {
    serde_json::from_str(raw).unwrap_or_default()
}

/// Local calendar day ("YYYY-MM-DD") for a UNIX-millis timestamp.
fn local_day(ms: i64) -> String {
    if let LocalResult::Single(dt) = Local.timestamp_millis_opt(ms) {
        return dt.format("%Y-%m-%d").to_string();
    }
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// Round to one decimal place.
fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// One recorded LLM usage event.
#[derive(Debug, Clone, serde::Serialize)]
pub struct UsageEvent {
    pub conversation_id: String,
    pub model: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub latency_ms: i64,
    pub first_token_ms: i64,
    pub tokens_per_s: f64,
    pub ok: bool,
}

pub struct Db(pub Connection);

impl Db {
    pub fn open<P: AsRef<Path>>(path: P) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Db(conn))
    }

    // ---------- settings ----------

    pub fn settings_get(&self) -> Settings {
        let raw: Option<String> = self
            .0
            .query_row("SELECT json FROM settings WHERE key = ?1", params![SETTINGS_KEY], |r| r.get(0))
            .unwrap_or(None);
        match raw {
            Some(raw) => serde_json::from_str(&raw).unwrap_or_else(|_| default_settings()),
            None => default_settings(),
        }
    }

    pub fn settings_save(&self, settings: &Settings) -> Result<(), String> {
        let json = serde_json::to_string(settings).map_err(|e| e.to_string())?;
        self.0
            .execute(
                "INSERT INTO settings (key, json) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET json = excluded.json",
                params![SETTINGS_KEY, json],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ---------- conversations ----------

    fn row_to_meta(row: &Row) -> rusqlite::Result<ConversationMeta> {
        Ok(ConversationMeta {
            id: row.get(0)?,
            title: row.get(1)?,
            project_id: opt_str(row, 2)?,
            starred: row.get::<_, i64>(3)? != 0,
            model: parse_model(opt_str(row, 4)?),
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
        })
    }

    const META_COLS: &'static str = "id, title, project_id, starred, model_json, created_at, updated_at";

    pub fn conv_list(&self) -> Vec<ConversationMeta> {
        let sql = format!(
            "SELECT {} FROM conversations ORDER BY starred DESC, updated_at DESC",
            Self::META_COLS
        );
        self.0
            .prepare(&sql)
            .and_then(|mut st| {
                let rows = st.query_map([], Self::row_to_meta)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    pub fn conv_get(&self, id: &str) -> Option<Conversation> {
        let sql = format!("SELECT {} FROM conversations WHERE id = ?1", Self::META_COLS);
        let meta = self.0.query_row(&sql, params![id], Self::row_to_meta).ok()?;
        let messages = self.conv_messages(id);
        Some(Conversation { meta, messages })
    }

    pub fn conv_create(&self, project_id: Option<String>) -> ConversationMeta {
        let id = new_id();
        let t = now();
        // Placeholder title; the UI renders a localized label for it and the
        // chat title generation replaces it after the first reply.
        let meta = ConversationMeta {
            id: id.clone(),
            title: DEFAULT_TITLE.into(),
            project_id,
            starred: false,
            model: None,
            created_at: t,
            updated_at: t,
        };
        let model_json = serde_json::to_string(&meta.model).unwrap_or_else(|_| "null".into());
        if let Err(e) = self.0.execute(
            "INSERT INTO conversations (id, title, project_id, starred, model_json, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                meta.id,
                meta.title,
                meta.project_id,
                meta.starred as i64,
                model_json,
                meta.created_at,
                meta.updated_at
            ],
        ) {
            eprintln!("[nox] db insert failed: {e}");
        }
        meta
    }

    pub fn conv_update(&self, meta: &ConversationMeta) -> Result<(), String> {
        let model_json = serde_json::to_string(&meta.model).unwrap_or_else(|_| "null".into());
        self.0
            .execute(
                "UPDATE conversations SET title = ?2, project_id = ?3, starred = ?4, model_json = ?5, updated_at = ?6 WHERE id = ?1",
                params![
                    meta.id,
                    meta.title,
                    meta.project_id,
                    meta.starred as i64,
                    model_json,
                    meta.updated_at.max(now())
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn conv_delete(&self, id: &str) -> Result<(), String> {
        let tx = self
            .0
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM messages WHERE conversation_id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM conversations WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn conv_search(&self, query: &str) -> Vec<ConversationMeta> {
        let escaped = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let like = format!("%{}%", escaped);
        let sql = format!(
            "SELECT DISTINCT c.id, c.title, c.project_id, c.starred, c.model_json, c.created_at, c.updated_at \
             FROM conversations c \
             LEFT JOIN messages m ON m.conversation_id = c.id \
             WHERE c.title LIKE ?1 ESCAPE '\\' OR m.content LIKE ?2 ESCAPE '\\' \
             ORDER BY c.updated_at DESC",
        );
        self.0
            .prepare(&sql)
            .and_then(|mut st| {
                let rows = st.query_map(params![like, like], Self::row_to_meta)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    fn row_to_message(row: &Row) -> rusqlite::Result<Message> {
        let attachments_json: String = row.get(5)?;
        let role_raw: String = row.get(2)?;
        Ok(Message {
            id: row.get(0)?,
            role: match role_raw.as_str() {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                _ => Role::System,
            },
            content: row.get(3)?,
            reasoning: row.get(4)?,
            attachments: parse_attachments(&attachments_json),
            created_at: row.get(6)?,
        })
    }

    pub fn conv_messages(&self, conversation_id: &str) -> Vec<Message> {
        self.0
            .prepare(
                "SELECT id, role, content, reasoning, attachments_json, created_at \
                 FROM messages WHERE conversation_id = ?1 ORDER BY created_at ASC, rowid ASC",
            )
            .and_then(|mut st| {
                let rows = st.query_map(
                    params![conversation_id],
                    |r| {
                        Ok(Message {
                            id: r.get(0)?,
                            role: match r.get::<_, String>(1)?.as_str() {
                                "user" => Role::User,
                                "assistant" => Role::Assistant,
                                _ => Role::System,
                            },
                            content: r.get(2)?,
                            reasoning: r.get(3)?,
                            attachments: parse_attachments(&r.get::<_, String>(4)?),
                            created_at: r.get(5)?,
                        })
                    },
                )?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    pub fn insert_message(
        &self,
        conversation_id: &str,
        role: Role,
        content: &str,
        reasoning: &str,
        attachments: &[Attachment],
    ) -> Message {
        let id = new_id();
        let t = now();
        let role_str = match role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let attachments_json = serde_json::to_string(attachments).unwrap_or_else(|_| "[]".into());
        if let Err(e) = self.0.execute(
            "INSERT INTO messages (id, conversation_id, role, content, reasoning, attachments_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, conversation_id, role_str, content, reasoning, attachments_json, t],
        ) {
            eprintln!("[nox] db insert failed: {e}");
        }
        Message {
            id,
            role,
            content: content.to_string(),
            reasoning: reasoning.to_string(),
            attachments: attachments.to_vec(),
            created_at: t,
        }
    }

    pub fn update_message_content(&self, id: &str, content: &str, reasoning: &str) -> Result<(), String> {
        self.0
            .execute("UPDATE messages SET content = ?2, reasoning = ?3 WHERE id = ?1", params![id, content, reasoning])
            .map_err(|e| e.to_string())
            .map(|_| ())
    }

    /// Delete `from_message_id` and every message after it in the conversation.
    pub fn truncate_from(&self, conversation_id: &str, from_message_id: &str) -> Result<(), String> {
        self.0
            .execute(
                "DELETE FROM messages WHERE conversation_id = ?1 AND rowid >= (SELECT rowid FROM messages WHERE id = ?2)",
                params![conversation_id, from_message_id],
            )
            .map_err(|e| e.to_string())
            .map(|_| ())
    }

    pub fn touch(&self, conversation_id: &str) -> Result<(), String> {
        self.0
            .execute("UPDATE conversations SET updated_at = ?2 WHERE id = ?1", params![conversation_id, now()])
            .map_err(|e| e.to_string())
            .map(|_| ())
    }

    // ---------- projects ----------

    pub fn projects_list(&self) -> Vec<Project> {
        self.0
            .prepare("SELECT json FROM projects ORDER BY updated_at DESC")
            .and_then(|mut st| {
                let rows = st.query_map([], |r| {
                    let raw: String = r.get(0)?;
                    serde_json::from_str(&raw).map_err(|e| json_err(0, e))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    pub fn project_get(&self, id: &str) -> Option<Project> {
        let raw: Option<String> = self
            .0
            .query_row("SELECT json FROM projects WHERE id = ?1", params![id], |r| r.get(0))
            .ok();
        raw.and_then(|raw| serde_json::from_str(&raw).ok())
    }

    pub fn project_save(&self, project: &Project) -> Result<(), String> {
        let mut stored = project.clone();
        stored.updated_at = now();
        let json = serde_json::to_string(&stored).map_err(|e| e.to_string())?;
        self.0
            .execute(
                "INSERT INTO projects (id, json, updated_at) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(id) DO UPDATE SET json = excluded.json, updated_at = excluded.updated_at",
                params![project.id, json, stored.updated_at],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn project_delete(&self, id: &str) -> Result<(), String> {
        let tx = self
            .0
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM projects WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        // detach chats that lived in this project
        tx.execute("UPDATE conversations SET project_id = NULL WHERE project_id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    // ---------- artifacts ----------

    pub fn artifact_save(&self, artifact: &Artifact) -> Result<Artifact, String> {
        let tx = self
            .0
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let next: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(version), 0) + 1 FROM artifacts WHERE id = ?1",
                params![artifact.id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        let mut stored = artifact.clone();
        stored.version = u32::try_from(next).unwrap_or(1);
        if stored.created_at <= 0 {
            stored.created_at = now();
        }
        let json = serde_json::to_string(&stored).map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO artifacts (id, version, json, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![stored.id, stored.version as i64, json, stored.created_at],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(stored)
    }

    pub fn artifacts_list(&self) -> Vec<Artifact> {
        self.0
            .prepare(
                "SELECT a.json FROM artifacts a \
                 JOIN (SELECT id, MAX(version) AS v FROM artifacts GROUP BY id) t \
                 ON t.id = a.id AND t.v = a.version \
                 ORDER BY a.created_at DESC",
            )
            .and_then(|mut st| {
                let rows = st.query_map([], |r| {
                    let raw: String = r.get(0)?;
                    serde_json::from_str(&raw).map_err(|e| json_err(0, e))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    pub fn artifact_versions(&self, id: &str) -> Vec<Artifact> {
        self.0
            .prepare("SELECT json FROM artifacts WHERE id = ?1 ORDER BY version ASC")
            .and_then(|mut st| {
                let rows = st.query_map(params![id], |r| {
                    let raw: String = r.get(0)?;
                    serde_json::from_str(&raw).map_err(|e| json_err(0, e))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    // ---------- usage statistics ----------

    pub fn record_usage(&self, ev: &UsageEvent) -> Result<(), String> {
        self.0
            .execute(
                "INSERT INTO usage_events (conversation_id, model, created_at, prompt_tokens, completion_tokens, latency_ms, first_token_ms, tokens_per_s, ok) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    ev.conversation_id,
                    ev.model,
                    now(),
                    ev.prompt_tokens,
                    ev.completion_tokens,
                    ev.latency_ms,
                    ev.first_token_ms,
                    ev.tokens_per_s,
                    ev.ok as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn usage_stats(&self, days: i64) -> Result<String, String> {
        let days = days.max(1);
        let cutoff = now() - days.saturating_mul(24 * 60 * 60 * 1000);

        // Fetch rows in the time window; aggregate in Rust with local days.
        let mut model_names: Vec<String> = Vec::new();
        let mut model_messages: Vec<i64> = Vec::new();
        let mut model_tokens: Vec<i64> = Vec::new();
        let mut model_tok_s_sum: Vec<f64> = Vec::new();
        let mut model_tok_s_count: Vec<i64> = Vec::new();

        let mut day_keys: Vec<(String, i64, i64)> = Vec::new();
        let mut day_index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for i in (0..days).rev() {
            let day = match chrono::Local::now() - chrono::Duration::days(i) {
                dt => dt.format("%Y-%m-%d").to_string(),
            };
            day_index.insert(day.clone(), day_keys.len());
            day_keys.push((day, 0, 0));
        }

        let mut total_messages: i64 = 0;
        let mut total_tokens: i64 = 0;
        let mut tok_s_sum: f64 = 0.0;
        let mut tok_s_count: i64 = 0;
        let mut latency_sum: i64 = 0;

        self.0
            .prepare(
                "SELECT model, created_at, prompt_tokens, completion_tokens, tokens_per_s, latency_ms \
                 FROM usage_events WHERE created_at >= ?1",
            )
            .and_then(|mut st| {
                let rows = st.query_map(params![cutoff], |r| {
                    let model: String = r.get(0)?;
                    let created_at: i64 = r.get(1)?;
                    let prompt: i64 = r.get(2)?;
                    let completion: i64 = r.get(3)?;
                    let tok_s: f64 = r.get(4)?;
                    let latency: i64 = r.get(5)?;

                    let tokens = prompt.max(0) + completion.max(0);
                    total_messages += 1;
                    total_tokens += tokens;
                    if tok_s > 0.0 {
                        tok_s_sum += tok_s;
                        tok_s_count += 1;
                    }
                    latency_sum += latency;

                    match model_names.iter().position(|m| m == &model) {
                        Some(idx) => {
                            model_messages[idx] += 1;
                            model_tokens[idx] += tokens;
                            if tok_s > 0.0 {
                                model_tok_s_sum[idx] += tok_s;
                                model_tok_s_count[idx] += 1;
                            }
                        }
                        None => {
                            model_names.push(model);
                            model_messages.push(1);
                            model_tokens.push(tokens);
                            model_tok_s_sum.push(if tok_s > 0.0 { tok_s } else { 0.0 });
                            model_tok_s_count.push(if tok_s > 0.0 { 1 } else { 0 });
                        }
                    }

                    let day = local_day(created_at);
                    if let Some(&idx) = day_index.get(&day) {
                        day_keys[idx].1 += 1;
                        day_keys[idx].2 += tokens;
                    }
                    Ok(())
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map(|_| ())
            })
            .map_err(|e| e.to_string())?;

        // Models sorted by messages (descending), tie-break by name.
        let mut model_order: Vec<usize> = (0..model_names.len()).collect();
        model_order.sort_by(|&a, &b| {
            model_messages[b]
                .cmp(&model_messages[a])
                .then_with(|| model_names[a].cmp(&model_names[b]))
        });
        let models: Vec<Value> = model_order
            .iter()
            .map(|&i| {
                let avg_tok_s = if model_tok_s_count[i] > 0 {
                    round1(model_tok_s_sum[i] / model_tok_s_count[i] as f64)
                } else {
                    0.0
                };
                json!({
                    "model": model_names[i],
                    "messages": model_messages[i],
                    "tokens": model_tokens[i],
                    "avg_tok_s": avg_tok_s,
                })
            })
            .collect();

        let day_list: Vec<Value> = day_keys
            .iter()
            .map(|(day, messages, tokens)| {
                json!({
                    "day": day,
                    "messages": messages,
                    "tokens": tokens,
                })
            })
            .collect();

        let avg_tok_s = if tok_s_count > 0 {
            round1(tok_s_sum / tok_s_count as f64)
        } else {
            0.0
        };
        let avg_latency_ms = if total_messages > 0 {
            latency_sum as f64 / total_messages as f64
        } else {
            0.0
        };

        let json = json!({
            "total_messages": total_messages,
            "total_tokens": total_tokens,
            "avg_tok_s": avg_tok_s,
            "avg_latency_ms": avg_latency_ms,
            "models": models,
            "days": day_list,
        });
        serde_json::to_string(&json).map_err(|e| e.to_string())
    }

    // ---------- data export / reset ----------

    pub fn export_all(&self) -> Value {
        let settings = self.settings_get();

        let mut conversations = Vec::new();
        if let Ok(mut st) = self
            .0
            .prepare(&format!(
                "SELECT {} FROM conversations ORDER BY created_at ASC",
                Self::META_COLS
            ))
        {
            let metas = st
                .query_map([], Self::row_to_meta)
                .map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>())
                .unwrap_or_default();
            for meta in metas {
                conversations.push(json!({
                    "meta": meta,
                    "messages": self.conv_messages(&meta.id),
                }));
            }
        }

        let projects = self.projects_list();
        let artifacts: Vec<Value> = self
            .0
            .prepare("SELECT json FROM artifacts ORDER BY id ASC, version ASC")
            .and_then(|mut st| {
                let rows = st.query_map([], |r| -> Result<Value, rusqlite::Error> {
                    let raw: String = r.get(0)?;
                    let v: Value = serde_json::from_str(&raw).map_err(|e| json_err(0, e))?;
                    Ok(v)
                })?;
                Ok(rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();

        json!({
            "app": "nox",
            "version": 1,
            "exported_at": now(),
            "settings": settings,
            "conversations": conversations,
            "projects": projects,
            "artifacts": artifacts,
        })
    }

    /// Merge-safe import of an export file. Existing rows are kept
    /// (`INSERT OR IGNORE`), settings are never touched.
    pub fn import_all(&self, json: &str) -> Result<String, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| format!("import: {e}"))?;
        if value.get("app").and_then(|v| v.as_str()) != Some("nox") {
            return Err("import: not a Nox export".into());
        }

        let tx = self
            .0
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;

        let mut conv_count: i64 = 0;
        let mut msg_count: i64 = 0;
        let mut proj_count: i64 = 0;
        let mut art_count: i64 = 0;

        // ---- conversations (+ their messages) ----
        if let Some(entries) = value.get("conversations").and_then(|v| v.as_array()) {
            for entry in entries {
                let id = entry
                    .get("meta")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let Some(conv_id) = id else { continue };
                let meta = entry.get("meta").cloned().unwrap_or(Value::Null);

                let title = meta
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let project_id = meta.get("project_id").and_then(|v| v.as_str()).map(|s| s.to_string());
                let starred = meta.get("starred").and_then(|v| v.as_bool()).unwrap_or(false) as i64;
                let model_json = meta
                    .get("model")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "null".into());
                let created_at = meta.get("created_at").and_then(|v| v.as_i64()).unwrap_or_else(now);
                let updated_at = meta.get("updated_at").and_then(|v| v.as_i64()).unwrap_or(created_at);

                conv_count += tx
                    .execute(
                        "INSERT OR IGNORE INTO conversations (id, title, project_id, starred, model_json, created_at, updated_at) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![conv_id, title, project_id, starred, model_json, created_at, updated_at],
                    )
                    .map_err(|e| e.to_string())? as i64;

                if let Some(messages) = entry.get("messages").and_then(|v| v.as_array()) {
                    for m in messages {
                        let mid = m
                            .get("id")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        let Some(message_id) = mid else { continue };
                        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("assistant").to_string();
                        let content = m.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let reasoning = m.get("reasoning").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let attachments_json = m
                            .get("attachments")
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "[]".into());
                        let created_at = m.get("created_at").and_then(|v| v.as_i64()).unwrap_or_else(now);

                        msg_count += tx
                            .execute(
                                "INSERT OR IGNORE INTO messages (id, conversation_id, role, content, reasoning, attachments_json, created_at) \
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                                params![message_id, conv_id, role, content, reasoning, attachments_json, created_at],
                            )
                            .map_err(|e| e.to_string())? as i64;
                    }
                }
            }
        }

        // ---- projects ----
        if let Some(projects) = value.get("projects").and_then(|v| v.as_array()) {
            for p in projects {
                let id = p
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let Some(project_id) = id else { continue };
                let updated_at = p.get("updated_at").and_then(|v| v.as_i64()).unwrap_or_else(now);

                proj_count += tx
                    .execute(
                        "INSERT OR IGNORE INTO projects (id, json, updated_at) VALUES (?1, ?2, ?3)",
                        params![project_id, p.to_string(), updated_at],
                    )
                    .map_err(|e| e.to_string())? as i64;
            }
        }

        // ---- artifacts ----
        if let Some(artifacts) = value.get("artifacts").and_then(|v| v.as_array()) {
            for a in artifacts {
                let id = a
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let Some(artifact_id) = id else { continue };
                let version = a.get("version").and_then(|v| v.as_i64()).unwrap_or(1);
                let created_at = a.get("created_at").and_then(|v| v.as_i64()).unwrap_or_else(now);

                art_count += tx
                    .execute(
                        "INSERT OR IGNORE INTO artifacts (id, version, json, created_at) VALUES (?1, ?2, ?3, ?4)",
                        params![artifact_id, version, a.to_string(), created_at],
                    )
                    .map_err(|e| e.to_string())? as i64;
            }
        }

        tx.commit().map_err(|e| e.to_string())?;

        Ok(
            json!({
                "conversations": conv_count,
                "messages": msg_count,
                "projects": proj_count,
                "artifacts": art_count,
            })
            .to_string(),
        )
    }

    pub fn delete_all(&self) -> Result<(), String> {
        let tx = self
            .0
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        for table in ["messages", "conversations", "projects", "artifacts", "usage_events"] {
            tx.execute(&format!("DELETE FROM {}", table), []).map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }
}
