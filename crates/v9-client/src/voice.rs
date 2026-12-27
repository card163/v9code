//! Dictation: records the microphone and turns it into text with a Whisper model that runs on this
//! computer. Models are files in `~/.v9/models/`: the user picks one in Settings, downloads and
//! deletes them there, and a pick takes effect with the next recognition (no restart).
//!
//! Everything slow happens on threads of its own; the window only reads `phase()` and `level()`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A Whisper model that can be downloaded (from the whisper.cpp releases on Hugging Face).
pub struct ModelInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub file: &'static str,
    pub size_mb: u32,
    /// Shown under the name (English; the window translates it).
    pub about: &'static str,
}

const BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";
/// Where the same files are when huggingface.co cannot be reached (it is not, from some networks, and a
/// window opened from the Dock does not get the proxy of a shell).
const MIRROR_URL: &str = "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/";

fn sources(file: &str) -> Vec<String> {
    vec![format!("{BASE_URL}{file}"), format!("{MIRROR_URL}{file}")]
}

/// Smallest to largest. The first of `PREFERENCE` that is on disk serves when none is picked.
pub const MODELS: [ModelInfo; 7] = [
    ModelInfo { id: "base", name: "Base", file: "ggml-base.bin", size_mb: 142, about: "Fast, rough. For short, clear speech" },
    ModelInfo { id: "small", name: "Small", file: "ggml-small.bin", size_mb: 466, about: "Fast, fair accuracy" },
    ModelInfo { id: "medium-q5", name: "Medium (compressed)", file: "ggml-medium-q5_0.bin", size_mb: 539, about: "Good accuracy, compressed" },
    ModelInfo { id: "large-v3-turbo-q5", name: "Large v3 turbo (compressed)", file: "ggml-large-v3-turbo-q5_0.bin", size_mb: 574, about: "Recommended: accurate and quick, compressed" },
    ModelInfo { id: "large-v3-q5", name: "Large v3 (compressed)", file: "ggml-large-v3-q5_0.bin", size_mb: 1080, about: "Most accurate for its size, compressed; slower" },
    ModelInfo { id: "large-v3-turbo", name: "Large v3 turbo", file: "ggml-large-v3-turbo.bin", size_mb: 1624, about: "Accurate and quick, full precision" },
    ModelInfo { id: "large-v3", name: "Large v3", file: "ggml-large-v3.bin", size_mb: 3094, about: "Highest accuracy, full precision; slowest, needs 4 GB of memory" },
];
const DEFAULT_MODEL: &str = "large-v3-turbo-q5";
const PREFERENCE: [&str; 7] = ["large-v3-turbo-q5", "large-v3-turbo", "large-v3-q5", "large-v3", "medium-q5", "small", "base"];

const RATE: u32 = 16_000;
/// Recording stops by itself after this long.
const MAX_SECS: usize = 300;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Idle,
    /// Fetching the model: percent done.
    Downloading(u8),
    Recording,
    Transcribing,
}

#[derive(Default)]
struct Shared {
    phase: Mutex<Option<Phase>>,
    /// Loudness of the last moments, 0..1 (f32 bits).
    level: AtomicU32,
    stop: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    result: Mutex<Option<Result<String, String>>>,
}

pub struct Voice {
    s: Arc<Shared>,
}

impl Default for Voice {
    fn default() -> Self {
        Voice { s: Arc::new(Shared::default()) }
    }
}

fn models_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".v9").join("models")
}

pub fn info(id: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|m| m.id == id)
}

pub fn file_of(model: &ModelInfo) -> PathBuf {
    models_dir().join(model.file)
}

pub fn installed(id: &str) -> bool {
    info(id).is_some_and(|m| file_of(m).is_file())
}

static SELECTED: Mutex<String> = Mutex::new(String::new());

/// The model the user picked ("" none). Takes effect with the next recognition.
pub fn set_selected(id: &str) {
    *SELECTED.lock().unwrap() = id.to_string();
}

