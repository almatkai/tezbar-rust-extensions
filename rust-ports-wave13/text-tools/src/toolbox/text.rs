//! Case, counting, trimming, reversing, encoding and colour tools.
use super::json::{self, Val};
use base64::{alphabet, engine::{general_purpose::GeneralPurpose, DecodePaddingMode, GeneralPurposeConfig}, Engine};
use unicode_segmentation::UnicodeSegmentation;

type Outcome = Result<String, String>;

/// Latin letters and their plain spelling, as camelCase identifiers need.
const PLAIN: &[(&str, &str)] = &[
    ("ÀÁÂÃÄÅĀĂĄ", "A"), ("àáâãäåāăą", "a"), ("ÇĆĈĊČ", "C"), ("çćĉċč", "c"), ("ÐĎĐ", "D"), ("ðďđ", "d"),
    ("ÈÉÊËĒĔĖĘĚ", "E"), ("èéêëēĕėęě", "e"), ("ĜĞĠĢ", "G"), ("ĝğġģ", "g"), ("ĤĦ", "H"), ("ĥħ", "h"),
    ("ÌÍÎÏĨĪĬĮİ", "I"), ("ìíîïĩīĭįı", "i"), ("Ĵ", "J"), ("ĵ", "j"), ("Ķ", "K"), ("ķ", "k"), ("ĹĻĽĿŁ", "L"),
    ("ĺļľŀł", "l"), ("ÑŃŅŇ", "N"), ("ñńņň", "n"), ("ÒÓÔÕÖØŌŎŐ", "O"), ("òóôõöøōŏő", "o"), ("ŔŖŘ", "R"),
    ("ŕŗř", "r"), ("ŚŜŞŠ", "S"), ("śŝşš", "s"), ("ŢŤŦ", "T"), ("ţťŧ", "t"), ("ÙÚÛÜŨŪŬŮŰŲ", "U"),
    ("ùúûüũūŭůűų", "u"), ("Ŵ", "W"), ("ŵ", "w"), ("ÝŶŸ", "Y"), ("ýÿŷ", "y"), ("ŹŻŽ", "Z"), ("źżž", "z"),
    ("Æ", "Ae"), ("æ", "ae"), ("Œ", "Oe"), ("œ", "oe"), ("Þ", "Th"), ("þ", "th"), ("ß", "ss"),
];

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Lower,
    Upper,
    Digit,
    Symbol,
    /// Joins whatever it follows, such as a combining accent.
    Mark,
    Gap,
}

fn class(c: char) -> Class {
    if c.is_uppercase() {
        Class::Upper
    } else if c.is_alphabetic() {
        Class::Lower
    } else if c.is_numeric() {
        Class::Digit
    } else if c.is_ascii() || c.is_whitespace() || matches!(c, '\u{a0}'..='\u{bf}' | '×' | '÷' | '\u{2010}'..='\u{205e}' | '\u{3000}'..='\u{303f}') {
        Class::Gap
    } else if c >= '\u{2190}' && !matches!(c, '\u{fe00}'..='\u{fe0f}') {
        Class::Symbol
    } else {
        Class::Mark
    }
}

