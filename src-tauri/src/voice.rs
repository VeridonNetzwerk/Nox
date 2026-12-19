//! Voice pipeline: cpal capture -> mono f32 -> 16 kHz -> energy VAD -> WAV upload to an
//! OpenAI-compatible `/audio/transcriptions` -> wake word or "Voice" chat forward.
//!
//! NOTE: transcription uploads use `reqwest::multipart`, so `reqwest` must be built with the
//! "multipart" feature (see src-tauri/Cargo.toml).
//!
//! NOTE: every async hop of this pipeline runs on the shared multi-thread runtime returned by
//! `runtime()`. `providers::send_internal` hands its streaming task to `tokio::spawn`, which needs
//! an active runtime context *and* a runtime that keeps driving spawned tasks after `block_on`
//! returns. See `runtime()` below.
//!
//! Anti-spam design (see `NEGATIVE`, `BUSY`, `LAST_ATTEMPT_MS`):
//!  - providers that answer with an "unsupported endpoint" style response (HTTP 400/404/405/415/
//!    501) or that cannot be reached at all are put into a negative cache for `COOLDOWN` and are
//!    skipped afterwards, so a broken endpoint is retried at most once per 10 minutes and its
//!    failure is logged once instead of on every VAD segment;
//!  - transcription attempts are throttled (`MIN_SEGMENT_GAP`), overlapping attempts are dropped
//!    (`BUSY`), and blips shorter than `MIN_SPEECH` are ignored;
//!  - if no provider is eligible at all, no capture stream is opened: the thread sleeps quietly
//!    and re-checks (settings changes make it wake up immediately via the fingerprint poll).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::Sample;
use nox_shared::{ChatRequest, ModelInfo, Provider, ResponseStyle, VoicePhase, VoiceState};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::{db, intent, popup, providers, tts, whisper, AppState};
use intent::Intent;

/// Last moment something happened in the voice session (speech, reply, TTS).
static LAST_ACTIVITY_MS: AtomicU64 = AtomicU64::new(0);
/// A model reply for the voice chat is streaming.
static REPLYING: AtomicBool = AtomicBool::new(false);
/// When REPLYING was set to true (epoch ms) — used as a watchdog so the idle watcher never
/// waits forever if no `done` delta arrives.
static REPLY_STARTED_MS: AtomicU64 = AtomicU64::new(0);
/// Id of the "Voice" conversation (for the delta listener / system prompt).
static VOICE_CONV: parking_lot::Mutex<Option<String>> = parking_lot::const_mutex(None);

pub fn touch_activity() {
    LAST_ACTIVITY_MS.store(now_ms(), Ordering::Relaxed);
}

pub fn is_voice_conversation(id: &str) -> bool {
    VOICE_CONV.lock().as_deref() == Some(id)
}

fn settings(app: &AppHandle) -> nox_shared::Settings {
    app.state::<AppState>().db.lock().settings_get()
}

fn use_local_stt(s: &nox_shared::Settings) -> bool {
    s.stt_backend != "provider" && whisper::is_ready(&s.whisper_model)
}

static MUTED: AtomicBool = AtomicBool::new(false);

/// Maximum time REPLYING is trusted before the idle watcher treats it as stale.
const REPLY_WATCHDOG_MS: u64 = 120_000;

const FRAME: usize = 480; // 30 ms @ 16 kHz
const TARGET_RATE: u32 = 16_000;
const HANGOVER_FRAMES: u32 = 10; // 300 ms
const MAX_SPEECH_SAMPLES: usize = 8 * 16_000; // 8 s
const LEVEL_EMIT: Duration = Duration::from_millis(66); // <= 15 emits / s
const WAKE_PHRASES: [&str; 4] = ["hey nox", "hey knox", "hey nocks", "hi nox"];

// ----------------------------------------------------------------- anti-spam
/// A provider that failed with an "unsupported / unreachable" response is skipped for this long.
const COOLDOWN: Duration = Duration::from_secs(10 * 60);
/// Idle re-check interval while no provider can transcribe.
const IDLE_RETRY: Duration = Duration::from_secs(60);
/// Minimum interval between two transcription attempts, regardless of VAD activity.
const MIN_SEGMENT_GAP: Duration = Duration::from_secs(3);
/// Segments shorter than this are dropped as blips/noise. Converted to samples at runtime, since
/// neither float arithmetic nor `Ord::max` is stable in `const` context (E0658).
const MIN_SPEECH_MS: u64 = 400;
/// Transcription in flight -> new segments are dropped instead of queued.
static BUSY: AtomicBool = AtomicBool::new(false);
/// millis of the last attempted transcription (epoch-based, for gap throttling).
static LAST_ATTEMPT_MS: AtomicU64 = AtomicU64::new(0);
/// Last time "no provider" was logged, so the idle path stays quiet.
static LAST_IDLE_LOG_MS: AtomicU64 = AtomicU64::new(0);
/// provider key -> when it may be retried again.
///
/// `HashMap::new` is not const, so the map is built lazily on first access instead of being
/// initialised in the static itself.
static NEGATIVE: OnceLock<parking_lot::Mutex<HashMap<String, Instant>>> = OnceLock::new();

