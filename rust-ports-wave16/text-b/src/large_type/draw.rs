//! Draws text as large pictures. The app shows a picture at most 640 by 320 points large, so a
//! longer text becomes several pictures instead of a small one.
use resvg::{tiny_skia, usvg};
use std::{
    collections::HashMap,
    fmt::Write,
    sync::{Arc, OnceLock},
};
use unicode_segmentation::UnicodeSegmentation;

const WIDTH: f32 = 640.0;
const HEIGHT: f32 = 320.0;
const PADDING: f32 = 24.0;
/// Pictures for one text. More would be a long scroll.
const MOST: usize = 20;
const LINE: usize = 24;
const LINES: usize = 4;
/// Room on both sides of a joined emoji.
const GAP: f32 = 5.0;
/// Characters in a row and rows in a picture, when every character is numbered.
pub const CELLS: usize = 10;
const ROWS: usize = 3;

const BACKGROUND: &str = "#1C1C1E";
const TEXT: &str = "#FFFFFF";
const NUMBER: &str = "#56C2FF";
const SYMBOL: &str = "#FF6363";

#[derive(Clone, Copy)]
pub struct Style {
    pub monospace: bool,
    pub indexed: bool,
    pub colored: bool,
}

const EMOJI: [&str; 3] = ["Segoe UI Emoji", "Apple Color Emoji", "Noto Color Emoji"];
/// Tried in this order for characters that the chosen font lacks, before all other fonts.
const OTHERS: [&str; 13] = [
    "Segoe UI",
    "Microsoft YaHei UI",
    "Yu Gothic UI",
    "Malgun Gothic",
    "PingFang SC",
    "Hiragino Sans",
    "Apple SD Gothic Neo",
    "Noto Sans CJK SC",
    "Nirmala UI",
    "Leelawadee UI",
    "Segoe UI Symbol",
    "Apple Symbols",
    "Arial Unicode MS",
];

/// Finds the font for each character. The drawing library can do that too, but it gives up in
/// a line that mixes letters with emoji or Chinese.
struct Fonts {
    all: Arc<usvg::fontdb::Database>,
    main: String,
    found: HashMap<String, String>,
}

impl Fonts {
    fn new(monospace: bool) -> Self {
        let all = installed();
        let family = if monospace { usvg::fontdb::Family::Monospace } else { usvg::fontdb::Family::SansSerif };
        let main = all.family_name(&family).to_owned();
        Self { all, main, found: HashMap::new() }
    }

    fn has(&self, face: usvg::fontdb::ID, character: &str) -> bool {
        let joiner = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0020}'..='\u{e007f}');
        let known = |data: &[u8], index| {
            ttf_parser::Face::parse(data, index).is_ok_and(|font| character.chars().all(|c| joiner(c) || font.glyph_index(c).is_some()))
        };
        self.all.with_face_data(face, known).unwrap_or(false)
    }

    fn family_has(&self, family: &str, character: &str) -> bool {
        let query = usvg::fontdb::Query { families: &[usvg::fontdb::Family::Name(family)], ..Default::default() };
        self.all.query(&query).is_some_and(|face| self.has(face, character))
    }

    fn search(&self, character: &str) -> Option<String> {
        let main = [self.main.as_str()];
        let order: Vec<&str> = if is_emoji(character) {
            EMOJI.iter().chain(&main).chain(&OTHERS).copied().collect()
        } else {
            main.iter().chain(&OTHERS).chain(&EMOJI).copied().collect()
        };
        if let Some(family) = order.into_iter().find(|family| self.family_has(family, character)) {
            return Some(family.to_owned());
        }
        let face = self.all.faces().find(|face| self.has(face.id, character))?;
        face.families.first().map(|(family, _)| family.clone())
    }

    fn family(&mut self, character: &str) -> String {
        if let Some(family) = self.found.get(character) {
            return family.clone();
        }
        let family = self.search(character).unwrap_or_else(|| self.main.clone());
        self.found.insert(character.to_owned(), family.clone());
        family
    }

    /// Parts of a line that one font can draw. A joined emoji is a part of its own.
    fn runs(&mut self, line: &str) -> Vec<(String, String)> {
        let mut runs: Vec<(String, String)> = vec![];
        for character in line.graphemes(true) {
            let alone = is_joined(character) || runs.last().is_some_and(|(_, text)| is_joined(text));
            match runs.last_mut() {
                // A space goes with the word before it.
                Some((_, text)) if character == " " && !alone => text.push(' '),
                last => {
                    let family = self.family(character);
                    match last {
                        Some((same, text)) if *same == family && !alone => text.push_str(character),
                        _ => runs.push((family, character.to_owned())),
                    }
                }
            }
        }
        runs
    }
}

