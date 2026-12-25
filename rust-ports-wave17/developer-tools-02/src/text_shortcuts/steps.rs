//! What a shortcut does to a text: a list of steps, each with a kind and its values.
use crate::{js, shared::rx};
use base64::Engine;
use chrono::{DateTime, Local, TimeZone};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

pub const DELETE: &str = "Delete";
pub const CODER: &str = "Encode & Decode";
pub const REPLACE: &str = "Replace";
pub const TEMPLATE: &str = "Live Template";
pub const CASE: &str = "Name Case";
pub const TRANSFORM: &str = "Transform";
pub const KINDS: [&str; 6] = [DELETE, CODER, CASE, REPLACE, TRANSFORM, TEMPLATE];

pub const CASES: &[&str] = &[
    "UPPER CASE", "lower case", "Title case", "camelCase", "PascalCase", "snake_case", "kebab-case",
    "camelCase to snake_case", "camelCase to kebab-case",
];
pub const CODERS: &[&str] = &[
    "Encoder Base64", "Decoder Base64", "Encoder MD5", "Encoder URL", "Decoder URL", "Encoder URL Component",
    "Decoder URL Component", "Encoder Escape", "Decoder Escape",
];
pub const TRANSFORMS: &[&str] = &["Stamp to time", "Format JSON", "Trim line", "Sort line by A-Z", "Sort line by Z-A"];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Step {
    pub kind: String,
    pub content: Vec<String>,
}

impl Step {
    pub fn new(kind: &str, content: &[&str]) -> Self {
        Self { kind: kind.to_owned(), content: content.iter().map(|text| (*text).to_owned()).collect() }
    }

    fn value(&self, at: usize) -> &str {
        self.content.get(at).map(String::as_str).unwrap_or_default()
    }

    /// Why this step cannot be saved.
    pub fn problem(&self) -> Option<String> {
        let first = self.value(0);
        if first.is_empty() {
            return Some("is empty".into());
        }
        match self.kind.as_str() {
            DELETE | REPLACE => {
                let (pattern, _) = pattern(first)?;
                js::pattern_error(pattern).map(|reason| format!("has a wrong pattern: {reason}"))
            }
            TEMPLATE => {
                let used = [TEXT, LINE, WORD].iter().filter(|name| first.contains(**name)).count();
                (used > 1).then(|| "may use only one of $TEXT$, $LINE$ and $WORD$".into())
            }
            _ => None,
        }
    }
}

/// Runs all steps, one on the result of the other. Blocks.
pub fn run(input: &str, steps: &[Step], now: DateTime<Local>) -> Result<String, String> {
    let mut text = input.to_owned();
    for step in steps {
        text = match step.kind.as_str() {
            DELETE => filled(replace(&text, step.value(0), "")?),
            REPLACE => filled(replace(&text, step.value(0), step.value(1))?),
            TEMPLATE => template(&text, step.value(0), now),
            CASE => by_line(&text, |line| case(line, step.value(0))),
            CODER => code(&text, step.value(0))?,
            TRANSFORM => transform(&text, step.value(0))?,
            other => return Err(format!("This version does not know the step {other}")),
        };
        if text.len() > crate::shared::TEXT_LIMIT * 2 {
            return Err("The result is too long".into());
        }
    }
    Ok(text)
}

/// An empty text cannot be pasted over a selection, one space can.
fn filled(text: String) -> String {
    if text.is_empty() { " ".into() } else { text }
}

fn by_line(text: &str, change: impl Fn(&str) -> String) -> String {
    text.split('\n').map(change).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------- Delete and Replace

/// `/pattern/flags` as JavaScript writes it; anything else is plain text.
fn pattern(text: &str) -> Option<(&str, &str)> {
    let (pattern, flags) = text.strip_prefix('/')?.rsplit_once('/')?;
    let known = flags.chars().all(|flag| "dgimsuvy".contains(flag));
    (!pattern.is_empty() && !pattern.starts_with('*') && known).then_some((pattern, flags))
}

fn replace(text: &str, wanted: &str, with: &str) -> Result<String, String> {
    let Some((pattern, flags)) = pattern(wanted) else {
        return Ok(if wanted.is_empty() { text.to_owned() } else { text.replace(wanted, with) });
    };
    let pieces = js::split(text, pattern, &flags.replace(['u', 'v', 'y'], ""))?;
    let mut out = String::with_capacity(text.len());
    for (before, found) in &pieces.matches {
        out.push_str(before);
        expand(with, found, &mut out);
    }
    out.push_str(&pieces.rest);
    Ok(out)
}

/// `$1`, `$&` and `$$` in a replacement, as in JavaScript.
fn expand(with: &str, found: &js::Found, out: &mut String) {
    let mut rest = with;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let digits = after.bytes().take(2).take_while(u8::is_ascii_digit).count();
        let group = (1..=digits).rev().find_map(|size| {
            let number: usize = after[..size].parse().ok()?;
            Some((size, found.get(number).filter(|_| number > 0)?))
        });
        rest = if let Some(tail) = after.strip_prefix('$') {
            out.push('$');
            tail
        } else if let Some(tail) = after.strip_prefix('&') {
            out.push_str(found.first().and_then(Option::as_deref).unwrap_or_default());
            tail
        } else if let Some((size, group)) = group {
            out.push_str(group.as_deref().unwrap_or_default());
            &after[size..]
        } else {
            out.push('$');
            after
        };
    }
    out.push_str(rest);
}

