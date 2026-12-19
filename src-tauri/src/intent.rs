//! Voice commands that never need a language model.
//!
//! Local models are slow and APIs cost money, so everything that can be
//! recognised with plain string matching is handled here, instantly:
//! mic on/off, closing the voice window, stopping speech, opening the app,
//! time and date. Multilingual (the most common phrasings of the UI languages).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    MuteOn,
    MuteOff,
    Close,
    StopSpeaking,
    OpenApp,
    Time,
    Date,
}

/// Lowercase, strip punctuation, collapse spaces, drop the wake word.
pub fn normalize(text: &str) -> String {
    let lower: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c.is_whitespace() || c == '\'' { c } else { ' ' })
        .collect();
    let mut words: Vec<&str> = lower.split_whitespace().collect();
    // leading "hey nox" / "nox" / "ok nox"
    while let Some(first) = words.first() {
        if matches!(*first, "hey" | "hei" | "hi" | "ok" | "okay" | "hallo" | "nox" | "knox" | "nocks" | "noks") {
            words.remove(0);
        } else {
            break;
        }
    }
    words.join(" ")
}

const MIC: &[&str] = &["mikrofon", "mikro", "mic", "micro", "microphone", "micrófono", "microfono", "microfoon", "mikrofonu", "микрофон", "麦克风", "マイク", "마이크"];
const OFF: &[&str] = &["aus", "off", "stumm", "mute", "apagar", "éteindre", "coupe", "spegni", "uit", "wyłącz", "kapat", "выключи", "desligar"];
const ON: &[&str] = &["an", "ein", "on", "unmute", "activar", "allume", "accendi", "aan", "włącz", "aç", "включи", "ligar"];

const CLOSE: &[&str] = &[
    "tschüss", "tschüs", "tschau", "ciao", "bye", "goodbye", "good bye", "auf wiedersehen", "bis später", "bis dann",
    "beende dich", "beenden", "schließ dich", "schließen", "geh weg", "das wars", "das war's", "das war es", "danke das wars",
    "close", "exit", "quit", "that's all", "thats all", "go away", "see you",
    "adiós", "adios", "hasta luego", "au revoir", "salut", "arrivederci", "tot ziens", "doei", "do widzenia", "pa pa",
    "hoşça kal", "görüşürüz", "пока", "до свидания", "tchau", "再见", "拜拜", "さようなら", "またね", "안녕히", "잘가",
];
const STOP: &[&str] = &["stopp", "stop", "halt", "sei still", "ruhe", "pst", "shut up", "be quiet", "silence", "para", "arrête", "basta", "cicho", "dur", "стоп", "停", "止めて", "그만"];
const OPEN: &[&str] = &["öffne nox", "zeig nox", "öffne die app", "zeige das fenster", "open nox", "show nox", "open the app", "show the window"];
const TIME: &[&str] = &["wie spät", "uhrzeit", "what time", "what's the time", "whats the time", "qué hora", "quelle heure", "che ore", "hoe laat", "która godzina", "saat kaç", "который час", "几点", "何時", "몇 시"];
const DATE: &[&str] = &["welcher tag", "welches datum", "der wievielte", "what day", "what's the date", "whats the date", "which day", "qué día", "quel jour", "che giorno", "welke dag", "jaki dzień", "hangi gün", "какое число", "какой день", "几号", "何日", "며칠"];

fn has_word(words: &[&str], set: &[&str]) -> bool {
    words.iter().any(|w| set.contains(w))
}
fn has_phrase(text: &str, set: &[&str]) -> bool {
    set.iter().any(|p| {
        if p.contains(' ') || !p.is_ascii() {
            text.contains(p)
        } else {
            text.split_whitespace().any(|w| w == *p)
        }
    })
}

