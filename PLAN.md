# Nox — Erweiterungsplan (Controller-Plan)

Rollenteilung: **Ich = Controller** (Prompts, Review, Verifikation). **Qwen (mag.py, `-e low`) = Umsetzung + Fehlersuche.** Nie selbst fixen außer bei Trivial-Fallbacks; jeder Qwen-Output wird auf Truncation geprüft (Backup + Bytevergleich + `cargo check`).

Build-Regeln: immer von `Y:\Projekte\Coding\Nox` (UNC kann CMD nicht), `nox.exe` vorher killen, Release = `trunk build --release --config ui/Trunk.toml` + `cargo build --release -p nox --features custom-protocol`.

## Erledigt (Kontext)
- S1–S7b: CSP, Owner-Panic, Settings/Chat vollständig, Reactive-Loop, Streaming, Voice-Spam, Popup-Deadlock, Icon-Größen (18×18 verifiziert), lokaler DEFAULT_TITLE. DB von Test-Chats bereinigt. Exe läuft.

## E8 — Feste Datenpfade + Installer
- [x] E8a `src-tauri/src/paths.rs`: ✅ fertig (config_dir/db_path/log_dir/export_dir/cache_dir, Env-Overrides `NOX_DATA_DIR`/`NOX_CACHE_DIR`, Portable-Modus `nox.portable`, Command `nox_data_dir`); `lib.rs` refaktoriert, `cargo check` ok. DB-Pfad unverändert `%APPDATA%\Nox\nox.db` → keine Migration nötig.
- [x] E8b Installer: ✅ `Nox_0.1.0_x64-setup.exe` (3.3 MiB) gebaut via `cargo tauri build --features custom-protocol` aus Workspace-Root; CWD-Fix in `tauri.conf.json` (beforeBuild/DevCommand jetzt root-relativ `ui/Trunk.toml`).
- [x] E8b Verifikation: ✅ Silent-Install `/S` OK → `%LOCALAPPDATA%\Nox\nox.exe` (8.8 MB) + `uninstall.exe`, Registry-Eintrag (Uninstall Nox 0.1.0), App startet.

## E9 — Einstellungen im Claude-Stil (aus Screenshots)
Design-Entscheidung: Claude-Cloud-Spezifika (Konten/Abrechnung/Connectors/Cloud-Sessions/PRs/Browser) passen nicht in die lokale Nox-App → nur sinnvolle Teilmenge als Seiten: **Profil · Nutzung · Darstellung · Dein Claude · Funktionen · Benachrichtigungen · Datenschutz · Code · Desktop-App** (Sidebar-Nav mit Gruppen + Suchfeld, wie Spec §0).
- [x] E9a Backend: `Settings`-Struct erweitert (alle neuen Felder mit `#[serde(default)]`), `default_settings()` ergänzt. ✅ `cargo check` ok. (DB hat keine Settings-Zeile → Defaults aktiv, keine Migration nötig.)
- [x] E9b1 Frontend-Skeleton: ✅ SettingsModal auf Sidebar-Navigation umgebaut (4 Gruppen, 10 Seiten, 10 Icons, Suchfeld mit Live-Filter, Save/Cancel-Footer); Leptos-0.8-`For`-Eigenheiten gelöst (`each`-Closure, `(item, is_last)`-Destructuring statt `let:i`).
- [x] E9b2 Seitenfüllung: ✅ Profil (Name/Spitzname/Präferenzen/Begrüßung/Beruf 20 Optionen) · Darstellung (Theme, Sprache, Schriften, Breite, Zoom, Barrierefreiheit) · Dein Nox (Anweisungen + 3 Gedächtnis-Toggles) · Funktionen (Artefakte/Grafiken + Voice-Erweiterungen) · Benachrichtigungen · Datenschutz · Modelle · Code (Schrift/Größe/Theme → Backend-Highlighting in E11) · Desktop-App.
- [x] E9c i18n: ✅ 97 neue `settings.*`-Keys (nav 11 + A/Batch 89 C… + C-Batch 8) in allen 14 Sprachen via Python-Merge-Skripte; JSON-Validierung + CJK-Stichproben ok → 14×247 Keys.
- [ ] Verifikation: CDP-Screenshot je Seite, Settings-Persistenz nach Neustart. **[nach E10c-UI-Run]**