fn is_emoji(character: &str) -> bool {
    character.chars().any(|c| matches!(c, '\u{fe0f}' | '\u{1f000}'..='\u{1faff}'))
}

/// One emoji made of several, such as a family. Its font tells a wrong width for it.
fn is_joined(character: &str) -> bool {
    is_emoji(character) && character.chars().any(|c| matches!(c, '\u{200d}' | '\u{e0020}'..='\u{e007f}'))
}

fn installed() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let load = || {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        // The first of these that is installed.
        let mut pick = |names: &[&str], set: fn(&mut usvg::fontdb::Database, String)| {
            let known = |name: &&&str| fonts.faces().any(|face| face.families.iter().any(|(family, _)| family == **name));
            if let Some(name) = names.iter().find(known).map(|name| (*name).to_owned()) {
                set(&mut fonts, name);
            }
        };
        pick(&["Segoe UI", "Helvetica Neue", "Helvetica", "Arial", "DejaVu Sans"], |fonts, name| fonts.set_sans_serif_family(name));
        pick(&["Consolas", "Menlo", "Courier New", "DejaVu Sans Mono"], |fonts, name| fonts.set_monospace_family(name));
        Arc::new(fonts)
    };
    FONTS.get_or_init(load).clone()
}

fn escape(text: &str) -> String {
    // SVG drops spaces at the ends of a text; no-break ones stay.
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\'', "&#39;").replace('"', "&quot;").replace(' ', "\u{a0}")
}

fn color(character: &str, colored: bool) -> &'static str {
    let first = character.chars().next().unwrap_or(' ');
    match first {
        _ if !colored => TEXT,
        c if c.is_numeric() => NUMBER,
        c if c.is_alphabetic() || c.is_whitespace() => TEXT,
        _ => SYMBOL,
    }
}

