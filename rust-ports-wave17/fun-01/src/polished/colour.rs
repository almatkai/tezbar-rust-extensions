//! Colours: reading them from text, writing them and changing them.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colour {
    /// Red, green and blue from 0 to 255.
    pub rgb: [f64; 3],
    /// From 0 (invisible) to 1.
    pub alpha: f64,
}

/// Up to `places` decimals, without zeros at the end.
pub fn number(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    if text == "-0" { "0".into() } else { text.to_owned() }
}

/// Hue in degrees and two shares from 0 to 1.
fn from_hsl(hue: f64, saturation: f64, lightness: f64) -> [f64; 3] {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let sector = hue.rem_euclid(360.0) / 60.0;
    let second = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let (red, green, blue) = match sector as u8 {
        0 => (chroma, second, 0.0),
        1 => (second, chroma, 0.0),
        2 => (0.0, chroma, second),
        3 => (0.0, second, chroma),
        4 => (second, 0.0, chroma),
        _ => (chroma, 0.0, second),
    };
    let base = lightness - chroma / 2.0;
    [red, green, blue].map(|part| ((part + base) * 255.0).clamp(0.0, 255.0))
}

/// One number of `rgb(...)` or `hsl(...)`; a percentage counts as a part of `whole`.
fn part(text: &str, whole: f64) -> Option<f64> {
    let value = match text.strip_suffix('%') {
        Some(share) => share.trim().parse::<f64>().ok()? / 100.0 * whole,
        None => text.parse::<f64>().ok()?,
    };
    value.is_finite().then_some(value)
}

fn within(value: f64, limit: f64) -> Option<f64> {
    (0.0..=limit).contains(&value).then_some(value)
}

