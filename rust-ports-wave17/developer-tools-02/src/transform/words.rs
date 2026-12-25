//! Words as one regular expression, and colours in three spellings.
use super::json::quoted;
use crate::shared::rx;

// ---------------------------------------------------------------- Regular expressions

/// A longer word would need a pattern that no engine takes.
const LONGEST_WORD: usize = 2000;

fn escaped(c: char) -> String {
    match c {
        '\n' => "\\n".into(),
        '\r' => "\\r".into(),
        '\t' => "\\t".into(),
        '\\' | '^' | '$' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/' => format!("\\{c}"),
        c => c.to_string(),
    }
}

/// A pattern for exactly these words. Common beginnings are written once.
fn condensed(words: &[&[char]]) -> String {
    // What all words begin with. A loop, because one long word would need a call for each letter.
    let shared = words.first().map_or(0, |first| {
        let same = |word: &&[char]| word.iter().zip(*first).take_while(|(a, b)| a == b).count();
        words.iter().map(same).min().unwrap_or_default()
    });
    let head: String = words.first().into_iter().flat_map(|first| first.iter().take(shared)).map(|c| escaped(*c)).collect();
    let words: Vec<&[char]> = words.iter().map(|word| word.get(shared..).unwrap_or_default()).collect();
    head + &branches(&words)
}

/// The pattern for words that do not all begin with the same letter.
fn branches(words: &[&[char]]) -> String {
    let optional = words.iter().any(|word| word.is_empty());
    // Groups with the same first letter, in the order in which they came.
    let mut groups: Vec<(char, Vec<&[char]>)> = vec![];
    let mut places = std::collections::HashMap::new();
    for word in words {
        if let Some((first, rest)) = word.split_first() {
            let at = *places.entry(*first).or_insert_with(|| {
                groups.push((*first, vec![]));
                groups.len() - 1
            });
            if let Some((_, rests)) = groups.get_mut(at) {
                rests.push(rest);
            }
        }
    }
    // Characters above U+FFFF are two units to JavaScript, so they cannot stand in [ ].
    let single = |(c, rests): &(char, Vec<&[char]>)| rests.iter().all(|rest| rest.is_empty()) && *c <= '\u{ffff}';
    let letters: Vec<char> = groups.iter().filter(|group| single(group)).map(|(c, _)| *c).collect();
    let mut parts: Vec<String> = vec![];
    match letters.as_slice() {
        [] => {}
        [one] => parts.push(escaped(*one)),
        many => {
            let inside: String = many.iter().map(|c| if *c == '-' { "\\-".to_owned() } else { escaped(*c) }).collect();
            parts.push(format!("[{inside}]"));
        }
    }
    parts.extend(groups.iter().filter(|group| !single(group)).map(|(c, rests)| escaped(*c) + &condensed(rests)));
    let unit = !letters.is_empty() && parts.len() == 1;
    match (parts.as_slice(), optional) {
        ([], _) => String::new(),
        ([one], false) => one.clone(),
        ([one], true) if unit => format!("{one}?"),
        (many, optional) => format!("(?:{}){}", many.join("|"), if optional { "?" } else { "" }),
    }
}

pub fn to_regex(input: &str, split: &str) -> Result<String, String> {
    let mut words: Vec<Vec<char>> = vec![];
    let mut seen = std::collections::HashSet::new();
    for word in input.split(split).map(str::trim).filter(|word| !word.is_empty()) {
        if word.chars().count() > LONGEST_WORD {
            return Err(format!("A word is longer than {LONGEST_WORD} characters"));
        }
        if seen.insert(word) {
            words.push(word.chars().collect());
        }
    }
    if words.is_empty() {
        return Err("There are no words to match".into());
    }
    let words: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    Ok(format!("/{}/", condensed(&words)))
}

// ---------------------------------------------------------------- Text as a JSON string

