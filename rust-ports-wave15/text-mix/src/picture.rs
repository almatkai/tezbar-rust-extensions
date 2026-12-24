//! Small pictures drawn pixel by pixel: barcodes, QR codes and text in cells.
use crate::barcode::Barcode;
use base64::{engine::general_purpose::STANDARD, Engine};
use qrcodegen::{QrCode, QrCodeEcc};

/// Index into the palette of every picture.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Ink {
    White,
    Black,
    Cell,
    Line,
    Capital,
    Digit,
    Symbol,
}

const PALETTE: [[u8; 3]; 7] = [
    [255, 255, 255],
    [0, 0, 0],
    [244, 244, 246],
    [214, 214, 220],
    [150, 84, 40],
    [214, 92, 0],
    [0, 98, 214],
];

const GLYPH_WIDTH: usize = 5;
const GLYPH_HEIGHT: usize = 7;

/// Printable ASCII from the space on. Five columns per character, the lowest bit on top.
const FONT: [[u8; GLYPH_WIDTH]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00], [0x00, 0x00, 0x5f, 0x00, 0x00], [0x00, 0x07, 0x00, 0x07, 0x00],
    [0x14, 0x7f, 0x14, 0x7f, 0x14], [0x24, 0x2a, 0x7f, 0x2a, 0x12], [0x23, 0x13, 0x08, 0x64, 0x62],
    [0x36, 0x49, 0x56, 0x20, 0x50], [0x00, 0x00, 0x07, 0x00, 0x00], [0x00, 0x1c, 0x22, 0x41, 0x00],
    [0x00, 0x41, 0x22, 0x1c, 0x00], [0x2a, 0x1c, 0x7f, 0x1c, 0x2a], [0x08, 0x08, 0x3e, 0x08, 0x08],
    [0x00, 0x50, 0x30, 0x00, 0x00], [0x08, 0x08, 0x08, 0x08, 0x08], [0x00, 0x60, 0x60, 0x00, 0x00],
    [0x20, 0x10, 0x08, 0x04, 0x02], [0x3e, 0x51, 0x49, 0x45, 0x3e], [0x00, 0x42, 0x7f, 0x40, 0x00],
    [0x42, 0x61, 0x51, 0x49, 0x46], [0x21, 0x41, 0x45, 0x4b, 0x31], [0x18, 0x14, 0x12, 0x7f, 0x10],
    [0x27, 0x45, 0x45, 0x45, 0x39], [0x3c, 0x4a, 0x49, 0x49, 0x30], [0x01, 0x71, 0x09, 0x05, 0x03],
    [0x36, 0x49, 0x49, 0x49, 0x36], [0x06, 0x49, 0x49, 0x29, 0x1e], [0x00, 0x36, 0x36, 0x00, 0x00],
    [0x00, 0x56, 0x36, 0x00, 0x00], [0x08, 0x14, 0x22, 0x41, 0x00], [0x14, 0x14, 0x14, 0x14, 0x14],
    [0x00, 0x41, 0x22, 0x14, 0x08], [0x02, 0x01, 0x51, 0x09, 0x06], [0x32, 0x49, 0x79, 0x41, 0x3e],
    [0x7e, 0x11, 0x11, 0x11, 0x7e], [0x7f, 0x49, 0x49, 0x49, 0x36], [0x3e, 0x41, 0x41, 0x41, 0x22],
    [0x7f, 0x41, 0x41, 0x22, 0x1c], [0x7f, 0x49, 0x49, 0x49, 0x41], [0x7f, 0x09, 0x09, 0x09, 0x01],
    [0x3e, 0x41, 0x49, 0x49, 0x7a], [0x7f, 0x08, 0x08, 0x08, 0x7f], [0x00, 0x41, 0x7f, 0x41, 0x00],
    [0x20, 0x40, 0x41, 0x3f, 0x01], [0x7f, 0x08, 0x14, 0x22, 0x41], [0x7f, 0x40, 0x40, 0x40, 0x40],
    [0x7f, 0x02, 0x0c, 0x02, 0x7f], [0x7f, 0x04, 0x08, 0x10, 0x7f], [0x3e, 0x41, 0x41, 0x41, 0x3e],
    [0x7f, 0x09, 0x09, 0x09, 0x06], [0x3e, 0x41, 0x51, 0x21, 0x5e], [0x7f, 0x09, 0x19, 0x29, 0x46],
    [0x46, 0x49, 0x49, 0x49, 0x31], [0x01, 0x01, 0x7f, 0x01, 0x01], [0x3f, 0x40, 0x40, 0x40, 0x3f],
    [0x1f, 0x20, 0x40, 0x20, 0x1f], [0x3f, 0x40, 0x38, 0x40, 0x3f], [0x63, 0x14, 0x08, 0x14, 0x63],
    [0x07, 0x08, 0x70, 0x08, 0x07], [0x61, 0x51, 0x49, 0x45, 0x43], [0x00, 0x7f, 0x41, 0x41, 0x00],
    [0x02, 0x04, 0x08, 0x10, 0x20], [0x00, 0x41, 0x41, 0x7f, 0x00], [0x04, 0x02, 0x01, 0x02, 0x04],
    [0x40, 0x40, 0x40, 0x40, 0x40], [0x00, 0x01, 0x02, 0x04, 0x00], [0x20, 0x54, 0x54, 0x54, 0x78],
    [0x7f, 0x48, 0x44, 0x44, 0x38], [0x38, 0x44, 0x44, 0x44, 0x20], [0x38, 0x44, 0x44, 0x48, 0x7f],
    [0x38, 0x54, 0x54, 0x54, 0x18], [0x08, 0x7e, 0x09, 0x01, 0x02], [0x0c, 0x52, 0x52, 0x52, 0x3e],
    [0x7f, 0x08, 0x04, 0x04, 0x78], [0x00, 0x44, 0x7d, 0x40, 0x00], [0x20, 0x40, 0x44, 0x3d, 0x00],
    [0x7f, 0x10, 0x28, 0x44, 0x00], [0x00, 0x41, 0x7f, 0x40, 0x00], [0x7c, 0x04, 0x18, 0x04, 0x78],
    [0x7c, 0x08, 0x04, 0x04, 0x78], [0x38, 0x44, 0x44, 0x44, 0x38], [0x7c, 0x14, 0x14, 0x14, 0x08],
    [0x08, 0x14, 0x14, 0x18, 0x7c], [0x7c, 0x08, 0x04, 0x04, 0x08], [0x48, 0x54, 0x54, 0x54, 0x20],
    [0x04, 0x3f, 0x44, 0x40, 0x20], [0x3c, 0x40, 0x40, 0x20, 0x7c], [0x1c, 0x20, 0x40, 0x20, 0x1c],
    [0x3c, 0x40, 0x30, 0x40, 0x3c], [0x44, 0x28, 0x10, 0x28, 0x44], [0x0c, 0x50, 0x50, 0x50, 0x3c],
    [0x44, 0x64, 0x54, 0x4c, 0x44], [0x00, 0x08, 0x36, 0x41, 0x00], [0x00, 0x00, 0x7f, 0x00, 0x00],
    [0x00, 0x41, 0x36, 0x08, 0x00], [0x08, 0x04, 0x08, 0x10, 0x08],
];

