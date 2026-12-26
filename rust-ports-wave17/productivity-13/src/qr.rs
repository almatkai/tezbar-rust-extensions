//! QR codes, made on this computer.
use base64::{engine::general_purpose::STANDARD, Engine};
use qrcodegen::{QrCode, QrCodeEcc};

/// White modules around the code, as the standard asks.
const QUIET: usize = 4;
/// About how wide the picture is, in pixels.
const SIDE: usize = 330;

pub fn png(text: &str) -> Result<Vec<u8>, String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium)
        .or_else(|_| QrCode::encode_text(text, QrCodeEcc::Low))
        .map_err(|_| "This address is too long for a QR code")?;
    let size = usize::try_from(code.size()).unwrap_or_default();
    let modules = size + 2 * QUIET;
    // Below two pixels per module a camera can no longer read the code from a screen.
    let scale = (SIDE / modules).max(2);
    let side = modules * scale;
    let place = |pixel: usize| i32::try_from(pixel / scale).unwrap_or_default() - i32::try_from(QUIET).unwrap_or_default();
    let mut pixels = Vec::with_capacity(side * side);
    for y in 0..side {
        pixels.extend((0..side).map(|x| if code.get_module(place(x), place(y)) { 0u8 } else { 255 }));
    }
    let failed = "The QR code could not be drawn";
    let width = u32::try_from(side).map_err(|_| failed)?;
    let mut out = vec![];
    let mut encoder = png::Encoder::new(&mut out, width, width);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|_| failed)?;
    writer.write_image_data(&pixels).map_err(|_| failed)?;
    writer.finish().map_err(|_| failed)?;
    Ok(out)
}

pub fn markdown(text: &str) -> Result<String, String> {
    Ok(format!("![QR code](data:image/png;base64,{})", STANDARD.encode(png(text)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_pictures_and_long_texts_are_refused() {
        assert!(png("https://пример.рф/👋").unwrap().starts_with(b"\x89PNG"));
        assert!(markdown("a").unwrap().starts_with("![QR code](data:image/png;base64,iVBOR"));
        assert!(png(&"a".repeat(2900)).is_ok() && png(&"a".repeat(3000)).unwrap_err().contains("too long"));
    }
}
