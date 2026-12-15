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

/// The longest side of the copy kept in the conversation record.
const THUMB_SIDE: u32 = 720;

/// A small JPEG (base64) of a sent image, kept in the thread so it can be shown again later.
pub fn thumbnail(img: &acp::Image) -> Option<String> {
    let bytes = STANDARD.decode(&img.data).ok()?;
    let mut rgb = image::load_from_memory(&bytes).ok()?.to_rgb8();
    let (w, h) = rgb.dimensions();
    let long = w.max(h);
    if long > THUMB_SIDE {
        let (nw, nh) = ((w * THUMB_SIDE / long).max(1), (h * THUMB_SIDE / long).max(1));
        rgb = imageops::resize(&rgb, nw, nh, imageops::FilterType::Triangle);
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82).encode_image(&rgb).ok()?;
    Some(STANDARD.encode(out))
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
    if longest > MAX_SIDE {
        let (nw, nh) = ((w as u32 * MAX_SIDE / longest).max(1), (h as u32 * MAX_SIDE / longest).max(1));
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
    fn thumbnail_is_a_small_jpeg_that_decodes_again() {
        let big = egui::ColorImage::filled([3000, 1500], egui::Color32::from_rgb(200, 50, 50));
        let t = thumbnail(&encode(&big).unwrap().image).unwrap();
        let img = decode_bytes(&STANDARD.decode(t).unwrap()).unwrap();
        assert_eq!(img.size, [720, 360]);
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