fn glyph(c: char) -> Option<[u8; GLYPH_WIDTH]> {
    let place = u32::from(c).checked_sub(0x20)?;
    FONT.get(usize::try_from(place).ok()?).copied()
}

pub struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        Self { width, height, pixels: vec![Ink::White as u8; width * height] }
    }

    /// Fills a rectangle; whatever lies outside the picture is left out.
    pub fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, ink: Ink) {
        let (from, to) = (x.min(self.width), (x + width).min(self.width));
        for row in y.min(self.height)..(y + height).min(self.height) {
            self.pixels[row * self.width + from..row * self.width + to].fill(ink as u8);
        }
    }

    fn glyph(&mut self, columns: [u8; GLYPH_WIDTH], x: usize, y: usize, scale: usize, ink: Ink) {
        for (column, bits) in columns.into_iter().enumerate() {
            for row in (0..GLYPH_HEIGHT).filter(|row| bits >> row & 1 == 1) {
                self.fill(x + column * scale, y + row * scale, scale, scale, ink);
            }
        }
    }

    pub fn png(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let failed = "The picture could not be drawn";
        let size = |n: usize| u32::try_from(n).map_err(|_| failed);
        let mut encoder = png::Encoder::new(&mut out, size(self.width)?, size(self.height)?);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_palette(PALETTE.concat());
        let mut writer = encoder.write_header().map_err(|_| failed)?;
        writer.write_image_data(&self.pixels).map_err(|_| failed)?;
        writer.finish().map_err(|_| failed)?;
        Ok(out)
    }
}

