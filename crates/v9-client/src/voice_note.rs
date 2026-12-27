//! Voice attachments are kept independently of the temporary upload directory.
//! Remote requests can address only an archived clip belonging to the watched conversation.
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::Duration,
};
use symphonia::core::{
    audio::SampleBuffer, formats::FormatReader, io::MediaSourceStream, probe::Hint,
};
type Result<T> = std::result::Result<T, String>;
fn directory(thread: &str) -> Option<PathBuf> {
    Some(
        dirs::home_dir()?
            .join(".v9/voice-messages")
            .join(format!("{:x}", Sha256::digest(thread.as_bytes()))),
    )
}
pub fn seconds(name: &str) -> Option<u64> {
    let (key, secs) = name
        .strip_prefix("voice-")?
        .strip_suffix(".m4a")?
        .rsplit_once('-')?;
    if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    secs.parse().ok().filter(|s| (1..=125).contains(s))
}
pub fn path(thread: &str, name: &str) -> Option<PathBuf> {
    seconds(name)?;
    Some(directory(thread)?.join(name))
}
fn reader(path: &Path) -> Result<Box<dyn FormatReader>> {
    let file = std::fs::File::open(path).map_err(|_| "语音文件已失效")?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("m4a");
    Ok(symphonia::default::get_probe()
        .format(&hint, stream, &Default::default(), &Default::default())
        .map_err(|_| "无法读取语音")?
        .format)
}
pub fn archive(thread: &str, input: &Path) -> Option<PathBuf> {
    let name = input.file_name()?.to_str()?;
    if !name.starts_with("voice-")
        || !name.ends_with(".m4a")
        || input.metadata().ok()?.len() > 10 << 20
    {
        return None;
    }
    let r = reader(input).ok()?;
    let params = &r.default_track()?.codec_params;
    let time = params.time_base?.calc_time(params.n_frames?);
    let seconds = (time.seconds + u64::from(time.frac >= 0.5)).max(1);
    let name = format!("voice-{}-{seconds}.m4a", uuid::Uuid::new_v4().simple());
    let dest = path(thread, &name)?;
    std::fs::create_dir_all(dest.parent()?).ok()?;
    std::fs::copy(input, &dest).ok()?;
    Some(dest)
}
fn decode(path: &Path) -> Result<(Vec<f32>, u32)> {
    let mut reader = reader(path)?;
    let track = reader.default_track().ok_or("没有音轨")?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &Default::default())
        .map_err(|_| "无法解码语音")?;
    let mut samples = Vec::new();
    let mut rate = 0;
    while let Ok(packet) = reader.next_packet() {
        if packet.track_id() != id {
            continue;
        }
        let buf = decoder.decode(&packet).map_err(|_| "录音损坏")?;
        let spec = *buf.spec();
        rate = spec.rate;
        if !(8000..=96000).contains(&rate) || samples.len() > rate as usize * 126 {
            return Err("录音超出限制".into());
        }
        let mut out = SampleBuffer::<f32>::new(buf.capacity() as u64, spec);
        out.copy_interleaved_ref(buf);
        samples.extend(
            out.samples()
                .chunks(spec.channels.count())
                .map(|f| f.iter().sum::<f32>() / f.len() as f32),
        );
    }
    if samples.is_empty() {
        return Err("语音为空".into());
    }
    Ok((samples, rate))
}
static TRANSCRIBE: Mutex<()> = Mutex::new(());
pub fn transcript(path: &Path) -> Result<String> {
    let _guard = TRANSCRIBE.lock().map_err(|_| "语音识别不可用")?;
    let (samples, rate) = decode(path)?;
    crate::voice::recognize_clip(&samples, rate)
}
static PLAY: AtomicU64 = AtomicU64::new(0);
static CURRENT: Mutex<Option<PathBuf>> = Mutex::new(None);
static TEXT: LazyLock<Mutex<std::collections::HashMap<PathBuf, String>>> =
    LazyLock::new(Default::default);
