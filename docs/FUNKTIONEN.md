# Nox – Funktionen und Aufbau

---

## Was Nox kann

### Chat

- Konversationen mit KI-Modellen über OpenAI-kompatible Schnittstellen, mit Streaming.
- Beliebig viele Unterhaltungen, umbenennbar, favorisierbar, löschbar.
- Automatische Titelgenerierung durch das Sprachmodell; falls kein Titel generiert wird, greift ein lokaler Fallback.
- Nachrichten können bearbeitet und erneut gesendet werden.
- Anhänge (Dateien) können über Button, Einfügen oder Drag & Drop angehängt werden.
- Antworten enthalten Markdown-Formatierung mit Codeblöcken, Tabellen, Listen und Aufgaben-Häkchen.
- Auswahl des Modells und des Antwortstils pro Nachricht.
- Erweitertes Denken (Extended Thinking) als umschaltbare Option.
- Ein Home-Bildschirm mit Begrüßung nach Tageszeit und anklickbaren Vorschlägen.

### Projekte

- Projekte anlegen und bearbeiten (Name, Beschreibung, Anweisungen).
- Wissens-Dateien (Text, Bilder) als Projektkontext beilegen.
- Konversationen einem Projekt zuordnen.
- Der Projektkontext wird automatisch in das System-Prompt eingefügt.

### Artefakte

- Artefakte (HTML, SVG, Markdown, Mermaid-Diagramme, Code) werden aus Modellantworten erkannt und separat dargestellt.
- Ein seitliches Vorschaufenster mit Größenanpassung zeigt das Artefakt.
- Versionsauswahl: frühere Versionen eines Artefakts einsehbar.
- Inline-Bearbeitung von Markdown-Artefakten.
- Kopieren in die Zwischenablage und Herunterladen als Datei.
- Eine eigene Artefakt-Seite mit Suchfunktion, Filterung und Kachelansicht.

### Erinnerungen (Memory)

- Kurze Nutzer-Fakten werden in der Datenbank gespeichert und in künftige System-Prompts eingefügt.
- Lokale Befehle zum Speichern und Löschen von Erinnerungen auf Deutsch und Englisch, ohne KI-Aufruf.
- `<memory>`-Tags aus KI-Antworten werden automatisch erkannt und extrahiert.
- Stichwortsuche in vergangenen Konversationen, wenn der Nutzer auf frühere Unterhaltungen verweist.

### Sprache / „Hey Nox"

