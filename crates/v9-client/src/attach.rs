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
    let (mime_type, bytes) = pack(&rgba)?;
    Ok(Encoded { image: acp::Image { mime_type: mime_type.into(), data: STANDARD.encode(&bytes) }, size: [w as usize, h as usize] })
}

/// PNG 超过这个大小、又没有透明部分时，试一试 JPEG。
const TRY_JPEG_OVER: usize = 400 * 1024;

/// 把像素编成尽量小的一张图，返回 MIME 类型和字节。图片要经海外链路上传，越小越不容易超时：
/// - 黑白、灰度的图（扫描页）存成单通道 PNG，只有彩色 PNG 的三分之一不到；
/// - 没有透明部分的彩色图去掉透明通道；
/// - PNG 仍然很大（照片、渐变）且没有透明部分时，改用 JPEG，取小的那个。
fn pack(rgba: &RgbaImage) -> Result<(&'static str, Vec<u8>), String> {
    use image::{codecs::jpeg::JpegEncoder, ExtendedColorType};
    let (w, h) = rgba.dimensions();
    let opaque = rgba.pixels().all(|p| p.0[3] == 255);
    let gray = opaque && rgba.pixels().all(|p| p.0[0] == p.0[1] && p.0[1] == p.0[2]);
    // 实际编码的像素：灰度一个通道、不透明的彩色三个通道、其余四个通道
    let (data, color): (Vec<u8>, ExtendedColorType) = if gray {
        (rgba.pixels().map(|p| p.0[0]).collect(), ExtendedColorType::L8)
    } else if opaque {
        (rgba.pixels().flat_map(|p| [p.0[0], p.0[1], p.0[2]]).collect(), ExtendedColorType::Rgb8)
    } else {
        (rgba.as_raw().clone(), ExtendedColorType::Rgba8)
    };
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Default, FilterType::Adaptive)
        .write_image(&data, w, h, color)
        .map_err(|e| e.to_string())?;
    if opaque && png.len() > TRY_JPEG_OVER {
        let mut jpeg = Vec::new();
        if JpegEncoder::new_with_quality(&mut jpeg, 85).write_image(&data, w, h, color).is_ok() && jpeg.len() < png.len() * 7 / 10 {
            return Ok(("image/jpeg", jpeg));
        }
    }
    Ok(("image/png", png))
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
    fn a_black_and_white_scan_is_sent_as_a_small_grey_png() {
        // a page of text-like stripes in black on white, the kind a scanner makes
        let mut page = egui::ColorImage::filled([1280, 1750], egui::Color32::WHITE);
        for y in (40..1700).step_by(14) {
            for x in 60..1220 {
                if (x / 7 + y / 14) % 3 != 0 {
                    page.pixels[y * 1280 + x] = egui::Color32::BLACK;
                }
            }
        }
        let e = encode(&page).unwrap();
        assert_eq!(e.image.mime_type, "image/png");
        let bytes = STANDARD.decode(&e.image.data).unwrap();
        // what it was before: an RGBA PNG at the fastest compression
        let mut old = Vec::new();
        let rgba = RgbaImage::from_raw(1280, 1750, page.pixels.iter().flat_map(|p| p.to_srgba_unmultiplied()).collect()).unwrap();
        PngEncoder::new_with_quality(&mut old, CompressionType::Fast, FilterType::Adaptive).write_image(rgba.as_raw(), 1280, 1750, image::ExtendedColorType::Rgba8).unwrap();
        assert!(bytes.len() * 3 < old.len(), "{} bytes now, {} before", bytes.len(), old.len());
        // the same pixels come back
        let back = decode_bytes(&bytes).unwrap();
        assert_eq!(back.size, [1280, 1750]);
        assert!(back.pixels.iter().zip(&page.pixels).all(|(a, b)| a == b));
    }

    #[test]
    fn a_large_photo_without_transparency_goes_as_jpeg_and_a_transparent_picture_stays_png() {
        // smooth colour with a little noise: PNG cannot shrink it, JPEG can
        let mut seed = 1u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 24) % 9) as f32 - 4.0
        };
        let mut photo = egui::ColorImage::filled([1200, 1200], egui::Color32::WHITE);
        for y in 0..1200 {
            for x in 0..1200 {
                let (fx, fy) = (x as f32 / 90.0, y as f32 / 70.0);
                let mut c = |k: f32| (128.0 + 100.0 * (fx * k).sin() * (fy + k).cos() + noise()).clamp(0.0, 255.0) as u8;
                photo.pixels[y * 1200 + x] = egui::Color32::from_rgb(c(1.0), c(1.7), c(2.3));
            }
        }
        let e = encode(&photo).unwrap();
        assert_eq!(e.image.mime_type, "image/jpeg");
        assert_eq!(decode_bytes(&STANDARD.decode(&e.image.data).unwrap()).unwrap().size, [1200, 1200]);
        // a see-through picture keeps its transparency, so it stays a PNG
        for p in photo.pixels.iter_mut().take(600) {
            *p = egui::Color32::TRANSPARENT;
        }
        let e = encode(&photo).unwrap();
        assert_eq!(e.image.mime_type, "image/png");
        assert_eq!(decode_bytes(&STANDARD.decode(&e.image.data).unwrap()).unwrap().pixels[0].a(), 0);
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
