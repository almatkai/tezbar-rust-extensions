//! Encodings, checksums, numbers and colours.
use super::{
    json::{self, Val},
    words::{blank, trimmed},
    Script,
};
use crate::kit::js_number;
use base64::{engine::general_purpose::STANDARD, Engine};
use entities::ENTITIES;
use sha2::Digest;
use std::{collections::HashMap, sync::LazyLock};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn base64_encode(text: &str) -> Script {
    Ok(STANDARD.encode(text).into())
}

/// Reads both alphabets up to the first `=` and passes over everything that belongs to neither.
fn from_base64(text: &str) -> String {
    let value = |c: char| {
        Some(match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            _ => return None,
        })
    };
    let (mut bytes, mut store, mut bits) = (vec![], 0u32, 0u32);
    for value in text.chars().take_while(|c| *c != '=').filter_map(value) {
        store = (store << 6 | value) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((store >> bits & 0xff) as u8);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

pub fn base64_decode(text: &str) -> Script {
    Ok(from_base64(text).into())
}

pub fn jwt(text: &str) -> Script {
    let parts: Vec<&str> = text.split('.').collect();
    let [header, payload, signature] = parts.as_slice() else { return Err("This is no JSON Web Token: it needs three parts with dots between them".into()) };
    let part = |part: &str| json::parse(&from_base64(part)).map_err(|_| "This token does not contain JSON".to_owned());
    let token = vec![("header".into(), part(header)?), ("payload".into(), part(payload)?), ("signature".into(), Val::Str((*signature).into()))];
    Ok(json::pretty(&Val::Map(token)).into())
}

pub fn url_encode(text: &str) -> Script {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(out.into())
}

fn pair(bytes: &[u8]) -> Option<u8> {
    let digit = |byte: &u8| char::from(*byte).to_digit(16);
    u8::try_from(digit(bytes.first()?)? * 16 + digit(bytes.get(1)?)?).ok()
}

/// The bytes behind codes such as `%41`, and whether every percent sign started one.
fn unescaped(text: &str) -> (Vec<u8>, bool) {
    let (bytes, mut out, mut whole, mut at) = (text.as_bytes(), vec![], true, 0);
    while let Some(&byte) = bytes.get(at) {
        let code = if byte == b'%' { pair(&bytes[at + 1..]) } else { None };
        whole &= byte != b'%' || code.is_some();
        out.push(code.unwrap_or(byte));
        at += if code.is_some() { 3 } else { 1 };
    }
    (out, whole)
}

pub fn percent_decoded(text: &str) -> Result<String, String> {
    let (bytes, whole) = unescaped(text);
    String::from_utf8(bytes).ok().filter(|_| whole).ok_or_else(|| "The text contains a percent sign that starts no valid code".into())
}

pub fn url_decode(text: &str) -> Script {
    Ok(percent_decoded(text)?.into())
}

/// Every character as a percent code, even those that would not need it.
pub fn url_encode_all(text: &str) -> Script {
    Ok(text.bytes().map(|byte| format!("%{byte:02x}")).collect::<String>().into())
}

pub fn url_decode_all(text: &str) -> Script {
    Ok(readable(&unescaped(text).0).into())
}

/// UTF-8 if it is that, otherwise one character for every byte.
fn readable(bytes: &[u8]) -> String {
    std::str::from_utf8(bytes).map_or_else(|_| bytes.iter().map(|byte| char::from(*byte)).collect(), str::to_owned)
}

pub fn html_encode(text: &str) -> Script {
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, '\n' | '\r' | ' '..='~') && !"\"&'<>`".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("&#x{:X};", u32::from(c)));
        }
    }
    Ok(out.into())
}

pub fn html_encode_all(text: &str) -> Script {
    Ok(text.chars().map(|c| format!("&#{};", u32::from(c))).collect::<String>().into())
}

/// `amp;` and, for the old names, also `amp`.
static NAMES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| ENTITIES.iter().map(|entity| (entity.entity.trim_start_matches('&'), entity.characters)).collect());

/// What browsers make of the codes 128 to 159, which older pages took from Windows.
const WINDOWS: [u16; 32] = [
    0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c,
    0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
];

fn numbered(code: Option<u32>) -> char {
    let code = code.unwrap_or(0);
    let windows = code.checked_sub(128).and_then(|at| WINDOWS.get(usize::try_from(at).ok()?));
    char::from_u32(windows.map_or(code, |code| (*code).into())).filter(|c| *c != '\0').unwrap_or('\u{fffd}')
}