/// Reads a quoted string. Without its quotes, text such as `{\"a\": 1}` is read as well.
pub fn unquoted(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("There is no text to read".into());
    }
    match serde_json::from_str::<serde_json::Value>(input) {
        Ok(serde_json::Value::String(text)) => Ok(text),
        Ok(_) => super::json::parse(input).map(|value| super::json::to_json(&value)),
        Err(error) => serde_json::from_str(&format!("\"{input}\"")).map_err(|_| format!("Invalid JSON string: {error}")),
    }
}

pub fn quote(input: &str) -> Result<String, String> {
    if input.is_empty() { Err("There is no text to convert".into()) } else { Ok(quoted(input)) }
}

// ---------------------------------------------------------------- Colours

/// The named colours of the CSS standard.
const NAMES: &str = "aliceblue f0f8ff antiquewhite faebd7 aqua 00ffff aquamarine 7fffd4 azure f0ffff beige f5f5dc \
bisque ffe4c4 black 000000 blanchedalmond ffebcd blue 0000ff blueviolet 8a2be2 brown a52a2a burlywood deb887 \
cadetblue 5f9ea0 chartreuse 7fff00 chocolate d2691e coral ff7f50 cornflowerblue 6495ed cornsilk fff8dc \
crimson dc143c cyan 00ffff darkblue 00008b darkcyan 008b8b darkgoldenrod b8860b darkgray a9a9a9 darkgreen 006400 \
darkgrey a9a9a9 darkkhaki bdb76b darkmagenta 8b008b darkolivegreen 556b2f darkorange ff8c00 darkorchid 9932cc \
darkred 8b0000 darksalmon e9967a darkseagreen 8fbc8f darkslateblue 483d8b darkslategray 2f4f4f \
darkslategrey 2f4f4f darkturquoise 00ced1 darkviolet 9400d3 deeppink ff1493 deepskyblue 00bfff dimgray 696969 \
dimgrey 696969 dodgerblue 1e90ff firebrick b22222 floralwhite fffaf0 forestgreen 228b22 fuchsia ff00ff \
gainsboro dcdcdc ghostwhite f8f8ff gold ffd700 goldenrod daa520 gray 808080 green 008000 greenyellow adff2f \
grey 808080 honeydew f0fff0 hotpink ff69b4 indianred cd5c5c indigo 4b0082 ivory fffff0 khaki f0e68c \
lavender e6e6fa lavenderblush fff0f5 lawngreen 7cfc00 lemonchiffon fffacd lightblue add8e6 lightcoral f08080 \
lightcyan e0ffff lightgoldenrodyellow fafad2 lightgray d3d3d3 lightgreen 90ee90 lightgrey d3d3d3 lightpink ffb6c1 \
lightsalmon ffa07a lightseagreen 20b2aa lightskyblue 87cefa lightslategray 778899 lightslategrey 778899 \
lightsteelblue b0c4de lightyellow ffffe0 lime 00ff00 limegreen 32cd32 linen faf0e6 magenta ff00ff maroon 800000 \
mediumaquamarine 66cdaa mediumblue 0000cd mediumorchid ba55d3 mediumpurple 9370db mediumseagreen 3cb371 \
mediumslateblue 7b68ee mediumspringgreen 00fa9a mediumturquoise 48d1cc mediumvioletred c71585 midnightblue 191970 \
mintcream f5fffa mistyrose ffe4e1 moccasin ffe4b5 navajowhite ffdead navy 000080 oldlace fdf5e6 olive 808000 \
olivedrab 6b8e23 orange ffa500 orangered ff4500 orchid da70d6 palegoldenrod eee8aa palegreen 98fb98 \
paleturquoise afeeee palevioletred db7093 papayawhip ffefd5 peachpuff ffdab9 peru cd853f pink ffc0cb plum dda0dd \
powderblue b0e0e6 purple 800080 rebeccapurple 663399 red ff0000 rosybrown bc8f8f royalblue 4169e1 \
saddlebrown 8b4513 salmon fa8072 sandybrown f4a460 seagreen 2e8b57 seashell fff5ee sienna a0522d silver c0c0c0 \
skyblue 87ceeb slateblue 6a5acd slategray 708090 slategrey 708090 snow fffafa springgreen 00ff7f steelblue 4682b4 \
tan d2b48c teal 008080 thistle d8bfd8 tomato ff6347 turquoise 40e0d0 violet ee82ee wheat f5deb3 white ffffff \
whitesmoke f5f5f5 yellow ffff00 yellowgreen 9acd32";