- Mikrofon-Erfassung und Energie-basiertes Voice Activity Detection (VAD) mit Rauschboden-Kalibrierung.
- Wake-Wort-Erkennung (z. B. „Hey Nox").
- Transkription lokal über `whisper.cpp` oder über eine OpenAI-kompatible API.
- Lokale Absichten: Zeit/Abfrage, Mikrofon stumm/an, Popup schließen, TTS stoppen – ohne KI-Aufruf.
- Sprachausgabe über die Windows-eigene SAPI (TTS), mit automatischer Mikrofon-Stummschaltung während der Wiedergabe.
- Ein durchsichtiges Overlay-Fenster unten rechts mit Glow-Effekt (Mikrofonpegel), Transcript-Anzeige und Konversationspanel.
- Idle-Timeout: Das Popup schließt automatisch nach Stille (einstellbar, Standard 30 s).
- Zwei Modi: Overlay (Leuchten unten rechts, Antwort wird vorgelesen) oder Gespräch (Panel mit mitlesbarem Chat).
- Diktieren im Eingabefeld per Mikrofon-Button oder eigener Tastenkombination.

### Code-Modus

- Agent-Schleife (bis zu 40 Schritte), die Dateien lesen, schreiben, bearbeiten, Shell-Befehle ausführen, per Glob-Muster suchen und per Grep durchsuchen kann.
- Schreib- und Shell-Operationen erfordern Nutzergenehmigung (Genehmigen/Ablehnen in der UI).
- Sitzungen werden in SQLite gespeichert, gebunden an Projektordner.
- Diff-Vorschau für geänderte Dateien.
- Streaming der Agent-Events in Echtzeit über einen Tauri-Kanal.
- Zeitleisten-Ansicht mit Benutzernachrichten, Modellantworten, Tool-Aufrufen und Fehlern.

### Einstellungen

- Modellanbieter-Konfiguration (Endpunkte, Modellsuche, Verbindungstest).
- Anzeigeeinstellungen, Barrierefreiheitsoptionen, Profilname.
- Nutzungstatistiken.
- Datenexport, -import und -löschung.
- Eigene Anweisungen (Custom Instructions).
- Benachrichtigungen, wenn eine Antwort im Hintergrund fertig wird (Systemmeldung, Taskleiste blinkt, Ton).
- Code-Editor-Präferenzen (Theme, Schriftart, Code-Theme).
- Desktop-Integration: Autostart, Diktier-Tastenkombination, System-Tray, PC wach halten, Schutz vor Bildschirmaufnahmen.

### Desktop-Integration

- Rahmenloses Fenster mit eigener Titlebar (Seitenleiste-Toggle, Ziehen, Minimieren, Maximieren/Wiederherstellen, Schließen).
- System-Tray mit Aktionen: Öffnen, Sprachfunktion, Beenden.
- Globale Hotkey-Registrierung.
- Einzigartige Instanz (Single-Instance-Plugin).
- Fenster schließen minimiert in den Tray statt zu beenden.
- Portable-Modus: Datenordner neben der EXE statt am OS-Standardort.

---

## Aufbau

| Datei | Aufgabe |
|---|---|
| `crates/shared/src/lib.rs` | Definiert alle geteilten Serde-Datentypen (Einstellungen, Nachrichten, Projekte, Artefakte, Sprachstatus, Code-Modus) als einzige Quelle der Wahrheit für die IPC-Serialisierung. |
| `src-tauri/src/agent.rs` | Implementiert die Code-Modus-Agent-Schleife mit Tool-Aufrufen (Dateioperationen, Shell, Glob, Grep), Nutzergenehmigung und SQLite-Persistenz. |
| `src-tauri/src/commands.rs` | Stellt alle Tauri-Kommandos bereit, die das Frontend mit der Datenbank verbinden (Einstellungen, Konversationen, Projekte, Artefakte, Import/Export, Nutzung). |
| `src-tauri/src/db.rs` | SQLite-Persistenzschicht mit CRUD-Operationen, Suche, Export/Import und Nutzung aggregiert. |
| `src-tauri/src/highlight.rs` | Führt serverseitige Syntax-Hervorhebung durch `syntect` aus und gibt einen HTML-Fragment für Codeblöcke zurück. |
| `src-tauri/src/intent.rs` | Klassifiziert Sprachäußerungen lokal (Zeit, Datum, Mikrofon-Stumm, Popup schließen) ohne KI-Aufruf und erzeugt Sprachantworten. |
| `src-tauri/src/lib.rs` | Haupteinstiegspunkt des Backends: initialisiert AppState, Datenbank, Hotkey, Tray, Sprachsysteme und registriert alle Tauri-Kommandos. |
| `src-tauri/src/memory.rs` | Verwaltet Erinnerungen: lokale „merke/vergiss"-Befehle, Speicherung in SQLite, Inject in System-Prompts, Extraktion aus KI-Antworten und Stichwortsuche. |
| `src-tauri/src/paths.rs` | Zentrale Pfadauflösung für den Datenordner, die SQLite-Datenbank, Logs, Exporte und den Cache; erstellt die Verzeichnisstruktur beim Start. |
| `src-tauri/src/popup.rs` | Verwaltet das transparente, immer-oben-Sprach-Popup-Fenster, den System-Tray und Hit-Testing für den Overlay-Modus. |
| `src-tauri/src/providers.rs` | Implementiert die KI-Modell-Anbindung: Modelle abfragen, Streaming-Chat, Artefakt-Extraktion, automatische Titelgenerierung und Nutzungsmessung. |
| `src-tauri/src/tts.rs` | Ermöglicht Offline-Sprachausgabe unter Windows über die SAPI-COM-API mit eigenem Worker-Thread und Mikrofon-Stummschaltung während der Wiedergabe. |
| `src-tauri/src/voice.rs` | Realisiert die vollständige Sprach-Pipeline: Mikrofon-Capture, VAD, Wake-Wort-Erkennung, Transkription und Weiterleitung an Intent-Klassifikation oder Chat-Streaming. |
| `src-tauri/src/whisper.rs` | Verwaltet den lokalen `whisper.cpp`-Server: Binary-Download, Modell-Download, Prozessstart und Transkription über HTTP. |
| `ui/src/artifact.rs` | Streamender Parser für `<artifact>`-Blöcke in Modellantworten; teilt Text in Text- und Artefakt-Segmente auf. |
| `ui/src/components/artifact_panel.rs` | Seitliches, resizebares Vorschaufenster für Artefakte mit Versionsauswahl, Inline-Bearbeitung, Kopieren und Datei-Download. |
| `ui/src/components/artifacts_page.rs` | Kachelansicht aller Artefakte mit Suche, Filterung und Öffnen im Detailpanel. |
| `ui/src/components/chat.rs` | Haupt-Chatform mit Nachrichtenverlauf, Titelumbenennung, Favorit-Toggle, Auto-Scroll und dem Eingabefeld (Composer). |
| `ui/src/components/code_mode.rs` | UI des Code-Modus: Sitzungsliste, Agent-Event-Streaming, Zeitleiste, Tool-Karten mit Diff-Vorschau und Genehmigungs-Controls. |
| `ui/src/components/code_view.rs` | Zeigt Codeblöcke mit Syntax-Hervorhebung an, delegated an das backend `code_highlight`-Kommando. |
| `ui/src/components/composer.rs` | Die Eingabezeile am unteren Rand des Chats mit Textarea, Dateianhängen, Modell-/Stil-Auswahl und Send-/Stop-Buttons. |
| `ui/src/components/home.rs` | Startseite mit tageszeitabhängiger Begrüßung, zentriertem Composer und anklickbaren Vorschlags-Chips. |
| `ui/src/components/menu.rs` | Wiederverwendbares Popover-Kontextmenü mit Positionsberechnung und Click-away-Dismiss. |
| `ui/src/components/message.rs` | Rendert einzelne Chat-Nachrichten (Benutzer und Assistent) mit Streaming-Unterstützung, Artefakt-Segmenten, Copy-Button und Bearbeiten/Erneut-senden. |
| `ui/src/components/popup.rs` | UI des Sprach-Popup-Fensters mit Glow-Effekt, Mikrofon-Toggle und optionalem Konversationspanel mit Transcript-Verlauf. |
| `ui/src/components/projects.rs` | Projektliste mit Erstellungsformular und Detailseite zum Bearbeiten von Name, Beschreibung, Anweisungen und Wissens-Dateien. |
| `ui/src/components/settings.rs` | Multi-Seiten-Einstellungsdialog mit Seitenleiste: Profil, Nutzung, Anzeige, Funktionen, Privatsphäre, Modelle, Erinnerungen, Notifications, Code, Desktop. |
| `ui/src/components/sidebar.rs` | Hauptnavigationsleiste mit „Neue Konversation"-Button, Suche, Seitenleiste-Navigation, favorisierte und aktuelle Konversationen mit Kontextmenü. |
| `ui/src/components/titlebar.rs` | Eigene Titlebar für das rahmenlose Fenster mit Seitenleiste-Toggle, Zieh-Region und Windows-Fensterknöpfen. |
| `ui/src/i18n.rs` | Internationalisierung mit 14 Sprachdateien, reaktiver `t()`-Funktion und System-Sprach-Erkennung. |
| `ui/src/icons.rs` | Zentrale SVG-Icon-Menge, gerendert als Inline-`<svg>`-Elemente mit `currentColor` für einfaches Theming. |
| `ui/src/markdown.rs` | Handgeschriebener Markdown-zu-HTML-Renderer mit Überschriften, Codeblöcken, Tabellen, Aufgabenlisten und XSS-Schutz. |
| `ui/src/state.rs` | Reaktive State-Schicht des Frontends: zentrale `AppState`-Struktur, Tauri-Bridge und Stream-Verwaltung. |

---

## Ohne KI gelöst

Folgende Funktionen arbeiten vollständig lokal, ohne einen Modellaufruf:

- **Lokale Absichten (Intent):** Zeit- und Datumsabfragen, Mikrofon stumm/an, Popup schließen, TTS stoppen und App öffnen werden per Schlüsselworttabellen erkannt und direkt beantwortet.
- **Erinnerungs-Befehle:** „Merke …" und „Vergiss …" werden in Deutsch und Englisch lokal erkannt, ohne dass ein Sprachmodell aufgerufen wird.
- **Whisper-Transkription:** Die Sprach-zu-Text-Erkennung läuft lokal über den eigenen `whisper.cpp`-Server auf dem Desktop.
- **Windows-TTS:** Die Sprachausgabe nutzt die in Windows eingebaute SAPI-COM-API und benötigt keinen Netzwerkzugriff.
- **Wake-Wort-Erkennung:** Die Erkennung des Weckworts („Hey Nox") erfolgt lokal im Sprach-Stream.
- **Syntax-Hervorhebung:** Codeblöcke werden serverseitig mit `syntect` gefärbt, kein Modellaufruf nötig.
- **Markdown-Rendering:** Konvertierung von Markdown zu HTML im Frontend ohne KI.
- **Titel-Fallback:** Wenn ein Modell keinen Konversationstitel generiert, wird ein lokaler Titel gesetzt.
- **Datenexport/-import/-löschung:** Verwaltung der eigenen Daten vollständig lokal über SQLite.
- **Projektkontext-Verwaltung:** Erstellen, Bearbeiten und Löschen von Projekten und deren Wissens-Dateien ohne KI.