#[inline]
fn negative_cache() -> &'static parking_lot::Mutex<HashMap<String, Instant>> {
    NEGATIVE.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

/// Blip guard in samples @ 16 kHz (~0.4 s), clamped to at least one sample.
#[inline]
fn min_speech_samples() -> usize {
    (MIN_SPEECH_MS * TARGET_RATE as u64 / 1000).max(1) as usize
}

// ------------------------------------------------------------------ VAD knobs
/// Frames (30 ms each) that must be loud *in a row* before a segment starts.
const MIN_LOUD_FRAMES: u32 = 4; // 120 ms
/// Pre-roll kept so the beginning of speech is not clipped.
const PREROLL_FRAMES: usize = 8;
/// Number of frames used for the noise-floor calibration (~2 s).
const CALIB_FRAMES: usize = 64;
/// Noise floor is multiplied by this to become part of the trigger threshold.
const NOISE_MARGIN: f32 = 2.5;
/// Hard cap of the derived trigger threshold.
const THRESHOLD_CAP: f32 = 0.5;

/// One shared, long-lived Tokio runtime for the entire voice pipeline.
///
/// The voice thread used to build a *current-thread* runtime and only touch it via
/// `rt.block_on(..)`. That is broken for `providers::send_internal`, which calls `tokio::spawn`:
///
///  - `block_on` installs the runtime context only for the duration of the call, so a spawned
///    task is never driven once `block_on` returns (the reply never streamed), and every Tokio
///    API touched outside that window (reqwest/hyper connection-pool timers, timeouts, DNS)
///    runs without a reactor -> "there is no reactor running" panic.
///  - `voice_send_text` even dropped its runtime as soon as its thread ended while the
///    streaming task was still pending.
///
/// With `panic = "abort"` in the release profile such a panic aborts the whole process. A
/// multi-thread runtime keeps its own worker threads (spawned tasks are driven regardless of
/// `block_on`) and is stored in a `static`, so it is never dropped underneath a running task.
static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();

fn runtime() -> Option<&'static tokio::runtime::Runtime> {
    RUNTIME
        .get_or_init(|| match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
            Ok(rt) => Some(rt),
            Err(e) => {
                eprintln!("[nox] voice runtime failed: {e}");
                None
            }
        })
        .as_ref()
}

pub fn is_muted() -> bool {
    MUTED.load(Ordering::Relaxed)
}

/// Local equivalent of `providers::trim_base` (not public in that module).
fn trim_base(base: &str) -> String {
    base.trim().trim_end_matches('/').to_string()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn emit_state(app: &AppHandle, phase: VoicePhase, level: f32) {
    let _ = app.emit(
        "voice://state",
        VoiceState {
            phase,
            muted: is_muted(),
            level,
        },
    );
}

// ------------------------------------------------------------------ commands

#[tauri::command]
pub fn voice_set_muted(app: AppHandle, muted: bool) -> Result<(), String> {
    set_muted(&app, muted);
    Ok(())
}

fn set_muted(app: &AppHandle, muted: bool) {
    MUTED.store(muted, Ordering::Relaxed);
    if muted {
        tts::stop();
    }
    touch_activity();
    emit_state(app, VoicePhase::Idle, 0.0);
}

/// Close the voice window: stop speaking, forget the session.
pub fn close_session(app: &AppHandle) {
    tts::stop();
    MUTED.store(false, Ordering::Relaxed);
    let _ = popup::hide(app);
}

#[tauri::command]
pub fn voice_close(app: AppHandle) -> Result<(), String> {
    close_session(&app);
    Ok(())
}

#[tauri::command]
pub fn voice_stop_speaking() {
    tts::stop();
}

#[tauri::command]
pub fn voice_send_text(app: AppHandle, text: String) -> Result<(), String> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Ok(());
    }
    let Some(rt) = runtime() else {
        return Err("voice runtime unavailable".to_string());
    };
    let app2 = app.clone();
    std::thread::spawn(move || {
        // `rt` is a static multi-thread runtime: it outlives this thread, so the task spawned by
        // `send_internal` keeps running (and being driven) on its worker threads.
        deliver(&app2, rt, &text, true);
    });
    Ok(())
}

// --------------------------------------------------------------------- thread

