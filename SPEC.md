# Nox – Spec (Rust rewrite)

Desktop AI assistant for Windows 11. UI and features imitate the **Claude desktop app** (chat part only, no coding agent). Design: Claude look (warm off-white `#faf9f5` / dark `#262624`, sidebar `#f5f4ed` / dark `#1f1e1d`, accent `#d97757`, serif headings "Tiempos"-like → use `ui-serif, Georgia`, body `ui-sans-serif, system-ui`, rounded-2xl composer card with soft shadow, max content width 768px). Light + dark (follows system, overridable).
Must be **fast and lean**: no JS framework, no heavy deps, virtualize nothing prematurely but avoid needless re-renders (fine-grained signals, `For` with keys), stream tokens by appending to a signal, render markdown only for finished/visible chunks with throttling (≤ 20 fps).

## Stack
- `crates/shared` – serde types shared by backend + UI (`nox-shared`).
- `src-tauri` – Tauri **2** backend (`nox`), Rust. SQLite via `rusqlite` (bundled). HTTP via `reqwest` (rustls, stream). Global shortcut plugin. Tray icon.
- `ui` – **Leptos 0.8 CSR** (`nox-ui`), built with `trunk`, `withGlobalTauri: true`; bridge in `ui/src/tauri.rs` (`invoke`, `listen`). Markdown: `pulldown-cmark` in WASM. No other UI libs. All CSS hand-written in `ui/style/*.css`.
- i18n: `ui/lang/{de,en,es,fr,it,ja,ko,nl,pl,pt-BR,ru,tr,zh-CN,zh-TW}.json`, flat `"key": "text"` map, embedded with `include_str!`, fallback `en`. `t("key")` helper reading a language signal.

## Providers (all OpenAI-compatible chat/completions with SSE streaming)
| id | name | default base_url | key |
|---|---|---|---|
| magnitude | Magnitude (preferred, first) | `http://localhost:10100/inference/v1` | optional |
| ollama | Ollama | `http://localhost:11434/v1` | none |
| custom | Custom API | empty | empty |
Models fetched from `GET {base}/models`. User can add multiple custom providers. Nothing else.

## Features (Claude app parity)
1. **Sidebar**: collapse toggle, "New chat", Search (chats by title+content), "Chats" list (recents, starred section on top), "Projects", "Artifacts", user/settings menu at bottom. Per chat context menu: star, rename, move to project, delete.
2. **Home**: greeting with time of day ("Good evening"), big centered composer, suggestion chips.
3. **Chat**: messages (user bubble right, assistant plain), streaming with stop button, edit user message & resend (branch: simply truncate after), retry assistant message, copy message, thinking/reasoning collapsible block (from `reasoning_content` deltas), auto title generation after first reply, scroll-to-bottom button.
4. **Composer**: autosize textarea, Enter send / Shift+Enter newline, attach files (text/code read as text, images as base64 data-URL → OpenAI `image_url` parts), paste images, drag & drop, model picker dropdown (grouped by provider), "Extended thinking" toggle (→ `reasoning_effort: high`), style picker (Normal/Concise/Explanatory/Formal → system prompt suffix).
5. **Artifacts**: system prompt tells model to wrap substantial content in `<artifact id="slug" type="html|svg|markdown|code|mermaid" language="rust" title="...">…</artifact>`. UI renders a card in the message; clicking opens a right-hand panel (resizable) with Preview/Code tabs, copy, download, version switcher (same id = new version). html/svg preview in sandboxed `iframe srcdoc`. markdown artifacts = **Docs**: editable in panel, saved as new version. Artifacts page lists all.
6. **Projects**: name, description, custom instructions, knowledge files (text). Project page with its chats + "new chat in project". Instructions + knowledge injected into system prompt.
7. **Settings** (modal with tabs): General (name, "what should Nox call you", language picker, theme), Profile/personal preferences (free text added to system prompt), Providers (list, edit base_url/key, test connection, default model), Voice (wake word on/off, sensitivity, input device, global hotkey default `Ctrl+Alt+Space`), Data (export all as JSON, delete all).
8. **Voice popup** (separate transparent, always-on-top, frameless, click-through-except-controls window `popup`, 360×220, bottom-right above taskbar): opened by wake word "Hey Nox" or hotkey. Shows only an animated soft **blue glow** in the bottom-right corner (radial gradients, pulsing with mic level), plus two round glassy buttons: **mic** (toggle mute, crossed icon when muted) and **X** (close). Rest fully transparent so the desktop is visible. Live transcript / reply text shown small above the buttons, fading. Spoken text is sent as a new chat message (into the "Voice" chat) and reply streamed; TTS via Windows SAPI (`windows` crate, `ISpVoice`) optional.
9. **Wake word**: `cpal` capture → 16 kHz mono → energy VAD → when speech segment ends, run transcription; if text starts with "hey nox"/"hey knox"/"hi nox" → open popup. Transcription backend: OpenAI-compatible `/audio/transcriptions` on the selected provider if available; otherwise wake word disabled with a hint in settings. Runs on its own thread, never blocks UI.

## Backend commands (tauri::command, names exact)
See `crates/shared/src/lib.rs` for types. Events emitted: `chat://delta` (`StreamDelta`), `voice://state` (`VoiceState`), `voice://transcript` (`String`).