pub fn selected() -> String {
    SELECTED.lock().unwrap().clone()
}

/// The model in use: the picked one when it is on disk, else the best other one that is, else the one
/// a first recognition fetches.
pub fn active_model() -> &'static ModelInfo {
    let picked = selected();
    if installed(&picked) {
        return info(&picked).unwrap();
    }
    PREFERENCE.iter().find(|id| installed(id)).and_then(|id| info(id)).or_else(|| info(&picked)).unwrap_or_else(|| info(DEFAULT_MODEL).unwrap())
}

pub fn model_path() -> PathBuf {
    file_of(active_model())
}

/// Whether some model can recognize speech right now.
pub fn model_ready() -> bool {
    model_path().is_file()
}

/// A download started from Settings.
struct Fetch {
    id: &'static str,
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
    finished: AtomicBool,
    error: Mutex<Option<String>>,
}

static FETCH: Mutex<Option<Arc<Fetch>>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq)]
pub struct DownloadState {
    pub id: &'static str,
    pub done: u64,
    pub total: u64,
    pub running: bool,
    pub error: Option<String>,
}

pub fn download_state() -> Option<DownloadState> {
    let f = FETCH.lock().unwrap().clone()?;
    let error = f.error.lock().unwrap().clone();
    Some(DownloadState { id: f.id, done: f.done.load(Ordering::Relaxed), total: f.total.load(Ordering::Relaxed), running: !f.finished.load(Ordering::Relaxed), error })
}

/// Starts downloading a model in the background; one at a time.
pub fn download_model(id: &str) {
    let Some(model) = info(id) else { return };
    let mut slot = FETCH.lock().unwrap();
    if slot.as_ref().is_some_and(|f| !f.finished.load(Ordering::Relaxed)) || installed(id) {
        return;
    }
    let f = Arc::new(Fetch { id: model.id, done: AtomicU64::new(0), total: AtomicU64::new(0), cancel: AtomicBool::new(false), finished: AtomicBool::new(false), error: Mutex::new(None) });
    *slot = Some(f.clone());
    std::thread::spawn(move || {
        let r = fetch(&file_of(model), &sources(model.file), &f.done, &f.total, &f.cancel);
        if let Err(e) = r {
            if e != "cancelled" {
                *f.error.lock().unwrap() = Some(e);
            }
        }
        f.finished.store(true, Ordering::Relaxed);
    });
}

pub fn cancel_download() {
    if let Some(f) = FETCH.lock().unwrap().as_ref() {
        f.cancel.store(true, Ordering::Relaxed);
    }
}

/// Deletes a model's file (not while it is being fetched).
pub fn delete_model(id: &str) {
    if download_state().is_some_and(|d| d.running && d.id == id) {
        return;
    }
    if let Some(m) = info(id) {
        let _ = std::fs::remove_file(file_of(m));
    }
}

/// Names of the microphones this computer has.
pub fn input_devices() -> Vec<String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let names: Vec<String> = host.input_devices().map(|d| d.filter_map(|d| d.description().ok().map(|d| d.name().to_string())).collect()).unwrap_or_default();
    names
}

/// The name of the microphone the system uses by default.
pub fn default_device() -> Option<String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    cpal::default_host().default_input_device().and_then(|d| d.description().ok().map(|d| d.name().to_string()))
}