pub fn start(app: AppHandle) {
    std::thread::Builder::new()
        .name("nox-voice".into())
        .spawn(move || {
            let Some(rt) = runtime() else {
                eprintln!("[nox] voice runtime unavailable; voice disabled");
                return;
            };

            loop {
                let settings = {
                    let state = app.state::<AppState>();
                    let guard = state.db.lock();
                    guard.settings_get()
                };

                if !settings.wake_word_enabled {
                    // Keep polling instead of dying: the user may enable it later.
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }

                let sensitivity = settings.wake_sensitivity.clamp(0.0, 1.0);
                // 0..1 -> 0.20..0.04. At the default 0.5 this needs clearly audible speech
                // (further raised by the noise-floor calibration below).
                let base_threshold = 0.20 - 0.16 * sensitivity;

                // "Hey Nox" should work out of the box: fetch local Whisper once
                if settings.stt_backend != "provider" && !whisper::is_ready(&settings.whisper_model) {
                    static TRIED: AtomicBool = AtomicBool::new(false);
                    if !TRIED.swap(true, Ordering::SeqCst) {
                        let app2 = app.clone();
                        let model = settings.whisper_model.clone();
                        rt.spawn(async move {
                            if let Err(e) = whisper::install(app2, model).await {
                                eprintln!("[nox] whisper auto-install failed: {e}");
                            }
                        });
                    }
                }
                let local = use_local_stt(&settings);
                if local {
                    let lang = if settings.voice_language.is_empty() { settings.language.clone() } else { settings.voice_language.clone() };
                    let lang = lang.split('-').next().unwrap_or("").to_string();
                    if !whisper::ensure_server(&settings.whisper_model, &lang) {
                        std::thread::sleep(Duration::from_secs(10));
                        continue;
                    }
                }
                tts::configure(
                    if settings.voice_language.is_empty() { &settings.language } else { &settings.voice_language },
                    &settings.voice_speed,
                    &settings.tts_voice,
                );

                if !local && provider_candidates(&app).is_empty() {
                    // Nobody can transcribe right now: stay completely idle (no stream, no
                    // network) and log the reason at most once per idle interval.
                    if now_ms().saturating_sub(LAST_IDLE_LOG_MS.load(Ordering::Relaxed))
                        >= IDLE_RETRY.as_millis() as u64
                    {
                        LAST_IDLE_LOG_MS.store(now_ms(), Ordering::Relaxed);
                        eprintln!("[nox] no reachable /audio/transcriptions provider; voice idle, re-checking in 60 s");
                    }
                    std::thread::sleep(IDLE_RETRY);
                    continue;
                }

                // Providers/settings are usable again: forget old negative-cache entries.
                negative_cache().lock().clear();

                capture_loop(&app, &settings, base_threshold, rt);
                std::thread::sleep(Duration::from_secs(3));
            }
        })
        .ok();
}

// ----------------------------------------------------------- providers/cache

fn neg_key(p: &Provider) -> String {
    format!("{}|{}", p.id, trim_base(&p.base_url))
}

fn in_cooldown(key: &str) -> bool {
    let neg = negative_cache().lock();
    match neg.get(key) {
        Some(until) => Instant::now() < *until,
        None => false,
    }
}

fn mark_negative(key: &str) {
    negative_cache()
        .lock()
        .insert(key.to_string(), Instant::now() + COOLDOWN);
}

/// Enabled providers with a base URL that are not currently in the negative cache.
fn provider_candidates(app: &AppHandle) -> Vec<Provider> {
    let state = app.state::<AppState>();
    let settings = state.db.lock().settings_get();
    settings
        .providers
        .iter()
        .filter(|p| p.enabled && !p.base_url.trim().is_empty())
        .filter(|p| !in_cooldown(&neg_key(p)))
        .cloned()
        .collect()
}

/// Everything that must force a capture-loop restart / cache reset when it changes.
fn voice_fingerprint(s: &nox_shared::Settings) -> String {
    let mut out = format!(
        "{}:{}:{}:{}:{}:{}:{}",
        s.wake_word_enabled,
        s.wake_sensitivity,
        s.input_device.as_deref().unwrap_or(""),
        use_local_stt(s),
        s.whisper_model,
        s.voice_language,
        s.voice_speed
    );
    for p in &s.providers {
        out.push_str(&format!(
            "|{}:{}:{}:{}",
            p.id,
            p.enabled,
            trim_base(&p.base_url),
            p.api_key
        ));
    }
    out
}

// ---------------------------------------------------------------- capture/VAD

fn pick_device(host: &cpal::Host, name: Option<&str>) -> Option<cpal::Device> {
    if let Some(name) = name.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Ok(devices) = host.input_devices() {
            if let Some(d) = devices
                .into_iter()
                .find(|d| d.name().map(|n| n == name).unwrap_or(false))
            {
                return Some(d);
            }
        }
        eprintln!("[nox] input device {name:?} not found; using system default");
    }
    host.default_input_device()
}

/// Builds a mono-average, fractional-interpolation handler for the given sample type.
///
/// Uses linear interpolation with a fractional read position carried across callback
/// invocations, so the output is always at exactly `TARGET_RATE` Hz regardless of the
/// source rate (e.g. 44100 → 16000, 48000 → 16000, etc.).
fn make_handler<S>(
    out: std::sync::Arc<parking_lot::Mutex<Vec<f32>>>,
    counter: std::sync::Arc<parking_lot::Mutex<f64>>,
    channels: usize,
    rate: u32,
) -> impl Fn(&[S], &cpal::InputCallbackInfo) + Send + Sync + 'static
where
    S: Sample + SampleTo,
{
    // Box-filter decimation with a fractional step: every source frame is averaged
    // into the current output sample, and a sample is emitted each time `step`
    // source frames have been consumed, so the output is exactly TARGET_RATE Hz.
    let _ = counter;
    let step = (rate as f64 / TARGET_RATE as f64).max(1.0);
    let state = parking_lot::Mutex::new((0.0f64, 0.0f64, 0u32)); // (pos, sum, n)
    move |data: &[S], _: &cpal::InputCallbackInfo| {
        let mut buf = out.lock();
        let mut st = state.lock();
        let (ref mut pos, ref mut sum, ref mut n) = *st;
        for frame in data.chunks(channels) {
            let mono = frame.iter().map(|&s| s.to_mono_f32()).sum::<f32>() / channels as f32;
            *sum += mono as f64;
            *n += 1;
            *pos += 1.0;
            if *pos >= step {
                buf.push((*sum / *n as f64) as f32);
                *sum = 0.0;
                *n = 0;
                *pos -= step;
            }
        }
    }
}

