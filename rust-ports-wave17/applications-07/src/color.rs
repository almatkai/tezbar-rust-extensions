//! Colours as people write them: names of CSS, hex codes with or without #, and rgb(), hsl() and
//! hsv(). Lamps have no transparency, so an alpha value is read and ignored.

/// Red, green and blue from 0 to 255.
pub type Rgb = [f64; 3];

/// Where two names mean one colour, the later one is shown.
const NAMES: [(&str, u32); 149] = [
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4), ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0x000000), ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a), ("burlywood", 0xdeb887), ("burntsienna", 0xea7e5d), ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00), ("chocolate", 0xd2691e), ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c), ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9), ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f), ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000), ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f), ("darkslateblue", 0x483d8b), ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3), ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff), ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520), ("gray", 0x808080),
    ("green", 0x008000), ("greenyellow", 0xadff2f), ("grey", 0x808080), ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c), ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3), ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1), ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899), ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6), ("magenta", 0xff00ff), ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc), ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970), ("mintcream", 0xf5fffa), ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080), ("oldlace", 0xfdf5e6), ("olive", 0x808000),
    ("olivedrab", 0x6b8e23), ("orange", 0xffa500), ("orangered", 0xff4500), ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98), ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6), ("purple", 0x800080),
    ("rebeccapurple", 0x663399), ("red", 0xff0000), ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072), ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee), ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0), ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("slategrey", 0x708090),
    ("snow", 0xfffafa), ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080),
    ("thistle", 0xd8bfd8), ("tomato", 0xff6347), ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3),
    ("white", 0xffffff), ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];

fn split(code: u32) -> Rgb {
    [16, 8, 0].map(|shift| f64::from((code >> shift) & 0xff))
}

fn code([red, green, blue]: Rgb) -> u32 {
    let byte = |part: f64| part.round().clamp(0.0, 255.0) as u32;
    (byte(red) << 16) | (byte(green) << 8) | byte(blue)
}

/// "#rrggbb".
pub fn hex(rgb: Rgb) -> String {
    format!("#{:06x}", code(rgb))
}

/// The CSS name of a colour, or its hex code.
pub fn name(rgb: Rgb) -> String {
    let wanted = code(rgb);
    NAMES.iter().rev().find(|(_, code)| *code == wanted).map_or_else(|| hex(rgb), |(name, _)| (*name).into())
}

/// Hue from 0 to 360, saturation and value from 0 to 1.
pub fn to_hsv(rgb: Rgb) -> [f64; 3] {
    let [red, green, blue] = rgb.map(|part| part / 255.0);
    let (most, least) = (red.max(green).max(blue), red.min(green).min(blue));
    let spread = most - least;
    let turn = if spread == 0.0 {
        0.0
    } else if most == red {
        (green - blue) / spread + if green < blue { 6.0 } else { 0.0 }
    } else if most == green {
        (blue - red) / spread + 2.0
    } else {
        (red - green) / spread + 4.0
    };
    [turn * 60.0, if most == 0.0 { 0.0 } else { spread / most }, most]
}

pub fn from_hsv([hue, saturation, value]: [f64; 3]) -> Rgb {
    let part = |shift: f64| {
        let k = (shift + hue / 60.0).rem_euclid(6.0);
        255.0 * (value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0))
    };
    [part(5.0), part(3.0), part(1.0)]
}

fn from_hsl([hue, saturation, light]: [f64; 3]) -> Rgb {
    let value = light + saturation * light.min(1.0 - light);
    let saturation = if value == 0.0 { 0.0 } else { 2.0 * (1.0 - light / value) };
    from_hsv([hue, saturation, value])
}

/// A part of rgb(), hsl() or hsv() as a share of `most`. "50%" and 0.5 are both half of it where
/// a share is meant, and 1.0 with a point is all of it.
fn share(raw: &str, most: f64, shares: bool) -> Option<f64> {
    let (number, percent) = match raw.strip_suffix('%') {
        Some(number) => (number, true),
        None => (raw, false),
    };
    let digits = number.trim_start_matches(['-', '+']);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let value: f64 = number.parse().ok()?;
    let all = value == 1.0 && number.contains('.');
    Some(match (percent, shares) {
        (true, _) => value.clamp(0.0, 100.0) / 100.0,
        _ if all => 1.0,
        (false, true) if value <= 1.0 => value.max(0.0),
        (false, true) => value.min(100.0) / 100.0,
        (false, false) => value.clamp(0.0, most) / most,
    })
}

