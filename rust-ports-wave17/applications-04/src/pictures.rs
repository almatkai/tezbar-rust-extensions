//! Reduced copies of pictures that fit into a view.
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::jpeg::JpegEncoder, DynamicImage, ImageFormat, ImageReader};
use std::io::Cursor;

/// Decodes a picture with bounds on its size.
fn decode(bytes: &[u8], side: u32) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    Some(if picture.width().max(picture.height()) > side { picture.thumbnail(side, side) } else { picture })
}

/// A small picture that may be transparent.
pub fn icon(bytes: &[u8]) -> Option<String> {
    let mut out = Cursor::new(vec![]);
    DynamicImage::ImageRgba8(decode(bytes, 64)?.to_rgba8()).write_to(&mut out, ImageFormat::Png).ok()?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(out.into_inner())))
}

/// A photo of at most `side` pixels.
pub fn photo(bytes: &[u8], side: u32) -> Option<String> {
    let mut out = vec![];
    JpegEncoder::new_with_quality(&mut out, 72).encode_image(&decode(bytes, side)?.to_rgb8()).ok()?;
    Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_small_and_damage_gives_nothing() {
        let mut raw = Cursor::new(vec![]);
        image::RgbaImage::from_pixel(900, 300, image::Rgba([10, 200, 30, 255])).write_to(&mut raw, ImageFormat::Png).unwrap();
        let raw = raw.into_inner();
        let size = |uri: &str| {
            let bytes = STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
            let copy = image::load_from_memory(&bytes).unwrap();
            (copy.width(), copy.height())
        };
        assert_eq!(size(&icon(&raw).unwrap()), (64, 21));
        assert_eq!(size(&photo(&raw, 300).unwrap()), (300, 100));
        assert_eq!(size(&photo(&raw, 2000).unwrap()), (900, 300));
        assert!(icon(b"\x89PNG broken").is_none() && photo(b"", 10).is_none());
    }
}