/// Small helper trait so the sample conversion stays bound-clean across cpal sample types.
/// Implements a self-contained (normalised) conversion to mono f32 in [-1, 1].
trait SampleTo {
    fn to_mono_f32(self) -> f32;
}

impl SampleTo for f32 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        self
    }
}
impl SampleTo for f64 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        self as f32
    }
}
impl SampleTo for i16 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        (self as f32) / 32768.0
    }
}
impl SampleTo for i32 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        (self as f32) / 2147483648.0
    }
}
impl SampleTo for i64 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        (self as f64 / 9223372036854775808.0) as f32
    }
}
impl SampleTo for u16 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        ((self as f32) - 32768.0) / 32768.0
    }
}
impl SampleTo for u32 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        (((self as f64) - 2147483648.0) / 2147483648.0) as f32
    }
}
impl SampleTo for u64 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        ((self as f64) - 9223372036854775808.0) as f32
    }
}
impl SampleTo for u8 {
    #[inline]
    fn to_mono_f32(self) -> f32 {
        ((self as f32) - 128.0) / 128.0
    }
}

#[inline]
fn to_f32<S: SampleTo>(s: S) -> f32 {
    s.to_mono_f32()
}

fn build_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    format: cpal::SampleFormat,
    out: std::sync::Arc<parking_lot::Mutex<Vec<f32>>>,
    rate: u32,
    counter: std::sync::Arc<parking_lot::Mutex<f64>>,
) -> Option<cpal::Stream> {
    let channels = config.channels.max(1) as usize;
    let err = |e: cpal::StreamError| eprintln!("[nox] voice stream error: {e}");

    match format {
        cpal::SampleFormat::F32 => device
            .build_input_stream(
                config,
                make_handler::<f32>(out.clone(), counter.clone(), channels, rate),
                err,
                None,
            )
            .ok(),
        cpal::SampleFormat::I16 => device
            .build_input_stream(
                config,
                make_handler::<i16>(out.clone(), counter.clone(), channels, rate),
                err,
                None,
            )
            .ok(),
        cpal::SampleFormat::I32 => device
            .build_input_stream(
                config,
                make_handler::<i32>(out.clone(), counter.clone(), channels, rate),
                err,
                None,
            )
            .ok(),
        cpal::SampleFormat::U16 => device
            .build_input_stream(
                config,
                make_handler::<u16>(out.clone(), counter.clone(), channels, rate),
                err,
                None,
            )
            .ok(),
        cpal::SampleFormat::U8 => device
            .build_input_stream(
                config,
                make_handler::<u8>(out, counter, channels, rate),
                err,
                None,
            )
            .ok(),
        _ => {
            eprintln!("[nox] unsupported input sample format: {format:?}");
            None
        }
    }
}

