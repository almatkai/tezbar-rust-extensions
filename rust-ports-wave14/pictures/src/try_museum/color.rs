//! Reading colours from text, and comparing them the way people see them (OKLab).

pub type Rgb = [u8; 3];

/// CSS colour names and their values, as defined by the CSS Color specification.
const NAMES: &str = "aliceblue f0f8ff antiquewhite faebd7 aqua 00ffff aquamarine 7fffd4 azure f0ffff beige f5f5dc bisque ffe4c4 \
black 000000 blanchedalmond ffebcd blue 0000ff blueviolet 8a2be2 brown a52a2a burlywood deb887 cadetblue 5f9ea0 chartreuse 7fff00 \
chocolate d2691e coral ff7f50 cornflowerblue 6495ed cornsilk fff8dc crimson dc143c cyan 00ffff darkblue 00008b darkcyan 008b8b \
darkgoldenrod b8860b darkgray a9a9a9 darkgreen 006400 darkgrey a9a9a9 darkkhaki bdb76b darkmagenta 8b008b darkolivegreen 556b2f \
darkorange ff8c00 darkorchid 9932cc darkred 8b0000 darksalmon e9967a darkseagreen 8fbc8f darkslateblue 483d8b darkslategray 2f4f4f \
darkslategrey 2f4f4f darkturquoise 00ced1 darkviolet 9400d3 deeppink ff1493 deepskyblue 00bfff dimgray 696969 dimgrey 696969 \
dodgerblue 1e90ff firebrick b22222 floralwhite fffaf0 forestgreen 228b22 fuchsia ff00ff gainsboro dcdcdc ghostwhite f8f8ff gold ffd700 \
goldenrod daa520 gray 808080 green 008000 greenyellow adff2f grey 808080 honeydew f0fff0 hotpink ff69b4 indianred cd5c5c indigo 4b0082 \
ivory fffff0 khaki f0e68c lavender e6e6fa lavenderblush fff0f5 lawngreen 7cfc00 lemonchiffon fffacd lightblue add8e6 lightcoral f08080 \
lightcyan e0ffff lightgoldenrodyellow fafad2 lightgray d3d3d3 lightgreen 90ee90 lightgrey d3d3d3 lightpink ffb6c1 lightsalmon ffa07a \
lightseagreen 20b2aa lightskyblue 87cefa lightslategray 778899 lightslategrey 778899 lightsteelblue b0c4de lightyellow ffffe0 \
lime 00ff00 limegreen 32cd32 linen faf0e6 magenta ff00ff maroon 800000 mediumaquamarine 66cdaa mediumblue 0000cd mediumorchid ba55d3 \
mediumpurple 9370db mediumseagreen 3cb371 mediumslateblue 7b68ee mediumspringgreen 00fa9a mediumturquoise 48d1cc mediumvioletred c71585 \
midnightblue 191970 mintcream f5fffa mistyrose ffe4e1 moccasin ffe4b5 navajowhite ffdead navy 000080 oldlace fdf5e6 olive 808000 \
olivedrab 6b8e23 orange ffa500 orangered ff4500 orchid da70d6 palegoldenrod eee8aa palegreen 98fb98 paleturquoise afeeee \
palevioletred db7093 papayawhip ffefd5 peachpuff ffdab9 peru cd853f pink ffc0cb plum dda0dd powderblue b0e0e6 purple 800080 \
rebeccapurple 663399 red ff0000 rosybrown bc8f8f royalblue 4169e1 saddlebrown 8b4513 salmon fa8072 sandybrown f4a460 seagreen 2e8b57 \
seashell fff5ee sienna a0522d silver c0c0c0 skyblue 87ceeb slateblue 6a5acd slategray 708090 slategrey 708090 snow fffafa \
springgreen 00ff7f steelblue 4682b4 tan d2b48c teal 008080 thistle d8bfd8 tomato ff6347 turquoise 40e0d0 violet ee82ee wheat f5deb3 \
white ffffff whitesmoke f5f5f5 yellow ffff00 yellowgreen 9acd32";

