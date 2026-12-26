//! Reduced copies of pictures that fit into a view.
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::jpeg::JpegEncoder, DynamicImage, ImageReader, Rgb, RgbImage};
use std::io::Cursor;

/// The usual file ending for a picture, from its first bytes.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, ..] => "bmp",
        _ => return None,
    })
}

/// Decodes a picture with bounds on its size and on the memory it takes.
fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(400 << 20);
    reader.limits(limits);
    reader.decode().ok()
}

/// A JPEG copy on white of at most `side` pixels, as an address the app can show.
pub fn small(bytes: &[u8], side: u32) -> Option<String> {
    let picture = decode(bytes)?;
    let copy = if picture.width().max(picture.height()) > side { picture.thumbnail(side, side) } else { picture }.to_rgba8();
    let mut flat = RgbImage::new(copy.width(), copy.height());
    for (to, from) in flat.pixels_mut().zip(copy.pixels()) {
        let [red, green, blue, alpha] = from.0.map(u32::from);
        let mix = |color: u32| u8::try_from((color * alpha + 255 * (255 - alpha)) / 255).unwrap_or(u8::MAX);
        *to = Rgb([mix(red), mix(green), mix(blue)]);
    }
    let mut out = vec![];
    JpegEncoder::new_with_quality(&mut out, 75).encode_image(&flat).ok()?;
    Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    #[test]
    fn copies_are_small_and_damage_gives_nothing() {
        let mut raw = Cursor::new(vec![]);
        RgbaImage::from_pixel(900, 300, Rgba([250, 0, 0, 255])).write_to(&mut raw, ImageFormat::Png).unwrap();
        let raw = raw.into_inner();
        let copy = |side| image::load_from_memory(&STANDARD.decode(small(&raw, side).unwrap().split_once(',').unwrap().1).unwrap()).unwrap().to_rgb8();
        assert_eq!(copy(300).dimensions(), (300, 100));
        assert_eq!(copy(2000).dimensions(), (900, 300));
        let [red, green, _] = copy(300).get_pixel(5, 5).0;
        assert!(red > 230 && green < 25);
        assert!(small(b"\x89PNG broken", 10).is_none() && small(b"", 10).is_none());
        assert_eq!((sniff(&raw), sniff(b"MZ"), sniff(b"")), (Some("png"), None, None));
    }
}