/// Blocking capture / VAD loop. Retries on device errors; returns when the voice settings change
/// (so `start()` can rebuild the stream and reset the negative cache).
fn capture_loop(
    app: &AppHandle,
    settings: &nox_shared::Settings,
    base_threshold: f32,
    rt: &tokio::runtime::Runtime,
) {
    let host = cpal::default_host();
    let samples: std::sync::Arc<parking_lot::Mutex<Vec<f32>>> =
        std::sync::Arc::new(parking_lot::Mutex::new(Vec::with_capacity(8192)));
    let counter: std::sync::Arc<parking_lot::Mutex<f64>> =
        std::sync::Arc::new(parking_lot::Mutex::new(0.0));

    let device = match pick_device(&host, settings.input_device.as_deref()) {
        Some(d) => d,
        None => {
            eprintln!("[nox] no audio input device available; voice idle, retrying in 30 s");
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
    };

    let supported = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[nox] cannot query input config: {e}");
            std::thread::sleep(Duration::from_secs(5));
            return;
        }
    };
    let rate = supported.sample_rate().0.max(1);
    let config = supported.config();

    let stream = match build_stream(
        &device,
        &config,
        supported.sample_format(),
        samples.clone(),
        rate,
        counter.clone(),
    ) {
        Some(s) => s,
        None => {
            eprintln!("[nox] cannot open input stream");
            std::thread::sleep(Duration::from_secs(5));
            return;
        }
    };
    if let Err(e) = stream.play() {
        eprintln!("[nox] cannot start input stream: {e}");
        std::thread::sleep(Duration::from_secs(5));
        return;
    }

    let mut speech: Vec<f32> = Vec::with_capacity(FRAME * 16);
    let mut speaking = false;
    let mut hangover = 0u32;
    let mut streak = 0u32;
    let mut last_emit = Instant::now();

    // Noise-floor calibration: measure ambient RMS for ~2 s, then raise the trigger.
    let mut calib: Vec<f32> = Vec::with_capacity(CALIB_FRAMES);
    let mut threshold = base_threshold;
    let mut preroll: VecDeque<Vec<f32>> = VecDeque::with_capacity(PREROLL_FRAMES);

    let fingerprint = voice_fingerprint(settings);
    let mut last_check = Instant::now();

    loop {
        // Restart as soon as the user changed wake word / sensitivity / device / providers.
        if last_check.elapsed() >= Duration::from_secs(1) {
            last_check = Instant::now();
            let current = {
                let state = app.state::<AppState>();
                let guard = state.db.lock();
                guard.settings_get()
            };
            let now_fp = voice_fingerprint(&current);
            if now_fp != fingerprint {
                return;
            }
        }

        let mut leftover: Vec<f32> = Vec::new();
        let chunk: Option<Vec<f32>> = {
            let mut guard = samples.lock();
            if guard.is_empty() {
                None
            } else {
                let n = guard.len().min(FRAME * 4);
                Some(guard.drain(..n).collect())
            }
        };
        let Some(chunk) = chunk else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };

        // Prepend any leftover partial frame from the previous iteration.
        let chunk = if leftover.is_empty() {
            chunk
        } else {
            leftover.extend_from_slice(&chunk);
            std::mem::take(&mut leftover)
        };

        // Split into full frames; keep a partial tail for the next iteration.
        let full_count = chunk.len() / FRAME;
        if full_count * FRAME < chunk.len() {
            leftover = chunk[full_count * FRAME..].to_vec();
        }

        for frame in chunk.chunks(FRAME) {
            let rms = frame.iter().map(|s| *s as f64 * *s as f64).sum::<f64>();
            let rms = (rms / frame.len().max(1) as f64).max(0.0).sqrt() as f32;

            if last_emit.elapsed() >= LEVEL_EMIT && popup_visible(app) {
                emit_state(
                    app,
                    if speaking {
                        VoicePhase::Listening
                    } else {
                        VoicePhase::Idle
                    },
                    rms.min(1.0) * 4.0,
                );
                last_emit = Instant::now();
            }

            // --- noise floor calibration (first ~2 s of the stream) ---
            if calib.len() < CALIB_FRAMES {
                calib.push(rms);
                if calib.len() == CALIB_FRAMES {
                    calib.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let noise = calib[(calib.len() * 3) / 4];
                    threshold = (base_threshold.max(noise * NOISE_MARGIN)).min(THRESHOLD_CAP);
                    preroll.clear();
                }
            }

            // --- pre-roll ring so speech onset is not clipped ---
            preroll.push_back(frame.to_vec());
            if preroll.len() > PREROLL_FRAMES {
                preroll.pop_front();
            }

            let loud = rms > threshold;
            streak = if loud { streak + 1 } else { 0 };

            if !speaking {
                // Require a few consecutive loud frames -> ignores blips and noise spikes.
                if streak >= MIN_LOUD_FRAMES {
                    speaking = true;
                    hangover = 0;
                    streak = 0;
                    speech.clear();
                    while let Some(f) = preroll.pop_front() {
                        speech.extend_from_slice(&f);
                    }
                    emit_state(app, VoicePhase::Listening, rms.min(1.0) * 4.0);
                }
                continue;
            }

            if loud {
                hangover = 0;
            } else {
                hangover += 1;
            }
            speech.extend_from_slice(frame);

            let full = speech.len() >= MAX_SPEECH_SAMPLES;
            if hangover >= HANGOVER_FRAMES || full {
                let segment = std::mem::take(&mut speech);
                speaking = false;
                hangover = 0;
                streak = 0;
                handle_segment(app, rt, &segment);
                speech.reserve(FRAME * 16);
            }
        }
    }
}

fn popup_visible(app: &AppHandle) -> bool {
    app.get_webview_window(popup::POPUP_LABEL)
        .map(|w| w.is_visible().unwrap_or(false))
        .unwrap_or(false)
}

// ------------------------------------------------------------- transcription