pub fn markdown(alt: &str, png: &[u8]) -> String {
    format!("![{alt}](data:image/png;base64,{})", STANDARD.encode(png))
}

/// Room around the bars, in modules.
const MARGIN: usize = 2;
/// How far the guard bars of an EAN-13 code reach below the others.
const GUARD: usize = 5;
/// The line of text with the gap above it and the margin below it.
const TEXT_BAND: usize = 1 + GLYPH_HEIGHT + MARGIN;
/// Height of the bars in an exported file.
pub const BAR_HEIGHT: usize = 69;
/// Height of an exported code.
pub const HEIGHT: usize = MARGIN + BAR_HEIGHT + GUARD + TEXT_BAND;
pub const ADVANCE: usize = GLYPH_WIDTH + 1;

/// Draws a barcode `scale` pixels per module. The bars take what `height`, in modules, leaves.
pub fn barcode(code: &Barcode, scale: usize, height: usize) -> Result<Vec<u8>, String> {
    let layout = code.layout();
    let bars = height.saturating_sub(HEIGHT - BAR_HEIGHT).max(10);
    let height = bars + HEIGHT - BAR_HEIGHT;
    let mut canvas = Canvas::new(layout.width * scale, height * scale);
    for bar in &layout.bars {
        let tall = bars + if bar.guard { GUARD } else { 0 };
        canvas.fill(bar.x * scale, MARGIN * scale, bar.width * scale, tall * scale, Ink::Black);
    }
    let y = (height - TEXT_BAND + 1) * scale;
    for (text, centre) in &layout.texts {
        let count = text.chars().count();
        let start = (centre * scale).saturating_sub((count * ADVANCE - 1) * scale / 2);
        for (place, c) in text.chars().enumerate() {
            if let Some(columns) = glyph(c) {
                canvas.glyph(columns, start + place * ADVANCE * scale, y, scale, Ink::Black);
            }
        }
    }
    canvas.png()
}

/// White modules around a QR code, as the standard asks.
const QUIET: usize = 4;

/// Draws a QR code in whole pixels per module, as large as fits into `side`.
pub fn qr(text: &str, side: usize) -> Result<Vec<u8>, String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium)
        .or_else(|_| QrCode::encode_text(text, QrCodeEcc::Low))
        .map_err(|_| "This text is too long for a QR code. Shorten it to about 2,900 characters or less.")?;
    let modules = usize::try_from(code.size()).unwrap_or_default() + 2 * QUIET;
    // Below two pixels per module a camera can no longer read the code from a screen.
    let scale = (side / modules).max(2);
    let mut canvas = Canvas::new(modules * scale, modules * scale);
    for y in 0..code.size() {
        for x in (0..code.size()).filter(|x| code.get_module(*x, y)) {
            let place = |n: i32| (usize::try_from(n).unwrap_or_default() + QUIET) * scale;
            canvas.fill(place(x), place(y), scale, scale, Ink::Black);
        }
    }
    canvas.png()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Letter,
    Capital,
    Digit,
    Symbol,
}

impl Kind {
    pub fn of(c: char) -> Self {
        match c {
            _ if c.is_numeric() => Self::Digit,
            _ if c.is_uppercase() => Self::Capital,
            _ if c.is_alphabetic() => Self::Letter,
            _ => Self::Symbol,
        }
    }

    fn ink(self) -> Ink {
        match self {
            Self::Letter => Ink::Black,
            Self::Capital => Ink::Capital,
            Self::Digit => Ink::Digit,
            Self::Symbol => Ink::Symbol,
        }
    }
}

/// Characters without a shape of their own get a sign.
fn sign(c: char) -> Option<[u8; GLYPH_WIDTH]> {
    match c {
        ' ' => Some([0x70, 0x40, 0x40, 0x40, 0x70]),
        '\n' => Some([0x10, 0x38, 0x54, 0x10, 0x1e]),
        '\t' => Some([0x08, 0x08, 0x2a, 0x1c, 0x7f]),
        _ => glyph(c),
    }
}

