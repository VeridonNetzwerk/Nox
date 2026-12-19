//! Types shared between the Tauri backend (`nox`) and the Leptos UI (`nox-ui`).
//! Commands (backend `#[tauri::command]`, args are camelCase in JS invoke):
//!   settings_get() -> Settings                     settings_save(settings: Settings)
//!   providers_models(providerId: String) -> Vec<ModelInfo>   provider_test(provider: Provider) -> Result<usize,String>
//!   conversations_list() -> Vec<ConversationMeta>   conversation_get(id) -> Conversation
//!   conversation_create(projectId: Option<String>) -> ConversationMeta
//!   conversation_update(meta: ConversationMeta)      conversation_delete(id)
//!   conversations_search(query: String) -> Vec<ConversationMeta>
//!   messages_truncate(conversationId, fromMessageId)  // deletes that message and all after
//!   chat_send(req: ChatRequest) -> String (assistant message id; streams `chat://delta`)
//!   chat_stop(conversationId)                        chat_generate_title(conversationId) -> String
//!   projects_list() -> Vec<Project>  project_save(project: Project)  project_delete(id)
//!   artifacts_list() -> Vec<Artifact>  artifact_save(artifact: Artifact) -> Artifact
//!   artifact_versions(id) -> Vec<Artifact>
//!   attachment_read(path: String) -> Attachment
//!   popup_show()  popup_hide()  voice_set_muted(muted: bool)  voice_send_text(text: String)
//!   data_export() -> String (json)  data_delete_all()
use serde::{Deserialize, Serialize};

/// Placeholder title stored by the backend for conversations that do not have a
/// real title yet. The UI renders a localized label for this value instead of
/// the raw string, and `chat_generate_title` is triggered while it is unchanged.
pub const DEFAULT_TITLE: &str = "New chat";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Provider {
    pub id: String,            // "magnitude" | "ollama" | "custom-<uuid>"
    pub kind: ProviderKind,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind { Magnitude, Ollama, Custom }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelInfo { pub provider_id: String, pub id: String, pub name: String }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    pub providers: Vec<Provider>,
    pub default_model: Option<ModelInfo>,
    pub language: String,        // "de", "en", ... ; "" = system
    pub theme: Theme,
    pub full_name: String,
    pub call_me: String,
    pub personal_preferences: String,
    pub wake_word_enabled: bool,
    pub wake_sensitivity: f32,   // 0.0..1.0
    pub input_device: Option<String>,
    pub hotkey: String,          // "Ctrl+Alt+Space"
    pub tts_enabled: bool,
    pub sidebar_collapsed: bool,
    // --- Profil (Konto) ---
    #[serde(default)] pub occupation: String,
    #[serde(default = "yes")] pub greet_by_name: bool,
    // --- Darstellung ---
    #[serde(default)] pub ui_font: String,           // "default" | "system" | "opendyslexic" | "atkinson"
    #[serde(default)] pub response_font: String,     // "match" | "serif"
    #[serde(default)] pub transcript_width: String,  // "narrow" | "medium" | "wide"
    #[serde(default = "hundred")] pub zoom: u32,     // Prozent
    #[serde(default)] pub motion: String,            // "system" | "reduced"
    #[serde(default)] pub contrast: String,          // "system" | "enhanced"
    #[serde(default = "yes")] pub scroll_on_send: bool,
    #[serde(default = "yes")] pub virtualize_chats: bool,
    // --- Dein Claude ---
    #[serde(default)] pub custom_instructions: String,
    #[serde(default)] pub memory_search_chats: bool,
    #[serde(default = "yes")] pub memory_from_chats: bool,
    #[serde(default)] pub memory_sensitive: bool,
    // --- Funktionen ---
    #[serde(default = "yes")] pub artifacts_enabled: bool,
    #[serde(default = "yes")] pub charts_enabled: bool,
    #[serde(default)] pub voice_language: String,
    #[serde(default)] pub voice_speed: String,       // "slow" | "normal" | "fast"
    // --- Benachrichtigungen ---
    #[serde(default = "yes")] pub notify_finished: bool,
    #[serde(default)] pub notify_sound: String,      // "system" | "none"
    #[serde(default)] pub notify_flash_taskbar: bool,
    // --- Desktop-App ---
    #[serde(default)] pub launch_at_startup: bool,
    #[serde(default)] pub dictation_hotkey: String,
    #[serde(default = "yes")] pub keep_in_tray: bool,
    #[serde(default)] pub keep_awake: bool,
    #[serde(default)] pub screen_protection: bool,
    // --- Code ---
    #[serde(default)] pub code_font: String,
    #[serde(default = "thirteen")] pub code_font_size: u32,
    #[serde(default)] pub code_theme_light: String,
    #[serde(default)] pub code_theme_dark: String,
    // --- Voice ("Hey Nox") ---
    /// "overlay" = glow in the corner + spoken replies, "conversation" = panel with live chat
    #[serde(default = "overlay")] pub voice_mode: String,
    /// seconds without speech before the voice window closes itself (0 = never)
    #[serde(default = "thirty")] pub voice_idle_timeout: u32,
    /// "local" = bundled whisper.cpp server, "provider" = /audio/transcriptions of a provider
    #[serde(default = "local")] pub stt_backend: String,
    /// whisper.cpp model: "tiny" | "base" | "small"
    #[serde(default = "base")] pub whisper_model: String,
    /// installed SAPI voice name ("" = system default)
    #[serde(default)] pub tts_voice: String,
}