impl Colour {
    pub fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { rgb: [red, green, blue].map(f64::from), alpha: 1.0 }
    }

    /// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`; the `#` may be missing.
    pub fn from_hex(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('#').unwrap_or(text);
        let digits: Vec<u32> = text.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
        let bytes: Vec<f64> = match digits.len() {
            3 | 4 => digits.iter().map(|digit| f64::from(digit * 17)).collect(),
            6 | 8 => digits.as_chunks::<2>().0.iter().map(|[high, low]| f64::from(high * 16 + low)).collect(),
            _ => return None,
        };
        let (rgb, alpha) = bytes.split_first_chunk::<3>()?;
        Some(Self { rgb: *rgb, alpha: alpha.first().map_or(1.0, |alpha| alpha / 255.0) })
    }

    /// Any usual way to write a colour in CSS.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        if text.starts_with('#') {
            return Self::from_hex(&text);
        }
        if text == "transparent" {
            return Some(Self { rgb: [0.0; 3], alpha: 0.0 });
        }
        let Some((kind, inside)) = text.split_once('(') else {
            return NAMES.iter().find(|(name, _)| *name == text).map(|(_, code)| Self::from_number(*code));
        };
        let inside = inside.strip_suffix(')')?;
        let parts: Vec<&str> = inside.split([',', '/', ' ']).map(str::trim).filter(|part| !part.is_empty()).collect();
        let (first, second, third, alpha) = match parts.as_slice() {
            [first, second, third] => (first, second, third, "1"),
            [first, second, third, alpha] => (first, second, third, *alpha),
            _ => return None,
        };
        let alpha = within(part(alpha, 1.0)?, 1.0)?;
        let rgb = match kind.trim() {
            "rgb" | "rgba" => {
                let level = |text| within(part(text, 255.0)?, 255.0);
                [level(first)?, level(second)?, level(third)?]
            }
            "hsl" | "hsla" => {
                let hue = part(first.strip_suffix("deg").unwrap_or(first), 360.0)?;
                // CSS wants a percentage here; a plain number means the same.
                let share = |text: &str| within(part(text.trim_end_matches('%'), 1.0)?, 100.0).map(|share| share / 100.0);
                from_hsl(hue, share(second)?, share(third)?)
            }
            _ => return None,
        };
        Some(Self { rgb, alpha })
    }

    fn from_number(code: u32) -> Self {
        let [_, red, green, blue] = code.to_be_bytes();
        Self::new(red, green, blue)
    }

    pub fn hsl(&self) -> (f64, f64, f64) {
        let [red, green, blue] = self.rgb.map(|part| part / 255.0);
        let (high, low) = (red.max(green).max(blue), red.min(green).min(blue));
        let (lightness, range) = ((high + low) / 2.0, high - low);
        if range <= f64::EPSILON {
            return (0.0, 0.0, lightness);
        }
        let hue = if high == red {
            (green - blue) / range
        } else if high == green {
            (blue - red) / range + 2.0
        } else {
            (red - green) / range + 4.0
        };
        (60.0 * hue.rem_euclid(6.0), range / (1.0 - (2.0 * lightness - 1.0).abs()), lightness)
    }

    fn with_hsl(&self, change: impl Fn(f64, f64, f64) -> (f64, f64, f64)) -> Self {
        let (hue, saturation, lightness) = self.hsl();
        let (hue, saturation, lightness) = change(hue, saturation, lightness);
        Self { rgb: from_hsl(hue, saturation.clamp(0.0, 1.0), lightness.clamp(0.0, 1.0)), alpha: self.alpha }
    }

    pub fn lighter(&self, amount: f64) -> Self {
        self.with_hsl(|hue, saturation, lightness| (hue, saturation, lightness + amount))
    }

    pub fn complement(&self) -> Self {
        self.with_hsl(|hue, saturation, lightness| (hue + 180.0, saturation, lightness))
    }

    pub fn grey(&self) -> Self {
        self.with_hsl(|hue, _, lightness| (hue, 0.0, lightness))
    }

    pub fn inverted(&self) -> Self {
        Self { rgb: self.rgb.map(|part| 255.0 - part), alpha: self.alpha }
    }

    pub fn clearer(&self, amount: f64) -> Self {
        Self { alpha: (self.alpha - amount).clamp(0.0, 1.0), ..*self }
    }

    /// Black or white, whichever is easier to read on this colour.
    pub fn readable(&self) -> Self {
        if self.luminance() > 0.179 { Self::new(0, 0, 0) } else { Self::new(255, 255, 255) }
    }

    /// The relative luminance of WCAG 2.
    fn luminance(&self) -> f64 {
        let [red, green, blue] = self.rgb.map(|part| {
            let part = part / 255.0;
            if part <= 0.03928 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    }

    /// This colour as it looks on a solid background.
    pub fn over(&self, background: &Self) -> Self {
        let mut rgb = background.rgb;
        for (under, own) in rgb.iter_mut().zip(self.rgb) {
            *under = own * self.alpha + *under * (1.0 - self.alpha);
        }
        Self { rgb, alpha: 1.0 }
    }

    /// The contrast ratio of WCAG 2, from 1 to 21.
    pub fn contrast(&self, other: &Self) -> f64 {
        let (one, two) = (self.luminance(), other.luminance());
        (one.max(two) + 0.05) / (one.min(two) + 0.05)
    }

    fn bytes(&self) -> [u8; 3] {
        self.rgb.map(|part| part.round() as u8)
    }

    pub fn hex(&self) -> String {
        let [red, green, blue] = self.bytes();
        let alpha = if self.alpha < 1.0 { format!("{:02x}", (self.alpha * 255.0).round() as u8) } else { String::new() };
        format!("#{red:02x}{green:02x}{blue:02x}{alpha}")
    }

    pub fn css_rgb(&self) -> String {
        let [red, green, blue] = self.bytes();
        if self.alpha < 1.0 {
            format!("rgba({red}, {green}, {blue}, {})", number(self.alpha, 3))
        } else {
            format!("rgb({red}, {green}, {blue})")
        }
    }

    pub fn css_hsl(&self) -> String {
        let (hue, saturation, lightness) = self.hsl();
        let parts = format!("{}, {}%, {}%", number(hue, 1), number(saturation * 100.0, 1), number(lightness * 100.0, 1));
        if self.alpha < 1.0 { format!("hsla({parts}, {})", number(self.alpha, 3)) } else { format!("hsl({parts})") }
    }
}

/// The colour names of CSS Color 4.
const NAMES: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4), ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0x000000), ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a), ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e), ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c),
    ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b), ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b), ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000), ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b), ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff), ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520), ("gray", 0x808080), ("green", 0x008000),
    ("greenyellow", 0xadff2f), ("grey", 0x808080), ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa), ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080), ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3), ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3), ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899), ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32), ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff), ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd), ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970), ("mintcream", 0xf5fffa), ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead), ("navy", 0x000080), ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500), ("orangered", 0xff4500), ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9), ("peru", 0xcd853f),
    ("pink", 0xffc0cb), ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6), ("purple", 0x800080), ("rebeccapurple", 0x663399),
    ("red", 0xff0000), ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("slategrey", 0x708090), ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080), ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347), ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Colour {
        Colour::parse(text).unwrap_or_else(|| panic!("{text}"))
    }

    #[test]
    fn every_notation_is_read() {
        let blue = "#6495ed";
        for text in ["#6495ED", " cornflowerblue ", "rgb(100, 149, 237)", "rgb(100 149 237 / 1)", "RGBA(100,149,237,100%)", "hsl(218.5, 79.2%, 66.1%)", "hsl(218.5deg 79.2 66.1)", "hsl(-141.5, 79.2%, 66.1%)"] {
            assert_eq!(read(text).hex(), blue, "{text}");
        }
        assert_eq!((read("#fff").hex(), read("#0008").css_rgb()), ("#ffffff".into(), "rgba(0, 0, 0, 0.533)".into()));
        assert_eq!(Colour::from_hex("abc"), Colour::from_hex("#aabbcc"));
        assert_eq!(read("transparent").alpha, 0.0);
    }

    #[test]
    fn other_text_is_refused() {
        for text in ["", "#", "#12", "#12345", "#ggg", "#ффф", "rgb(1,2)", "rgb(1,2,3,4,5)", "rgb(256,0,0)", "rgb(-1,0,0)", "rgb(NaN,0,0)", "rgb(1,2,3", "hsl(1,200%,3%)", "hsl(inf,2%,3%)", "lab(1,2,3)", "blue!", "🎨", "rgb(1,2,3,2)"] {
            assert_eq!(Colour::parse(text), None, "{text}");
        }
        assert_eq!(Colour::parse(&"(".repeat(100_000)), None);
    }

    #[test]
    fn hsl_there_and_back() {
        for (name, code) in NAMES {
            let colour = read(name);
            let (hue, saturation, lightness) = colour.hsl();
            let back = Colour { rgb: from_hsl(hue, saturation, lightness), alpha: 1.0 };
            assert_eq!(back.hex(), format!("#{code:06x}"), "{name}");
        }
        assert_eq!(NAMES.len(), 148);
        assert_eq!(read("#6495ed").css_hsl(), "hsl(218.5, 79.2%, 66.1%)");
        assert_eq!((read("red").css_hsl(), read("grey").css_hsl()), ("hsl(0, 100%, 50%)".into(), "hsl(0, 0%, 50.2%)".into()));
    }

    #[test]
    fn changes() {
        let red = read("#cc3333");
        assert_eq!((red.lighter(0.2).hex(), red.lighter(-0.2).hex()), ("#e08585".into(), "#7a1f1f".into()));
        assert_eq!((red.lighter(1.0).hex(), red.lighter(-1.0).hex()), ("#ffffff".into(), "#000000".into()));
        assert_eq!((red.complement().hex(), red.inverted().hex(), red.grey().hex()), ("#33cccc".into(), "#33cccc".into(), "#808080".into()));
        assert_eq!((red.clearer(0.25).css_rgb(), red.clearer(2.0).alpha), ("rgba(204, 51, 51, 0.75)".into(), 0.0));
        assert_eq!((read("yellow").readable().hex(), read("navy").readable().hex()), ("#000000".into(), "#ffffff".into()));
    }

    #[test]
    fn contrast_follows_wcag() {
        let (black, white) = (read("black"), read("white"));
        assert_eq!((black.contrast(&white), white.contrast(&white)), (21.0, 1.0));
        // The well-known pair: #777 on white just fails AA, #767676 just passes.
        assert!(read("#777").contrast(&white) < 4.5 && read("#767676").contrast(&white) >= 4.5);
        assert_eq!(read("rgba(0,0,0,0.5)").over(&white).hex(), "#808080");
    }
}
