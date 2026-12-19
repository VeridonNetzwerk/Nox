//! Text-to-speech through the built-in Windows SAPI voices.
//!
//! Offline and free. A single worker thread owns the COM voice object; callers
//! only push commands into a channel, so speaking never blocks the UI or the
//! voice pipeline. Sentences are queued as they stream in, which makes the
//! answer start playing long before the model is done.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::OnceLock;
use std::time::Duration;

enum Cmd {
    Speak(String),
    Stop,
    Configure { lang: String, rate: i32, voice: String },
}

static SPEAKING: AtomicBool = AtomicBool::new(false);

fn sender() -> &'static Option<Sender<Cmd>> {
    static TX: OnceLock<Option<Sender<Cmd>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = channel::<Cmd>();
        let ok = std::thread::Builder::new()
            .name("nox-tts".into())
            .spawn(move || worker(rx))
            .is_ok();
        ok.then_some(tx)
    })
}

/// True while audio is being played (used to mute the microphone against echo).
pub fn is_speaking() -> bool {
    SPEAKING.load(Ordering::Relaxed)
}

pub fn speak(text: &str) {
    let text = clean_for_speech(text);
    if text.trim().is_empty() {
        return;
    }
    if let Some(tx) = sender() {
        if tx.send(Cmd::Speak(text)).is_ok() {
            SPEAKING.store(true, Ordering::Relaxed);
        }
    }
}

pub fn stop() {
    if let Some(tx) = sender() {
        let _ = tx.send(Cmd::Stop);
    }
    SPEAKING.store(false, Ordering::Relaxed);
}

/// `lang` like "de" / "pt-BR"; `speed` "slow" | "normal" | "fast".
/// `voice` is an installed SAPI voice name ("" = pick one by language).
pub fn configure(lang: &str, speed: &str, voice: &str) {
    let rate = match speed {
        "slow" => -2,
        "fast" => 3,
        _ => 0,
    };
    if let Some(tx) = sender() {
        let _ = tx.send(Cmd::Configure { lang: lang.to_string(), rate, voice: voice.to_string() });
    }
}

/// Remove markdown, code and URLs: they sound terrible when read out.
pub fn clean_for_speech(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut in_code = false;
    for line in md.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code || t.starts_with('|') || t.starts_with("<artifact") || t.starts_with("</artifact") {
            continue;
        }
        let t = t.trim_start_matches(|c| c == '#' || c == '>' || c == '-' || c == '*' || c == '+').trim_start();
        for word in t.split_whitespace() {
            if word.starts_with("http://") || word.starts_with("https://") {
                continue;
            }
            let w: String = word.chars().filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '~')).collect();
            if !w.is_empty() {
                out.push_str(&w);
                out.push(' ');
            }
        }
        out.push('\n');
    }
    out.trim().to_string()
}

fn lcid(lang: &str) -> &'static str {
    match lang {
        "de" => "407",
        "es" => "c0a",
        "fr" => "40c",
        "it" => "410",
        "ja" => "411",
        "ko" => "412",
        "nl" => "413",
        "pl" => "415",
        "pt-BR" | "pt" => "416",
        "ru" => "419",
        "tr" => "41f",
        "zh-CN" | "zh" => "804",
        "zh-TW" => "404",
        _ => "409",
    }
}