fn words(input: &str) -> Vec<String> {
    let mut plain = String::with_capacity(input.len());
    for c in input.chars() {
        match PLAIN.iter().find(|(from, _)| !c.is_ascii() && from.contains(c)) {
            Some((_, to)) => plain.push_str(to),
            None if matches!(c, '\'' | '’') => {}
            // The accent of a decomposed Latin letter.
            None if matches!(c, '\u{300}'..='\u{36f}') && plain.ends_with(|p: char| p.is_ascii_alphabetic()) => {}
            None => plain.push(c),
        }
    }
    let mut out: Vec<String> = vec![];
    let mut word = String::new();
    let mut before = Class::Gap;
    let mut capitals = 0;
    for c in plain.chars() {
        let now = class(c);
        if now == Class::Mark {
            if !word.is_empty() {
                word.push(c);
            }
            continue;
        }
        let split = match (before, now) {
            (Class::Upper, Class::Lower) => false,
            (a, b) => a != b,
        };
        // "XMLHttp": the last capital belongs to the next word.
        let stolen = if (before, now) == (Class::Upper, Class::Lower) && capitals > 1 { word.pop() } else { None };
        if split || stolen.is_some() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            word.extend(stolen);
        }
        if now != Class::Gap {
            word.push(c);
        }
        capitals = if now == Class::Upper { capitals + 1 } else { 0 };
        before = now;
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn join(input: &str, separator: &str, spell: impl Fn(usize, &str) -> String) -> Outcome {
    let words = words(input);
    if words.is_empty() {
        return Err("There are no words in this text".into());
    }
    Ok(words.iter().enumerate().map(|(i, word)| spell(i, word)).collect::<Vec<_>>().join(separator))
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub fn camel(input: &str) -> Outcome {
    join(input, "", |i, word| if i == 0 { word.to_lowercase() } else { capital(&word.to_lowercase()) })
}

pub fn start(input: &str) -> Outcome {
    join(input, " ", |_, word| capital(word))
}

pub fn snake(input: &str) -> Outcome {
    join(input, "_", |_, word| word.to_lowercase())
}

pub fn kebab(input: &str) -> Outcome {
    join(input, "-", |_, word| word.to_lowercase())
}

pub fn upper(input: &str) -> Outcome {
    Ok(input.to_uppercase())
}

pub fn lower(input: &str) -> Outcome {
    Ok(input.to_lowercase())
}

pub fn hex_to_text(input: &str) -> Outcome {
    let digits: String = input
        .split(|c: char| c.is_whitespace() || matches!(c, ':' | ','))
        .map(|part| part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")).unwrap_or(part))
        .collect();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid hex. Use only 0-9 and a-f.".into());
    }
    if digits.len() % 2 == 1 {
        return Err("Invalid hex: a digit is missing, because each byte needs two".into());
    }
    let bytes = (0..digits.len()).step_by(2).map(|i| u8::from_str_radix(&digits[i..i + 2], 16)).collect::<Result<Vec<_>, _>>();
    String::from_utf8(bytes.map_err(|_| "Invalid hex")?).map_err(|_| "These bytes are not UTF-8 text".into())
}

pub fn text_to_hex(input: &str) -> Outcome {
    Ok(input.bytes().map(|b| format!("{b:02x}")).collect())
}

pub fn base64_encode(input: &str) -> Outcome {
    Ok(base64::engine::general_purpose::STANDARD.encode(input))
}

/// Accepts both alphabets, with or without padding and line breaks.
fn base64_bytes(input: &str) -> Option<Vec<u8>> {
    let text: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c { '-' => '+', '_' => '/', c => c })
        .collect();
    let config = GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
    GeneralPurpose::new(&alphabet::STANDARD, config).decode(text).ok()
}

pub fn base64_decode(input: &str) -> Outcome {
    let bytes = base64_bytes(input).ok_or("Invalid Base64")?;
    if bytes.is_empty() {
        return Err("There is no Base64 to read".into());
    }
    String::from_utf8(bytes).map_err(|_| "This Base64 holds binary data, not text".into())
}

pub fn hex_to_rgb(input: &str) -> Outcome {
    let digits = input.trim().trim_start_matches('#');
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) || !matches!(digits.len(), 3 | 4 | 6 | 8) {
        return Err("Invalid colour. Enter it as #51cf75.".into());
    }
    let long: String = if digits.len() < 6 { digits.chars().flat_map(|c| [c, c]).collect() } else { digits.into() };
    let part = |i: usize| u8::from_str_radix(&long[i..i + 2], 16).unwrap_or_default();
    Ok(format!("{},{},{}", part(0), part(2), part(4)))
}

pub fn rgb_to_hex(input: &str) -> Outcome {
    let text = input.trim().to_ascii_lowercase();
    let inside = text.strip_prefix("rgb(").and_then(|t| t.strip_suffix(')')).unwrap_or(&text);
    let parts: Vec<&str> = if inside.contains(',') {
        inside.split(',').map(str::trim).collect()
    } else {
        inside.split_whitespace().collect()
    };
    let bytes: Vec<u8> = parts.iter().filter_map(|part| part.parse().ok()).collect();
    match (parts.len(), bytes.as_slice()) {
        (3, [r, g, b]) => Ok(format!("#{r:02X}{g:02X}{b:02X}")),
        _ => Err("Invalid colour. Enter three numbers from 0 to 255, such as 81,207,117.".into()),
    }
}