/// The character behind an ampersand and how many bytes its name takes.
fn entity(rest: &str) -> Option<(String, usize)> {
    if let Some(number) = rest.strip_prefix('#') {
        let (radix, digits, before) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (16, digits, 2),
            None => (10, number, 1),
        };
        let end = digits.find(|c: char| !c.is_digit(radix)).unwrap_or(digits.len());
        let semicolon = usize::from(digits[end..].starts_with(';'));
        return (end > 0).then(|| (numbered(u32::from_str_radix(&digits[..end], radix).ok()).into(), before + end + semicolon));
    }
    let end = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
    if rest[end..].starts_with(';') {
        if let Some(found) = NAMES.get(&rest[..=end]) {
            return Some(((*found).into(), end + 1));
        }
    }
    // The longest name of the old kind the word starts with. The longest there are have six letters.
    let short = (2..=end.min(6)).rev().find_map(|end| Some((*NAMES.get(&rest[..end])?, end)))?;
    Some((short.0.into(), short.1))
}

pub fn html_decode(text: &str) -> Script {
    let mut parts = text.split('&');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (found, used) = entity(part).unwrap_or_else(|| ("&".into(), 0));
        out.push_str(&found);
        out.push_str(&part[used..]);
    }
    Ok(out.into())
}

pub fn md5(text: &str) -> Script {
    Ok(hex(&md5::Md5::digest(text)).into())
}

pub fn sha1(text: &str) -> Script {
    Ok(hex(&sha1::Sha1::digest(text)).into())
}

pub fn sha256(text: &str) -> Script {
    Ok(hex(&sha2::Sha256::digest(text)).into())
}

pub fn sha512(text: &str) -> Script {
    Ok(hex(&sha2::Sha512::digest(text)).into())
}

pub fn rot13(text: &str) -> Script {
    let turn = |c: char| match c {
        'a'..='m' | 'A'..='M' => char::from_u32(u32::from(c) + 13).unwrap_or(c),
        'n'..='z' | 'N'..='Z' => char::from_u32(u32::from(c) - 13).unwrap_or(c),
        c => c,
    };
    Ok(text.chars().map(turn).collect::<String>().into())
}

/// `\u0416`, with two codes for characters such as emoji.
pub fn to_unicode(text: &str) -> Script {
    Ok(text.encode_utf16().map(|unit| format!("\\u{unit:04x}")).collect::<String>().into())
}

/// Reads one to four digits behind every `\u` and leaves everything else as it is.
pub fn from_unicode(text: &str) -> Script {
    let mut parts = text.split("\\u");
    let mut units: Vec<u16> = parts.next().unwrap_or_default().encode_utf16().collect();
    for part in parts {
        let digits = part.bytes().take(4).take_while(u8::is_ascii_hexdigit).count();
        match u16::from_str_radix(&part[..digits], 16) {
            Ok(unit) => units.push(unit),
            Err(_) => units.extend("\\u".encode_utf16()),
        }
        units.extend(part[digits..].encode_utf16());
    }
    Ok(String::from_utf16_lossy(&units).into())
}

/// The start of a text as a whole number, like JavaScript's `parseInt`.
pub fn leading_number(text: &str, radix: u32) -> Option<f64> {
    let text = text.trim_start_matches(blank);
    let (negative, rest) = (text.starts_with('-'), text.strip_prefix(['-', '+']).unwrap_or(text));
    let hexadecimal = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"));
    let (radix, rest) = match hexadecimal {
        Some(rest) if radix == 16 || radix == 10 => (16, rest),
        _ => (radix, rest),
    };
    let digits = &rest[..rest.find(|c: char| !c.is_digit(radix)).unwrap_or(rest.len())];
    let size = match u128::from_str_radix(digits, radix) {
        Ok(size) => size as f64,
        Err(_) if digits.is_empty() => return None,
        Err(_) if radix == 10 => digits.parse().ok()?,
        Err(_) => digits.chars().filter_map(|c| c.to_digit(radix)).fold(0.0, |sum, digit| sum * f64::from(radix) + f64::from(digit)),
    };
    Some(if negative { -size } else { size })
}