fn wav_16(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(data_len + 36).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Try every enabled provider that is not currently blacklisted; return the first transcript.
///
/// Providers answering with an unsupported-endpoint style status (or that are unreachable) are
/// put into the negative cache and logged exactly once per cooldown instead of on every segment.
fn transcribe(app: &AppHandle, rt: &tokio::runtime::Runtime, samples: &[f32]) -> Option<String> {
    if samples.is_empty() {
        return None;
    }
    let s = settings(app);
    if use_local_stt(&s) {
        let client = app.state::<AppState>().http.clone();
        let wav = wav_16(samples, TARGET_RATE);
        return rt.block_on(whisper::transcribe(&client, wav));
    }
    let providers = provider_candidates(app);
    if providers.is_empty() {
        // Already reported once by the idle path; stay silent per segment.
        return None;
    }

    let state = app.state::<AppState>();
    let client = state.http.clone();
    let wav = wav_16(samples, TARGET_RATE);

    for provider in providers {
        let url = format!("{}/audio/transcriptions", trim_base(&provider.base_url));
        let key = provider.api_key.trim().to_string();
        let cache_key = neg_key(&provider);

        // The whole exchange runs inside a single `block_on`: the response is created *and*
        // dropped there, so returning the connection to reqwest/hyper's pool (and its timers)
        // always happens with the runtime context active.
        let result: Result<Value, (bool, String)> = rt.block_on(async {
            let part = match reqwest::multipart::Part::bytes(wav.clone())
                .file_name("speech.wav")
                .mime_str("audio/wav")
            {
                Ok(p) => p,
                Err(e) => return Err((false, format!("multipart build failed: {e}"))),
            };
            let form = reqwest::multipart::Form::new()
                .text("model", "whisper-1")
                .part("file", part);

            let mut req = client.post(&url).multipart(form).timeout(Duration::from_secs(60));
            if !key.is_empty() {
                req = req.bearer_auth(key);
            }

            match req.send().await {
                Err(e) => Err((true, format!("request failed: {e}"))),
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success() {
                        let code = status.as_u16();
                        let text = resp.text().await.unwrap_or_default();
                        let unsupported = matches!(code, 400 | 404 | 405 | 415 | 501);
                        return Err((unsupported, format!("HTTP {code}: {}", text.trim())));
                    }
                    resp.json::<Value>()
                        .await
                        .map_err(|e| (false, e.to_string()))
                }
            }
        });

        match result {
            Ok(v) => {
                if let Some(t) = v
                    .get("text")
                    .and_then(|t| t.as_str())
                    .map(|s| s.trim().to_string())
                {
                    if !t.is_empty() {
                        return Some(t);
                    }
                }
            }
            Err((unsupported, msg)) => {
                if unsupported {
                    // Log once, then keep quiet for the rest of the cooldown window.
                    mark_negative(&cache_key);
                    eprintln!("[nox] transcription {url} unsupported ({msg}); retrying in {} min", COOLDOWN.as_secs() / 60);
                } else {
                    eprintln!("[nox] transcription {url} failed: {msg}");
                }
            }
        }
    }
    None
}

fn handle_segment(app: &AppHandle, rt: &tokio::runtime::Runtime, samples: &[f32]) {
    // Blip guard: too short to be worth an upload.
    if samples.len() < min_speech_samples() {
        return;
    }
    // The microphone hears our own voice while speaking: ignore it.
    if tts::is_speaking() {
        return;
    }
    // Gap throttle (only when every segment costs an API call).
    let local = use_local_stt(&settings(app));
    if !local
        && now_ms().saturating_sub(LAST_ATTEMPT_MS.load(Ordering::Relaxed))
            < MIN_SEGMENT_GAP.as_millis() as u64
    {
        return;
    }
    // Single worker: never overlap transcriptions.
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    LAST_ATTEMPT_MS.store(now_ms(), Ordering::Relaxed);

    let text = transcribe(app, rt, samples);
    BUSY.store(false, Ordering::SeqCst);

    if let Some(text) = text {
        deliver(app, rt, &text, popup_visible(app));
    }
}

/// Wake word check when hidden; when the voice window is open: local commands
/// first (no model involved), everything else goes into the "Voice" chat.
fn deliver(app: &AppHandle, rt: &tokio::runtime::Runtime, text: &str, visible: bool) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }

    // Run intent::classify before is_noise so short commands are never dropped.
    let lang_pre = { let s = settings(app); if s.voice_language.is_empty() { s.language.clone() } else { s.voice_language.clone() } };
    if let Some(cmd) = intent::classify(&text) {
        touch_activity();
        match cmd {
            Intent::MuteOn => set_muted(app, true),
            Intent::MuteOff => set_muted(app, false),
            Intent::Close => close_session(app),
            Intent::StopSpeaking => tts::stop(),
            Intent::OpenApp => popup::show_main(app),
            Intent::Time | Intent::Date => {
                if is_muted() {
                    return;
                }
                if let Some(answer) = intent::local_answer(cmd, &lang_pre) {
                    let _ = app.emit("voice://local", (text.to_string(), answer.clone()));
                    if speaks(&settings(app)) {
                        tts::speak(&answer);
                    }
                }
            }
        }
        return;
    }

    if intent::is_noise(text) {
        return;
    }

    let mut text = text.to_string();
    if !visible {
        let lower = text.to_lowercase();
        // Strip the earliest wake phrase and everything before it.
        let Some(pos) = WAKE_PHRASES
            .iter()
            .filter_map(|w| lower.find(w).map(|p| (p, p + w.len())))
            .min_by_key(|(start, _)| *start)
            .map(|(_, end)| end)
        else {
            return;
        };
        MUTED.store(false, Ordering::Relaxed);
        *VOICE_CONV.lock() = None; // new session -> new chat
        if let Err(e) = popup::show(app) {
            eprintln!("[nox] popup show failed: {e}");
            return;
        }
        touch_activity();
        emit_state(app, VoicePhase::Listening, 0.0);
        // "Hey Nox, wie spät ist es?" -> handle the rest right away
        let rest = text.get(pos..).unwrap_or("").trim_start_matches(|c: char| !c.is_alphanumeric()).to_string();
        if intent::normalize(&rest).is_empty() {
            return;
        }
        text = rest;
    }

    let s = settings(app);
    let lang = if s.voice_language.is_empty() { s.language.clone() } else { s.voice_language.clone() };

    if let Some(cmd) = intent::classify(&text) {
        touch_activity();
        match cmd {
            Intent::MuteOn => set_muted(app, true),
            Intent::MuteOff => set_muted(app, false),
            Intent::Close => close_session(app),
            Intent::StopSpeaking => tts::stop(),
            Intent::OpenApp => popup::show_main(app),
            Intent::Time | Intent::Date => {
                if is_muted() {
                    return;
                }
                if let Some(answer) = intent::local_answer(cmd, &lang) {
                    let _ = app.emit("voice://local", (text.clone(), answer.clone()));
                    if speaks(&s) {
                        tts::speak(&answer);
                    }
                }
            }
        }
        return;
    }

    if is_muted() {
        return;
    }
    touch_activity();

    let _ = app.emit("voice://transcript", text.clone());
    emit_state(app, VoicePhase::Thinking, 0.0);

    let model: Option<ModelInfo> = match s.default_model.clone() {
        Some(m) => Some(m),
        None => {
            let provider = s.providers.iter().find(|p| p.enabled && !p.base_url.trim().is_empty()).cloned();
            match provider {
                Some(p) => {
                    let state = app.state::<AppState>();
                    rt.block_on(providers::fetch_models(&state, &p)).ok().and_then(|mut m| m.drain(..).next())
                }
                None => None,
            }
        }
    };

    let Some(model) = model else {
        eprintln!("[nox] no default model configured; voice message dropped");
        emit_state(app, VoicePhase::Idle, 0.0);
        return;
    };

    let conversation_id = voice_conversation(app, &model);
    *VOICE_CONV.lock() = Some(conversation_id.clone());
    let _ = app.emit("voice://conversation", conversation_id.clone());
    let req = ChatRequest {
        conversation_id,
        content: text,
        attachments: Vec::new(),
        model,
        extended_thinking: false,
        style: ResponseStyle::Normal,
        regenerate: false,
    };

    REPLYING.store(true, Ordering::Relaxed);
    REPLY_STARTED_MS.store(now_ms(), Ordering::Relaxed);
    if let Err(e) = rt.block_on(providers::send_internal(app, req)) {
        REPLYING.store(false, Ordering::Relaxed);
        eprintln!("[nox] voice chat send failed: {e}");
        emit_state(app, VoicePhase::Idle, 0.0);
    }
}