/// Lines of at most 24 characters. Breaks between words where that is possible.
pub fn wrap(text: &str) -> Vec<String> {
    let mut lines = vec![];
    for paragraph in text.lines() {
        let (mut line, mut length) = (String::new(), 0);
        for word in paragraph.split_whitespace() {
            let mut letters: Vec<&str> = word.graphemes(true).collect();
            if length > 0 && length + 1 + letters.len() > LINE {
                lines.push(std::mem::take(&mut line));
                length = 0;
            }
            if length > 0 {
                line.push(' ');
                length += 1;
            }
            while letters.len() > LINE {
                let rest = letters.split_off(LINE);
                lines.push(letters.concat());
                letters = rest;
            }
            line.push_str(&letters.concat());
            length += letters.len();
        }
        lines.push(line);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let blank = lines.iter().take_while(|line| line.is_empty()).count();
    lines.split_off(blank)
}

/// A line as SVG text whose digits and symbols have their own colors.
fn colored_line(line: &str, colored: bool) -> String {
    let mut result = String::new();
    let mut open = "";
    for character in line.graphemes(true) {
        let color = color(character, colored);
        if color != open {
            if !open.is_empty() {
                result.push_str("</tspan>");
            }
            let _ = write!(result, "<tspan fill=\"{color}\">");
            open = color;
        }
        result.push_str(&escape(character));
    }
    if !open.is_empty() {
        result.push_str("</tspan>");
    }
    result
}

/// How wide each part is at a font size of 100, by the measures of its font.
fn widths(parts: &[(String, String)]) -> Result<Vec<f32>, String> {
    let mut texts = String::new();
    for (index, (family, text)) in parts.iter().enumerate() {
        let _ = write!(texts, "<text id=\"{index}\" font-family=\"'{}'\" font-size=\"100\">{}</text>", family_name(family), escape(text));
    }
    let tree = tree(&texts)?;
    // A part that no font can draw is missing in the tree and takes no room.
    let mut widths = vec![0.0; parts.len()];
    for node in tree.root().children() {
        if let usvg::Node::Text(text) = node {
            if let Some(width) = text.id().parse::<usize>().ok().and_then(|index| widths.get_mut(index)) {
                *width = text.bounding_box().width();
            }
        }
    }
    Ok(widths)
}

fn family_name(family: &str) -> String {
    escape(&family.replace(['\'', '"'], "")).replace('\u{a0}', " ")
}

fn paragraph(lines: &[String], style: Style, fonts: &mut Fonts) -> Result<String, String> {
    let (mut room, mut body) = (String::new(), String::new());
    for (index, line) in lines.iter().enumerate().filter(|(_, line)| !line.is_empty()) {
        let y = 120 * (index + 1);
        let parts = fonts.runs(line);
        let mut widths = widths(&parts)?;
        let mut starts = vec![0.0; parts.len()];
        for (((family, text), width), start) in parts.iter().zip(&mut widths).zip(&mut starts) {
            if let Some((left, right)) = is_joined(text).then(|| edges(family, text, 100)).flatten() {
                (*start, *width) = (GAP - left, right - left + 2.0 * GAP);
            }
        }
        let mut x = -widths.iter().sum::<f32>() / 2.0;
        for (((family, text), width), start) in parts.iter().zip(widths).zip(starts) {
            if is_joined(text) {
                // Invisible, but it counts when the whole text is fitted into the picture.
                let _ = write!(room, "<rect x=\"{x}\" y=\"{}\" width=\"{width}\" height=\"115\" fill=\"{BACKGROUND}\"/>", y - 95);
            }
            let text = colored_line(text, style.colored);
            let _ = write!(body, "<text x=\"{}\" y=\"{y}\" font-family=\"'{}'\">{text}</text>", x + start, family_name(family));
            x += width;
        }
    }
    Ok(format!("{room}<g font-size=\"100\">{body}</g>"))
}

/// How far a character that starts at 0 reaches to the left and right, by its drawn pixels.
fn edges(family: &str, character: &str, size: u32) -> Option<(f32, f32)> {
    let text = format!("<text x=\"200\" y=\"200\" font-family=\"'{}'\" font-size=\"{size}\">{}</text>", family_name(family), escape(character));
    drawn(&text, 0..HEIGHT as usize).map(|(left, right)| (left - 200.0, right - 200.0))
}

/// The left and right edge of what is drawn in some rows of an unscaled picture.
fn drawn(content: &str, rows: std::ops::Range<usize>) -> Option<(f32, f32)> {
    let mut canvas = tiny_skia::Pixmap::new(WIDTH as u32, HEIGHT as u32)?;
    resvg::render(&tree(content).ok()?, tiny_skia::Transform::identity(), &mut canvas.as_mut());
    let lines = canvas.pixels().chunks(WIDTH as usize).skip(rows.start).take(rows.len());
    let columns = || lines.clone().flat_map(|line| line.iter().enumerate().filter(|(_, pixel)| pixel.alpha() > 0).map(|(x, _)| x));
    Some((columns().min()? as f32, columns().max()? as f32 + 1.0))
}

fn cells(characters: &[&str], first: usize, style: Style, fonts: &mut Fonts) -> String {
    let mut body = String::new();
    for (index, character) in characters.iter().enumerate() {
        let (x, y) = ((index % CELLS * 120) as f32, (index / CELLS * 200) as f32);
        if index % 2 == 1 {
            let _ = write!(body, "<rect x=\"{x}\" y=\"{y}\" width=\"120\" height=\"198\" fill=\"#FFFFFF\" fill-opacity=\"0.1\"/>");
        }
        let middle = x + 60.0;
        // A space or a line break would look like nothing at all.
        let shown = match *character {
            " " | "\t" | "\u{a0}" => "␣",
            "\n" | "\r\n" | "\r" => "↵",
            other => other,
        };
        let family = fonts.family(shown);
        let joined = if shown.chars().nth(1).is_some() { edges(&family, shown, 80) } else { None };
        let (left, anchor) = joined.map_or((middle, "middle"), |(left, right)| (middle - (left + right) / 2.0, "start"));
        let _ = write!(
            body,
            "<text x=\"{left}\" y=\"{}\" font-family=\"'{}'\" font-size=\"80\" text-anchor=\"{anchor}\" fill=\"{}\">{}</text>",
            y + 115.0,
            family_name(&family),
            color(shown, style.colored),
            escape(shown),
        );
        let _ = write!(
            body,
            "<text x=\"{middle}\" y=\"{}\" font-family=\"'{}'\" font-size=\"24\" text-anchor=\"middle\" fill=\"#A0A0A5\">{:02}</text>",
            y + 182.0,
            family_name(&fonts.main),
            first + index + 1
        );
    }
    body
}

fn svg(content: &str, view: (f32, f32, f32, f32)) -> String {
    let (x, y, width, height) = view;
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"{x} {y} {width} {height}\">{content}</svg>")
}