impl Voice {
    pub fn phase(&self) -> Phase {
        let p = self.s.phase.lock().unwrap().unwrap_or(Phase::Idle);
        match p {
            Phase::Downloading(_) => {
                let (d, t) = (self.s.done.load(Ordering::Relaxed), self.s.total.load(Ordering::Relaxed));
                Phase::Downloading((d * 100).checked_div(t).map_or(0, |percent| percent.min(100) as u8))
            }
            p => p,
        }
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.s.level.load(Ordering::Relaxed))
    }

    /// The text (or the reason there is none) once a recording has been transcribed.
    pub fn take_result(&self) -> Option<Result<String, String>> {
        self.s.result.lock().unwrap().take()
    }

    /// Starts recording (fetching the model first when it is not there yet). `lang` is a Whisper
    /// language code, or empty to detect it.
    pub fn start(&self, lang: &str, device: &str) {
        if self.phase() != Phase::Idle {
            return;
        }
        self.s.stop.store(false, Ordering::Relaxed);
        *self.s.result.lock().unwrap() = None;
        let s = self.s.clone();
        let lang = lang.to_string();
        let device = device.to_string();
        if model_path().exists() {
            *s.phase.lock().unwrap() = Some(Phase::Recording);
            std::thread::spawn(move || {
                let out = record(&s, &device).and_then(|samples| transcribe(&s, samples, &lang));
                finish(&s, out);
            });
        } else {
            *s.phase.lock().unwrap() = Some(Phase::Downloading(0));
            std::thread::spawn(move || {
                let out = download(&s).map(|_| String::new());
                finish(&s, out.map_err(|e| format!("voice model: {e}")));
            });
        }
    }

    /// Ends the recording; the text arrives through `take_result`.
    pub fn stop(&self) {
        self.s.stop.store(true, Ordering::Relaxed);
    }

    pub fn recording(&self) -> bool {
        self.phase() == Phase::Recording
    }
}

fn finish(s: &Shared, out: Result<String, String>) {
    s.level.store(0f32.to_bits(), Ordering::Relaxed);
    // idle first: whoever picks up the result may start the next recording at once
    *s.phase.lock().unwrap() = Some(Phase::Idle);
    *s.result.lock().unwrap() = Some(out);
}

/// Fetches the model that is to be used when there is none on disk yet (a first dictation).
fn download(s: &Shared) -> Result<(), String> {
    let m = active_model();
    fetch(&file_of(m), &sources(m.file), &s.done, &s.total, &s.stop)
}

/// Tries each address in turn: the next one when an address cannot be reached or breaks off.
fn fetch(path: &std::path::Path, urls: &[String], done: &AtomicU64, total_out: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
    let mut last = String::from("no address");
    for url in urls {
        match fetch_one(path, url, done, total_out, stop) {
            Ok(()) => return Ok(()),
            Err(e) if e == "cancelled" => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn fetch_one(path: &std::path::Path, url: &str, done: &AtomicU64, total_out: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    done.store(0, Ordering::Relaxed);
    total_out.store(0, Ordering::Relaxed);
    // no limit on the body (a model is a gigabyte), but an address that does not answer must not hang forever
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(8)))
        .timeout_recv_response(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    total_out.store(total, Ordering::Relaxed);
    done.store(0, Ordering::Relaxed);
    let part = path.with_extension("part");
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&part);
            return Err("cancelled".into());
        }
        let n = std::io::Read::read(&mut reader, &mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut file, &buf[..n]).map_err(|e| e.to_string())?;
        done.fetch_add(n as u64, Ordering::Relaxed);
    }
    drop(file);
    // a cut-off download would be a model that fails to load: keep it only when complete
    if total > 0 && done.load(Ordering::Relaxed) != total {
        let _ = std::fs::remove_file(&part);
        return Err("download incomplete".into());
    }
    std::fs::rename(&part, path).map_err(|e| e.to_string())
}

/// The message for a microphone that is not allowed or silent: the window offers help for it.
pub const NOT_ALLOWED: &str = "nothing was recorded: the microphone is silent or not allowed for this app";

pub fn is_permission_problem(error: &str) -> bool {
    error == NOT_ALLOWED
}

fn mic_error(e: cpal::Error) -> String {
    if matches!(e.kind(), cpal::ErrorKind::PermissionDenied) {
        NOT_ALLOWED.to_string()
    } else {
        e.to_string()
    }
}

