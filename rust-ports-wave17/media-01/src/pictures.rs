//! Reading pictures and writing them in another format.
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::jpeg::JpegEncoder, DynamicImage, ImageFormat, ImageReader, Rgb, RgbImage};
use std::io::Cursor;

/// Decodes a picture with bounds on its size.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    const DAMAGED: &str = "This picture is damaged or its format is not supported";
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| DAMAGED)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    reader.decode().map_err(|_| DAMAGED.into())
}

/// A JPEG has no transparency, so the picture is laid on `background`.
pub fn jpeg(image: &DynamicImage, background: [u8; 3], quality: u8) -> Result<Vec<u8>, String> {
    let source = image.to_rgba8();
    let mut flat = RgbImage::new(source.width(), source.height());
    for (to, from) in flat.pixels_mut().zip(source.pixels()) {
        let [red, green, blue, alpha] = from.0;
        let mix = |over: u8, under: u8| {
            let sum = u32::from(over) * u32::from(alpha) + u32::from(under) * (255 - u32::from(alpha));
            u8::try_from((sum + 127) / 255).unwrap_or(u8::MAX)
        };
        *to = Rgb([mix(red, background[0]), mix(green, background[1]), mix(blue, background[2])]);
    }
    let mut out = vec![];
    JpegEncoder::new_with_quality(&mut out, quality).encode_image(&flat).map_err(|_| "Could not prepare the picture")?;
    Ok(out)
}

pub fn webp(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(vec![]);
    DynamicImage::ImageRgba8(image.to_rgba8()).write_to(&mut out, ImageFormat::WebP).map_err(|_| "Could not prepare the picture")?;
    Ok(out.into_inner())
}

/// A reduced copy that fits into a view.
pub fn preview(bytes: &[u8], side: u32) -> Result<String, String> {
    let small = decode(bytes)?.thumbnail(side, side);
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg(&small, [255; 3], 78)?)))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::shared::sniff;
    use image::{Rgba, RgbaImage};

    pub fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(vec![]);
        RgbaImage::from_pixel(width, height, Rgba(color)).write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn conversions_give_the_real_format() {
        let image = decode(&png(16, 16, [255, 0, 0, 128])).unwrap();
        let webp = webp(&image).unwrap();
        assert_eq!(sniff(&webp), Some("webp"));
        assert_eq!(decode(&webp).unwrap().to_rgba8().get_pixel(3, 3).0, [255, 0, 0, 128]);
        let jpeg = jpeg(&image, [0, 0, 255], 95).unwrap();
        assert_eq!(sniff(&jpeg), Some("jpg"));
        let [red, green, blue] = decode(&jpeg).unwrap().to_rgb8().get_pixel(8, 8).0;
        assert!(red.abs_diff(128) < 8 && green < 8 && blue.abs_diff(127) < 8, "{red} {green} {blue}");
    }

    #[test]
    fn previews_are_small_and_damage_is_reported() {
        assert!(preview(&png(900, 900, [1, 2, 3, 255]), 200).unwrap().starts_with("data:image/jpeg;base64,"));
        assert!(decode(b"\x89PNG broken").is_err() && preview(b"", 10).is_err());
    }
}