fn speaks(s: &nox_shared::Settings) -> bool {
    s.voice_mode != "conversation" || s.tts_enabled
}

/// Speak the voice chat's reply sentence by sentence while it streams, and
/// close the window after the configured idle time.
pub fn start_session_watchers(app: AppHandle) {
    use tauri::Listener;
    let pending = std::sync::Arc::new(parking_lot::Mutex::new(String::new()));
    let ignored = std::sync::Arc::new(AtomicBool::new(false));
    let app_l = app.clone();
    app.listen_any("chat://delta", move |ev| {
        let Ok(d) = serde_json::from_str::<nox_shared::StreamDelta>(ev.payload()) else { return };
        if !is_voice_conversation(&d.conversation_id) {
            return;
        }
        touch_activity();
        let mut buf = pending.lock();
        buf.push_str(&d.content);
        // the model decided the utterance was not meant for Nox
        if buf.trim_start().starts_with("[[") {
            if buf.contains("]]") || buf.len() > 16 {
                if buf.to_lowercase().contains("ignore") {
                    ignored.store(true, Ordering::Relaxed);
                }
            }
        }
        let s = settings(&app_l);
        let speak = speaks(&s) && !ignored.load(Ordering::Relaxed) && popup::popup_visible(&app_l) && !is_muted();
        if speak && !buf.trim_start().starts_with("[[") {
            emit_state(&app_l, VoicePhase::Speaking, 0.0);
            // flush complete sentences
            // never read out a (possibly half-streamed) <memory> tag
            while let Some(cut) = sentence_end(&buf[..buf.find('<').unwrap_or(buf.len())]) {
                let sentence: String = buf.drain(..cut).collect();
                tts::speak(&sentence);
            }
        }
        if d.done {
            if speak && !buf.trim_start().starts_with("[[") {
                tts::speak(&crate::memory::extract_tags(&buf).0);
            }
            buf.clear();
            ignored.store(false, Ordering::Relaxed);
            REPLYING.store(false, Ordering::Relaxed);
            REPLY_STARTED_MS.store(0, Ordering::Relaxed);
            emit_state(&app_l, VoicePhase::Listening, 0.0);
            touch_activity();
        }
    });

    std::thread::Builder::new()
        .name("nox-voice-idle".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if !popup::popup_visible(&app) {
                continue;
            }
            let replying = REPLYING.load(Ordering::Relaxed)
                && now_ms().saturating_sub(REPLY_STARTED_MS.load(Ordering::Relaxed)) < REPLY_WATCHDOG_MS;
            if tts::is_speaking() || replying || BUSY.load(Ordering::Relaxed) {
                touch_activity();
                continue;
            }
            let timeout = settings(&app).voice_idle_timeout;
            if timeout == 0 {
                continue;
            }
            let idle = now_ms().saturating_sub(LAST_ACTIVITY_MS.load(Ordering::Relaxed));
            if idle >= u64::from(timeout) * 1000 {
                close_session(&app);
            }
        })
        .map_err(|e| eprintln!("[nox] failed to spawn voice idle thread: {e}"))
        .ok();
}
fn sentence_end(s: &str) -> Option<usize> {
    let mut in_code = false;
    let bytes = s.as_bytes();
    for (i, c) in s.char_indices() {
        if s[i..].starts_with("```") {
            in_code = !in_code;
        }
        if in_code {
            continue;
        }
        let end = matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | '\n');
        if end {
            let next = i + c.len_utf8();
            // "z.B." / "3.5": only split if followed by whitespace
            if c == '\n' || bytes.get(next).map(|b| b.is_ascii_whitespace()).unwrap_or(false) || !c.is_ascii() {
                if next >= 12 || c == '\n' {
                    return Some(next);
                }
            }
        }
    }
    None
}