fn stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
    d: &cpal::Device,
    c: cpal::StreamConfig,
    data: Vec<f32>,
    rate: u32,
    token: u64,
) -> Result<()> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let channels = c.channels as usize;
    let target = c.sample_rate as usize;
    let duration = Duration::from_secs_f64(data.len() as f64 / rate as f64);
    let mut pos = 0usize;
    let stream = d
        .build_output_stream(
            c,
            move |out: &mut [T], _| {
                for f in out.chunks_mut(channels) {
                    f.fill(T::from_sample(
                        data.get(pos / target).copied().unwrap_or(0.),
                    ));
                    pos += rate as usize;
                }
            },
            |e| eprintln!("voice playback: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    while PLAY.load(Ordering::Relaxed) == token
        && start.elapsed() < duration + Duration::from_millis(100)
    {
        std::thread::sleep(Duration::from_millis(20))
    }
    Ok(())
}
fn play(path: &Path, token: u64) -> Result<()> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let (data, rate) = decode(path)?;
    if PLAY.load(Ordering::Relaxed) != token {
        return Ok(());
    }
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("没有可用音频输出")?;
    let c = device.default_output_config().map_err(|e| e.to_string())?;
    match c.sample_format() {
        cpal::SampleFormat::F32 => stream::<f32>(&device, c.into(), data, rate, token),
        cpal::SampleFormat::I16 => stream::<i16>(&device, c.into(), data, rate, token),
        cpal::SampleFormat::U16 => stream::<u16>(&device, c.into(), data, rate, token),
        _ => Err("不支持的音频输出".into()),
    }
}
pub fn bubble(ui: &mut eframe::egui::Ui, path: &Path, secs: u64, p: &crate::theme::Palette) {
    use eframe::egui::*;
    let playing = CURRENT.lock().unwrap().as_deref() == Some(path);
    let (rect, res) = ui.allocate_exact_size(
        vec2(86. + secs.min(25) as f32 * 2., 42.),
        Sense::click_and_drag(),
    );
    let res = res.on_hover_cursor(CursorIcon::PointingHand);
    let draw = ui.painter();
    draw.rect_filled(rect, 10., p.bubble);
    let c = rect.left_center() + vec2(16., 0.);
    let phase = if playing {
        ui.ctx().request_repaint_after(Duration::from_millis(90));
        ui.input(|i| (i.time * 4.) as usize % 3)
    } else {
        2
    };
    draw.circle_filled(c, 1.7, p.text);
    for j in 0..=phase {
        let pts = (0..=12)
            .map(|k| c + Vec2::angled(-0.72 + k as f32 * 0.12) * (5. + j as f32 * 4.))
            .collect();
        draw.add(Shape::line(pts, Stroke::new(2., p.text)));
    }
    draw.text(
        rect.right_center() - vec2(15., 0.),
        Align2::RIGHT_CENTER,
        format!("{secs}″"),
        FontId::proportional(16.),
        p.text,
    );
    let key = res.id.with("long");
    if res.is_pointer_button_down_on() {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
        let now = ui.input(|i| i.time);
        let held = ui.ctx().data_mut(|d| {
            let v = d.get_temp_mut_or_insert_with(key, || now);
            if now - *v > 0.55 {
                *v = f64::INFINITY;
                true
            } else {
                false
            }
        });
        if held {
            start_text(path, ui.ctx())
        }
    } else {
        let held = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<f64>(key))
            .is_some_and(f64::is_infinite);
        if res.clicked() && !held {
            let token = PLAY.fetch_add(1, Ordering::Relaxed) + 1;
            *CURRENT.lock().unwrap() = if playing { None } else { Some(path.to_owned()) };
            if !playing {
                let path = path.to_owned();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    if let Err(e) = play(&path, token) {
                        TEXT.lock().unwrap().insert(path, e);
                    }
                    let mut current = CURRENT.lock().unwrap();
                    if PLAY.load(Ordering::Relaxed) == token {
                        *current = None
                    }
                    ctx.request_repaint();
                });
            }
        }
    }
    res.context_menu(|ui| {
        if ui.button("转文字").clicked() {
            start_text(path, ui.ctx());
            ui.close();
        }
    });
    if let Some(text) = TEXT.lock().unwrap().get(path).cloned() {
        ui.add(Label::new(text).wrap().selectable(true));
    }
}
fn start_text(path: &Path, ctx: &eframe::egui::Context) {
    let mut text = TEXT.lock().unwrap();
    if text.get(path).is_some_and(|v| v == "正在转文字…") {
        return;
    }
    text.insert(path.to_owned(), "正在转文字…".into());
    let path = path.to_owned();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = transcript(&path).unwrap_or_else(|e| e);
        TEXT.lock().unwrap().insert(path, result);
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clip_paths_are_scoped_to_the_conversation() {
        let name = "voice-0123456789abcdef0123456789abcdef-2.m4a";
        assert_ne!(path("a", name), path("b", name));
        assert!(path("a", "../../voice-1.m4a").is_none());
        assert!(path("a", &name.replace("-2.", "-999.")).is_none());
    }
    #[test]
    fn decode_voice_fixture() {
        let Some(file) = std::env::var_os("V9_VOICE_FIXTURE") else {
            return;
        };
        let p = archive("voice-fixture", Path::new(&file)).expect("archive");
        let (pcm, rate) = decode(&p).unwrap();
        assert!(pcm.len() > rate as usize);
        let text = transcript(&p).unwrap();
        assert!(!text.is_empty());
        std::fs::remove_file(&p).unwrap();
        let _ = std::fs::remove_dir(p.parent().unwrap());
    }
}