/// A whole text as a number, like JavaScript's `Number`.
pub fn number(text: &str) -> Option<f64> {
    let text = trimmed(text);
    if text.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if text.get(..2).is_some_and(|start| start.eq_ignore_ascii_case(prefix)) {
            return text[2..].chars().all(|c| c.is_digit(radix)).then(|| leading_number(&text[2..], radix)).flatten();
        }
    }
    let plain = text.bytes().all(|byte| byte.is_ascii_digit() || b"+-.eE".contains(&byte));
    match text.trim_start_matches(['+', '-']) {
        "Infinity" if text.len() <= 9 => Some(if text.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY }),
        _ if plain => text.parse().ok(),
        _ => None,
    }
}

/// Changes every line that starts with a number. The others stay.
fn each_line(text: &str, radix: u32, show: impl Fn(f64) -> String) -> Script {
    let line = |line: &str| {
        let line = trimmed(line);
        leading_number(line, radix).filter(|value| value.is_finite()).map_or_else(|| line.to_owned(), &show)
    };
    let lines: Vec<String> = text.split('\n').map(line).collect();
    Ok(trimmed(&lines.join("\n")).into())
}

/// A whole number in another base. JavaScript's numbers are floats, so large ones end in zeros.
fn in_base(value: f64, radix: u32) -> String {
    let mut digits = vec![];
    let mut rest = value.abs().trunc();
    let base = f64::from(radix);
    loop {
        digits.push(char::from_digit((rest % base) as u32, radix).unwrap_or('0').to_ascii_uppercase());
        rest = (rest / base).trunc();
        if rest < 1.0 {
            break;
        }
    }
    if value < 0.0 {
        digits.push('-');
    }
    digits.into_iter().rev().collect()
}

pub fn binary_to_decimal(text: &str) -> Script {
    each_line(text, 2, js_number)
}

pub fn hex_to_decimal(text: &str) -> Script {
    each_line(text, 16, js_number)
}

pub fn decimal_to_binary(text: &str) -> Script {
    each_line(text, 10, |value| in_base(value, 2))
}

pub fn decimal_to_hex(text: &str) -> Script {
    let line = |line: &str| {
        let line = trimmed(line);
        match number(line).and_then(|_| leading_number(line, 10)).filter(|value| value.is_finite()) {
            Some(value) => in_base(value, 16),
            None => line.to_owned(),
        }
    };
    let lines: Vec<String> = text.split('\n').map(line).collect();
    Ok(trimmed(&lines.join("\n")).into())
}

pub fn text_to_hex(text: &str) -> Script {
    Ok(hex(text.as_bytes()).to_uppercase().into())
}

pub fn hex_to_text(text: &str) -> Script {
    let digits: Vec<u8> = text.bytes().filter(|byte| !b" \t\r\n".contains(byte)).collect();
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return Err("The text contains something other than hexadecimal digits".into());
    }
    Ok(readable(&digits.as_chunks::<2>().0.iter().filter_map(|two| pair(two)).collect::<Vec<u8>>()).into())
}

/// Codes with blanks or commas between them.
pub fn codes_to_text(text: &str) -> Script {
    let mut out: Vec<u16> = vec![];
    for code in text.split([' ', ',', '\n', '\r', '\t']).filter(|code| !code.is_empty()) {
        let c = number(code).filter(|value| value.fract() == 0.0 && (0.0..=1_114_111.0).contains(value)).map(|value| value as u32);
        let c = c.ok_or_else(|| format!("\"{}\" is not the code of a character", tezbar_port_kit::ui::clean_line(code, 40)))?;
        match (u16::try_from(c), char::from_u32(c)) {
            (Ok(unit), _) => out.push(unit),
            (_, Some(c)) => out.extend(c.encode_utf16(&mut [0; 2]).iter()),
            _ => {}
        }
    }
    Ok(String::from_utf16_lossy(&out).into())
}

/// `#1af` or `1100aa`. Whatever follows six digits is ignored.
fn color(text: &str) -> Option<[u8; 3]> {
    let text = text.strip_prefix('#').unwrap_or(text);
    let digits: Vec<u32> = text.chars().take(6).map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    let value = |high: u32, low: u32| u8::try_from(high * 16 + low).ok();
    match digits.as_slice() {
        [r, g, b] => Some([value(*r, *r)?, value(*g, *g)?, value(*b, *b)?]),
        [a, b, c, d, e, f] => Some([value(*a, *b)?, value(*c, *d)?, value(*e, *f)?]),
        _ => None,
    }
}

