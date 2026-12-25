//! Colours as `0xRRGGBB`: names, whites by temperature, and the patterns for lights with segments.
use std::collections::BTreeMap;

pub type Rgb = u32;

/// The cloud takes ten commands per light and minute, and a colour is one of them. One is left over,
/// so that switching the light off right afterwards still works.
pub const MOST_BANDS: usize = 9;

/// Words for searching a colour and for guessing the colours of a snapshot from its name.
const WORDS: &[(&str, Rgb)] = &[
    ("amber", 0xFFB300), ("aqua", 0x00E5EE), ("autumn", 0xC8641E), ("beige", 0xF0E6CC), ("black", 0x101010), ("blood", 0x8A0A0A),
    ("blue", 0x1E50FF), ("bordeaux", 0x6E1423), ("brown", 0x8B5A2B), ("candle", 0xFF9A3C), ("cherry", 0xD2143C), ("chocolate", 0x6B3E1E),
    ("christmas", 0xC81E1E), ("cold white", 0xDCEBFF), ("cool white", 0xDCEBFF), ("copper", 0xB87038), ("coral", 0xFF7F5A), ("cream", 0xFFF5D7),
    ("cyan", 0x00F0FF), ("dark blue", 0x0A1E96), ("dark green", 0x0A6428), ("dark red", 0x960A14), ("daylight", 0xFFF8F0), ("emerald", 0x32C878),
    ("fire", 0xFF5014), ("forest", 0x1E7832), ("fuchsia", 0xFF14C8), ("gold", 0xFFC81E), ("gray", 0x8C8C8C), ("green", 0x14D23C),
    ("grey", 0x8C8C8C), ("halloween", 0xFF6E0A), ("hot pink", 0xFF4BAA), ("ice", 0xBEEBFF), ("indigo", 0x5014B4), ("ivory", 0xFFFCEB),
    ("lavender", 0xB99BEB), ("lemon", 0xFFF03C), ("light blue", 0x8CC8FF), ("light green", 0x8CF096), ("lilac", 0xC8A0DC), ("lime", 0xB4FF14),
    ("magenta", 0xFF00DC), ("maroon", 0x7D1428), ("mint", 0x8CF5C8), ("moonlight", 0xC3D2F0), ("navy", 0x0F1E78), ("neutral white", 0xFFF0DC),
    ("ocean", 0x0F78BE), ("olive", 0x82822D), ("orange", 0xFF8C14), ("peach", 0xFFC8A0), ("pink", 0xFF82BE), ("plum", 0x8C3C82),
    ("purple", 0x8C28DC), ("raspberry", 0xDC2864), ("red", 0xFF1919), ("rose", 0xFF5F8C), ("ruby", 0xD21450), ("salmon", 0xFA9178),
    ("sand", 0xE1C896), ("sapphire", 0x1450BE), ("scarlet", 0xF52D14), ("silver", 0xC8C8CD), ("sky", 0x78C8FA), ("sky blue", 0x78C8FA),
    ("snow", 0xF5FAFF), ("sunrise", 0xFFA550), ("sunset", 0xFF6432), ("teal", 0x0F9696), ("turquoise", 0x32DCCD), ("ultraviolet", 0x5F0FFF),
    ("violet", 0x9632F0), ("warm white", 0xFFD7A0), ("white", 0xFFFFFF), ("wine", 0x731937), ("yellow", 0xFFE619),
];

pub fn hex(color: Rgb) -> String {
    format!("#{:06X}", color & 0xFF_FFFF)
}

/// `#RRGGBB`.
pub fn parse(text: &str) -> Option<Rgb> {
    let digits = text.trim().strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Rgb::from_str_radix(digits, 16).ok())?
}

pub fn parts(color: Rgb) -> [u8; 3] {
    [(color >> 16) as u8, (color >> 8) as u8, color as u8]
}

pub fn from_parts(parts: [f64; 3]) -> Rgb {
    parts.iter().fold(0, |color, part| (color << 8) | part.round().clamp(0.0, 255.0) as Rgb)
}

