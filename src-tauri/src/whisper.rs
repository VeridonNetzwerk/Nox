//! Local speech recognition with the official whisper.cpp Windows build.
//!
//! Nothing is compiled into Nox: on request (Settings → Voice → "Install") the
//! latest `whisper-bin-x64.zip` of ggml-org/whisper.cpp and a ggml model are
//! downloaded into `<cache>/whisper`. `whisper-server.exe` is then started once
//! in the background (model stays loaded) and every speech segment is posted to
//! its `/inference` endpoint. Free, offline, no API costs.

use std::io::{copy, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::{paths, AppState};

const RELEASES_API: &str = "https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=15";
const BIN_ASSET: &str = "whisper-bin-x64.zip";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";
const PORT: u16 = 18_437;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct Server {
    child: Child,
    model: String,
}

fn server() -> &'static Mutex<Option<Server>> {
    static S: OnceLock<Mutex<Option<Server>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

static INSTALLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct InstallGuard;
impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALLING.store(false, Ordering::SeqCst);
    }
}

pub fn dir() -> PathBuf {
    paths::cache_dir().join("whisper")
}
fn bin_dir() -> PathBuf {
    dir().join("bin")
}
fn model_path(model: &str) -> PathBuf {
    dir().join(format!("ggml-{}.bin", sanitize_model(model)))
}
fn sanitize_model(model: &str) -> &str {
    match model {
        "tiny" | "base" | "small" | "medium" => model,
        _ => "base",
    }
}

/// Find an executable by name anywhere below the unpacked bin folder.
fn find_exe(name: &str) -> Option<PathBuf> {
    fn walk(dir: &Path, name: &str, depth: u8) -> Option<PathBuf> {
        let entries = std::fs::read_dir(dir).ok()?;
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() && depth < 4 {
                if let Some(f) = walk(&p, name, depth + 1) {
                    return Some(f);
                }
            } else if p.file_name().map(|n| n.eq_ignore_ascii_case(name)).unwrap_or(false) {
                return Some(p);
            }
        }
        None
    }
    walk(&bin_dir(), name, 0)
}

#[derive(Serialize, Clone)]
pub struct WhisperStatus {
    pub binary: bool,
    pub model: bool,
    pub model_name: String,
    pub running: bool,
    pub installing: bool,
    pub stage: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
}

fn last_progress() -> &'static Mutex<Progress> {
    static P: OnceLock<Mutex<Progress>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(Progress { stage: String::new(), done: 0, total: 0, error: None }))
}

pub fn status(model: &str) -> WhisperStatus {
    // one guard only: several `lock()` temporaries in one expression would
    // all live until the end of the statement and deadlock (not reentrant)
    let p = last_progress().lock().clone();
    WhisperStatus {
        binary: find_exe("whisper-server.exe").is_some(),
        model: model_path(model).exists(),
        model_name: sanitize_model(model).to_string(),
        running: server().lock().is_some(),
        installing: INSTALLING.load(std::sync::atomic::Ordering::SeqCst),
        stage: p.stage,
        done: p.done,
        total: p.total,
        error: p.error,
    }
}

pub fn is_ready(model: &str) -> bool {
    let s = status(model);
    s.binary && s.model
}

#[derive(Serialize, Clone)]
struct Progress {
    stage: String,
    done: u64,
    total: u64,
    error: Option<String>,
}

fn progress(app: &AppHandle, stage: &str, done: u64, total: u64, error: Option<String>) {
    let p = Progress { stage: stage.into(), done, total, error };
    *last_progress().lock() = p.clone();
    let _ = app.emit("whisper://progress", p);
}