fn call(text: &str) -> Option<Rgb> {
    let (kind, rest) = (text.get(..3)?, text.get(3..)?);
    let rest = rest.strip_prefix('a').unwrap_or(rest);
    if !rest.starts_with(|c: char| c == '(' || c.is_whitespace()) {
        return None;
    }
    let parts: Vec<&str> = rest.split(|c: char| "(),|".contains(c) || c.is_whitespace()).filter(|part| !part.is_empty()).collect();
    if !(3..=4).contains(&parts.len()) {
        return None;
    }
    if kind == "rgb" {
        return Some([share(parts[0], 255.0, false)? * 255.0, share(parts[1], 255.0, false)? * 255.0, share(parts[2], 255.0, false)? * 255.0]);
    }
    let read = [share(parts[0], 360.0, false)? % 1.0 * 360.0, share(parts[1], 1.0, true)?, share(parts[2], 1.0, true)?];
    match kind {
        "hsl" => Some(from_hsl(read)),
        "hsv" => Some(from_hsv(read)),
        _ => None,
    }
}

pub fn parse(text: &str) -> Option<Rgb> {
    let text = text.trim().to_lowercase();
    if text.len() > 100 {
        return None;
    }
    if let Some((_, code)) = NAMES.iter().find(|(name, _)| *name == text) {
        return Some(split(*code));
    }
    let digits = text.strip_prefix('#').unwrap_or(&text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return call(&text);
    }
    match digits.len() {
        3 | 4 => {
            let short = u32::from_str_radix(&digits[..3], 16).ok()?;
            Some([8, 4, 0].map(|shift| f64::from(((short >> shift) & 0xf) * 17)))
        }
        6 | 8 => u32::from_str_radix(&digits[..6], 16).ok().map(split),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_read_as_people_write_them() {
        for (text, wanted) in [
            ("Red", "#ff0000"), (" SkyBlue ", "#87ceeb"), ("#f00", "#ff0000"), ("0f08", "#00ff00"), ("ff000080", "#ff0000"), ("#1E90FF", "#1e90ff"),
            ("rgb(255, 0, 0)", "#ff0000"), ("rgb 255 128 0", "#ff8000"), ("rgba(100%, 0%, 50%, 0.5)", "#ff0080"), ("rgb(300, -5, 0)", "#ff0000"),
            ("hsl(0, 100%, 50%)", "#ff0000"), ("hsl(120, 1.0, 0.25)", "#008000"), ("hsl(240, 50, 50)", "#4040bf"), ("hsl(360, 100%, 50%)", "#ff0000"),
            ("hsv(60, 100%, 100%)", "#ffff00"), ("hsva(300, 1, 1, 1)", "#ff00ff"), ("hsl(0, 0%, 0%)", "#000000"),
        ] {
            assert_eq!(parse(text).map(hex).as_deref(), Some(wanted), "{text}");
        }
        for bad in ["", "#", "#12", "12345", "reddish", "rgb(1,2)", "rgb(1,2,3,4,5)", "rgb(a,b,c)", "hsx(1,2,3)", "rgb(1..2,2,3)", "красный", "éé", "rgb(inf,1,1)", "transparent"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_and_shades_are_found() {
        for (text, wanted) in [("aqua", "cyan"), ("fuchsia", "magenta"), ("gray", "grey"), ("#ff0000", "red"), ("#123456", "#123456"), ("hsl(0,100%,50%)", "red")] {
            assert_eq!(name(parse(text).unwrap()), wanted);
        }
        assert_eq!(to_hsv(split(0xff8000)).map(|part| (part * 100.0).round()), [3012.0, 100.0, 100.0]);
        assert_eq!(to_hsv(split(0)), [0.0; 3]);
        for (name, code) in NAMES {
            assert_eq!(super::code(from_hsv(to_hsv(split(code)))), code, "{name}");
        }
        assert!(NAMES.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }
}