/// Hue in degrees, saturation and lightness from 0 to 1.
fn to_hsl(color: Rgb) -> [f64; 3] {
    let [r, g, b] = parts(color).map(|part| f64::from(part) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (light, spread) = ((max + min) / 2.0, max - min);
    if spread == 0.0 {
        return [0.0, 0.0, light];
    }
    let hue = if max == r { (g - b) / spread } else if max == g { (b - r) / spread + 2.0 } else { (r - g) / spread + 4.0 };
    [(hue * 60.0).rem_euclid(360.0), spread / (1.0 - (2.0 * light - 1.0).abs()), light]
}

fn from_hsl([hue, saturation, light]: [f64; 3]) -> Rgb {
    let reach = saturation * light.min(1.0 - light);
    from_parts([0.0, 8.0, 4.0].map(|offset| {
        let place = (offset + hue / 30.0).rem_euclid(12.0);
        255.0 * (light - reach * (place - 3.0).min(9.0 - place).clamp(-1.0, 1.0))
    }))
}

/// Pure colours, evenly spread over the colour wheel.
pub fn wheel(count: u32) -> Vec<Rgb> {
    (0..count).map(|place| from_hsl([f64::from(place) * 360.0 / f64::from(count), 1.0, 0.5])).collect()
}

/// What a white of this temperature looks like. Curve fit by Tanner Helland.
pub fn white(kelvin: u32) -> Rgb {
    let warmth = f64::from(kelvin.clamp(1000, 40_000)) / 100.0;
    let red = if warmth <= 66.0 { 255.0 } else { 329.698_727 * (warmth - 60.0).powf(-0.133_204_76) };
    let green = if warmth <= 66.0 { 99.470_802_6 * warmth.ln() - 161.119_568 } else { 288.122_17 * (warmth - 60.0).powf(-0.075_514_85) };
    let blue = if warmth >= 66.0 { 255.0 } else if warmth <= 19.0 { 0.0 } else { 138.517_731 * (warmth - 10.0).ln() - 305.044_793 };
    from_parts([red, green, blue])
}

/// The colours a search finds, with their names.
pub fn search(query: &str) -> Vec<(String, Rgb)> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return vec![];
    }
    let is_hex = |digits: &str| digits.bytes().all(|b| b.is_ascii_hexdigit());
    let mut found: Vec<(String, Rgb)> = vec![];
    // Short letters without `#`, like "bed", are words.
    let digits = query.strip_prefix('#').or((query.len() == 6).then_some(query.as_str())).filter(|digits| is_hex(digits)).unwrap_or_default();
    let exact = if digits.len() == 3 { digits.chars().flat_map(|digit| [digit, digit]).collect() } else { digits.to_owned() };
    if let Some(color) = parse(&format!("#{exact}")) {
        found.push((hex(color), color));
    }
    let mut words: Vec<&(&str, Rgb)> = WORDS.iter().filter(|(word, _)| word.contains(&query)).collect();
    words.sort_by_key(|(word, _)| !word.starts_with(&query));
    found.extend(words.into_iter().map(|(word, color)| ((*word).to_owned(), *color)));
    if (1..6).contains(&digits.len()) {
        let near = wheel(360).into_iter().filter(|color| hex(*color)[1..].to_lowercase().starts_with(digits)).take(16);
        let near: Vec<_> = near.filter(|color| found.iter().all(|(_, known)| known != color)).collect();
        found.extend(near.into_iter().map(|color| (hex(color), color)));
        found.dedup();
    }
    found
}

fn word_color(word: &str) -> Option<Rgb> {
    WORDS.iter().find(|(known, _)| *known == word).map(|(_, color)| *color)
}

/// The colours a name speaks of, in their order. "Sky blue" is one colour and not two.
pub fn guess(name: &str) -> Vec<Rgb> {
    let name = name.to_lowercase();
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let one = |phrase: &str| [Some(phrase), phrase.strip_suffix("es"), phrase.strip_suffix('s')].into_iter().flatten().find_map(word_color);
    let (mut found, mut place) = (vec![], 0);
    while place < words.len() {
        let pair = words.get(place + 1).and_then(|next| one(&format!("{} {next}", words[place])));
        place += if pair.is_some() { 2 } else { 1 };
        if let Some(color) = pair.or_else(|| one(words[place - 1])).filter(|color| !found.contains(color)) {
            found.push(color);
        }
    }
    found
}

/// `count` segments in equal blocks, one for each colour.
pub fn split(count: usize, colors: &[Rgb]) -> Vec<Rgb> {
    (0..count).filter_map(|place| colors.get((place * colors.len() / count).min(colors.len().saturating_sub(1)))).copied().collect()
}

/// From one colour to the other along the shorter way around the wheel, so it never turns grey.
fn blend(from: Rgb, to: Rgb, share: f64) -> Rgb {
    let ([mut h1, s1, l1], [mut h2, s2, l2]) = (to_hsl(from), to_hsl(to));
    // A grey has no hue of its own.
    if s1 < 0.05 {
        h1 = h2;
    }
    if s2 < 0.05 {
        h2 = h1;
    }
    let turn = (h2 - h1 + 540.0).rem_euclid(360.0) - 180.0;
    from_hsl([(h1 + turn * share).rem_euclid(360.0), s1 + (s2 - s1) * share, l1 + (l2 - l1) * share])
}

