//! Turning image bytes into the bridge's `image` field.
//!
//! The bridge accepts one image per request,
//! `{"mime_type": ..., "data_base64": ..., "filename": ...}`, capped at
//! 2 MiB of decoded bytes (verified against the live bridge). Anything
//! already a JPEG or PNG under the cap goes through untouched; everything
//! else (oversized, gif, webp, a raw screenshot) is decoded and
//! re-encoded as JPEG, stepping quality down and then scaling until it
//! fits. Re-encoded images are also capped at 1920 px wide: a full
//! virtual-screen grab of two 4K monitors is illegible mush at any
//! quality that fits, and Muse reads the picture, not the pixels.

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat, RgbImage};
use serde_json::{json, Value};
use std::io::Cursor;

/// The bridge's hard cap on decoded image bytes.
pub const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;

/// Widest a re-encoded image may be; see the module docs.
const MAX_WIDTH: u32 = 1920;

/// One image ready for the bridge request line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeImage {
    pub mime_type: String,
    pub data_base64: String,
    pub filename: String,
}

impl BridgeImage {
    pub fn to_json(&self) -> Value {
        json!({
            "mime_type": self.mime_type,
            "data_base64": self.data_base64,
            "filename": self.filename,
        })
    }
}

/// Decode base64 from an ACP image block. Whitespace is stripped first:
/// some clients wrap long payloads, and the standard engine rejects it.
pub fn decode_base64(data: &str) -> Option<Vec<u8>> {
    let cleaned: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .ok()
}

fn encode_base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The mime type the bytes actually are, by magic number. The declared
/// type from a client is a hint at best; passthrough decisions (and the
/// mime we tell the bridge) should follow the bytes.
fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Bmp => Some("image/bmp"),
        _ => None,
    }
}

/// Prepare raw image bytes for the bridge. `filename` is what Muse sees
/// the attachment called; its extension is rewritten to match whatever
/// format actually goes out. `None` when the bytes do not decode as an
/// image at all — the caller says so in text instead of sending junk.
pub fn prepare_image(bytes: &[u8], filename: &str) -> Option<BridgeImage> {
    let mime = sniff_mime(bytes)?;
    if bytes.len() <= MAX_IMAGE_BYTES && matches!(mime, "image/jpeg" | "image/png") {
        return Some(BridgeImage {
            mime_type: mime.to_string(),
            data_base64: encode_base64(bytes),
            filename: with_extension(filename, if mime == "image/png" { "png" } else { "jpg" }),
        });
    }
    let decoded = image::load_from_memory(bytes).ok()?;
    let jpeg = compress_jpeg(decoded)?;
    Some(BridgeImage {
        mime_type: "image/jpeg".to_string(),
        data_base64: encode_base64(&jpeg),
        filename: with_extension(filename, "jpg"),
    })
}

/// A screenshot's raw RGB rows, compressed the same way. Screenshots are
/// always re-encoded: a virtual-screen bitmap is never under the cap.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn prepare_rgb(width: u32, height: u32, rgb: Vec<u8>, filename: &str) -> Option<BridgeImage> {
    let buffer = RgbImage::from_raw(width, height, rgb)?;
    let jpeg = compress_jpeg(DynamicImage::ImageRgb8(buffer))?;
    Some(BridgeImage {
        mime_type: "image/jpeg".to_string(),
        data_base64: encode_base64(&jpeg),
        filename: with_extension(filename, "jpg"),
    })
}

fn with_extension(filename: &str, extension: &str) -> String {
    let stem = filename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .filter(|stem| !stem.is_empty())
        .unwrap_or(filename);
    format!("{stem}.{extension}")
}

