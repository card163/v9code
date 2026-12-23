//! Images pasted into the composer: turned into a PNG that fits what agents accept.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use eframe::egui;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{imageops, ImageEncoder, RgbaImage};
use v9_core::acp;

/// The longest side an attached image keeps; larger ones are scaled down (agents resize them anyway).
const MAX_SIDE: u32 = 2000;

/// What the preview needs next to the encoded image.
pub struct Encoded {
    pub image: acp::Image,
    /// Pixel size of the encoded (possibly scaled) image.
    pub size: [usize; 2],
}

/// The largest side a texture may have (GPUs commonly stop at 8192).
pub const MAX_TEXTURE_SIDE: usize = 8192;

/// The picture itself when it fits in a texture, else scaled down to fit.
pub fn fit_texture(img: egui::ColorImage) -> egui::ColorImage {
    let [w, h] = img.size;
    let long = w.max(h);
    if long <= MAX_TEXTURE_SIDE || w == 0 || h == 0 {
        return img;
    }
    let mut raw = Vec::with_capacity(w * h * 4);
    for px in &img.pixels {
        raw.extend_from_slice(&px.to_srgba_unmultiplied());
    }
    let Some(rgba) = RgbaImage::from_raw(w as u32, h as u32, raw) else { return img };
    let (nw, nh) = ((w * MAX_TEXTURE_SIDE / long).max(1) as u32, (h * MAX_TEXTURE_SIDE / long).max(1) as u32);
    let small = imageops::resize(&rgba, nw, nh, imageops::FilterType::Triangle);
    egui::ColorImage::from_rgba_unmultiplied([nw as usize, nh as usize], small.as_raw())
}

/// A picture being prepared off the UI thread: decoded, scaled, encoded and given a small preview.
pub struct Ready {
    pub image: acp::Image,
    /// A small copy to show in the box.
    pub preview: egui::ColorImage,
    /// Pixel size of the original (for the shape of the preview).
    pub size: [usize; 2],
    /// The picture at its original size (base64 PNG), kept in the conversation record.
    pub original: String,
}

/// The outcome of the work (once there is one) and the signal that wakes whoever waits for it.
type Outcome = (std::sync::Mutex<Option<Result<Ready, String>>>, std::sync::Condvar);

pub struct Pending(std::sync::Arc<Outcome>);

impl Pending {
    /// Runs `work` on its own thread; the UI polls `peek` and carries on meanwhile.
    pub fn spawn(work: impl FnOnce() -> Result<Ready, String> + Send + 'static) -> Pending {
        let cell = std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let theirs = cell.clone();
        std::thread::spawn(move || {
            let out = work();
            *theirs.0.lock().unwrap() = Some(out);
            theirs.1.notify_all();
        });
        Pending(cell)
    }

    /// Already done (for pictures that come back from the thread record).
    pub fn done(r: Ready) -> Pending {
        Pending(std::sync::Arc::new((std::sync::Mutex::new(Some(Ok(r))), std::sync::Condvar::new())))
    }

    /// `Some` once finished: the picture, or why it failed.
    pub fn peek<T>(&self, f: impl FnOnce(&Result<Ready, String>) -> T) -> Option<T> {
        self.0 .0.lock().unwrap().as_ref().map(f)
    }

    /// The picture at its original size (base64), waiting for the thread like `wait`.
    pub fn wait_original(&self) -> Option<String> {
        let mut g = self.0 .0.lock().unwrap();
        while g.is_none() {
            g = self.0 .1.wait(g).unwrap();
        }
        g.as_ref().unwrap().as_ref().ok().map(|r| r.original.clone())
    }

    /// The encoded picture, waiting for the thread if it is still at it (sending needs it).
    pub fn wait(&self) -> Result<acp::Image, String> {
        let mut g = self.0 .0.lock().unwrap();
        while g.is_none() {
            g = self.0 .1.wait(g).unwrap();
        }
        g.as_ref().unwrap().as_ref().map(|r| r.image.clone()).map_err(Clone::clone)
    }
}

/// Prepares a picture for sending and showing (pixels already in hand).
pub fn prepare(img: &egui::ColorImage) -> Result<Ready, String> {
    let e = encode(img)?;
    // the preview: at most 160px on the long side
    let [w, h] = img.size;
    let long = w.max(h).max(1);
    let preview = if long > 160 {
        let mut raw = Vec::with_capacity(w * h * 4);
        for px in &img.pixels {
            raw.extend_from_slice(&px.to_srgba_unmultiplied());
        }
        let small = imageops::thumbnail(&RgbaImage::from_raw(w as u32, h as u32, raw).ok_or("bad image size")?, (w * 160 / long).max(1) as u32, (h * 160 / long).max(1) as u32);
        egui::ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], small.as_raw())
    } else {
        img.clone()
    };
    let original = if e.size == [w, h] { e.image.data.clone() } else { encode_within(img, u32::MAX)?.image.data };
    Ok(Ready { image: e.image, preview, size: [w, h], original })
}