/// `count` segments that run through `colors` in at most `bands` steps.
pub fn gradient(count: usize, colors: &[Rgb], bands: usize) -> Vec<Rgb> {
    let bands = bands.min(count);
    if colors.len() < 2 || bands < 2 {
        return split(count, &colors[..colors.len().min(1)]);
    }
    let color = |band: usize| {
        let place = band as f64 / (bands - 1) as f64 * (colors.len() - 1) as f64;
        let start = (place as usize).min(colors.len() - 2);
        blend(colors[start], colors[start + 1], place - start as f64)
    };
    (0..count).map(|place| color(place * bands / count)).collect()
}

/// Segments by colour, in the order of the strip. Each entry is one command.
pub fn groups(colors: &[Rgb], segments: &[u64]) -> Vec<(Rgb, Vec<u64>)> {
    let mut order: BTreeMap<Rgb, usize> = BTreeMap::new();
    let mut found: Vec<(Rgb, Vec<u64>)> = vec![];
    for (color, segment) in colors.iter().zip(segments) {
        let place = *order.entry(*color).or_insert(found.len());
        if place == found.len() {
            found.push((*color, vec![]));
        }
        found[place].1.push(*segment);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_read_and_written() {
        assert_eq!((parse("#ff8000"), parse(" #000000 ")), (Some(0xFF8000), Some(0)));
        for bad in ["", "ff8000", "#ff80", "#gg0000", "#ff80000", "#fé000"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        for color in [0xFF0000, 0x00FF00, 0x0000FF, 0x123456, 0x808080, 0xFFFFFF, 0] {
            assert_eq!(from_hsl(to_hsl(color)), color, "{color:06x}");
        }
        assert_eq!(wheel(3), [0xFF0000, 0x00FF00, 0x0000FF]);
        assert_eq!(wheel(16).len(), 16);
    }

    #[test]
    fn whites_go_from_warm_to_cold() {
        let [warm, day, cold] = [2000, 6600, 9000].map(|kelvin| parts(white(kelvin)));
        assert!(warm[0] == 255 && warm[2] < 60 && day.iter().all(|part| *part > 250) && cold[0] < 225 && cold[2] == 255);
        assert!(white(0) > 0);
    }

    #[test]
    fn colors_are_found_by_code_and_word() {
        assert_eq!(search("#FFE0B0"), [("#FFE0B0".to_owned(), 0xFFE0B0)]);
        assert_eq!(search("ffe0b0")[0].1, 0xFFE0B0);
        assert_eq!(search("#abc")[0].1, 0xAABBCC);
        assert_eq!(search("blue")[0].0, "blue");
        assert!(search("blue").iter().any(|(word, _)| word == "sky blue"));
        assert!(search("bed").is_empty() && search("  ").is_empty() && search("ё").is_empty());
        let near = search("#ff0");
        assert!(near.len() > 1 && near.iter().skip(1).all(|(code, _)| code.starts_with("#FF0")), "{near:?}");
    }

    #[test]
    fn names_tell_colors() {
        assert_eq!(guess("Sky Blue & Reds"), [0x78C8FA, 0xFF1919]);
        assert_eq!(guess("red red-ORANGE"), [0xFF1919, 0xFF8C14]);
        assert_eq!(guess("roses"), [0xFF5F8C]);
        assert!(guess("Movie night").is_empty() && guess("").is_empty());
    }

    #[test]
    fn strips_are_divided_and_blended() {
        assert_eq!(split(5, &[1, 2]), [1, 1, 1, 2, 2]);
        assert_eq!(split(2, &[1, 2, 3]), [1, 2]);
        assert!(split(3, &[]).is_empty() && split(0, &[1]).is_empty());
        let blended = gradient(15, &[0x00FFFF, 0xFF00FF], MOST_BANDS);
        assert_eq!((blended.len(), blended[0], blended[14]), (15, 0x00FFFF, 0xFF00FF));
        // Halfway from cyan to magenta is blue.
        assert_eq!(blended[7], 0x0000FF);
        assert_eq!(groups(&blended, &(0..15).collect::<Vec<_>>()).len(), MOST_BANDS);
        assert_eq!(gradient(3, &[7], 9), [7, 7, 7]);
        assert_eq!(gradient(1, &[7, 8], 9), [7]);
        assert!(gradient(3, &[], 9).is_empty());
    }

    #[test]
    fn a_color_is_one_command() {
        assert_eq!(groups(&[5, 6, 5], &[0, 1, 2]), [(5, vec![0, 2]), (6, vec![1])]);
    }
}