pub struct Colour {
    pub hex: String,
    pub rgb: String,
    pub hsl: String,
}

/// A number, or a part of `whole` with a percent sign.
fn number(text: &str, whole: f64) -> Option<f64> {
    let (digits, scale) = match text.strip_suffix('%') {
        Some(digits) => (digits, whole / 100.0),
        None => (text, 1.0),
    };
    digits.parse().ok().filter(|n: &f64| n.is_finite()).map(|n| n * scale)
}

fn from_hsl(hue: f64, saturation: f64, lightness: f64) -> [f64; 3] {
    let spread = saturation * lightness.min(1.0 - lightness);
    [0.0, 8.0, 4.0].map(|offset| {
        let k = (offset + hue.rem_euclid(360.0) / 30.0) % 12.0;
        (lightness - spread * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0
    })
}

/// Red, green and blue from 0 to 255 and the opacity from 0 to 1.
fn read(text: &str) -> Option<([f64; 3], f64)> {
    let text = text.trim().trim_end_matches(';').to_lowercase();
    if text == "transparent" {
        return Some(([0.0; 3], 0.0));
    }
    let mut names = NAMES.split_whitespace();
    let named = std::iter::from_fn(|| Some((names.next()?, names.next()?))).find(|(name, _)| *name == text).map(|(_, hex)| hex);
    let digits = named.unwrap_or(text.strip_prefix('#').unwrap_or(&text));
    if digits.bytes().all(|byte| byte.is_ascii_hexdigit()) && matches!(digits.len(), 3 | 4 | 6 | 8) {
        let full: String = if digits.len() < 6 { digits.chars().flat_map(|c| [c, c]).collect() } else { digits.to_owned() };
        let pair = |at: usize| full.get(at..at + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()).map(f64::from);
        return Some(([pair(0)?, pair(2)?, pair(4)?], pair(6).map_or(1.0, |alpha| alpha / 255.0)));
    }
    let found = rx!(r"^(rgb|hsl)a?\(([^()]*)\)$").captures(&text)?;
    let parts: Vec<&str> = found[2].split([',', '/', ' ']).filter(|part| !part.is_empty()).collect();
    let (Some(first), Some(second), Some(third), true) = (parts.first(), parts.get(1), parts.get(2), parts.len() <= 4) else {
        return None;
    };
    let alpha = match parts.get(3) {
        Some(text) => number(text, 1.0)?.clamp(0.0, 1.0),
        None => 1.0,
    };
    if &found[1] == "rgb" {
        let channel = |text: &str| number(text, 255.0).map(|n| n.clamp(0.0, 255.0));
        return Some(([channel(first)?, channel(second)?, channel(third)?], alpha));
    }
    let part = |text: &str| text.strip_suffix('%').and_then(|_| number(text, 1.0)).map(|n| n.clamp(0.0, 1.0));
    Some((from_hsl(number(first.trim_end_matches("deg"), 360.0)?, part(second)?, part(third)?), alpha))
}

pub fn colour(input: &str) -> Result<Colour, String> {
    let (rgb, alpha) = read(input).ok_or("Enter a colour such as #ff8800, orange, rgb(255, 136, 0) or hsl(32, 100%, 50%)")?;
    let [r, g, b] = rgb.map(f64::round);
    let (high, low) = (r.max(g).max(b) / 255.0, r.min(g).min(b) / 255.0);
    let (range, lightness) = (high - low, (high + low) / 2.0);
    let (hue, saturation) = if range == 0.0 {
        (0.0, 0.0)
    } else {
        let hue = if r >= g && r >= b {
            (g - b) / 255.0 / range
        } else if g >= b {
            (b - r) / 255.0 / range + 2.0
        } else {
            (r - g) / 255.0 / range + 4.0
        };
        ((hue * 60.0).rem_euclid(360.0), range / (1.0 - (high + low - 1.0).abs()))
    };
    let clear = alpha < 1.0;
    let (letter, tail) = if clear { ("a", format!(", {}", (alpha * 100.0).round() / 100.0)) } else { ("", String::new()) };
    let end = if clear { format!("{:02x}", (alpha * 255.0).round() as u8) } else { String::new() };
    Ok(Colour {
        hex: format!("#{:02x}{:02x}{:02x}{end}", r as u8, g as u8, b as u8),
        rgb: format!("rgb{letter}({r}, {g}, {b}{tail})"),
        hsl: format!("hsl{letter}({}, {}%, {}%{tail})", hue.round() % 360.0, (saturation * 100.0).round(), (lightness * 100.0).round()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_condensed() {
        for (input, split, wanted) in [
            ("foo bar baz", " ", "/(?:foo|ba[rz])/"),
            ("foo foobar foo", " ", "/foo(?:bar)?/"),
            ("cat cats", " ", "/cats?/"),
            ("a,b, -", ",", "/[ab\\-]/"),
            ("a.b\nc/d\n\n", "\n", "/(?:a\\.b|c\\/d)/"),
            ("👋 👍 да", " ", "/(?:👋|👍|да)/"),
            ("one", " ", "/one/"),
        ] {
            assert_eq!(to_regex(input, split).as_deref(), Ok(wanted), "{input}");
        }
        assert!(to_regex("  ", " ").is_err() && to_regex(&"x".repeat(3000), " ").is_err());
        assert_eq!(to_regex(&"x".repeat(LONGEST_WORD), " ").unwrap().len(), LONGEST_WORD + 2);
    }

    #[test]
    fn deeply_nested_words_fit_the_stack() {
        // Every word is one letter longer than the one before: the deepest pattern that 1 MB gives.
        let input: Vec<String> = (1..1440).map(|length| "x".repeat(length)).collect();
        let work = move || to_regex(&input.join(" "), " ").unwrap().len();
        let thread = std::thread::Builder::new().stack_size(crate::shared::STACK).spawn(work).unwrap();
        assert!(thread.join().unwrap() > 1440);
    }

    #[test]
    fn colours_are_read_and_written() {
        for (input, hex, rgb, hsl) in [
            ("#f80", "#ff8800", "rgb(255, 136, 0)", "hsl(32, 100%, 50%)"),
            (" Orange; ", "#ffa500", "rgb(255, 165, 0)", "hsl(39, 100%, 50%)"),
            ("rgba(0, 0, 0, .5)", "#00000080", "rgba(0, 0, 0, 0.5)", "hsla(0, 0%, 0%, 0.5)"),
            ("rgb(100% 0% 0% / 100%)", "#ff0000", "rgb(255, 0, 0)", "hsl(0, 100%, 50%)"),
            ("hsl(240deg 100% 50%)", "#0000ff", "rgb(0, 0, 255)", "hsl(240, 100%, 50%)"),
            ("663399", "#663399", "rgb(102, 51, 153)", "hsl(270, 50%, 40%)"),
        ] {
            let got = colour(input).unwrap_or_else(|error| panic!("{input}: {error}"));
            assert_eq!((got.hex.as_str(), got.rgb.as_str(), got.hsl.as_str()), (hex, rgb, hsl), "{input}");
        }
        for wrong in ["", "#ff", "blurple", "rgb(1,2)", "rgb(a,b,c)", "hsl(1,2,3)", "й", "rgb(1,2,3,4,5)", "rgb(nan,1,1)"] {
            assert!(colour(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn json_strings_are_opened() {
        assert_eq!(unquoted(r#""a\n\"b\"""#).as_deref(), Ok("a\n\"b\""));
        assert_eq!(unquoted(r#"{\"a\":1}"#).as_deref(), Ok("{\"a\":1}"));
        assert_eq!(unquoted("[1]").as_deref(), Ok("[\n  1\n]"));
        assert!(unquoted("a\nb\"").is_err());
    }
}