/// JPEG bytes at or under the cap: quality ladder first, then 0.7x
/// scale steps, alternating until it fits or the picture is a thumbnail
/// (at which point the lowest quality always fits and the loop ends).
pub fn compress_jpeg(image: DynamicImage) -> Option<Vec<u8>> {
    let mut current = cap_width(image);
    loop {
        for quality in [85u8, 75, 65, 55, 45, 35] {
            let bytes = encode_jpeg(&current, quality)?;
            if bytes.len() <= MAX_IMAGE_BYTES {
                return Some(bytes);
            }
        }
        let (width, height) = (current.width(), current.height());
        if width <= 320 {
            // Even q35 at thumbnail size is over the cap only for pure
            // noise; return it anyway rather than dropping the image —
            // the bridge's error beats silence about what happened.
            return encode_jpeg(&current, 35);
        }
        current = current.resize(
            (width as f32 * 0.7) as u32,
            (height as f32 * 0.7) as u32,
            image::imageops::FilterType::Triangle,
        );
    }
}

fn cap_width(image: DynamicImage) -> DynamicImage {
    if image.width() <= MAX_WIDTH {
        return image;
    }
    let height = (image.height() as u64 * MAX_WIDTH as u64 / image.width() as u64).max(1) as u32;
    image.resize(MAX_WIDTH, height, image::imageops::FilterType::Triangle)
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Option<Vec<u8>> {
    let rgb = image.to_rgb8();
    let mut out = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&rgb)
        .ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic noise: the worst case for JPEG size, so a pass here
    /// is a pass for real screenshots too.
    fn noise_image(width: u32, height: u32) -> DynamicImage {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8
        };
        let raw: Vec<u8> = (0..width * height * 3).map(|_| next()).collect();
        DynamicImage::ImageRgb8(RgbImage::from_raw(width, height, raw).unwrap())
    }

    #[test]
    fn a_huge_noisy_image_compresses_under_the_cap() {
        let jpeg = compress_jpeg(noise_image(3840, 2160)).unwrap();
        assert!(jpeg.len() <= MAX_IMAGE_BYTES, "got {} bytes", jpeg.len());
        assert_eq!(sniff_mime(&jpeg), Some("image/jpeg"));
    }

    #[test]
    fn a_small_jpeg_passes_through_untouched() {
        let original = encode_jpeg(&noise_image(64, 64), 80).unwrap();
        let prepared = prepare_image(&original, "photo.jpeg").unwrap();
        assert_eq!(prepared.mime_type, "image/jpeg");
        assert_eq!(prepared.filename, "photo.jpg");
        assert_eq!(decode_base64(&prepared.data_base64).unwrap(), original);
    }

    #[test]
    fn an_oversized_png_is_reencoded_as_jpeg() {
        let mut png = Cursor::new(Vec::new());
        noise_image(1600, 1200)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        assert!(png.len() > MAX_IMAGE_BYTES, "fixture must start oversized");
        let prepared = prepare_image(&png, "big.png").unwrap();
        assert_eq!(prepared.mime_type, "image/jpeg");
        assert_eq!(prepared.filename, "big.jpg");
        assert!(decode_base64(&prepared.data_base64).unwrap().len() <= MAX_IMAGE_BYTES);
    }

    #[test]
    fn non_image_bytes_are_refused() {
        assert!(prepare_image(b"just some text", "note.txt").is_none());
        assert!(prepare_image(&[], "empty.png").is_none());
    }

    #[test]
    fn base64_tolerates_wrapping_whitespace() {
        let bytes = decode_base64("aGVs\nbG8g\r\n d29ybGQ=").unwrap();
        assert_eq!(bytes, b"hello world");
        assert!(decode_base64("not!base64").is_none());
    }

    #[test]
    fn rgb_rows_become_a_bridge_image() {
        let prepared = prepare_rgb(2, 2, vec![255; 12], "screen").unwrap();
        assert_eq!(prepared.filename, "screen.jpg");
        assert_eq!(prepared.mime_type, "image/jpeg");
        assert!(prepare_rgb(2, 2, vec![255; 5], "screen").is_none());
    }
}