fn yes() -> bool { true }
fn hundred() -> u32 { 100 }
fn thirteen() -> u32 { 13 }
fn thirty() -> u32 { 30 }
fn overlay() -> String { "overlay".into() }
fn local() -> String { "local".into() }
fn base() -> String { "base".into() }

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Theme { System, Light, Dark }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ConversationMeta {
    pub id: String,
    pub title: String,
    pub project_id: Option<String>,
    pub starred: bool,
    pub model: Option<ModelInfo>,
    pub created_at: i64,   // unix millis
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Conversation { pub meta: ConversationMeta, pub messages: Vec<Message> }

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role { System, User, Assistant }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub content: String,
    pub reasoning: String,
    pub attachments: Vec<Attachment>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// text content for text files, `data:` URL for images
    pub data: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResponseStyle { Normal, Concise, Explanatory, Formal }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChatRequest {
    pub conversation_id: String,
    pub content: String,
    pub attachments: Vec<Attachment>,
    pub model: ModelInfo,
    pub extended_thinking: bool,
    pub style: ResponseStyle,
    /// true = regenerate reply for existing last user message (no new user message)
    pub regenerate: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StreamDelta {
    pub conversation_id: String,
    pub message_id: String,
    pub content: String,
    pub reasoning: String,
    pub done: bool,
    pub error: Option<String>,
}

/// A fact Nox remembers about the user across chats.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Memory {
    pub id: String,
    pub content: String,
    /// "user" (typed / "merk dir") or "chat" (picked up from a reply)
    pub source: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub knowledge: Vec<Attachment>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Artifact {
    pub id: String,          // slug from <artifact id="...">
    pub version: u32,        // 1-based, assigned by backend on save
    pub kind: String,        // html | svg | markdown | code | mermaid
    pub language: String,
    pub title: String,
    pub content: String,
    pub conversation_id: Option<String>,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VoicePhase { Idle, Listening, Thinking, Speaking }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VoiceState { pub phase: VoicePhase, pub muted: bool, pub level: f32 }

// ------------------------------------------------------------------ code mode

/// One agent session bound to a project folder (like an OpenCode session).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CodeSession {
    pub id: String,
    pub title: String,
    pub workspace: String,
    /// write/edit/shell run without asking
    pub auto_approve: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A tool invocation as shown in the timeline.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ToolView {
    pub call_id: String,
    pub name: String,
    /// short human summary ("src/main.rs", "cargo test")
    pub summary: String,
    pub args: String,
    /// "running" | "approval" | "ok" | "error" | "denied"
    pub status: String,
    pub output: String,
    /// unified diff for write/edit
    pub diff: String,
}

/// Timeline entry: "user" | "assistant" | "tool" | "error".
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct CodeItem {
    pub kind: String,
    pub text: String,
    pub tool: Option<ToolView>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CodeSessionFull {
    pub session: CodeSession,
    pub items: Vec<CodeItem>,
    pub running: bool,
}

/// Live update: either streamed assistant text or an upserted timeline item.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CodeEvent {
    pub session_id: String,
    /// "delta" | "item" | "running" | "title"
    pub kind: String,
    pub index: usize,
    pub text: String,
    pub item: Option<CodeItem>,
    pub running: bool,
}
