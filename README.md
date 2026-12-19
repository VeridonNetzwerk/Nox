<p align="center">
  <img src="assets/icon-1024.png" width="96" alt="Nox">
</p>

<h1 align="center">Nox</h1>

<p align="center">A fast desktop AI assistant for Windows, written entirely in Rust.<br>Chat, code agent and "Hey Nox" voice mode, built for local models.</p>

> **Status:** early rewrite (v0.1). The old Electron/Python version has been retired. Many things work, some are still rough. This README grows with the project.

## What Nox can do

- **Chat** like the Claude desktop app: streaming, reasoning view, artifacts (HTML/SVG/code preview), projects with knowledge files, search, starred chats, editing and regenerating messages.
- **Providers:** [Magnitude](https://magnitude.run) and Ollama come preconfigured. Any other OpenAI-compatible API works with its base URL and key.
- **Code mode** (OpenCode-style agent): open a project folder and Nox reads, searches and edits files and runs commands. Every change and command needs your approval and shows a diff first. Sessions are saved per project.
- **Memory:** say *"Merk dir, dass …"* / *"Remember that …"* and Nox keeps it across chats. Optionally Nox picks up facts from conversations or searches older chats.
- **"Hey Nox" voice:**
  - *Overlay:* a soft glow in the screen corner reads the answer aloud. It never takes focus, and clicks go through the glow.
  - *Conversation:* a panel like the mobile voice mode, with the chat visible.
  - Local commands without any model: "Mikrofon aus/an", "Tschüss", "Stopp", time and date.
  - The window closes itself after a configurable silence (default 30 s).
- **Dictation:** the mic button in the composer (or your own global shortcut) records and transcribes into the input field.
- **Desktop:** launch at login (starts in the tray), keep the PC awake, hide Nox from screen recordings, notification + taskbar flash when a reply finishes in the background, keep running in the tray.
- **Local first:** speech recognition runs on the local whisper.cpp (downloaded once from the settings) and text-to-speech on the Windows voices. Anything that works without AI runs without AI, which saves time on slow local models and money on APIs.
- **14 languages:** de, en, es, fr, it, ja, ko, nl, pl, pt-BR, ru, tr, zh-CN, zh-TW.

A German overview of all features and source files is in [docs/FUNKTIONEN.md](docs/FUNKTIONEN.md).

## Tech

| Part | Stack |
|---|---|
| App shell | Tauri 2 (frameless window, tray, global hotkey, single instance) |
| UI | Leptos 0.8 (Rust → WebAssembly), built with trunk |
| Storage | SQLite (rusqlite, bundled) |
| Voice | cpal capture + energy VAD → whisper.cpp server (local) or `/audio/transcriptions`; Windows SAPI for speech |

```
crates/shared   shared types (UI ↔ backend)
src-tauri       backend: providers, chat streaming, agent, memory, voice
ui              Leptos frontend, styles, translations (ui/lang/*.json)
assets          app icon source (make_icon.py)
```

## Build

Requirements: Rust (stable), the `wasm32-unknown-unknown` target, `trunk` and `tauri-cli`.

```powershell
rustup target add wasm32-unknown-unknown
cargo install trunk tauri-cli --locked
cargo tauri dev        # development
cargo tauri build      # installer in target/release/bundle
```

## Roadmap (short)

- [ ] Code mode: undo of agent changes, @file mentions, model switch per session
- [ ] Wake word without transcription (small on-device model)
- [ ] More natural voices (OneCore / Piper)
- [ ] Design pass with Nox's own visual identity
