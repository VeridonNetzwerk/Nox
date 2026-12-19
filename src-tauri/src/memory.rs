//! Memory like Claude's: short facts about the user that carry over between
//! chats.
//!
//! Cheap by design:
//! * "Merk dir, dass …" / "Vergiss …" are recognised locally and answered
//!   without calling a model at all;
//! * with "generate memory from chats" on, the model may append
//!   `<memory>fact</memory>` to a normal reply. That costs no extra request;
//!   the tags are cut out before the reply is stored;
//! * "search past chats" is a plain SQL keyword search. It only runs when the
//!   message refers to an earlier conversation.

use nox_shared::{Memory, Settings};
use rusqlite::params;
use tauri::State;

use crate::db::{self, Db};
use crate::AppState;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS memories (
    id TEXT PRIMARY KEY,
    content TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT 'user',
    created_at INTEGER NOT NULL
);";

const MAX_MEMORIES_IN_PROMPT: usize = 60;

pub fn ensure_schema(db: &Db) {
    let _ = db.0.execute_batch(SCHEMA);
}

pub fn list(db: &Db) -> Vec<Memory> {
    db.0.prepare("SELECT id, content, source, created_at FROM memories ORDER BY created_at DESC")
        .and_then(|mut st| {
            let rows = st.query_map([], |r| {
                Ok(Memory { id: r.get(0)?, content: r.get(1)?, source: r.get(2)?, created_at: r.get(3)? })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default()
}

/// Insert unless an equal fact (case/punctuation-insensitive) already exists.
pub fn add(db: &Db, content: &str, source: &str) -> Option<Memory> {
    let content = content.trim().trim_end_matches(['.', '!']).trim();
    if content.len() < 3 {
        return None;
    }
    let key = fold(content);
    if list(db).iter().any(|m| fold(&m.content) == key) {
        return None;
    }
    let m = Memory { id: db::new_id(), content: content.to_string(), source: source.to_string(), created_at: db::now() };
    db.0.execute(
        "INSERT INTO memories (id, content, source, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![m.id, m.content, m.source, m.created_at],
    )
    .ok()?;
    Some(m)
}

pub fn delete(db: &Db, id: &str) {
    let _ = db.0.execute("DELETE FROM memories WHERE id = ?1", params![id]);
}

/// Forget every memory that contains all significant words of `what`.
pub fn forget_matching(db: &Db, what: &str) -> usize {
    let words: Vec<String> = fold(what).split_whitespace().filter(|w| w.chars().count() >= 3).map(str::to_string).collect();
    if words.is_empty() {
        return 0;
    }
    let mut n = 0;
    for m in list(db) {
        let f = fold(&m.content);
        if words.iter().all(|w| f.contains(w.as_str())) {
            delete(db, &m.id);
            n += 1;
        }
    }
    n
}

fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// ------------------------------------------------------------ local commands

#[derive(Debug, PartialEq, Eq)]
pub enum MemCmd {
    Remember(String),
    Forget(String),
}

/// "Merk dir, dass ich Vegetarier bin" -> Remember("ich Vegetarier bin").
/// Only whole messages that *are* such a command qualify (max ~40 words).
pub fn local_command(text: &str) -> Option<MemCmd> {
    let t = text.trim();
    if t.split_whitespace().count() > 40 || t.contains('\n') {
        return None;
    }
    let lower = t.to_lowercase();
    const REMEMBER: &[&str] = &[
        "vergiss nicht, dass ", "vergiss nicht dass ", "vergiss nicht, ", "merk dir bitte, dass ", "merk dir bitte dass ",
        "merk dir, dass ", "merk dir dass ", "merke dir, dass ", "merke dir dass ", "merk dir bitte: ", "merk dir: ",
        "merk dir bitte ", "merk dir ", "merke dir ", "speicher dir, dass ", "speichere dir, dass ", "speicher dir ",
        "behalte im kopf, dass ", "notier dir, dass ", "notiere dir ",
        "please remember that ", "please remember ", "remember that ", "remember: ", "remember ", "don't forget that ",
        "dont forget that ", "keep in mind that ", "note that i ",
    ];
    const FORGET: &[&str] = &[
        "vergiss bitte, dass ", "vergiss, dass ", "vergiss dass ", "vergiss bitte ", "vergiss ", "lösche die erinnerung ",
        "please forget that ", "please forget ", "forget that ", "forget ",
    ];
    let strip_lead = |l: &str| -> String {
        let mut l = l.to_string();
        for lead in ["hey nox, ", "hey nox ", "nox, ", "nox ", "bitte ", "please ", "ok, ", "okay, "] {
            if let Some(rest) = l.strip_prefix(lead) {
                l = rest.to_string();
            }
        }
        l
    };
    let l = strip_lead(&lower);
    let lead_chars = lower.chars().count().saturating_sub(l.chars().count());
    for p in REMEMBER {
        if l.starts_with(p) {
            let fact = t.chars().skip(lead_chars + p.chars().count()).collect::<String>().trim().trim_end_matches(['.', '!']).to_string();
            // "remember when we …" is a question, not a fact
            let fl = fact.to_lowercase();
            if fl.is_empty() || fl.starts_with("when ") || fl.starts_with("wann ") || fl.starts_with("wie ") || fl.ends_with('?') {
                return None;
            }
            let fact = if p.contains("dass") { main_clause(&fact) } else { fact };
            return Some(MemCmd::Remember(capitalize(&fact)));
        }
    }
    for p in FORGET {
        if l.starts_with(p) {
            let what = t.chars().skip(lead_chars + p.chars().count()).collect::<String>().trim().trim_end_matches(['.', '!', '?']).to_string();
            if what.is_empty() || what.to_lowercase().starts_with("nicht") || what.to_lowercase().starts_with("it") {
                return None;
            }
            return Some(MemCmd::Forget(what));
        }
    }
    None
}

/// German "dass" clauses put the verb last ("ich gerne Tee trinke"). For a
/// one-word subject, move it back to second place: "ich trinke gerne Tee".
fn main_clause(clause: &str) -> String {
    let words: Vec<&str> = clause.split_whitespace().collect();
    if words.len() < 3 {
        return clause.to_string();
    }
    let first = words[0];
    let lower = first.to_lowercase();
    const ARTICLES: &[&str] = &["der", "die", "das", "ein", "eine", "mein", "meine", "meiner", "dein", "deine", "unser", "unsere", "sein", "seine", "ihr", "ihre"];
    let pronoun = matches!(lower.as_str(), "ich" | "du" | "er" | "sie" | "es" | "wir" | "ihr" | "man");
    let name = first.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) && !ARTICLES.contains(&lower.as_str());
    if !(pronoun || name) {
        return clause.to_string();
    }
    let mut out = vec![first, words[words.len() - 1]];
    out.extend_from_slice(&words[1..words.len() - 1]);
    out.join(" ")
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Reply text for a handled local command (language of the UI).
pub fn confirmation(cmd: &MemCmd, saved: bool, lang: &str) -> String {
    let de = lang.is_empty() || lang.starts_with("de");
    match (cmd, de) {
        (MemCmd::Remember(f), true) if saved => format!("Alles klar, das merke ich mir: *{f}*"),
        (MemCmd::Remember(_), true) => "Das weiß ich schon. 🙂".into(),
        (MemCmd::Remember(f), false) if saved => format!("Got it, I'll remember: *{f}*"),
        (MemCmd::Remember(_), false) => "I already know that. 🙂".into(),
        (MemCmd::Forget(w), true) if saved => format!("Okay, ich habe „{w}“ vergessen."),
        (MemCmd::Forget(w), true) => format!("Zu „{w}“ habe ich nichts gespeichert."),
        (MemCmd::Forget(w), false) if saved => format!("Okay, I forgot \"{w}\"."),
        (MemCmd::Forget(w), false) => format!("I had nothing saved about \"{w}\"."),
    }
}

// ------------------------------------------------------------- prompt parts

/// What Nox knows about the user + how it may add memories.
pub fn prompt_block(db: &Db, settings: &Settings) -> String {
    if !settings.memory_from_chats {
        return String::new();
    }
    let mems = list(db);
    let mut p = String::new();
    if !mems.is_empty() {
        p.push_str("\n\n# Memory\nThings you remember about the user from earlier chats (use them naturally, don't recite them):\n");
        for m in mems.iter().take(MAX_MEMORIES_IN_PROMPT) {
            p.push_str("- ");
            p.push_str(&m.content);
            p.push('\n');
        }
    }
    p.push_str(
        "\nIf the user shares a lasting fact about themselves (name, job, preferences, projects, people, \
         important dates), append it at the very end of your reply as <memory>short fact in third person</memory>. \
         At most one tag, only for genuinely new and useful facts, never for small talk.",
    );
    if !settings.memory_sensitive {
        p.push_str(" Never store sensitive data (health, finances, religion, politics, passwords).");
    }
    p
}

/// Cut `<memory>…</memory>` tags out of a finished reply.
pub fn extract_tags(content: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(content.len());
    let mut facts = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("<memory>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 8..];
        match after.find("</memory>") {
            Some(end) => {
                let fact = after[..end].trim();
                if !fact.is_empty() {
                    facts.push(fact.to_string());
                }
                rest = &after[end + 9..];
            }
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    (out.trim_end().to_string(), facts)
}

/// Keyword search through earlier chats, only when the message refers back.
pub fn recall_block(db: &Db, settings: &Settings, conversation_id: &str, text: &str) -> String {
    if !settings.memory_search_chats {
        return String::new();
    }
    let lower = text.to_lowercase();
    const CUES: &[&str] = &[
        "letztes mal", "letztens", "neulich", "vorhin", "damals", "erinnerst du", "weißt du noch", "wir hatten", "hatten wir",
        "haben wir", "du hast mir", "hab ich dir", "habe ich dir", "unser gespräch", "im anderen chat", "früher",
        "last time", "remember when", "we talked", "we discussed", "you told me", "i told you", "earlier chat", "previous chat",
        "the other day",
    ];
    if !CUES.iter().any(|c| lower.contains(c)) {
        return String::new();
    }
    const STOP: &[&str] = &[
        "letztes", "erinnerst", "hatten", "haben", "gesprochen", "gesagt", "darüber", "nochmal", "remember", "talked",
        "discussed", "about", "there", "which", "what", "welche", "welcher", "welches", "warum", "wieso", "kannst",
    ];
    let mut words: Vec<String> = fold(text)
        .split_whitespace()
        .filter(|w| w.chars().count() >= 5 && !STOP.contains(w))
        .map(str::to_string)
        .collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    words.truncate(4);
    if words.is_empty() {
        return String::new();
    }
    let mut hits: Vec<(String, String, i64)> = Vec::new();
    for w in &words {
        let like = format!("%{w}%");
        let rows = db
            .0
            .prepare(
                "SELECT c.title, m.content, m.created_at FROM messages m JOIN conversations c ON c.id = m.conversation_id \
                 WHERE m.conversation_id <> ?1 AND m.content LIKE ?2 ORDER BY m.created_at DESC LIMIT 3",
            )
            .and_then(|mut st| {
                let r = st.query_map(params![conversation_id, like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                r.collect::<rusqlite::Result<Vec<(String, String, i64)>>>()
            })
            .unwrap_or_default();
        for h in rows {
            if !hits.iter().any(|x| x.1 == h.1) {
                hits.push(h);
            }
        }
        if hits.len() >= 4 {
            break;
        }
    }
    if hits.is_empty() {
        return String::new();
    }
    let mut p = String::from("\n\n# Excerpts from earlier chats (found by keyword search, may help answer)\n");
    for (title, content, _) in hits.iter().take(4) {
        let snippet: String = content.chars().take(500).collect();
        p.push_str(&format!("- [{title}] {snippet}\n"));
    }
    p
}

// ------------------------------------------------------------------ commands

#[tauri::command]
pub fn memory_list(state: State<'_, AppState>) -> Vec<Memory> {
    list(&state.db.lock())
}

#[tauri::command]
pub fn memory_add(state: State<'_, AppState>, content: String) -> Result<Option<Memory>, String> {
    Ok(add(&state.db.lock(), &content, "user"))
}

#[tauri::command]
pub fn memory_delete(state: State<'_, AppState>, id: String) {
    delete(&state.db.lock(), &id);
}

#[tauri::command]
pub fn memory_clear(state: State<'_, AppState>) {
    let _ = state.db.lock().0.execute("DELETE FROM memories", []);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands() {
        assert_eq!(local_command("Merk dir, dass ich Vegetarier bin."), Some(MemCmd::Remember("Ich bin Vegetarier".into())));
        assert_eq!(local_command("Vergiss nicht, dass Lisa am 3. Mai Geburtstag hat"), Some(MemCmd::Remember("Lisa hat am 3. Mai Geburtstag".into())));
        assert_eq!(local_command("Vergiss, dass ich Vegetarier bin"), Some(MemCmd::Forget("ich Vegetarier bin".into())));
        assert_eq!(local_command("Remember when we talked about Rust?"), None);
        assert_eq!(local_command("Wie geht es dir?"), None);
        let (clean, facts) = extract_tags("Klar!\n\n<memory>Der Nutzer heißt Flo.</memory>");
        assert_eq!(clean, "Klar!");
        assert_eq!(facts, vec!["Der Nutzer heißt Flo.".to_string()]);
    }
}
