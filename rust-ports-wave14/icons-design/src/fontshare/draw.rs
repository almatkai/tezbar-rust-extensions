//! Turns text into SVG outlines, so that a preview needs no installed font.
use ttf_parser::{Face, OutlineBuilder};

const CARD: (f32, f32) = (330.0, 220.0);
const MARGIN: f32 = 14.0;
const LEADING: f32 = 1.25;
const LARGE: f32 = 30.0;
const SMALL: f32 = 15.0;

pub fn is_font(bytes: &[u8]) -> bool {
    [&[0, 1, 0, 0][..], b"OTTO", b"true"].iter().any(|start| bytes.starts_with(start)) && Face::parse(bytes, 0).is_ok()
}

/// Path units per drawing unit. Whole numbers relative to the last point keep the paths short.
const FINE: f32 = 10.0;

struct Pen {
    path: String,
    x: f32,
    baseline: f32,
    scale: f32,
    /// Where the last command ended, and where the current shape began.
    at: (i32, i32),
    start: (i32, i32),
}

impl Pen {
    fn put(&mut self, command: char, points: &[(f32, f32)]) {
        self.path.push(command);
        let mut end = self.at;
        for (index, (x, y)) in points.iter().enumerate() {
            end = (
                ((self.x + x * self.scale) * FINE).round() as i32,
                ((self.baseline - y * self.scale) * FINE).round() as i32,
            );
            let (x, y) = (end.0 - self.at.0, end.1 - self.at.1);
            // A minus sign separates numbers by itself.
            let before = if index > 0 && x >= 0 { " " } else { "" };
            let between = if y >= 0 { " " } else { "" };
            self.path += &format!("{before}{x}{between}{y}");
        }
        self.at = end;
    }
}

impl OutlineBuilder for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.put('m', &[(x, y)]);
        self.start = self.at;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.put('l', &[(x, y)]);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.put('q', &[(x1, y1), (x, y)]);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.put('c', &[(x1, y1), (x2, y2), (x, y)]);
    }

    fn close(&mut self) {
        self.path.push('z');
        self.at = self.start;
    }
}

fn scale(face: &Face, size: f32) -> f32 {
    size / f32::from(face.units_per_em().max(1))
}

/// Characters that the font lacks take the width of its "missing" sign.
fn measure(face: &Face, text: &str, size: f32) -> f32 {
    let glyphs = text.chars().map(|c| face.glyph_index(c).unwrap_or_default());
    glyphs.map(|glyph| f32::from(face.glyph_hor_advance(glyph).unwrap_or(0))).sum::<f32>() * scale(face, size)
}

/// Adds one line of text to the path of a drawing.
fn line(pen: &mut Pen, face: &Face, text: &str, size: f32, (x, baseline): (f32, f32)) {
    (pen.x, pen.baseline, pen.scale) = (x, baseline, scale(face, size));
    for c in text.chars() {
        let glyph = face.glyph_index(c).unwrap_or_default();
        face.outline_glyph(glyph, pen);
        pen.x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * pen.scale;
    }
}

/// Breaks text at spaces, and inside a word that is wider than the line.
fn wrap(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let last = lines.last_mut().map(std::mem::take).unwrap_or_default();
        let joined = if last.is_empty() { word.to_owned() } else { format!("{last} {word}") };
        lines.pop();
        if measure(&joined) <= width {
            lines.push(joined);
            continue;
        }
        if !last.is_empty() {
            lines.push(last);
        }
        let mut part = String::new();
        for c in word.chars() {
            part.push(c);
            if measure(&part) > width && part.chars().count() > 1 {
                part.pop();
                lines.push(std::mem::replace(&mut part, c.into()));
            }
        }
        lines.push(part);
    }
    lines
}

/// Cuts to `most` lines and marks the cut.
fn shorten(mut lines: Vec<String>, most: usize) -> Vec<String> {
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            last.push_str("...");
        }
    }
    lines
}

fn pen() -> Pen {
    Pen { path: String::new(), x: 0.0, baseline: 0.0, scale: 1.0, at: (0, 0), start: (0, 0) }
}

fn svg((width, height): (f32, f32), pen: &Pen) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"0 0 {} {}\" fill=\"currentColor\"><path d=\"{}\"/></svg>",
        width * FINE,
        height * FINE,
        pen.path
    )
}