#[cfg(windows)]
fn worker(rx: std::sync::mpsc::Receiver<Cmd>) {
    use windows::core::{GUID, HSTRING, PCWSTR};
    use windows::Win32::Media::Speech::*;
    use windows::Win32::System::Com::*;

    const CLSID_SP_VOICE: GUID = GUID::from_u128(0x96749377_3391_11d2_9ee3_00c04f797396);

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            eprintln!("[nox] CoInitializeEx failed: {}", hr);
            for _ in rx {}
            return;
        }
        let voice: ISpVoice = match CoCreateInstance(&CLSID_SP_VOICE, None, CLSCTX_ALL) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[nox] SAPI unavailable: {e}");
                // drain so senders never block on a dead worker
                for _ in rx {}
                return;
            }
        };

        let pick_voice = |lang: &str, name: &str| {
            if !name.is_empty() {
                if let Some((_, t)) = voice_tokens("").into_iter().find(|(n, _)| n == name) {
                    let _ = voice.SetVoice(&t);
                    return;
                }
            }
            if let Some((_, t)) = voice_tokens(&format!("Language={}", lcid(lang))).into_iter().next() {
                let _ = voice.SetVoice(&t);
            }
        };

        let mut busy_since_idle = std::time::Instant::now() - Duration::from_secs(5);
        let mut was_busy = false;
        loop {
            match rx.recv_timeout(Duration::from_millis(120)) {
                Ok(Cmd::Speak(text)) => {
                    // SAPI reports "idle" for a moment after an async Speak, so the
                    // grace window also starts when something is queued.
                    busy_since_idle = std::time::Instant::now();
                    let w = HSTRING::from(text);
                    let flags = (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32;
                    if voice.Speak(&w, flags, None).is_err() {
                        SPEAKING.store(false, Ordering::Relaxed);
                    }
                }
                Ok(Cmd::Stop) => {
                    let flags = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32;
                    let _ = voice.Speak(PCWSTR::null(), flags, None);
                }
                Ok(Cmd::Configure { lang, rate, voice: name }) => {
                    pick_voice(&lang, &name);
                    let _ = voice.SetRate(rate);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let mut status = SPVOICESTATUS::default();
            if voice.GetStatus(&mut status, std::ptr::null_mut()).is_ok() {
                let busy = status.dwRunningState == SPRS_IS_SPEAKING.0 as u32;
                if busy {
                    was_busy = true;
                    SPEAKING.store(true, Ordering::Relaxed);
                } else {
                    if was_busy {
                        was_busy = false;
                        busy_since_idle = std::time::Instant::now();
                    }
                    if busy_since_idle.elapsed() < Duration::from_millis(700) {
                        SPEAKING.store(true, Ordering::Relaxed);
                    } else {
                        SPEAKING.store(false, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn worker(rx: std::sync::mpsc::Receiver<Cmd>) {
    for _ in rx {}
}


/// Installed SAPI voices matching `required` attributes ("" = all), with their names.
/// COM must be initialised on the calling thread.
#[cfg(windows)]
unsafe fn voice_tokens(required: &str) -> Vec<(String, windows::Win32::Media::Speech::ISpObjectToken)> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Media::Speech::{ISpObjectToken, ISpObjectTokenCategory, SpObjectTokenCategory, SPCAT_VOICES};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
    let mut out = Vec::new();
    let Ok(cat) = CoCreateInstance::<_, ISpObjectTokenCategory>(&SpObjectTokenCategory, None, CLSCTX_ALL) else { return out };
    if cat.SetId(SPCAT_VOICES, false).is_err() {
        return out;
    }
    let req = HSTRING::from(required);
    let req = if required.is_empty() { PCWSTR::null() } else { PCWSTR(req.as_ptr()) };
    let Ok(tokens) = cat.EnumTokens(req, PCWSTR::null()) else { return out };
    loop {
        let mut token: Option<ISpObjectToken> = None;
        let mut fetched = 0u32;
        if tokens.Next(1, &mut token, Some(&mut fetched)).is_err() || fetched == 0 {
            break;
        }
        let Some(t) = token else { break };
        let name = match t.GetStringValue(PCWSTR::null()) {
            Ok(p) => {
                let n = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                n
            }
            Err(_) => String::new(),
        };
        out.push((name, t));
    }
    out
}

/// Names of the installed SAPI voices (for the settings picker).
#[cfg(windows)]
pub fn list_voices() -> Vec<String> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    std::thread::spawn(|| unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let names = voice_tokens("").into_iter().map(|(n, _)| n).filter(|n| !n.is_empty()).collect();
        if init {
            CoUninitialize();
        }
        names
    })
    .join()
    .unwrap_or_default()
}

#[cfg(not(windows))]
pub fn list_voices() -> Vec<String> {
    Vec::new()
}

#[tauri::command]
pub fn tts_voices() -> Vec<String> {
    list_voices()
}