fn tree(content: &str) -> Result<usvg::Tree, String> {
    let options = usvg::Options { fontdb: installed(), font_family: "sans-serif".into(), ..Default::default() };
    let source = svg(content, (0.0, 0.0, WIDTH, HEIGHT));
    usvg::Tree::from_str(&source, &options).map_err(|_| "The text could not be drawn".into())
}

/// Scales what was drawn so that it fills the picture, and returns a PNG.
fn picture(content: &str, largest: f32) -> Result<Vec<u8>, String> {
    let failed = || "The text could not be drawn".to_owned();
    let tree = tree(content)?;
    let bounds = tree.root().abs_bounding_box();
    let mut canvas = tiny_skia::Pixmap::new(WIDTH as u32, HEIGHT as u32).ok_or_else(failed)?;
    let color = |hex: &str| u8::from_str_radix(hex, 16).unwrap_or(0);
    canvas.fill(tiny_skia::Color::from_rgba8(color(&BACKGROUND[1..3]), color(&BACKGROUND[3..5]), color(&BACKGROUND[5..7]), 255));
    if bounds.width() > 0.0 && bounds.height() > 0.0 {
        let fit = ((WIDTH - 2.0 * PADDING) / bounds.width()).min((HEIGHT - 2.0 * PADDING) / bounds.height()).min(largest);
        let left = (WIDTH - bounds.width() * fit) / 2.0 - bounds.x() * fit;
        let top = (HEIGHT - bounds.height() * fit) / 2.0 - bounds.y() * fit;
        resvg::render(&tree, tiny_skia::Transform::from_row(fit, 0.0, 0.0, fit, left, top), &mut canvas.as_mut());
    }
    canvas.encode_png().map_err(|_| failed())
}

pub struct Pictures {
    pub pngs: Vec<Vec<u8>>,
    /// Whether the text goes on after the last picture.
    pub cut: bool,
}