pub fn hex(color: Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

/// `abc`, `aabbcc`, or with an opaque alpha value at the end.
fn digits(text: &str) -> Option<Rgb> {
    if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let long = match text.len() {
        3 | 4 => text.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => text.to_owned(),
        _ => return None,
    };
    let value = u32::from_str_radix(long.get(..6)?, 16).ok()?;
    let opaque = long.get(6..).is_none_or(|alpha| alpha.is_empty() || alpha.eq_ignore_ascii_case("ff"));
    opaque.then_some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

fn number(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// The numbers inside `name(...)`; an alpha value is accepted only when it means opaque.
fn arguments<'a>(text: &'a str, name: &str) -> Option<[&'a str; 3]> {
    let inner = text.strip_prefix(name)?;
    let inner = inner.strip_prefix('a').unwrap_or(inner).trim_start().strip_prefix('(')?.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split([',', ' ', '/', '\t']).filter(|part| !part.is_empty()).collect();
    match parts[..] {
        [a, b, c] => Some([a, b, c]),
        [a, b, c, "1" | "1.0" | "100%"] => Some([a, b, c]),
        _ => None,
    }
}

fn channel(text: &str) -> Option<u8> {
    let value = match text.strip_suffix('%') {
        Some(share) => number(share)? * 255.0 / 100.0,
        None => number(text)?,
    };
    (-0.5..=255.5).contains(&value).then(|| value.round().clamp(0.0, 255.0) as u8)
}

fn from_hsl(parts: [&str; 3]) -> Option<Rgb> {
    let hue = number(parts[0].trim_end_matches("deg"))?.rem_euclid(360.0);
    let share = |text: &str| number(text.trim_end_matches('%')).filter(|n| (0.0..=100.0).contains(n)).map(|n| n / 100.0);
    let (saturation, light) = (share(parts[1])?, share(parts[2])?);
    let one = |n: f64| {
        let k = (n + hue / 30.0) % 12.0;
        let value = light - saturation * light.min(1.0 - light) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (value * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Some([one(0.0), one(8.0), one(4.0)])
}

/// A whole text that is one opaque colour.
pub fn parse(text: &str) -> Option<Rgb> {
    let text = text.trim().trim_end_matches(';').trim();
    if text.is_empty() || text.len() > 80 {
        return None;
    }
    let text = text.to_ascii_lowercase();
    if let Some(color) = digits(text.strip_prefix('#').unwrap_or(&text)) {
        return Some(color);
    }
    if let Some([r, g, b]) = arguments(&text, "rgb") {
        return Some([channel(r)?, channel(g)?, channel(b)?]);
    }
    if let Some(parts) = arguments(&text, "hsl") {
        return from_hsl(parts);
    }
    let mut names = NAMES.split_whitespace();
    while let (Some(name), Some(value)) = (names.next(), names.next()) {
        if name == text {
            return digits(value);
        }
    }
    None
}

/// The first colour in a longer text, for example in a line of CSS.
pub fn find(text: &str) -> Option<Rgb> {
    if let Some(color) = parse(text) {
        return Some(color);
    }
    let text: String = text.chars().take(20_000).collect::<String>().to_ascii_lowercase();
    for (at, c) in text.char_indices() {
        let rest = &text[at..];
        let found = if c == '#' {
            let end = rest[1..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(rest.len(), |n| n + 1);
            digits(&rest[1..end])
        } else if rest.starts_with("rgb") || rest.starts_with("hsl") {
            rest.find(')').filter(|end| *end < 80).and_then(|end| parse(&rest[..=end]))
        } else {
            None
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

#[derive(Clone, Copy)]
pub struct Lab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

impl Lab {
    pub fn chroma(self) -> f64 {
        self.a.hypot(self.b)
    }

    pub fn distance(self, other: Lab) -> f64 {
        ((self.l - other.l).powi(2) + (self.a - other.a).powi(2) + (self.b - other.b).powi(2)).sqrt()
    }
}

/// sRGB to OKLab, with the published matrices.
pub fn lab(color: Rgb) -> Lab {
    let [r, g, b] = color.map(|c| {
        let c = f64::from(c) / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    });
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_994 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    Lab {
        l: 0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
        a: 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
        b: 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
    }
}

/// How well a palette (colour and share in percent) fits a colour. `None` when it does not fit;
/// smaller is better. The second value is the distance to the nearest palette colour.
pub fn score(wanted: Lab, palette: &[(Lab, f64)]) -> (Option<f64>, f64) {
    let chroma = wanted.chroma();
    let mut nearest = f64::INFINITY;
    let mut fitting = f64::INFINITY;
    let mut coverage = 0.0;
    for (color, share) in palette {
        let distance = wanted.distance(*color);
        nearest = nearest.min(distance);
        let other = color.chroma();
        let same_family = if chroma < 0.018 {
            other <= 0.06
        } else if chroma <= 0.035 {
            true
        } else {
            let aligned = wanted.a * color.a + wanted.b * color.b;
            other >= (0.45 * chroma).max(0.02) && aligned >= 0.5 * chroma * other
        };
        if same_family {
            fitting = fitting.min(distance);
            if distance < 0.13 {
                coverage += share / 100.0 * (1.0 - (distance / 0.13).powi(2)).powi(2);
            }
        }
    }
    let fits = fitting <= 0.025 || (fitting <= 0.09 && coverage >= 0.07);
    (fits.then_some(fitting * 0.65 - coverage * 0.08), nearest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_read_in_every_notation() {
        for (text, expected) in [
            ("#B35A43", "#B35A43"),
            ("b35a43", "#B35A43"),
            ("#f00", "#FF0000"),
            ("#f00f", "#FF0000"),
            ("rgb(179, 90, 67)", "#B35A43"),
            ("RGB(179 90 67 / 100%)", "#B35A43"),
            ("rgba(100%,0%,50%,1)", "#FF0080"),
            ("hsl(120, 100%, 50%)", "#00FF00"),
            ("hsl(-120deg 100% 50%)", "#0000FF"),
            ("hsl(0,0%,50%)", "#808080"),
            (" Teal; ", "#008080"),
            ("rebeccapurple", "#663399"),
        ] {
            assert_eq!(parse(text).map(hex).as_deref(), Some(expected), "{text}");
        }
        let long = "f".repeat(100_000);
        for bad in ["", "#", "#ff", "#ff000080", "rgb(300,0,0)", "rgb(1,2)", "rgba(1,2,3,0.5)", "hsl(0,200%,5%)", "красный", "🎨", &long, "rgb(nan,1,1)"] {
            assert_eq!(parse(bad), None, "{bad:.20}");
        }
    }

    #[test]
    fn the_first_colour_in_a_text_is_found() {
        assert_eq!(find("цвет: #1a2b3c; color: #fff").map(hex).as_deref(), Some("#1A2B3C"));
        assert_eq!(find("a { color: rgb(1, 2, 3) }").map(hex).as_deref(), Some("#010203"));
        for none in ["#header is nice", "rgb(", "жж#", "nothing red here"] {
            assert_eq!(find(none), None, "{none}");
        }
    }

    #[test]
    fn the_name_table_is_complete() {
        let parts: Vec<&str> = NAMES.split_whitespace().collect();
        assert_eq!(parts.len(), 148 * 2);
        assert!(parts.chunks(2).all(|pair| pair[1].len() == 6 && digits(pair[1]).is_some()));
    }

    #[test]
    fn close_palettes_win() {
        let red = lab([200, 40, 40]);
        let of = |colors: &[(Rgb, f64)]| colors.iter().map(|(c, share)| (lab(*c), *share)).collect::<Vec<_>>();
        let same = score(red, &of(&[([200, 40, 40], 30.0)]));
        let near = score(red, &of(&[([215, 60, 50], 30.0)]));
        assert!(same.0.unwrap() < near.0.unwrap() && same.1 < 1e-9);
        assert_eq!(score(red, &of(&[([40, 60, 200], 90.0)])).0, None);
        assert_eq!(score(red, &[]), (None, f64::INFINITY));
        let white = lab([255, 255, 255]);
        assert!((white.l - 1.0).abs() < 1e-3 && white.chroma() < 1e-3);
    }
}
