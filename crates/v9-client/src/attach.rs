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
    fn encodes_png_and_scales_down_large_images() {
        let small = egui::ColorImage::filled([4, 2], egui::Color32::from_rgb(10, 20, 30));
        let e = encode(&small).unwrap();
        assert_eq!(e.image.mime_type, "image/png");
        assert_eq!(e.size, [4, 2]);
        let bytes = STANDARD.decode(&e.image.data).unwrap();
        assert_eq!(&bytes[1..4], b"PNG");

        let big = egui::ColorImage::filled([4000, 1000], egui::Color32::WHITE);
        assert_eq!(encode(&big).unwrap().size, [2000, 500]);
    }
}