## E10 — Nutzung/Statistik
- [x] E10a Backend: `usage_events`-Tabelle + `record_usage` + `usage_stats(days)` (Rust-Seiten-Aggregation). ✅
- [x] E10b Messung im `send_internal` (UsageSample, Token-Schätzung, first-token/Latenz/tok/s bei Erfolg UND Fehler). ✅
- [x] E10c-backend: Command `usage_stats` + Registrierung. ✅ **End-to-end verifiziert**: Chat-Test → 1 Zeile in `usage_events` (Modell, 4/2 Tokens, Latenz 209 s, first_token 172 ms, ok=1). Testdaten bleiben drin bis E10c-UI-Test, dann bereinigen (E14).
- [x] E10c UI: ✅ Code (usage_body: 4 Stat-Karten, Modell-Zeilen, Tages-Balken, Fetch-Effect bei Modal-Open, CSS usage-*) + i18n 8 Keys (14×247). **CDP-verifiziert**: Sidebar-Nav mit 10 Seiten, Nutzung-Seite rendert Karten/Modell/Zeilen. Bugs gefunden+fixiert: (a) `local_day` nutzte `Local.timestamp_opt(ms)` (Sekunden!) → `timestamp_millis_opt`; (b) Tagesliste zeigt nur Tage mit Aktivität (statt 30 Null-Reihen). **[Re-Build offen]**
- Build-Fallstricke notiert: trunk-Fehler (DNS) → cargo linkt dann mit ALTEM Dist → nach erfolgreichem trunk IMMER `cargo build --release` re-linken (Tauri bettet Dist in die Exe ein).

## E11 — Code-Tab (Claude-Artefakte + opencode-Stil)
- [x] E11a+E11b kombiniert (Research-Reihenfolge): Backend `code_highlight` (syntect `default-fancy`, Theme aus `settings.code_theme_light/dark`, `dark`-Flag vom Frontend) + `code_view.rs` (inner_html, Plain-Fallback, Font aus Code-Settings) + Artifact-Panel-Code-Tab-Anbindung mit Sprach-Badge + CSS. **Kompiliert clean** (nox + nox-ui exit 0). Controller-Fixes an Qwen-Output: `as_24_bit_terminal_hex` existiert nicht (→ `{:02x}{:02x}{:02x}` aus `color.r/g/b`), `segment.0` auf `&str`, Inline-Tauri-Bridge statt `crate::tauri` (Modul existiert nicht), `settings` ist `Option<Settings>` (→ match mit Defaults), Props als `Signal<String>` statt Closure-Props (Leptos 0.8: Props sind Funktionsargumente). Lessons: (a) syntect `Color` hat öffentliche `r/g/b`-Felder; (b) Leptos-0.8-Component-Props sind plain Args → für Reaktivität `Signal<T>`-Props (Copy, multi- closure-sicher).
- Reaktivität: CodeView-Props sind `Signal<String>` (aus `display_artifact` abgeleitet) → Artefakt-Wechsel/Content-Änderung bei offenem Code-Tab aktualisiert sich live (Highlight-Effect trackt `language`/`content`).
- **Duplikat-Bug gefunden+behoben**: ArtifactPanel wurde dreifach gerendert (main.rs global + chat.rs + artifacts_page.rs, alle am selben `open_artifact`-Signal) → auf Chat- und Artifacts-Route zwei Panels. Fix: nur das globale Panel in main.rs bleibt (routenunabhängig, Claude-Pattern); Renderungen in chat.rs + artifacts_page.rs entfernt (inkl. Imports). Compile clean.
- **E11a/b verifiziert (CDP + Screenshot)**: 1 Panel, Code-Tab aktiv, Badge "rust", syntect-Highlighting dunkel korrekt, Fallback-`pre` verschwindet nach Highlight, Font/Size aus Settings. Test-Artefakt in DB (Testdaten → E14-Cleanup). Hinweis E13: Chat-Route-Panel (Artefakt aus Message) mit Live-Inferenz visuell gegenprüfen.
- [x] E11c Versions-Dropdown: war bereits implementiert (`panel__version-select`, Versions-Logik `versions`/`selected_version`/`display_artifact`) — Qwen-Lauf lieferte ein Duplikat, zurückgesetzt; redundantes CSS `.panel__version` entfernt. **CDP-verifiziert**: Optionen `["1","2"]`, Default v2, Switch auf v1 zeigt v1-Content im Code-Tab (Screenshot). Multi-Artefakt-Datei-Tabs (opencode §4): bewusst vertanen — Claude-Panel ist Einzel-Artefakt; bei Bedarf nach E14.