const COLUMNS: std::ops::RangeInclusive<usize> = 7..=24;
const GAP: usize = 10;

/// One cell per character, coloured by kind, so that 0 and O or l and 1 cannot be mixed up.
/// Returns the picture and how many characters fit, or `None` for text this font lacks.
pub fn cells(text: &str, width: usize, height: usize) -> Option<(Vec<u8>, usize)> {
    let signs = text.chars().map(|c| Some((sign(c)?, Kind::of(c)))).collect::<Option<Vec<_>>>()?;
    let size = |columns: usize| {
        let cell = width / columns;
        (cell, cell * 7 / 5)
    };
    let rows_that_fit = |columns: usize| ((height + GAP) / (size(columns).1 + GAP)).max(1);
    let columns = COLUMNS
        .into_iter()
        .find(|columns| signs.len().div_ceil(*columns) <= rows_that_fit(*columns))
        .unwrap_or(*COLUMNS.end());
    let (cell, tall) = size(columns);
    let shown = signs.len().min(columns * rows_that_fit(columns));
    let rows = shown.div_ceil(columns).max(1);
    let scale = (cell * 3 / 4 / GLYPH_WIDTH).min(tall * 3 / 5 / GLYPH_HEIGHT).max(1);
    let mut canvas = Canvas::new(cell * columns, rows * (tall + GAP) - GAP);
    for (place, (columns_of_glyph, kind)) in signs.into_iter().take(shown).enumerate() {
        let (x, y) = (place % columns * cell, place / columns * (tall + GAP));
        canvas.fill(x, y, cell, tall, Ink::Line);
        canvas.fill(x, y, cell - 1, tall, Ink::Cell);
        let left = x + (cell - GLYPH_WIDTH * scale) / 2;
        let top = y + (tall - GLYPH_HEIGHT * scale) / 2;
        canvas.glyph(columns_of_glyph, left, top, scale, kind.ink());
    }
    Some((canvas.png().ok()?, shown))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The colours of a picture as rows of palette numbers.
    pub fn decode(bytes: &[u8]) -> Vec<Vec<u8>> {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        pixels.chunks(info.width as usize).take(info.height as usize).map(<[u8]>::to_vec).collect()
    }

    #[test]
    fn a_qr_code_has_its_corner_marks_and_a_quiet_zone() {
        let rows = decode(&qr("https://example.com", 290).unwrap());
        assert_eq!(rows.len(), rows[0].len());
        // Version 2 has 25 modules, and 4 quiet modules on each side make 33.
        let scale = rows.len() / 33;
        assert_eq!((rows.len() % 33, scale), (0, 8));
        let dark = |x: usize, y: usize| rows[(y + 4) * scale + 1][(x + 4) * scale + 1] == Ink::Black as u8;
        assert!((0..7).all(|n| dark(n, 0) && dark(0, n) && dark(n + 18, 0) && dark(n, 24)));
        assert!(!dark(1, 1) && dark(3, 3) && !dark(7, 7));
        assert!(rows[4 * scale - 1].iter().all(|p| *p == 0));
    }

    #[test]
    fn long_text_falls_back_and_then_fails_with_a_reason() {
        assert!(qr(&"a".repeat(2900), 290).is_ok());
        assert!(qr(&"a".repeat(3000), 290).unwrap_err().contains("too long"));
        assert!(qr("Привет 👋", 290).is_ok());
    }

    #[test]
    fn cells_are_coloured_by_kind_and_cut_to_the_box() {
        let (png, shown) = cells("aB3# ", 400, 290).unwrap();
        assert_eq!(shown, 5);
        let rows = decode(&png);
        let cell = 400 / 7;
        let found = |place: usize, ink: Ink| rows.iter().any(|row| row[place * cell..(place + 1) * cell].contains(&(ink as u8)));
        for (place, ink) in [Ink::Black, Ink::Capital, Ink::Digit, Ink::Symbol, Ink::Symbol].into_iter().enumerate() {
            assert!(found(place, ink), "{place}");
        }
        assert!(!found(0, Ink::Digit));
        let (png, shown) = cells(&"x".repeat(5000), 400, 290).unwrap();
        assert!(shown < 5000 && decode(&png).len() <= 290);
        assert!(cells("пароль", 400, 290).is_none());
    }
}