/// The pictures for a text, in reading order. Slow the first time, because it finds the fonts.
pub fn pictures(text: &str, style: Style) -> Result<Pictures, String> {
    let fonts = &mut Fonts::new(style.monospace);
    if style.indexed {
        let characters: Vec<&str> = text.graphemes(true).collect();
        let parts = characters.chunks(CELLS * ROWS).take(MOST).enumerate();
        let pngs = parts.map(|(page, part)| picture(&cells(part, page * CELLS * ROWS, style, fonts), 1.2)).collect::<Result<_, _>>()?;
        return Ok(Pictures { pngs, cut: characters.len() > MOST * CELLS * ROWS });
    }
    let lines = wrap(text);
    let parts: Vec<_> = lines.chunks(LINES).filter(|part| part.iter().any(|line| !line.is_empty())).collect();
    let pngs = parts.iter().take(MOST).map(|part| picture(&paragraph(part, style, fonts)?, 2.4)).collect::<Result<_, _>>()?;
    Ok(Pictures { pngs, cut: parts.len() > MOST })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Style = Style { monospace: false, indexed: false, colored: true };

    fn pictures(text: &str, style: Style) -> Vec<Vec<u8>> {
        super::pictures(text, style).unwrap().pngs
    }

    fn pixels(png: &[u8]) -> Vec<(u8, u8, u8)> {
        let image = tiny_skia::Pixmap::decode_png(png).unwrap();
        assert_eq!((image.width(), image.height()), (640, 320));
        image.pixels().iter().map(|p| (p.red(), p.green(), p.blue())).collect()
    }

    #[test]
    fn long_text_is_wrapped() {
        assert_eq!(wrap("один два три четыре пять шесть"), ["один два три четыре пять", "шесть"]);
        assert_eq!(wrap("\n a\n\nb \n\n"), ["a", "", "b"]);
        assert_eq!(wrap(&"👨‍👩‍👧".repeat(50)).iter().map(|line| line.graphemes(true).count()).collect::<Vec<_>>(), [24, 24, 2]);
        assert!(wrap(" \n ").is_empty());
    }

    #[test]
    fn digits_and_symbols_have_colors() {
        let line = colored_line("a<1я", true);
        assert_eq!(line, format!("<tspan fill=\"{TEXT}\">a</tspan><tspan fill=\"{SYMBOL}\">&lt;</tspan><tspan fill=\"{NUMBER}\">1</tspan><tspan fill=\"{TEXT}\">я</tspan>"));
        assert_eq!(colored_line("1&", false), format!("<tspan fill=\"{TEXT}\">1&amp;</tspan>"));
    }

    #[test]
    fn text_becomes_pictures() {
        let one = pictures("7", PLAIN);
        assert_eq!(one.len(), 1);
        let blue = pixels(&one[0]).into_iter().filter(|p| *p == (0x56, 0xC2, 0xFF)).count();
        assert!(blue > 1500, "The digit is large and blue: {blue}");
        let plain = pictures("7", Style { colored: false, ..PLAIN });
        assert!(pixels(&plain[0]).iter().all(|p| *p != (0x56, 0xC2, 0xFF)));
        assert_eq!(pictures(&"слово ".repeat(40), PLAIN).len(), 3);
        assert_eq!(pictures(&"x".repeat(31), Style { indexed: true, ..PLAIN }).len(), 2);
        assert!(pictures("", PLAIN).is_empty());
        assert_eq!(pictures("<&>\" 👋", PLAIN).len(), 1);
        let many = super::pictures(&"a\n".repeat(200), PLAIN).unwrap();
        assert_eq!((many.pngs.len(), many.cut), (MOST, true));
    }

    #[test]
    fn every_part_gets_a_font_that_has_it() {
        let mut fonts = Fonts::new(false);
        let runs = fonts.runs("Мир 7 👋🏽 漢字!");
        assert_eq!(runs.iter().map(|(_, text)| text.as_str()).collect::<String>(), "Мир 7 👋🏽 漢字!");
        assert!(runs[0].1.starts_with("Мир 7 "));
        // Computers without emoji or Chinese fonts have fewer parts, but none is split wrongly.
        for (family, text) in &runs {
            assert!(text.contains("👋🏽") || !text.contains('👋'), "{family}");
        }
        assert_eq!(widths(&runs).unwrap().len(), runs.len());
        // The space before the next part keeps its room.
        let ends = widths(&["a", "a "].map(|text| (fonts.main.clone(), text.to_owned()))).unwrap();
        assert!(ends[1] > ends[0] + 10.0, "{ends:?}");
        assert_eq!(pictures("\u{10ffff} a\u{e000}", PLAIN).len(), 1);
    }

    #[test]
    fn joined_characters_stand_above_their_numbers() {
        let fonts = &mut Fonts::new(false);
        for character in ["👨‍👩‍👧", "👋🏽", "❤️", "e\u{301}"] {
            let content = cells(&[character], 0, Style { indexed: true, ..PLAIN }, fonts);
            let middle = |rows| drawn(&content, rows).map(|(left, right)| (left + right) / 2.0).unwrap();
            let (above, number) = (middle(0..155), middle(160..190));
            assert!((above - number).abs() < 3.0, "{character}: {above} {number}");
        }
    }

    #[test]
    fn joined_emoji_cover_nothing() {
        let family = "👨‍👩‍👧";
        assert_eq!(Fonts::new(false).runs(&format!("a {family}{family} b")).len(), 4);
        for (text, parts) in [(format!("{family}l{family}"), 3), (format!("l{family}{family}l"), 4)] {
            let image = pixels(&pictures(&text, PLAIN)[0]);
            let used: Vec<bool> = (0..640).map(|x| image.iter().skip(x).step_by(640).any(|p| *p != (0x1C, 0x1C, 0x1E))).collect();
            assert_eq!(used.windows(2).filter(|pair| !pair[0] && pair[1]).count(), parts, "{text}");
        }
    }

    #[test]
    fn nothing_touches_the_edge() {
        for text in ["W".repeat(24), "jgÅ".repeat(30), "漢字".repeat(12), "👨‍👩‍👧".into(), "a👨‍👩‍👧".repeat(3)] {
            for style in [PLAIN, Style { monospace: true, ..PLAIN }] {
                let image = pixels(&pictures(&text, style)[0]);
                let dark = (0x1C, 0x1C, 0x1E);
                assert!(image[..640 * 10].iter().chain(&image[640 * 310..]).all(|p| *p == dark), "{text}");
                assert!(image.chunks(640).all(|row| row[..10].iter().chain(&row[630..]).all(|p| *p == dark)), "{text}");
                assert!(image.iter().any(|p| *p != dark), "{text}");
            }
        }
    }
}