/// Opens the system page where an app is given the microphone (macOS and Windows).
pub fn open_privacy_settings() {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone").spawn();
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "start", "", "ms-settings:privacy-microphone"]);
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        let _ = cmd.spawn();
    }
}

/// Whether there is a system page to open for it.
pub const CAN_OPEN_SETTINGS: bool = cfg!(any(target_os = "macos", windows));

/// Records until `stop` is set, returns mono samples at 16 kHz.
fn record(s: &Arc<Shared>, wanted: &str) -> Result<Vec<f32>, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    // the chosen microphone, or the system's when it is not chosen or has been unplugged
    let chosen = if wanted.is_empty() { None } else { host.input_devices().ok().and_then(|mut d| d.find(|d| d.description().is_ok_and(|d| d.name() == wanted))) };
    let device = chosen.or_else(|| host.default_input_device()).ok_or("no microphone found")?;
    let config = device.default_input_config().map_err(mic_error)?;
    let channels = config.channels() as usize;
    let rate = config.sample_rate();
    let format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let buf: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));

    let sink = {
        let (buf, s) = (buf.clone(), s.clone());
        move |mono: &mut dyn Iterator<Item = f32>| {
            let mut peak = 0f32;
            let mut b = buf.lock().unwrap();
            for v in mono {
                peak = peak.max(v.abs());
                b.push(v);
            }
            // a little smoothing so the bars do not flicker
            let old = f32::from_bits(s.level.load(Ordering::Relaxed));
            let level = (peak * 3.0).min(1.0);
            let new = if level > old { level } else { old * 0.85 + level * 0.15 };
            s.level.store(new.to_bits(), Ordering::Relaxed);
        }
    };
    let err = |e| eprintln!("microphone: {e}");
    let stream = match format {
        cpal::SampleFormat::F32 => {
            let sink = sink.clone();
            device.build_input_stream(stream_config, move |d: &[f32], _| sink(&mut d.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32)), err, None)
        }
        cpal::SampleFormat::I16 => {
            let sink = sink.clone();
            device.build_input_stream(stream_config, move |d: &[i16], _| sink(&mut d.chunks(channels).map(|f| f.iter().map(|v| *v as f32 / 32768.0).sum::<f32>() / channels as f32)), err, None)
        }
        cpal::SampleFormat::U16 => {
            let sink = sink.clone();
            device.build_input_stream(stream_config, move |d: &[u16], _| sink(&mut d.chunks(channels).map(|f| f.iter().map(|v| (*v as f32 - 32768.0) / 32768.0).sum::<f32>() / channels as f32)), err, None)
        }
        other => return Err(format!("unsupported microphone format {other:?}")),
    }
    .map_err(mic_error)?;
    stream.play().map_err(mic_error)?;
    let started = std::time::Instant::now();
    while !s.stop.load(Ordering::Relaxed) && started.elapsed().as_secs() < MAX_SECS as u64 {
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    drop(stream);
    let mut samples = std::mem::take(&mut *buf.lock().unwrap());
    let peak = samples.iter().fold(0f32, |m, v| m.max(v.abs()));
    if samples.len() > rate as usize / 3 && peak < 0.002 {
        return Err(NOT_ALLOWED.into());
    }
    // a quiet microphone: bring speech up so the model hears it
    if peak > 0.002 && peak < 0.3 {
        let gain = 0.5 / peak;
        samples.iter_mut().for_each(|v| *v *= gain);
    }
    Ok(resample(&samples, rate))
}

/// Linear resampling to 16 kHz (speech does not need better).
fn resample(input: &[f32], from: u32) -> Vec<f32> {
    if from == RATE || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / RATE as f64;
    let n = (input.len() as f64 / ratio) as usize;
    (0..n)
        .map(|i| {
            let pos = i as f64 * ratio;
            let k = pos as usize;
            let frac = (pos - k as f64) as f32;
            let a = input[k];
            let b = *input.get(k + 1).unwrap_or(&a);
            a + (b - a) * frac
        })
        .collect()
}