pub fn hex_to_rgb(text: &str) -> Script {
    let [r, g, b] = color(trimmed(text)).ok_or("This is no color such as #1e90ff")?;
    Ok(format!("{r},{g},{b}").into())
}

pub fn rgb_to_hex(text: &str) -> Script {
    let text = trimmed(text);
    let inner = text.get(..4).filter(|start| start.eq_ignore_ascii_case("rgb(")).and_then(|_| text[4..].strip_suffix(')')).unwrap_or(text);
    let parts: Vec<&str> = inner.split(if inner.contains(',') { ',' } else { ' ' }).collect();
    if parts.len() != 3 {
        return Err("This is no color such as rgb(30, 144, 255)".into());
    }
    let mut out = String::from("#");
    for part in parts {
        let value = leading_number(part, 10).filter(|value| (0.0..=255.0).contains(value)).ok_or("The three numbers of a color go from 0 to 255")?;
        out.push_str(&format!("{:02X}", value as u8));
    }
    Ok(out.into())
}

/// How bright a color looks, by the formula of the WCAG.
fn luminance(color: [u8; 3]) -> f64 {
    let [r, g, b] = color.map(|part| {
        let part = f64::from(part) / 255.0;
        if part <= 0.03928 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
    });
    r * 0.2126 + g * 0.7152 + b * 0.0722
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    let ratio = if b > a { 1.0 / (a / b) } else { a / b };
    (ratio * 100.0).floor() / 100.0
}

pub fn contrasting(text: &str) -> Script {
    let line = |line: &str| {
        let digits = line.strip_prefix('#').unwrap_or(line).len();
        let Some(color) = color(line).filter(|_| digits == 3 || digits == 6) else { return line.to_owned() };
        let (white, black) = (contrast(color, [255; 3]), contrast(color, [0; 3]));
        let ratio = white.max(black);
        let level = if ratio >= 7.0 { "AAA" } else if ratio >= 4.5 { "AA" } else { "fail" };
        let best = if white > black { "#fff" } else { "#000" };
        format!("{line} // contrasts best with {best} with a ratio of {} to 1; WCAG 2.0: {level}", js_number(ratio))
    };
    Ok(text.split('\n').map(line).collect::<Vec<_>>().join("\n").into())
}

/// A number, or a fraction such as 3/4. Zero counts as none.
fn amount(text: &str) -> Option<f64> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.');
    let value = match text.split_once('/') {
        Some((above, below)) if digits(above) && digits(below) => number(above)? / number(below)?,
        _ => number(text)?,
    };
    (value != 0.0 && !value.is_nan()).then_some(value)
}

pub fn sum(text: &str) -> Script {
    let numbers: Vec<f64> = text
        .split('\n')
        .flat_map(|line| line.split("//").next().unwrap_or_default().split(|c| blank(c) || matches!(c, ',' | ';' | '=')))
        .filter_map(amount)
        .collect();
    let Some(total) = numbers.iter().copied().reduce(|a, b| a + b) else { return Err("There are no numbers in the text".into()) };
    let mut out: Vec<String> = vec![];
    for part in text.split(['\n', ',', ';']).map(trimmed) {
        let plain = part.is_empty() || part.starts_with('=') || number(part).map(js_number).as_deref() == Some(part);
        out.push(match amount(part).filter(|_| !plain) {
            Some(value) => format!("{part}\t// {}", js_number(value)),
            None => part.to_owned(),
        });
    }
    let mut last = format!("\n= {}", js_number(total));
    if numbers.len() > 1 {
        last.push_str(&format!("\t// {}", numbers.iter().map(|value| js_number(*value)).collect::<Vec<_>>().join(" + ")));
    }
    out.push(last);
    Ok(out.join("\n").into())
}

pub fn fish_path(text: &str) -> Script {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            ' ' => out.push_str("\\x:"),
            '%' | '&' | '+' | '-' | '.' | '*' | ':' | '@' | ';' => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c => out.push(c),
        }
    }
    Ok(out.into())
}

pub fn defang(text: &str) -> Script {
    let text = text.replace('.', "[.]");
    Ok(super::words::swap(&text, "(?i-u:http)", "hXXp").replace("://", "[://]").into())
}

pub fn refang(text: &str) -> Script {
    let text = text.replace("[.]", ".");
    Ok(super::words::swap(&text, "(?i-u:hxxp)", "http").replace("[://]", "://").into())
}
