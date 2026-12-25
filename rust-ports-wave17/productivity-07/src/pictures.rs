//! Pictures from the network and from the user: fetched with a limit, made small for a view, copied
//! as pictures, and drawn as QR codes.
use crate::{files, kit::{self, Fault}};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{DynamicImage, GrayImage, ImageFormat, ImageReader, Limits, Luma};
use serde_json::json;
use std::io::{Cursor, Write};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::Request;

/// The largest picture that is fetched.
pub const LARGEST: usize = 40_000_000;

/// A picture with its file ending. `service` starts the sentence when it is refused.
pub async fn fetch(url: &str, service: &str) -> Result<(Vec<u8>, &'static str), Fault> {
    let reply = kit::read(|| Request::get(url).follow().limit(LARGEST).timeout(30)).await?;
    if let Some(fault) = kit::refusal(reply.status, service) {
        return Err(fault);
    }
    let (_, ending) = files::picture(&reply.body).ok_or_else(|| format!("{service} sent something that is not a picture"))?;
    Ok((reply.body, ending))
}

/// Opens a picture without letting a small file claim a huge canvas.
pub fn open(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(400_000_000);
    reader.limits(limits);
    reader.decode().ok()
}

pub fn encode(picture: &DynamicImage, format: ImageFormat) -> Option<Vec<u8>> {
    let mut out = Cursor::new(vec![]);
    picture.write_to(&mut out, format).ok()?;
    Some(out.into_inner())
}

/// A copy with sides of at most `side` pixels that fits into a view, as a `data:` address.
pub async fn preview(bytes: Vec<u8>, side: u32) -> Option<String> {
    let work = move || {
        let small = open(&bytes)?;
        let small = if small.width().max(small.height()) > side { small.thumbnail(side, side) } else { small };
        // Only PNG keeps what is see-through.
        let (format, mime) = if small.color().has_alpha() { (ImageFormat::Png, "png") } else { (ImageFormat::Jpeg, "jpeg") };
        let small = if format == ImageFormat::Jpeg { DynamicImage::ImageRgb8(small.to_rgb8()) } else { DynamicImage::ImageRgba8(small.to_rgba8()) };
        Some(format!("data:image/{mime};base64,{}", STANDARD.encode(encode(&small, format)?)))
    };
    kit::blocking(work).await.ok()?
}

/// Copies the picture itself, not its address.
pub async fn copy(ctx: &ExtensionContext, bytes: Vec<u8>) -> Result<(), Fault> {
    let folder = ctx.paths.temp_dir.clone();
    let write = move || {
        let png = open(&bytes).and_then(|picture| encode(&picture, ImageFormat::Png)).ok_or("This picture cannot be read")?;
        let failed = |_| "The picture could not be saved";
        let mut file = tempfile::Builder::new().prefix("picture-").suffix(".png").tempfile_in(folder).map_err(failed)?;
        file.write_all(&png).and_then(|()| file.flush()).map_err(failed)?;
        Ok::<_, &str>(file.into_temp_path())
    };
    let file = kit::blocking(write).await??;
    // The app reads the file before it answers, so it can go afterwards.
    kit::effect(ctx, "host.clipboard.writeImage", json!({"path": file.to_string_lossy()}), "Tezbar could not copy the picture").await?;
    Ok(())
}

/// A QR code about 260 pixels wide, with the empty border that the standard asks for.
pub fn qr(address: &str) -> Option<String> {
    const BORDER: u32 = 4;
    let code = qrcodegen::QrCode::encode_text(address, qrcodegen::QrCodeEcc::Medium).ok()?;
    let modules = u32::try_from(code.size()).ok()? + 2 * BORDER;
    let scale = (260 / modules).max(2);
    let place = |pixel: u32| i32::try_from(pixel / scale).unwrap_or_default() - 4;
    let drawn = GrayImage::from_fn(modules * scale, modules * scale, |x, y| Luma([if code.get_module(place(x), place(y)) { 0 } else { 255 }]));
    let png = encode(&DynamicImage::ImageLuma8(drawn), ImageFormat::Png)?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn png(width: u32, height: u32) -> Vec<u8> {
        encode(&DynamicImage::new_rgba8(width, height), ImageFormat::Png).unwrap()
    }

    #[tokio::test]
    async fn previews_are_small_and_keep_transparency() {
        let small = preview(png(900, 300), 300).await.unwrap();
        let data = STANDARD.decode(small.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
        let picture = open(&data).unwrap();
        assert_eq!((picture.width(), picture.height()), (300, 100));
        let solid = encode(&DynamicImage::new_rgb8(20, 10), ImageFormat::Png).unwrap();
        assert!(preview(solid, 300).await.unwrap().starts_with("data:image/jpeg;base64,"));
        assert!(preview(b"<html>".to_vec(), 300).await.is_none() && preview(vec![], 300).await.is_none());
    }

    #[test]
    fn a_code_has_its_border() {
        let code = qr("http://192.0.2.7:51234/").unwrap();
        let picture = open(&STANDARD.decode(code.strip_prefix("data:image/png;base64,").unwrap()).unwrap()).unwrap().to_luma8();
        assert!(picture.width() >= 200 && picture.width() == picture.height());
        assert_eq!((picture.get_pixel(3, 3).0, picture.pixels().any(|p| p.0 == [0])), ([255], true));
    }
}