async fn download(app: &AppHandle, client: &reqwest::Client, url: &str, dst: &Path, stage: &str, timeout: Duration) -> Result<(), String> {
    let resp = client
        .get(url)
        .header("User-Agent", concat!("Nox/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} for {url}", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let tmp = dst.with_extension("part");
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut done = 0u64;
    let mut last = Instant::now();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        done += chunk.len() as u64;
        if last.elapsed() > Duration::from_millis(150) {
            progress(app, stage, done, total, None);
            last = Instant::now();
        }
    }
    drop(file);
    std::fs::rename(&tmp, dst).map_err(|e| e.to_string())?;
    progress(app, stage, done, total.max(done), None);
    Ok(())
}

fn unzip(zip_path: &Path, into: &Path) -> Result<(), String> {
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let out = into.join(rel);
        if entry.is_dir() {
            let _ = std::fs::create_dir_all(&out);
            continue;
        }
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        copy(&mut entry, &mut file).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Download binaries (if missing) and the selected model (if missing).
pub async fn install(app: AppHandle, model: String) -> Result<(), String> {
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err("installation already running".into());
    }
    let _guard = InstallGuard;
    let result = install_inner(&app, &model).await;
    match &result {
        Ok(()) => progress(&app, "done", 1, 1, None),
        Err(e) => progress(&app, "error", 0, 0, Some(e.clone())),
    }
    result
}

async fn install_inner(app: &AppHandle, model: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let client = app.state::<AppState>().http.clone();

    if find_exe("whisper-server.exe").is_none() {
        progress(app, "binary", 0, 0, None);
        let releases: Value = client
            .get(RELEASES_API)
            .header("User-Agent", concat!("Nox/", env!("CARGO_PKG_VERSION")))
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("{e:?}"))?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        let url = releases
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|r| r.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default())
            .find(|a| a.get("name").and_then(|n| n.as_str()) == Some(BIN_ASSET))
            .and_then(|a| a.get("browser_download_url").and_then(|u| u.as_str()).map(str::to_string))
            .ok_or("no whisper.cpp Windows build found on GitHub")?;
        let zip_path = dir().join(BIN_ASSET);
        download(app, &client, &url, &zip_path, "binary", Duration::from_secs(1800)).await?;
        let _ = std::fs::remove_dir_all(bin_dir());
        unzip(&zip_path, &bin_dir())?;
        let _ = std::fs::remove_file(&zip_path);
        if find_exe("whisper-server.exe").is_none() {
            return Err("whisper-server.exe missing in the downloaded build".into());
        }
    }

    let mp = model_path(model);
    if !mp.exists() {
        let url = format!("{MODEL_URL}/ggml-{}.bin", sanitize_model(model));
        download(app, &client, &url, &mp, "model", Duration::from_secs(1800)).await?;
    }
    Ok(())
}

/// Start (or restart for another model) the background server. Blocking, call
/// from a worker thread. Returns false if not installed / failed.
pub fn ensure_server(model: &str, language: &str) -> bool {
    let model = sanitize_model(model).to_string();
    {
        let mut guard = server().lock();
        if let Some(s) = guard.as_mut() {
            let alive = matches!(s.child.try_wait(), Ok(None));
            if alive && s.model == model {
                return true;
            }
            let _ = s.child.kill();
            let _ = s.child.wait();
            *guard = None;
        }
        let Some(exe) = find_exe("whisper-server.exe") else { return false };
        let mp = model_path(&model);
        if !mp.exists() {
            return false;
        }
        let threads = std::thread::available_parallelism().map(|n| n.get().clamp(2, 8)).unwrap_or(4);
        let lang = if language.trim().is_empty() { "auto" } else { language.trim() };
        let mut cmd = Command::new(&exe);
        cmd.arg("-m")
            .arg(&mp)
            .args(["--host", "127.0.0.1", "--port", &PORT.to_string()])
            .args(["-t", &threads.to_string(), "-l", lang])
            .current_dir(exe.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        match cmd.spawn() {
            Ok(child) => {
                *guard = Some(Server { child, model });
            }
            Err(e) => {
                eprintln!("[nox] could not start whisper-server: {e}");
                return false;
            }
        }
    }
    // poll readiness WITHOUT holding the server mutex so that
    // whisper_status / stop_server are not blocked
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", PORT)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    eprintln!("[nox] whisper-server did not come up");
    false
}

pub fn stop_server() {
    if let Some(mut s) = server().lock().take() {
        let _ = s.child.kill();
        let _ = s.child.wait();
    }
}

/// Transcribe a 16 kHz mono WAV with the local server.
pub async fn transcribe(client: &reqwest::Client, wav: Vec<u8>) -> Option<String> {
    let part = reqwest::multipart::Part::bytes(wav).file_name("speech.wav").mime_str("audio/wav").ok()?;
    let form = reqwest::multipart::Form::new()
        .part("file", part)
        .text("response_format", "json")
        .text("temperature", "0.0");
    let resp = client
        .post(format!("http://127.0.0.1:{PORT}/inference"))
        .multipart(form)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .ok()?;
    let v: Value = resp.json().await.ok()?;
    let text = v.get("text")?.as_str()?.trim().to_string();
    // whisper marks silence/noise like "[BLANK_AUDIO]" or "(Musik)"
    let cleaned: String = strip_annotations(&text);
    (!cleaned.trim().is_empty()).then(|| cleaned.trim().to_string())
}

fn strip_annotations(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    let mut in_star = false;
    for c in s.chars() {
        if c == '*' {
            in_star = !in_star;
            continue;
        }
        if in_star {
            continue;
        }
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

// ------------------------------------------------------------------ commands

#[tauri::command]
pub fn whisper_status(state: tauri::State<'_, AppState>) -> WhisperStatus {
    let model = state.db.lock().settings_get().whisper_model;
    status(&model)
}

#[tauri::command]
pub async fn whisper_install(app: AppHandle, model: String) -> Result<(), String> {
    install(app, model).await
}
