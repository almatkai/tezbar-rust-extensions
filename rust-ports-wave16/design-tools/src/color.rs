//! Colours as the lane needs them: hex codes, and a dot of a colour for list rows.
use crate::shared;
use serde_json::{json, Value};

pub type Rgb = [u8; 3];

/// `#rgb` or `#rrggbb`, with or without the `#`.
pub fn parse_hex(text: &str) -> Option<Rgb> {
    let text = text.trim();
    let digits: Vec<u8> = text
        .strip_prefix('#')
        .unwrap_or(text)
        .chars()
        .map(|c| c.to_digit(16).and_then(|n| u8::try_from(n).ok()))
        .collect::<Option<_>>()?;
    match digits[..] {
        [r, g, b] => Some([r * 17, g * 17, b * 17]),
        [a, b, c, d, e, f] => Some([a * 16 + b, c * 16 + d, e * 16 + f]),
        _ => None,
    }
}

pub fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// A round sample of a colour. The ring keeps it visible on a background of the same colour.
pub fn dot(rgb: Rgb, opacity: f64) -> Value {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\">\
         <circle cx=\"32\" cy=\"32\" r=\"26\" fill=\"{}\" fill-opacity=\"{opacity}\" stroke=\"#8e8e93\" \
         stroke-width=\"3\" stroke-opacity=\"0.6\"/></svg>",
        hex(rgb)
    );
    json!({"source": shared::data_uri(&svg)})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_codes_are_read_in_both_lengths() {
        assert_eq!(parse_hex(" #0Af "), Some([0, 170, 255]));
        assert_eq!(parse_hex("1e90ff").map(hex).as_deref(), Some("#1e90ff"));
        for bad in ["", "#", "12", "12345", "ggg", "#ццц", "🎨🎨🎨", "1234567"] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
    }
}