pub(crate) fn recognize_clip(samples:&[f32],rate:u32)->Result<String,String>{
    let s=Shared::default();
    if !model_path().exists(){download(&s)?;}
    let text=transcribe(&s,resample(samples,rate),"auto")?;
    if text.trim().is_empty(){Err("未识别到语音".into())}else{Ok(text)}
}

fn transcribe(s: &Shared, samples: Vec<f32>, lang: &str) -> Result<String, String> {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
    // under a third of a second is a click, not speech
    if samples.len() < RATE as usize / 3 {
        return Ok(String::new());
    }
    *s.phase.lock().unwrap() = Some(Phase::Transcribing);
    s.level.store(0f32.to_bits(), Ordering::Relaxed);
    let path = model_path();
    let ctx = WhisperContext::new_with_params(&path, WhisperContextParameters::default()).map_err(|e| format!("could not load the voice model ({e}); delete {} and try again", path.display()))?;
    let mut state = ctx.create_state().map_err(|e| e.to_string())?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some(if lang.is_empty() { "auto" } else { lang }));
    // words this app is used with, so they are not heard as something else; also steers to punctuation
    params.set_initial_prompt("以下是普通话的句子，可能夹杂 Markdown、Claude、Sonnet、Codex、Agent、V9 Code、iOS、Android、Rust、borrow checker、GitHub 等词。");
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_n_threads(std::thread::available_parallelism().map(|n| n.get().min(8) as i32).unwrap_or(4));
    state.full(params, &samples).map_err(|e| e.to_string())?;
    let mut text = String::new();
    for seg in state.as_iter() {
        text.push_str(&seg.to_str_lossy().map_err(|e| e.to_string())?);
    }
    Ok(clean(&text))
}

/// Names this app is used with, written as they are spelled (matched as whole words, any case).
const TERMS: [&str; 18] = [
    "Markdown", "Claude", "Sonnet", "Opus", "Haiku", "Codex", "Whisper", "GitHub", "iOS", "iPhone", "iPad", "Android", "Xcode", "Kotlin", "Swift", "API", "MCP", "JSON",
];

/// What Whisper hears wrongly, when it is spoken about this app. Matched anywhere in the text, any case.
/// The Chinese ones carry a neighbour word, so ordinary uses ("喜欢绘画", "全线崩溃") are left alone.
const FIXES: [(&str, &str); 44] = [
    ("magdown", "Markdown"), ("mark down", "Markdown"), ("mark-down", "Markdown"), ("marcdown", "Markdown"), ("markdon", "Markdown"),
    ("麦克当可是", "Markdown"), ("麦克当", "Markdown"), ("马克当", "Markdown"), ("马克唐", "Markdown"),
    ("sonet", "Sonnet"), ("sonnett", "Sonnet"), ("claud", "Claude"), ("clawed", "Claude"),
    ("切换到cloud", "切换到Claude"), ("cloud code", "Claude Code"), ("cloud 模型", "Claude 模型"), ("cloud模型", "Claude 模型"), ("用cloud", "用Claude"),
    ("borrow checker", "borrow checker"),
    ("库武端", "客户端"), ("科学团", "客户端"), ("客户团", "客户端"), ("客户段", "客户端"), ("库户端", "客户端"),
    ("请求全线", "请求权限"), ("申请全线", "申请权限"), ("需要全线", "需要权限"), ("授权全线", "授权权限"), ("没有全线", "没有权限"), ("寝求全线", "请求权限"),
    ("最近绘画", "最近会话"), ("新绘画", "新会话"), ("当前绘画", "当前会话"), ("绘画列表", "会话列表"), ("打开绘画", "打开会话"),
    ("切换绘画", "切换会话"), ("绘画室", "会话"), ("这个绘画", "这个会话"), ("每个绘画", "每个会话"), ("历史绘画", "历史会话"), ("恢复绘画", "恢复会话"),
    ("侧边蓝", "侧边栏"), ("智能提", "智能体"), ("只能体", "智能体"),
];