/// The largest file taken from a drop.
const MAX_FILE: u64 = 30 << 20;

/// Reads an image file (PNG, JPEG, GIF, WebP, BMP; an animation gives its first frame) into pixels.
pub fn decode_bytes(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    let img = image::load_from_memory(bytes).map_err(|_| "not a picture this app can read".to_string())?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

pub fn decode_file(path: &std::path::Path) -> Result<egui::ColorImage, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let meta = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name}: not a file"));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{name}: larger than {} MB", MAX_FILE >> 20));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    decode_bytes(&bytes).map_err(|e| format!("{name}: {e}"))
}

/// Encodes a clipboard image (egui's premultiplied pixels) as a base64 PNG.
pub fn encode(img: &egui::ColorImage) -> Result<Encoded, String> {
    encode_within(img, MAX_SIDE)
}

/// Like `encode`, scaling down only when the long side exceeds `max_side`.
fn encode_within(img: &egui::ColorImage, max_side: u32) -> Result<Encoded, String> {
    let [w, h] = img.size;
    if w == 0 || h == 0 {
        return Err("empty image".into());
    }
    let mut raw = Vec::with_capacity(w * h * 4);
    for px in &img.pixels {
        raw.extend_from_slice(&px.to_srgba_unmultiplied());
    }
    let mut rgba = RgbaImage::from_raw(w as u32, h as u32, raw).ok_or("bad image size")?;
    let longest = w.max(h) as u32;
    if longest > max_side {
        let (nw, nh) = ((w as u32 * max_side / longest).max(1), (h as u32 * max_side / longest).max(1));
        rgba = imageops::resize(&rgba, nw, nh, imageops::FilterType::Triangle);
    }
    let (w, h) = rgba.dimensions();
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(rgba.as_raw(), w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(Encoded { image: acp::Image { mime_type: "image/png".into(), data: STANDARD.encode(&png) }, size: [w as usize, h as usize] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_prepared_on_its_own_thread() {
        let img = std::sync::Arc::new(egui::ColorImage::filled([800, 400], egui::Color32::from_rgb(1, 2, 3)));
        let pending = Pending::spawn(move || prepare(&img));
        let sent = pending.wait().unwrap();
        assert_eq!(sent.mime_type, "image/png");
        let preview = pending.peek(|r| r.as_ref().unwrap().preview.size).unwrap();
        assert_eq!(preview, [160, 80]);
    }

    #[test]
    fn the_history_copy_keeps_the_original_size() {
        let big = std::sync::Arc::new(egui::ColorImage::filled([3000, 1500], egui::Color32::from_rgb(200, 50, 50)));
        let pending = Pending::spawn(move || prepare(&big));
        assert_eq!(decode_bytes(&STANDARD.decode(pending.wait_original().unwrap()).unwrap()).unwrap().size, [3000, 1500]);
        assert_eq!(decode_bytes(&STANDARD.decode(pending.wait().unwrap().data).unwrap()).unwrap().size, [2000, 1000]);
    }

    #[test]
    fn a_huge_picture_is_scaled_to_fit_a_texture() {
        let img = egui::ColorImage::filled([10000, 2000], egui::Color32::from_rgb(1, 2, 3));
        assert_eq!(fit_texture(img).size, [8192, 1638]);
        assert_eq!(fit_texture(egui::ColorImage::filled([800, 600], egui::Color32::WHITE)).size, [800, 600]);
    }

    #[test]
    fn encodes_png_and_scales_down_large_images() {
        let small = egui::ColorImage::filled([4, 2], egui::Color32::from_rgb(10, 20, 30));
        let e = encode(&small).unwrap();
        assert_eq!(e.image.mime_type, "image/png");
        assert_eq!(e.size, [4, 2]);
        let bytes = STANDARD.decode(&e.image.data).unwrap();
        assert_eq!(&bytes[1..4], b"PNG");

        // a file round-trips: what encode wrote can be dropped back in
        let back = decode_bytes(&bytes).unwrap();
        assert_eq!(back.size, [4, 2]);
        assert!(decode_bytes(b"plain text").is_err());

        // dropped files: a real picture, a text file, a missing file and a folder
        let dir = std::env::temp_dir().join(format!("v9-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pic.png"), &bytes).unwrap();
        std::fs::write(dir.join("notes.txt"), "hello").unwrap();
        assert_eq!(decode_file(&dir.join("pic.png")).unwrap().size, [4, 2]);
        assert!(decode_file(&dir.join("notes.txt")).unwrap_err().starts_with("notes.txt:"));
        assert!(decode_file(&dir.join("missing.png")).is_err());
        assert!(decode_file(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);

        let big = egui::ColorImage::filled([4000, 1000], egui::Color32::WHITE);
        assert_eq!(encode(&big).unwrap().size, [2000, 500]);
    }
}