/// Two letters that show the character of a font.
pub fn sample(font: &[u8]) -> Option<String> {
    let face = Face::parse(font, 0).ok()?;
    let area = (160.0, 160.0);
    let wide = measure(&face, "Aa", 100.0);
    let size = if wide > 0.0 { (128.0 / wide * 100.0).min(120.0) } else { 100.0 };
    let x = (area.0 - measure(&face, "Aa", size)) / 2.0;
    let mut pen = pen();
    line(&mut pen, &face, "Aa", size, (x, area.1 / 2.0 + size * 0.35));
    Some(svg(area, &pen))
}

fn block(pen: &mut Pen, face: &Face, lines: &[String], size: f32, top: f32) {
    for (at, text) in lines.iter().enumerate() {
        line(pen, face, text, size, (MARGIN, top + size * (0.95 + LEADING * at as f32)));
    }
}

/// The text as large as it fits on the card.
pub fn text(font: &[u8], text: &str) -> Option<String> {
    let face = Face::parse(font, 0).ok()?;
    let (width, height) = (CARD.0 - 2.0 * MARGIN, CARD.1 - 2.0 * MARGIN);
    let sizes = [64.0, 52.0, 42.0, 34.0, 28.0, 23.0, 19.0, 16.0];
    let fits = |size: f32| {
        let lines = wrap(text, width, |part| measure(&face, part, size));
        (lines.len() as f32 * size * LEADING <= height).then_some((size, lines))
    };
    let (size, lines) = sizes.into_iter().find_map(fits).unwrap_or_else(|| {
        let lines = wrap(text, width, |part| measure(&face, part, 16.0));
        (16.0, shorten(lines, (height / 16.0 / LEADING) as usize))
    });
    let top = (CARD.1 - lines.len() as f32 * size * LEADING) / 2.0;
    let mut pen = pen();
    block(&mut pen, &face, &lines, size, top);
    Some(svg(CARD, &pen))
}

/// A headline in one font above a paragraph in another.
pub fn pair(headline: (&[u8], &str), body: (&[u8], &str)) -> Option<String> {
    let (head_face, body_face) = (Face::parse(headline.0, 0).ok()?, Face::parse(body.0, 0).ok()?);
    let width = CARD.0 - 2.0 * MARGIN;
    let head = shorten(wrap(headline.1, width, |part| measure(&head_face, part, LARGE)), 3);
    let paragraph = shorten(wrap(body.1, width, |part| measure(&body_face, part, SMALL)), 3);
    let below = MARGIN + head.len() as f32 * LARGE * LEADING + 10.0;
    let mut pen = pen();
    block(&mut pen, &head_face, &head, LARGE, MARGIN);
    block(&mut pen, &body_face, &paragraph, SMALL, below);
    Some(svg(CARD, &pen))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_wrapped_between_and_inside_words() {
        let lines = |text: &str, width: f32| wrap(text, width, |part| part.chars().count() as f32);
        assert_eq!(lines("one two three", 7.0), ["one two", "three"]);
        assert_eq!(lines("  экспериментально да ", 6.0), ["экспер", "имента", "льно", "да"]);
        assert_eq!(lines("", 5.0), [""]);
        assert_eq!(lines("🎨🎨🎨", 0.5), ["🎨", "🎨", "🎨"]);
    }

    #[test]
    fn long_text_is_marked_as_cut() {
        let lines = || ["a", "b", "c"].map(str::to_owned).to_vec();
        assert_eq!(shorten(lines(), 2), ["a", "b..."]);
        assert_eq!(shorten(lines(), 3), ["a", "b", "c"]);
    }

    #[test]
    fn paths_are_whole_steps_from_the_last_point() {
        let mut pen = pen();
        pen.move_to(1.0, 0.0);
        pen.line_to(2.0, -1.0);
        pen.quad_to(1.0, 0.0, 0.0, 2.0);
        pen.close();
        pen.move_to(1.0, 0.0);
        assert_eq!(pen.path, "m10 0l10 10q-10-10-20-30zm0 0");
    }

    #[test]
    fn damaged_fonts_are_refused() {
        for bad in [&b""[..], b"OTTO", b"\x00\x01\x00\x00\x00\x09", b"<html>"] {
            assert!(!is_font(bad) && sample(bad).is_none() && text(bad, "a").is_none());
        }
    }
}