/// Replaces `from` by `to` wherever it is in `text`, ignoring ASCII case.
fn replace_ci(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.len() >= from.len() && rest.is_char_boundary(from.len()) && rest[..from.len()].eq_ignore_ascii_case(from) {
            out.push_str(to);
            i += from.len();
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// Puts the app's own names in their spelling and fixes the words that are usually misheard.
pub(crate) fn polish(text: &str) -> String {
    let mut t = text.to_string();
    for (from, to) in FIXES {
        if from != to {
            t = replace_ci(&t, from, to);
        }
    }
    // the names, as whole words: runs of ASCII letters and digits
    let mut out = String::with_capacity(t.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            match TERMS.iter().find(|n| n.eq_ignore_ascii_case(word)) {
                Some(name) => out.push_str(name),
                None => out.push_str(word),
            }
            word.clear();
        }
    };
    for c in t.chars() {
        if c.is_ascii_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Whisper writes non-speech as "[BLANK_AUDIO]", "(music)", "♪": none of that is the user's words.
fn clean(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '[' | '(' | '（' | '【' => depth += 1,
            ']' | ')' | '）' | '】' => depth = (depth - 1).max(0),
            '♪' | '♫' => {}
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    polish(out.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misheard_words_are_fixed_and_ordinary_ones_are_left() {
        assert_eq!(polish("聊天记录需要支持Magdown格式"), "聊天记录需要支持Markdown格式");
        assert_eq!(polish("支持麦克当可是的输出"), "支持Markdown的输出");
        assert_eq!(polish("请把智能体切换到Cloud，模型选择Sonet 5.5"), "请把智能体切换到Claude，模型选择Sonnet 5.5");
        assert_eq!(polish("跟客户团一样，不需要请求全线"), "跟客户端一样，不需要请求权限");
        assert_eq!(polish("侧边蓝打开后最近绘画下面是空白"), "侧边栏打开后最近会话下面是空白");
        assert_eq!(polish("在ios和android上用github"), "在iOS和Android上用GitHub");
        // ordinary uses stay
        assert_eq!(polish("他喜欢绘画，全线崩溃了，天上的cloud"), "他喜欢绘画，全线崩溃了，天上的cloud");
        assert_eq!(polish("iosevka 不是 ios"), "iosevka 不是 iOS");
    }

    #[test]
    fn the_model_list_is_consistent() {
        let mut ids: Vec<&str> = MODELS.iter().map(|m| m.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), MODELS.len());
        assert!(PREFERENCE.iter().all(|id| info(id).is_some()) && info(DEFAULT_MODEL).is_some());
        assert!(MODELS.iter().all(|m| m.file.starts_with("ggml-") && m.file.ends_with(".bin") && m.size_mb > 0));
        // an unknown pick falls back to a known model
        set_selected("nonsense");
        assert!(info(active_model().id).is_some());
        set_selected("");
    }

    #[test]
    fn resampling_changes_the_length_by_the_rate_ratio() {
        let input = vec![0.5f32; 48_000];
        let out = resample(&input, 48_000);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|v| (*v - 0.5).abs() < 1e-6));
        assert_eq!(resample(&input[..100], 16_000).len(), 100);
    }

    #[test]
    fn non_speech_marks_are_dropped() {
        assert_eq!(clean(" [BLANK_AUDIO]"), "");
        assert_eq!(clean("你好 (music) 世界 ♪"), "你好  世界");
    }

    #[test]
    fn idle_until_started_and_no_result() {
        let v = Voice::default();
        assert_eq!(v.phase(), Phase::Idle);
        assert!(v.take_result().is_none());
    }
}