/// Classify a (short) utterance. Long sentences are never commands, they go to the model.
pub fn classify(text: &str) -> Option<Intent> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() > 7 {
        return None;
    }
    if has_word(&words, MIC) || words.iter().any(|w| w.starts_with("mikrofon") || w.starts_with("micro")) {
        if has_word(&words, OFF) {
            return Some(Intent::MuteOn);
        }
        if has_word(&words, ON) {
            return Some(Intent::MuteOff);
        }
    }
    if matches!(t.as_str(), "stumm" | "mute" | "sei stumm" | "stummschalten") {
        return Some(Intent::MuteOn);
    }
    if matches!(t.as_str(), "unmute" | "laut" | "stumm aus" | "hör zu" | "hör mir zu" | "listen") {
        return Some(Intent::MuteOff);
    }
    if words.len() <= 5 && has_phrase(&t, CLOSE) {
        return Some(Intent::Close);
    }
    if words.len() <= 3 && has_phrase(&t, STOP) {
        return Some(Intent::StopSpeaking);
    }
    if has_phrase(&t, OPEN) {
        return Some(Intent::OpenApp);
    }
    if has_phrase(&t, TIME) {
        return Some(Intent::Time);
    }
    if has_phrase(&t, DATE) {
        return Some(Intent::Date);
    }
    None
}

/// Whisper hallucinates these on silence/noise; never send them anywhere.
pub fn is_noise(text: &str) -> bool {
    let raw = text.trim();
    // "[BLANK_AUDIO]", "(Musik)", "*Husten*": annotations, not speech
    if (raw.starts_with('[') && raw.ends_with(']')) || (raw.starts_with('(') && raw.ends_with(')')) || (raw.starts_with('*') && raw.ends_with('*')) {
        return true;
    }
    let t = normalize(text);
    if t.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return true;
    }
    const JUNK: &[&str] = &[
        "untertitel", "amara org", "vielen dank fürs zuschauen", "danke fürs zuschauen", "thanks for watching",
        "thank you for watching", "subtitles by", "copyright", "musik", "music", "applaus",
    ];
    JUNK.iter().any(|j| t.contains(j)) && t.split_whitespace().count() < 9
}

/// Spoken answer for the local intents (language of the UI).
pub fn local_answer(intent: Intent, lang: &str) -> Option<String> {
    use chrono::{Datelike, Local, Timelike};
    let now = Local::now();
    let de = lang.starts_with("de") || lang.is_empty();
    match intent {
        Intent::Time => Some(if de {
            format!("Es ist {} Uhr {}.", now.hour(), now.minute())
        } else {
            format!("It's {:02}:{:02}.", now.hour(), now.minute())
        }),
        Intent::Date => {
            const WD_DE: [&str; 7] = ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"];
            const MO_DE: [&str; 12] = ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"];
            const WD_EN: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
            const MO_EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
            let wd = now.weekday().num_days_from_monday() as usize;
            let mo = now.month0() as usize;
            Some(if de {
                format!("Heute ist {}, der {}. {}.", WD_DE[wd], now.day(), MO_DE[mo])
            } else {
                format!("Today is {}, {} {}.", WD_EN[wd], MO_EN[mo], now.day())
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands() {
        assert_eq!(classify("Nox, Mikrofon aus."), Some(Intent::MuteOn));
        assert_eq!(classify("Hey Nox Mikrofon an"), Some(Intent::MuteOff));
        assert_eq!(classify("Tschüss!"), Some(Intent::Close));
        assert_eq!(classify("Nox beende dich"), Some(Intent::Close));
        assert_eq!(classify("Stopp."), Some(Intent::StopSpeaking));
        assert_eq!(classify("Wie spät ist es?"), Some(Intent::Time));
        assert_eq!(classify("Kannst du mir erklären, wie Photosynthese funktioniert?"), None);
        assert_eq!(classify("Was ist ein Mikrofon und wie schaltet man es an und aus"), None);
        assert!(is_noise("[BLANK_AUDIO]"));
        assert!(is_noise("Untertitel der Amara.org-Community"));
    }
}