pub fn jwt(input: &str) -> Outcome {
    let token = input.trim();
    let token = token.strip_prefix("Bearer ").unwrap_or(token).trim();
    let parts: Vec<&str> = token.split('.').collect();
    let [header, payload, signature] = parts.as_slice() else {
        return Err("Invalid token: a JWT has three parts with dots between them".into());
    };
    let part = |text: &str, name: &str| {
        let bytes = base64_bytes(text).and_then(|bytes| String::from_utf8(bytes).ok());
        bytes.and_then(|text| json::parse(&text).ok()).ok_or_else(|| format!("Invalid token: its {name} is not JSON"))
    };
    Ok(json::to_json(&Val::Map(vec![
        ("header".into(), part(header, "header")?),
        ("payload".into(), part(payload, "payload")?),
        ("signature".into(), Val::Str((*signature).into())),
    ])))
}

pub fn url_encode(input: &str) -> Outcome {
    Ok(tezbar_extension_sdk::encode_component(input))
}

pub fn url_decode(input: &str) -> Outcome {
    let mut bytes = Vec::with_capacity(input.len());
    let mut rest = input.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        if first != b'%' {
            bytes.push(first);
            continue;
        }
        let digit = |i: usize| after.get(i).and_then(|b| (*b as char).to_digit(16));
        let (Some(high), Some(low)) = (digit(0), digit(1)) else {
            return Err("Invalid URL encoding: each % needs two hex digits after it".into());
        };
        bytes.push((high * 16 + low) as u8);
        rest = &after[2..];
    }
    String::from_utf8(bytes).map_err(|_| "Invalid URL encoding: the bytes are not UTF-8 text".into())
}

pub fn random(input: &str) -> Outcome {
    let limits: Vec<i64> = input.split(',').filter_map(|part| part.trim().parse().ok()).collect();
    match (input.split(',').count(), limits.as_slice()) {
        (2, [a, b]) => Ok(fastrand::i64((*a).min(*b)..=(*a).max(*b)).to_string()),
        _ => Err("Enter two whole numbers, such as 1,100".into()),
    }
}

pub fn count_words(input: &str) -> Outcome {
    match input.split_whitespace().count() {
        0 => Err("There are no words in this text".into()),
        count => Ok(count.to_string()),
    }
}

pub fn count_lines(input: &str) -> Outcome {
    Ok(input.split('\n').count().to_string())
}

pub fn count_characters(input: &str) -> Outcome {
    Ok(input.graphemes(true).count().to_string())
}