// ---------------------------------------------------------------- Templates

const TEXT: &str = "$TEXT$";
const LINE: &str = "$LINE$";
const WORD: &str = "$WORD$";
pub const VARIABLES: &str = "$TEXT$ or $LINE$ or $WORD$, and $LINEBREAK$, $YEAR$, $MONTH$, $DAY$, $HOUR$, $MINUTE$, $SECOND$, $TIMESTAMP$, $STATISTICS$";

/// Fills the variables. The text itself is only inserted, so a `$DAY$` in it stays as it is.
fn template(input: &str, template: &str, now: DateTime<Local>) -> String {
    let known = |value: Option<&str>| {
        let mut out = String::with_capacity(template.len() + input.len());
        let mut rest = template;
        while let Some(at) = rest.find('$') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            let name = rest[1..].split('$').next().unwrap_or_default();
            let size = name.len() + 2;
            let filled = match name {
                "TEXT" | "LINE" | "WORD" => value.map(str::to_owned),
                "LINEBREAK" => Some("\n".into()),
                "YEAR" => Some(now.format("%Y").to_string()),
                "MONTH" => Some(now.format("%m").to_string()),
                "DAY" => Some(now.format("%d").to_string()),
                "HOUR" => Some(now.format("%H").to_string()),
                "MINUTE" => Some(now.format("%M").to_string()),
                "SECOND" => Some(now.format("%S").to_string()),
                "TIMESTAMP" => Some(now.timestamp_millis().to_string()),
                "STATISTICS" => Some(statistics(input)),
                _ => None,
            };
            match filled.filter(|_| rest.len() >= size) {
                Some(value) => {
                    out.push_str(&value);
                    rest = &rest[size..];
                }
                None => {
                    out.push('$');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        out
    };
    let first = [TEXT, LINE, WORD].into_iter().filter_map(|name| Some((template.find(name)?, name))).min();
    match first.map(|(_, name)| name) {
        Some(LINE) => by_line(input, |line| known(Some(line))),
        Some(WORD) => by_line(input, |line| {
            let words = line.split(char::is_whitespace).map(|word| if word.is_empty() { String::new() } else { known(Some(word)) });
            words.collect::<Vec<_>>().join(" ")
        }),
        _ => known(Some(input)),
    }
}

fn mark(c: char) -> bool {
    c.is_whitespace() || rx!(r"^[\p{Z}\p{P}\p{S}]$").is_match(c.encode_utf8(&mut [0; 4]))
}

fn statistics(text: &str) -> String {
    let count = |keep: &dyn Fn(char) -> bool| text.chars().filter(|c| keep(*c)).count();
    let words = text.split_whitespace().filter(|word| word.chars().any(char::is_alphanumeric)).count();
    let rows = [
        ("Characters", text.chars().count()),
        ("Latin letters", count(&|c| c.is_ascii_alphabetic())),
        ("Chinese characters", count(&|c| matches!(c, '\u{4e00}'..='\u{9fff}'))),
        ("Digits", count(&|c| c.is_ascii_digit())),
        ("Punctuation marks", count(&|c| !c.is_whitespace() && mark(c))),
        ("Words", words),
        ("Lines", text.matches('\n').count() + 1),
        ("Characters without spaces", count(&|c| !c.is_whitespace())),
        ("Characters without spaces and punctuation", count(&|c| !mark(c))),
    ];
    let rows: Vec<String> = rows.iter().map(|(name, number)| format!("{name}: {number}")).collect();
    format!("Statistics\n{}", rows.join("\n"))
}

// ---------------------------------------------------------------- Name cases

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn case(line: &str, name: &str) -> String {
    let lower = line.to_lowercase();
    let words: Vec<&str> = lower.split(mark).filter(|word| !word.is_empty()).collect();
    let capitals = |words: &[&str]| words.iter().map(|word| capital(word)).collect::<String>();
    match name {
        "UPPER CASE" => line.to_uppercase(),
        "lower case" => lower,
        "Title case" => title(&lower),
        "camelCase" => words.split_first().map(|(first, rest)| format!("{first}{}", capitals(rest))).unwrap_or_default(),
        "PascalCase" => capitals(&words),
        "snake_case" => words.join("_"),
        "kebab-case" => words.join("-"),
        "camelCase to snake_case" => humps(line, '_'),
        "camelCase to kebab-case" => humps(line, '-'),
        _ => line.to_owned(),
    }
}

/// Every word with a capital, except the short ones in the middle.
fn title(lower: &str) -> String {
    const SMALL: &[&str] = &["a", "an", "and", "as", "at", "but", "by", "for", "if", "in", "nor", "of", "on", "or", "per", "the", "to", "up", "via", "vs", "yet"];
    let count = lower.split_whitespace().count();
    let mut seen = 0;
    let change = |piece: &str| {
        let word = piece.trim_end();
        if word.is_empty() {
            return piece.to_owned();
        }
        seen += 1;
        let small = seen > 1 && seen < count && SMALL.contains(&word);
        if small { piece.to_owned() } else { capital_letter(piece) }
    };
    lower.split_inclusive(char::is_whitespace).map(change).collect()
}

/// The first letter, also behind a quote or a bracket.
fn capital_letter(word: &str) -> String {
    match word.char_indices().find(|(_, c)| c.is_alphanumeric()) {
        Some((at, _)) => format!("{}{}", &word[..at], capital(&word[at..])),
        None => word.to_owned(),
    }
}

/// `someHTTPName` as `some_http_name`.
fn humps(line: &str, link: char) -> String {
    let chars: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    let mut out = String::new();
    for (at, c) in chars.iter().enumerate() {
        let before = at.checked_sub(1).and_then(|at| chars.get(at));
        let after = chars.get(at + 1);
        let starts = c.is_uppercase()
            && before.is_some_and(|b| b.is_lowercase() || b.is_numeric() || (b.is_uppercase() && after.is_some_and(|a| a.is_lowercase())));
        if starts {
            out.push(link);
        }
        out.extend(c.to_lowercase());
    }
    out
}

// ---------------------------------------------------------------- Encoders and decoders

fn percent(text: &str, keep: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || keep.contains(c) {
            out.push(c);
        } else {
            out.extend(c.encode_utf8(&mut [0; 4]).bytes().map(|byte| format!("%{byte:02X}")));
        }
    }
    out
}

fn hex(text: &str) -> Option<u32> {
    text.bytes().all(|b| b.is_ascii_hexdigit()).then(|| u32::from_str_radix(text, 16).ok()).flatten()
}

/// Characters in `reserved` stay escaped, as `decodeURI` does it.
fn unpercent(text: &str, reserved: &str) -> Result<String, String> {
    let wrong = || "This text is not URL encoded correctly".to_owned();
    let mut out: Vec<u8> = vec![];
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.extend(rest[..at].bytes());
        let code = rest.get(at + 1..at + 3).ok_or_else(wrong)?;
        let byte = hex(code).and_then(|n| u8::try_from(n).ok()).ok_or_else(wrong)?;
        if byte.is_ascii() && reserved.contains(char::from(byte)) {
            out.extend(rest[at..at + 3].bytes());
        } else {
            out.push(byte);
        }
        rest = &rest[at + 3..];
    }
    out.extend(rest.bytes());
    String::from_utf8(out).map_err(|_| wrong())
}