/// One conversation per voice session (like the mobile app): reuse the open
/// session's chat, otherwise start a new one.
fn voice_conversation(app: &AppHandle, model: &ModelInfo) -> String {
    let state = app.state::<AppState>();
    let db = state.db.lock();
    let current = VOICE_CONV.lock().clone();
    if let Some(meta) = current.and_then(|id| db.conv_list().into_iter().find(|m| m.id == id)) {
        let mut meta = meta;
        meta.model = Some(model.clone());
        meta.updated_at = db::now();
        let _ = db.conv_update(&meta);
        return meta.id;
    }
    let mut meta = db.conv_create(None);
    meta.title = format!("Voice · {}", chrono::Local::now().format("%d.%m. %H:%M"));
    meta.model = Some(model.clone());
    meta.updated_at = db::now();
    let _ = db.conv_update(&meta);
    meta.id
}

// ------------------------------------------------------------------ dictation
// Push-to-talk for the chat composer: record until stopped, then transcribe once
// (local whisper or the provider endpoint, same as the voice mode).

static DICTATING: AtomicBool = AtomicBool::new(false);
type DictationJob = (std::thread::JoinHandle<()>, std::sync::Arc<parking_lot::Mutex<Vec<f32>>>);
static DICTATION: parking_lot::Mutex<Option<DictationJob>> = parking_lot::const_mutex(None);
const DICTATION_MAX_SAMPLES: usize = TARGET_RATE as usize * 120;

#[tauri::command]
pub fn dictation_start(app: AppHandle) -> Result<(), String> {
    if DICTATING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let s = settings(&app);
    let buf = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<f32>::with_capacity(TARGET_RATE as usize * 10)));
    let out = buf.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let handle = std::thread::Builder::new()
        .name("nox-dictation".into())
        .spawn(move || {
            let host = cpal::default_host();
            let Some(device) = pick_device(&host, s.input_device.as_deref()) else {
                let _ = ready_tx.send(Err("no microphone found".into()));
                return;
            };
            let supported = match device.default_input_config() {
                Ok(c) => c,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            let rate = supported.sample_rate().0.max(1);
            let counter = std::sync::Arc::new(parking_lot::Mutex::new(0.0f64));
            let Some(stream) = build_stream(&device, &supported.config(), supported.sample_format(), out.clone(), rate, counter) else {
                let _ = ready_tx.send(Err("cannot open the microphone".into()));
                return;
            };
            if let Err(e) = stream.play() {
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
            let _ = ready_tx.send(Ok(()));
            while DICTATING.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
                let mut b = out.lock();
                if b.len() > DICTATION_MAX_SAMPLES {
                    b.truncate(DICTATION_MAX_SAMPLES);
                    DICTATING.store(false, Ordering::SeqCst);
                }
            }
            drop(stream);
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => {
            *DICTATION.lock() = Some((handle, buf));
            Ok(())
        }
        Ok(Err(e)) => {
            DICTATING.store(false, Ordering::SeqCst);
            let _ = handle.join();
            Err(e)
        }
        Err(_) => {
            DICTATING.store(false, Ordering::SeqCst);
            Err("microphone did not start".into())
        }
    }
}

#[tauri::command]
pub async fn dictation_stop(app: AppHandle) -> Result<String, String> {
    DICTATING.store(false, Ordering::SeqCst);
    let Some((handle, buf)) = DICTATION.lock().take() else {
        return Ok(String::new());
    };
    tokio::task::spawn_blocking(move || {
        let _ = handle.join();
        let samples = std::mem::take(&mut *buf.lock());
        if samples.len() < TARGET_RATE as usize * 3 / 10 {
            return Ok(String::new());
        }
        let s = settings(&app);
        if use_local_stt(&s) {
            let lang = if s.voice_language.is_empty() { &s.language } else { &s.voice_language };
            if !whisper::ensure_server(&s.whisper_model, lang) {
                return Err("speech recognition (Whisper) is not ready".to_string());
            }
        } else if s.stt_backend != "provider" || provider_candidates(&app).is_empty() {
            return Err("no speech recognition available".to_string());
        }
        let rt = runtime().ok_or_else(|| "no runtime".to_string())?;
        // None = nothing recognisable was said (silence/noise)
        Ok(transcribe(&app, rt, &samples).map(|t| t.trim().to_string()).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}