## E12 — Restliche Claude-Funktionen
- [x] Projekte: CRUD-UI vorhanden (projects.rs: Anlegen/Speichern/Löschen + Wissens-Anhänge) — E12-Scope-Check bestätigt.
- [x] Anhänge: vorhanden (composer.rs Paperclip/Chips/Send; Projekte-Wissens-Anhänge).
- [x] Message-Aktionen: Kopieren/Bearbeiten/`edit_and_resend`/Neu generieren (message.rs); Stern/Markierung (sidebar.rs `starred` + Filter); Suche = Chat-Suche (sidebar + `conversations_search`). Message-volltext-Suche: nicht vorhanden (bewusst — Claude hat sie nicht als Separate).
- [x] Export/Import: Export vorhanden. **E12a Backend verifiziert (CDP)**: ungültiges JSON abgelehnt (`kein Nox-Export`), Merge-Import `{"conversations":3,"messages":6,"artifacts":2}`. **E12b Import-UI verifiziert (CDP + Screenshot)**: Datenschutz-Seite mit Export/Import/Löschen + Merge-Hinweis; `DOM.setFileInputFiles` → Import läuft → Reload → 3 Conv + 6 Msg `-imp`-Zeilen in DB, danach Cleanup (11 Zeilen). i18n: `settings.import`/`settings.import_confirm` in 14 Sprachen (247→249). **E12 komplett.**

## E13 — Bug-Hunt-Runden (Qwen)
- [~] Runde Settings: **CDP-Tour über alle 10 Seiten** (Titel+Controls+Screenshots) ✓; **Persistenz verifiziert**: Speichern→DB `theme=dark`→Neustart→`html.theme-dark`→Restore `system` ✓. **Layout-Bug gefunden+behoben**: Inline-Select-Zeilen (`.settings-row`) — `.input{width:100%}`quetschte die Label-Spalte auf min-content (Profil „War/be/dich?", Darstellung, Benachrichtigungen, Code). Fix (Controller, deterministisch, 2 CSS-Zeilen): `.settings-row__labels{flex:1 1 auto}` + `.settings-select{width:auto;max-width:320px}`. **Re-Verify (Tour2) bestanden**: Profil („Was beschäftigt dich?"), Darstellung (4 Select-Zeilen), Benachrichtigungen („Benachrichtigungston"), Code (3 Select-Zeilen) alle korrekt.
- [x] Runde Chat/Artefakte: **abgeschlossen**. Live-Streaming ✓ (681-Zch-Antwort mit Artefakt-Block). **Bug gefunden+behoben** (Root-Cause via Wasm-Debug `document.title` + Code-Inspektion): `artifact.rs::split` addierte `abs_start` doppelt (`open_end = open_start.0 + open_start.1`; `.1` ist bereits der absolute End-Offset) → `remaining` begann mid-Content (2. Backtick von "```bash") → Unterminated-Zweig → Code-Tab zeigte Message-Tail, Card „Wird generiert…" bei complete, Tail fehlte im DOM. **Fix (1 Zeile): `let open_end = open_start.1;`** — verifiziert: `DBG [t83|a46c1: fn main()|t455]` (complete=true), `CLICK len=46`, Code-View `fn main() { println!("Hello, World!"); }`, Screenshot: Card „Zum Öffnen klicken", Tail rendert, Panel auf Chat-Route, Highlighting (fn orange, Strings grün), Badge `rust`. Zusatz-Fix (bleibt): eindeutige `For`-Keys in message.rs. Debug-Code entfernt.
- [x] Cosmetik: `tr.json` „Belge(e)" → „Artefakt" (5 Keys, turkmorphologisch korrekt). Chip-Abschneidung (Ellipsis wie designed ✓) + Zahnrad-Icon (ok im Screenshot ✓) — verifiziert.

## E14 — Final
- [x] Installer-Neubau: ✅ `Nox_0.1.0_x64-setup.exe` (4.14 MiB) via `cargo tauri build --features custom-protocol` (inkl. split-Fix + allen E13-Fixes).
- [x] Testdaten-Cleanup (User bestätigt): 5 Konversationen, 10 Messages, 3 Artefakte, 2 Usage-Events gelöscht — DB leer (0/0/0/0/0).
- [x] Repo-Entscheidung (User): **keine Aktion** — kein `git init`, alter Inhalt bleibt in `.alt/`.
- [ ] Install-Test (Silent-Install läuft) + Smoke: Chat, Streaming, Voice-Popup, Projekte, Artefakte, Einstellungen, Statistik.
- [ ] Temp-Dateien aufräumen.

## Research-Artefakte (Temp)
- `settings_spec.md` — Claude-Einstellungen aus 48 Screenshots (Subagent A)
- `installer_plan.md` — Display-Engine-Installer + Pfad-Plan (Subagent B)
- `opencode_ui_notes.md` — Code-Tab-Design-Research (Subagent C)