fn blank(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

pub fn trim(input: &str) -> Outcome {
    Ok(input.trim_matches(blank).into())
}

pub fn trim_start(input: &str) -> Outcome {
    Ok(input.trim_start_matches(blank).into())
}

pub fn trim_end(input: &str) -> Outcome {
    Ok(input.trim_end_matches(blank).into())
}

pub fn reverse(input: &str) -> Outcome {
    Ok(input.graphemes(true).rev().collect())
}

pub fn reverse_lines(input: &str) -> Outcome {
    let line = |line: &str| match line.strip_suffix('\r') {
        Some(line) => line.graphemes(true).rev().collect::<String>() + "\r",
        None => line.graphemes(true).rev().collect(),
    };
    Ok(input.split('\n').map(line).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(result: Outcome) -> String {
        result.unwrap()
    }

    #[test]
    fn camel_case() {
        assert_eq!(ok(camel("  XMLHttp request_2go -- it's Déjà-vu ")), "xmlHttpRequest2GoItsDejaVu");
        assert_eq!(ok(camel("привет, Мир! ёлка")), "приветМирЁлка");
        assert!(camel(" -_- ").is_err());
    }

    #[test]
    fn start_case_keeps_acronyms() {
        assert_eq!(ok(start("fooBAR baz_straße e\u{301}t")), "Foo BAR Baz Strasse Et");
    }

    #[test]
    fn snake_case() {
        assert_eq!(ok(snake("HTTPServer2xx 👋🏽Hi\nthere")), "http_server_2_xx_👋🏽_hi_there");
    }

    #[test]
    fn kebab_case() {
        assert_eq!(ok(kebab("someValue__ÆON\tЩука")), "some-value-ae-on-щука");
    }

    #[test]
    fn upper_and_lower_case() {
        assert_eq!(ok(upper("straße é я 👋\n")), "STRASSE É Я 👋\n");
        assert_eq!(ok(lower("ÀB Я ΑΣ")), "àb я ας");
    }

    #[test]
    fn hex_to_string() {
        assert_eq!(ok(hex_to_text("0xF0 9f:91,8B\n d18f")), "👋я");
        for bad in ["", "abc", "zz", "ff", "7é"] {
            assert!(hex_to_text(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn string_to_hex() {
        assert_eq!(ok(text_to_hex("я👋\n")), "d18ff09f918b0a");
    }

    #[test]
    fn base64_both_ways() {
        assert_eq!(ok(base64_encode("я?>👋")), "0Y8/PvCfkYs=");
        assert_eq!(ok(base64_decode(" 0Y8_\nPvCfkYs ")), "я?>👋");
        for bad in ["", "0Y8*", "/w==", "A"] {
            assert!(base64_decode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hex_to_rgb_color() {
        assert_eq!(ok(hex_to_rgb(" #51CF75 ")), "81,207,117");
        assert_eq!(ok(hex_to_rgb("0af")), "0,170,255");
        assert_eq!(ok(hex_to_rgb("#51cf7580")), "81,207,117");
        for bad in ["", "#12", "#12345", "red", "яяя"] {
            assert!(hex_to_rgb(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rgb_to_hex_color_pads_small_numbers() {
        assert_eq!(ok(rgb_to_hex("RGB(0, 10, 255)")), "#000AFF");
        assert_eq!(ok(rgb_to_hex("81  207 117")), "#51CF75");
        for bad in ["", "1,2", "1,2,256", "1,2,x", "-1,2,3", "1,2,3,4"] {
            assert!(rgb_to_hex(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn jwt_decode_keeps_order_and_big_numbers() {
        let token = format!("Bearer {}.{}.a-_b", ok(base64_encode(r#"{"typ":"JWT","alg":"none"}"#)), ok(base64_encode(r#"{"sub":"я","id":12345678901234567890}"#)).trim_end_matches('='));
        assert_eq!(
            ok(jwt(&token)),
            "{\n  \"header\": {\n    \"typ\": \"JWT\",\n    \"alg\": \"none\"\n  },\n  \"payload\": {\n    \"sub\": \"я\",\n    \"id\": 12345678901234567890\n  },\n  \"signature\": \"a-_b\"\n}"
        );
        for bad in ["", "a.b", "a.b.c", "e30.eA.x", "a.b.c.d"] {
            assert!(jwt(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn url_encode_and_decode() {
        assert_eq!(ok(url_encode("a b&c=/я~!'()*+%")), "a%20b%26c%3D%2F%D1%8F~!'()*%2B%25");
        assert_eq!(ok(url_decode("a%20b+%d1%8F%25")), "a b+я%");
        for bad in ["%", "%2", "%zz", "%ff", "%+1", "100%"] {
            assert!(url_decode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn random_number_stays_in_range() {
        for _ in 0..200 {
            let number: i64 = ok(random(" 3 , -2 ")).parse().unwrap();
            assert!((-2..=3).contains(&number));
        }
        assert_eq!(ok(random("7,7")), "7");
        ok(random(&format!("{},{}", i64::MIN, i64::MAX)));
        for bad in ["", "5", "1,", "a,b", "1,2,3", "1.5,2"] {
            assert!(random(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn counters() {
        assert_eq!(ok(count_words(" один\u{a0}two\n\n👋 ")), "3");
        assert!(count_words(" \n ").is_err());
        assert_eq!(ok(count_lines("a\r\n\nb\n")), "4");
        assert_eq!(ok(count_characters("é👨‍👩‍👧🇰🇿я\n")), "5");
    }

    #[test]
    fn trimming() {
        let text = "\u{feff}\u{a0} \n ray cat \t\n";
        assert_eq!(ok(trim(text)), "ray cat");
        assert_eq!(ok(trim_start(text)), "ray cat \t\n");
        assert_eq!(ok(trim_end(text)), "\u{feff}\u{a0} \n ray cat");
    }

    #[test]
    fn reversing_keeps_whole_characters() {
        assert_eq!(ok(reverse("ab\ne\u{301}👨‍👩‍👧й")), "й👨‍👩‍👧e\u{301}\nba");
        assert_eq!(ok(reverse_lines("abc\r\n12 👋🏽\n")), "cba\r\n👋🏽 21\n");
    }
}