fn escape(text: &str) -> String {
    let unit = |unit: u16| match u8::try_from(unit) {
        Ok(byte) if byte.is_ascii_alphanumeric() || b"@*_+-./".contains(&byte) => char::from(byte).to_string(),
        Ok(byte) => format!("%{byte:02X}"),
        Err(_) => format!("%u{unit:04X}"),
    };
    text.encode_utf16().map(unit).collect()
}

/// Like JavaScript, a `%` that starts no code stays.
fn unescape(text: &str) -> String {
    let mut units: Vec<u16> = vec![];
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let long = rest.strip_prefix("%u").and_then(|after| after.get(..4)).and_then(hex);
        let short = rest.strip_prefix('%').and_then(|after| after.get(..2)).and_then(hex);
        let (code, size) = match (long, short) {
            (Some(code), _) => (code, 6),
            (None, Some(code)) => (code, 3),
            _ => {
                units.extend(c.encode_utf16(&mut [0; 2]).iter());
                rest = &rest[c.len_utf8()..];
                continue;
            }
        };
        units.push(u16::try_from(code).unwrap_or(0xfffd));
        rest = &rest[size..];
    }
    String::from_utf16_lossy(&units)
}

fn base64(text: &str) -> Result<String, String> {
    let plain: String = text.chars().filter(|c| !c.is_whitespace() && *c != '=').collect();
    let plain = plain.replace('-', "+").replace('_', "/");
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD.decode(plain).map_err(|_| "This text is not Base64")?;
    String::from_utf8(bytes).map_err(|_| "This Base64 holds something other than text".into())
}

