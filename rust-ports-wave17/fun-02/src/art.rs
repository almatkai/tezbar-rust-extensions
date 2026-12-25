//! Pictures for the games. The app draws SVG without fonts, so letters and digits are lines.
use base64::{engine::general_purpose::STANDARD, Engine};

/// The gap between two letters and the width of a line; capitals are 100 units high.
const GAP: f64 = 28.0;
const PEN: u32 = 17;

/// The width of a character and its lines.
fn glyph(letter: char) -> Option<(u32, &'static str)> {
    Some(match letter {
        '0' | 'O' => (60, "M30 0Q60 0 60 32V68Q60 100 30 100Q0 100 0 68V32Q0 0 30 0Z"),
        '1' => (32, "M4 20L32 0V100"),
        '2' => (60, "M2 28Q2 0 30 0Q58 0 58 28Q58 45 40 62L2 100H60"),
        '3' => (60, "M4 16Q12 0 30 0Q57 0 57 25Q57 48 28 48Q60 48 60 74Q60 100 30 100Q8 100 1 82"),
        '4' => (64, "M46 100V0L0 68H64"),
        '5' => (60, "M54 0H10L6 46Q16 36 32 36Q60 36 60 68Q60 100 30 100Q8 100 1 84"),
        '6' => (60, "M52 6Q46 0 34 0Q0 0 0 55V68Q0 100 30 100Q60 100 60 69Q60 40 31 40Q6 40 0 62"),
        '7' => (60, "M0 0H60L22 100"),
        '8' => (60, "M30 46Q4 46 4 23Q4 0 30 0Q56 0 56 23Q56 46 30 46Q60 46 60 73Q60 100 30 100Q0 100 0 73Q0 46 30 46Z"),
        '9' => (60, "M8 94Q14 100 26 100Q60 100 60 45V32Q60 0 30 0Q0 0 0 31Q0 60 29 60Q54 60 60 38"),
        'A' => (68, "M0 100L34 0L68 100M12 66H56"),
        'B' => (60, "M0 0V100H32Q60 100 60 73Q60 47 32 47H0M32 47Q55 47 55 23Q55 0 30 0H0"),
        'C' => (60, "M60 22Q52 0 31 0Q0 0 0 35V65Q0 100 31 100Q52 100 60 78"),
        'D' => (60, "M0 0V100H24Q60 100 60 62V38Q60 0 24 0Z"),
        'E' => (54, "M54 0H0V100H54M0 48H46"),
        'F' => (54, "M54 0H0V100M0 48H46"),
        'G' => (60, "M59 22Q52 0 31 0Q0 0 0 35V65Q0 100 31 100Q60 100 60 70V54H34"),
        'H' => (60, "M0 0V100M60 0V100M0 48H60"),
        'I' => (0, "M0 0V100"),
        'J' => (48, "M48 0V72Q48 100 24 100Q0 100 0 72"),
        'K' => (60, "M0 0V100M58 0L0 62M22 40L60 100"),
        'L' => (52, "M0 0V100H52"),
        'M' => (72, "M0 100V0L36 62L72 0V100"),
        'N' => (60, "M0 100V0L60 100V0"),
        'P' => (60, "M0 100V0H32Q60 0 60 28Q60 56 32 56H0"),
        'Q' => (60, "M30 0Q60 0 60 32V68Q60 100 30 100Q0 100 0 68V32Q0 0 30 0ZM36 74L62 106"),
        'R' => (60, "M0 100V0H32Q60 0 60 28Q60 56 32 56H0M32 56L60 100"),
        'S' => (60, "M57 20Q50 0 30 0Q3 0 3 25Q3 44 30 49Q60 54 60 76Q60 100 31 100Q6 100 0 78"),
        'T' => (64, "M0 0H64M32 0V100"),
        'U' => (60, "M0 0V66Q0 100 30 100Q60 100 60 66V0"),
        'V' => (66, "M0 0L33 100L66 0"),
        'W' => (88, "M0 0L22 100L44 22L66 100L88 0"),
        'X' => (62, "M0 0L62 100M62 0L0 100"),
        'Y' => (64, "M0 0L32 50L64 0M32 50V100"),
        'Z' => (60, "M0 0H60L0 100H60"),
        _ => return None,
    })
}

/// Capitals or digits around the point (`x`, `y`). Other characters are left out.
pub fn text(text: &str, x: f64, y: f64, height: f64, colour: &str) -> String {
    let glyphs: Vec<(u32, &str)> = text.chars().filter_map(glyph).collect();
    let width: f64 = glyphs.iter().map(|(width, _)| f64::from(*width) + GAP).sum::<f64>() - GAP;
    let scale = height / 100.0;
    let mut out = format!(
        r#"<g transform="translate({:.1} {:.1}) scale({scale:.3})" fill="none" stroke="{colour}" stroke-width="{PEN}" stroke-linejoin="round">"#,
        x - width * scale / 2.0,
        y - height / 2.0,
    );
    let mut left = 0.0;
    for (width, lines) in glyphs {
        out.push_str(&format!(r#"<path transform="translate({left:.0} 0)" d="{lines}"/>"#));
        left += f64::from(width) + GAP;
    }
    out.push_str("</g>");
    out
}

/// A rectangle at `place` (x and y) with `size` (width and height).
pub fn rect(place: (u32, u32), size: (u32, u32), radius: u32, fill: &str) -> String {
    format!(r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{radius}" fill="{fill}"/>"#, place.0, place.1, size.0, size.1)
}

/// The drawing as the address of a picture.
pub fn uri(width: u32, height: u32, content: &str) -> String {
    let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">{content}</svg>"#);
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

/// The drawing as a picture in Markdown.
pub fn picture(width: u32, height: u32, content: &str) -> String {
    format!("![]({})", uri(width, height, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_capital_and_digit_has_its_own_lines() {
        for letter in ('A'..='Z').chain('0'..='9') {
            let (_, lines) = glyph(letter).unwrap();
            let numbers: Vec<u32> = lines.split(|mark: char| !mark.is_ascii_digit()).filter_map(|number| number.parse().ok()).collect();
            assert!(numbers.iter().all(|number| *number <= 106) && lines.starts_with('M'), "{letter}");
        }
        assert!(glyph('ж').is_none() && glyph('<').is_none());
    }

    #[test]
    fn text_is_centred_and_never_a_text_element() {
        // Two digits of 60 units with a gap of 28 are 148 units, here half as large.
        let drawn = text("22", 100.0, 100.0, 50.0, "#FFFFFF");
        assert!(drawn.contains("translate(63.0 75.0) scale(0.500)") && drawn.matches("<path").count() == 2, "{drawn}");
        assert!(!text("<&\"🎉", 0.0, 0.0, 10.0, "#000000").contains("path"));
        let picture = picture(10, 20, &rect((1, 2), (3, 4), 5, "#ABCDEF"));
        let encoded = picture.trim_start_matches("![](data:image/svg+xml;base64,").trim_end_matches(')');
        let svg = String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap();
        assert!(svg.contains(r##"<rect x="1" y="2" width="3" height="4" rx="5" fill="#ABCDEF"/>"##), "{svg}");
    }
}
