//! Dictation: records the microphone and turns it into text with a Whisper model that runs on this
//! computer. The model file (`ggml-small.bin`) is downloaded once into `~/.v9/models/`.
//!
//! Everything slow happens on threads of its own; the window only reads `phase()` and `level()`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const MODEL_NAME: &str = "ggml-small.bin";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin";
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

pub fn model_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".v9").join("models").join(MODEL_NAME)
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

fn download(s: &Shared) -> Result<(), String> {
    let path = model_path();
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let resp = ureq::get(MODEL_URL).call().map_err(|e| e.to_string())?;
    let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    s.total.store(total, Ordering::Relaxed);
    s.done.store(0, Ordering::Relaxed);
    let part = path.with_extension("part");
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if s.stop.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&part);
            return Err("cancelled".into());
        }
        let n = std::io::Read::read(&mut reader, &mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut file, &buf[..n]).map_err(|e| e.to_string())?;
        s.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    drop(file);
    // a cut-off download would be a model that fails to load: keep it only when complete
    if total > 0 && s.done.load(Ordering::Relaxed) != total {
        let _ = std::fs::remove_file(&part);
        return Err("download incomplete".into());
    }
    std::fs::rename(&part, &path).map_err(|e| e.to_string())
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
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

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