fn code(text: &str, name: &str) -> Result<String, String> {
    const MARKS: &str = "-_.!~*'()";
    const URL: &str = "-_.!~*'();/?:@&=+$,#";
    Ok(match name {
        "Encoder Base64" => base64::engine::general_purpose::STANDARD.encode(text),
        "Decoder Base64" => base64(text)?,
        "Encoder MD5" => Md5::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect(),
        "Encoder URL" => percent(text, URL),
        "Decoder URL" => unpercent(text, ";/?:@&=+$,#")?,
        "Encoder URL Component" => percent(text, MARKS),
        "Decoder URL Component" => unpercent(text, "")?,
        "Encoder Escape" => escape(text),
        "Decoder Escape" => unescape(text),
        _ => return Err(format!("This version does not know {name}")),
    })
}

// ---------------------------------------------------------------- Transforms

fn transform(text: &str, name: &str) -> Result<String, String> {
    let sorted = || {
        let mut lines: Vec<&str> = text.split('\n').collect();
        lines.sort_unstable();
        lines
    };
    Ok(match name {
        "Stamp to time" => {
            let stamp = text.trim();
            let digits = !stamp.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit());
            let number: i64 = stamp.parse().ok().filter(|_| digits).ok_or("This text is not a timestamp")?;
            // Up to eleven digits are seconds: as milliseconds they would all lie in early 1970.
            let millis = if stamp.len() <= 11 { number.saturating_mul(1000) } else { number };
            let time = Local.timestamp_millis_opt(millis).single().ok_or("This timestamp is out of range")?;
            time.format("%Y-%m-%d %H:%M:%S").to_string()
        }
        "Format JSON" => {
            let value = crate::transform::json::parse(text)?;
            crate::transform::json::to_json(&value)
        }
        "Trim line" => by_line(text, |line| line.trim().to_owned()),
        "Sort line by A-Z" => sorted().join("\n"),
        "Sort line by Z-A" => sorted().into_iter().rev().collect::<Vec<_>>().join("\n"),
        _ => return Err(format!("This version does not know {name}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap()
    }

    fn one(kind: &str, content: &[&str], input: &str) -> String {
        run(input, &[Step::new(kind, content)], now()).unwrap()
    }

    #[test]
    fn cases() {
        for (name, input, output) in [
            ("UPPER CASE", "straße ёж", "STRASSE ЁЖ"),
            ("lower case", "ABC Ё", "abc ё"),
            ("Title case", "the LORD of the rings", "The Lord of the Rings"),
            ("Title case", "\"hello\"  world", "\"Hello\"  World"),
            ("camelCase", "Order item-id", "orderItemId"),
            ("camelCase", "привет, мир\nsecond line", "приветМир\nsecondLine"),
            ("PascalCase", "order_item id", "OrderItemId"),
            ("snake_case", "Order item.id", "order_item_id"),
            ("kebab-case", "  Order   Item ", "order-item"),
            ("camelCase to snake_case", "someHTTPName2Go", "some_http_name2_go"),
            ("camelCase to kebab-case", "SomeName", "some-name"),
            ("camelCase", "👋 !!!", ""),
        ] {
            assert_eq!(one(CASE, &[name], input), output, "{name}");
        }
    }

    #[test]
    fn encoders_and_decoders() {
        for (name, input, output) in [
            ("Encoder Base64", "hé", "aMOp"),
            ("Decoder Base64", " aMOp\n", "hé"),
            ("Encoder MD5", "abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("Encoder URL", "https://a.b/ц?x=1&y=a b#c", "https://a.b/%D1%86?x=1&y=a%20b#c"),
            ("Decoder URL", "a%2Fb%20%D1%86", "a%2Fb ц"),
            ("Encoder URL Component", "a/b c'(1)", "a%2Fb%20c'(1)"),
            ("Decoder URL Component", "a%2Fb%20c", "a/b c"),
            ("Encoder Escape", "aé ц👋", "a%E9%20%u0446%uD83D%uDC4B"),
            ("Decoder Escape", "a%E9%20%u0446%uD83D%uDC4B 5% %zz", "aé ц👋 5% %zz"),
        ] {
            assert_eq!(one(CODER, &[name], input), output, "{name}");
        }
        for (name, bad) in [("Decoder Base64", "п"), ("Decoder Base64", "/w=="), ("Decoder URL", "%"), ("Decoder URL Component", "%ц"), ("Decoder URL Component", "%ff")] {
            assert!(code(bad, name).is_err(), "{name} {bad}");
        }
    }

    #[test]
    fn deleting_and_replacing() {
        assert_eq!(one(DELETE, &["/\\d/g"], "a1b22я"), "abя");
        assert_eq!(one(DELETE, &["/\\d/"], "a1b2"), "ab2");
        assert_eq!(one(DELETE, &["ab"], "abab"), " ");
        assert_eq!(one(REPLACE, &["/(\\w+)@(\\w+)/g", "$2 $1 $& $$ $3"], "me@home"), "home me me@home $ $3");
        assert_eq!(one(REPLACE, &["a.c", "$1"], "a.c abc"), "$1 abc");
        assert_eq!(one(REPLACE, &["/AB/i", ""], "xab"), "x");
        // A path is not a pattern.
        assert_eq!(one(DELETE, &["/usr/bin"], "/usr/bin/x"), "/x");
        assert!(run("x", &[Step::new(DELETE, &["/(/g"])], now()).is_err());
    }

    #[test]
    fn templates() {
        for (template, input, output) in [
            ("# $TEXT$", "a\nb $DAY$", "# a\nb $DAY$"),
            ("$$TEXT$$", "x", "$x$"),
            ("$$\n$TEXT$\n$$", "x", "$$\nx\n$$"),
            ("- $LINE$", "a\nb", "- a\n- b"),
            ("<$WORD$>", "a  b\nпривет", "<a>  <b>\n<привет>"),
            ("$YEAR$-$MONTH$-$DAY$ $HOUR$:$MINUTE$:$SECOND$", "x", "2026-03-04 05:06:07"),
            ("a$LINEBREAK$b $5 $UNKNOWN$ $", "x", "a\nb $5 $UNKNOWN$ $"),
            ("$TEX", "x", "$TEX"),
        ] {
            assert_eq!(one(TEMPLATE, &[template], input), output, "{template}");
        }
        assert_eq!(one(TEMPLATE, &["$TIMESTAMP$"], ""), now().timestamp_millis().to_string());
        let counted = one(TEMPLATE, &["$STATISTICS$"], "Hi, 汉字 42!\nпривет");
        assert!(counted.contains("Characters: 17\nLatin letters: 2\nChinese characters: 2\nDigits: 2\nPunctuation marks: 2\nWords: 4\nLines: 2"), "{counted}");
    }

    #[test]
    fn transforms() {
        for (name, input, output) in [
            ("Format JSON", "{\"b\":1.10,\"a\":[]}", "{\n  \"b\": 1.10,\n  \"a\": []\n}"),
            ("Trim line", " a \n\tb", "a\nb"),
            ("Sort line by A-Z", "b\na\nC", "C\na\nb"),
            ("Sort line by Z-A", "b\na\nC", "b\na\nC"),
        ] {
            assert_eq!(one(TRANSFORM, &[name], input), output, "{name}");
        }
        let stamp = now().timestamp();
        assert_eq!(one(TRANSFORM, &["Stamp to time"], &format!("{stamp}")), "2026-03-04 05:06:07");
        assert_eq!(one(TRANSFORM, &["Stamp to time"], &format!(" {}\n", stamp * 1000)), "2026-03-04 05:06:07");
        for bad in ["", "x", "99999999999999999999", "9223372036854775807"] {
            assert!(transform(bad, "Stamp to time").is_err(), "{bad}");
        }
        assert!(transform("{", "Format JSON").is_err());
    }

    #[test]
    fn steps_are_checked_before_saving() {
        for (kind, content, fine) in [
            (DELETE, "", false),
            (DELETE, "/[/g", false),
            (DELETE, "/\\s/g", true),
            (TEMPLATE, "$TEXT$ $LINE$", false),
            (TEMPLATE, "$WORD$ $WORD$", true),
            (CASE, "camelCase", true),
        ] {
            assert_eq!(Step::new(kind, &[content]).problem().is_none(), fine, "{kind} {content}");
        }
    }
}
