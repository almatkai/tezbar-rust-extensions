//! JSON tools. Formatting works on the original tokens, so numbers, escapes and repeated
//! keys come out exactly as they went in. Conversions use an ordered value tree.
use std::collections::HashMap;

const DEPTH: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    /// A number in valid JSON spelling, kept as text so that no digit is lost.
    Num(String),
    Str(String),
    List(Vec<Val>),
    Map(Vec<(String, Val)>),
}

/// An ordered map under construction. A repeated key keeps its first position.
#[derive(Default)]
pub struct Entries {
    pub rows: Vec<(String, Val)>,
    index: HashMap<String, usize>,
}

impl Entries {
    pub fn has(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    pub fn set(&mut self, key: String, value: Val) {
        match self.index.get(&key) {
            Some(&at) => self.rows[at].1 = value,
            None => {
                self.index.insert(key.clone(), self.rows.len());
                self.rows.push((key, value));
            }
        }
    }
}

pub fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

pub fn pad(out: &mut String, spaces: usize) {
    out.extend(std::iter::repeat_n(' ', spaces));
}

fn valid(input: &str) -> Result<&str, String> {
    let input = input.trim_start_matches('\u{feff}').trim();
    if input.is_empty() {
        return Err("There is no JSON to read".into());
    }
    serde_json::from_str::<serde::de::IgnoredAny>(input)
        .map(|_| input)
        .map_err(|error| format!("Invalid JSON: {error}"))
}

/// Rewrites only the space between tokens. `step` is `None` for the compact form.
fn respace(input: &str, step: Option<usize>) -> Result<String, String> {
    let input = valid(input)?;
    let (mut out, mut depth) = (String::with_capacity(input.len() * 2), 0usize);
    let (mut in_string, mut escaped) = (false, false);
    let mut chars = input.chars().peekable();
    let line = |out: &mut String, depth: usize| {
        if let Some(step) = step {
            out.push('\n');
            pad(out, depth * step);
        }
    };
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            ' ' | '\t' | '\r' | '\n' => {}
            '"' => {
                in_string = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
                if let Some(close) = chars.next_if(|c| matches!(c, '}' | ']')) {
                    out.push(close);
                } else {
                    depth += 1;
                    if depth > DEPTH {
                        return Err("This JSON is nested too deeply".into());
                    }
                    line(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' if step.is_some() => out.push_str(": "),
            c => out.push(c),
        }
    }
    Ok(out)
}

pub fn format(input: &str) -> Result<String, String> {
    respace(input, Some(2))
}

pub fn minify(input: &str) -> Result<String, String> {
    respace(input, None)
}

pub fn escape(input: &str) -> Result<String, String> {
    Ok(quoted(input))
}

pub fn unescape(input: &str) -> Result<String, String> {
    match serde_json::from_str::<serde_json::Value>(input.trim()) {
        Ok(serde_json::Value::String(text)) => Ok(text),
        Ok(_) => Err("This is JSON already. Enter an escaped string in double quotes.".into()),
        Err(error) => Err(format!("Not an escaped JSON string: {error}")),
    }
}

pub fn parse(input: &str) -> Result<Val, String> {
    parse_object(valid(input)?)
}

/// Reads a JavaScript object literal: JSON plus comments, single quotes, bare and numeric
/// keys, trailing commas and JavaScript number spellings.
pub fn parse_object(input: &str) -> Result<Val, String> {
    let mut reader = Reader { text: input, at: 0 };
    reader.space()?;
    if reader.peek().is_none() {
        return Err("There is no JavaScript object to read".into());
    }
    let value = reader.value(0)?;
    reader.space()?;
    match reader.peek() {
        None => Ok(value),
        Some(c) => Err(reader.error(&format!("unexpected {c:?} after the value"))),
    }
}

pub fn object_to_json(input: &str) -> Result<String, String> {
    parse_object(input).map(|value| to_json(&value))
}

pub fn json_to_object(input: &str) -> Result<String, String> {
    let mut out = String::new();
    write(&parse(input)?, 0, &mut out, &Style { bare: true });
    Ok(out)
}

pub fn to_json(value: &Val) -> String {
    let mut out = String::new();
    write(value, 0, &mut out, &Style { bare: false });
    out
}

struct Style {
    /// JavaScript spelling: bare keys, single quotes and trailing commas.
    bare: bool,
}

fn write(value: &Val, indent: usize, out: &mut String, style: &Style) {
    let string = |text: &str| if style.bare { js_string(text) } else { quoted(text) };
    let (open, close, len) = match value {
        Val::Null => return out.push_str("null"),
        Val::Bool(flag) => return out.push_str(if *flag { "true" } else { "false" }),
        Val::Num(number) => return out.push_str(number),
        Val::Str(text) => return out.push_str(&string(text)),
        Val::List(rows) => ('[', ']', rows.len()),
        Val::Map(rows) => ('{', '}', rows.len()),
    };
    out.push(open);
    for i in 0..len {
        out.push('\n');
        pad(out, indent + 2);
        match value {
            Val::List(rows) => write(&rows[i], indent + 2, out, style),
            Val::Map(rows) => {
                let (key, value) = &rows[i];
                if style.bare && identifier(key) {
                    out.push_str(key);
                } else {
                    out.push_str(&string(key));
                }
                out.push_str(": ");
                write(value, indent + 2, out, style);
            }
            _ => {}
        }
        if i + 1 < len || style.bare {
            out.push(',');
        }
    }
    if len > 0 {
        out.push('\n');
        pad(out, indent);
    }
    out.push(close);
}

fn identifier(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn js_string(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::from(quote);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            c if c == quote => out.extend(['\\', c]),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Writes a decimal number the way JSON spells it. `whole` or `fraction` may be empty.
pub fn decimal(negative: bool, whole: &str, fraction: &str, exponent: &str) -> String {
    let whole = whole.trim_start_matches('0');
    format!(
        "{}{}{}{}{}{}",
        if negative { "-" } else { "" },
        if whole.is_empty() { "0" } else { whole },
        if fraction.is_empty() { "" } else { "." },
        fraction,
        if exponent.is_empty() { "" } else { "e" },
        exponent,
    )
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn take(&mut self, wanted: &str) -> bool {
        let found = self.text[self.at..].starts_with(wanted);
        if found {
            self.at += wanted.len();
        }
        found
    }

    fn run(&mut self, keep: impl Fn(char) -> bool) -> &'a str {
        let start = self.at;
        while self.peek().is_some_and(&keep) {
            self.next();
        }
        &self.text[start..self.at]
    }

    fn error(&self, message: &str) -> String {
        let line = 1 + self.text[..self.at].matches('\n').count();
        format!("Invalid JavaScript object, line {line}: {message}")
    }

    fn space(&mut self) -> Result<(), String> {
        loop {
            self.run(|c| c.is_whitespace() || c == '\u{feff}');
            if self.take("//") {
                self.run(|c| !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
            } else if self.take("/*") {
                match self.text[self.at..].find("*/") {
                    Some(end) => self.at += end + 2,
                    None => return Err(self.error("this comment is not closed")),
                }
            } else {
                return Ok(());
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Val, String> {
        if depth > DEPTH {
            return Err(self.error("it is nested too deeply"));
        }
        match self.peek() {
            Some('{') => {
                self.next();
                let mut entries = Entries::default();
                loop {
                    self.space()?;
                    if self.take("}") {
                        return Ok(Val::Map(entries.rows));
                    }
                    let key = self.key()?;
                    self.space()?;
                    if !self.take(":") {
                        return Err(self.error("expected ':' after a key"));
                    }
                    self.space()?;
                    let value = self.value(depth + 1)?;
                    entries.set(key, value);
                    self.space()?;
                    if !self.take(",") && self.peek() != Some('}') {
                        return Err(self.error("expected ',' or '}'"));
                    }
                }
            }
            Some('[') => {
                self.next();
                let mut rows = vec![];
                loop {
                    self.space()?;
                    if self.take("]") {
                        return Ok(Val::List(rows));
                    }
                    rows.push(self.value(depth + 1)?);
                    self.space()?;
                    if !self.take(",") && self.peek() != Some(']') {
                        return Err(self.error("expected ',' or ']'"));
                    }
                }
            }
            Some('"' | '\'') => self.string().map(Val::Str),
            Some('`') => Err(self.error("template strings cannot be converted")),
            Some(c) if c.is_ascii_digit() || matches!(c, '+' | '-' | '.') => self.number(),
            Some(_) => {
                let word = self.run(|c| c.is_alphanumeric() || c == '_' || c == '$');
                match word {
                    "null" => Ok(Val::Null),
                    "true" => Ok(Val::Bool(true)),
                    "false" => Ok(Val::Bool(false)),
                    "NaN" | "Infinity" | "undefined" => {
                        Err(self.error(&format!("JSON has no way to write {word}")))
                    }
                    _ => Err(self.error("expected a plain value, not code")),
                }
            }
            None => Err(self.error("the text ends too early")),
        }
    }

    fn key(&mut self) -> Result<String, String> {
        if matches!(self.peek(), Some('"' | '\'')) {
            return self.string();
        }
        let key = self.run(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '\u{200c}' | '\u{200d}'));
        // 1e3 or 0x10 as a key means another name in JavaScript, so plain digits only.
        let number = key.starts_with(|c: char| c.is_ascii_digit());
        if key.is_empty() || (number && !(key == "0" || key.bytes().all(|b| b.is_ascii_digit()) && !key.starts_with('0'))) {
            return Err(self.error("expected a key"));
        }
        Ok(key.to_owned())
    }

    fn number(&mut self) -> Result<Val, String> {
        let negative = self.peek() == Some('-');
        if matches!(self.peek(), Some('+' | '-')) {
            self.next();
        }
        if self.take("Infinity") || self.take("NaN") {
            return Err(self.error("JSON has no way to write Infinity or NaN"));
        }
        let text = self.run(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
        let radix = match text.get(..2).map(str::to_ascii_lowercase).as_deref() {
            Some("0x") => 16,
            Some("0o") => 8,
            Some("0b") => 2,
            _ => 10,
        };
        if radix != 10 {
            let number = u128::from_str_radix(&text[2..], radix)
                .map_err(|_| self.error("this number cannot be read"))?;
            return Ok(Val::Num(decimal(negative, &number.to_string(), "", "")));
        }
        let (mantissa, mut exponent) = match text.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, exponent.to_owned()),
            None => (text, String::new()),
        };
        // The sign of an exponent stops the run above: "1e" then "-5".
        if exponent.is_empty() && mantissa.len() < text.len() {
            if let Some(sign @ ('+' | '-')) = self.peek() {
                self.next();
                exponent = format!("{sign}{}", self.run(|c| c.is_ascii_digit()));
            }
            if !exponent.ends_with(|c: char| c.is_ascii_digit()) {
                return Err(self.error("this number has no exponent"));
            }
        }
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        let after_sign = exponent.trim_start_matches(['+', '-']);
        if (whole.is_empty() && fraction.is_empty())
            || !(digits(whole) && digits(fraction) && digits(after_sign))
            || (whole.len() > 1 && whole.starts_with('0'))
        {
            return Err(self.error("this number cannot be read"));
        }
        Ok(Val::Num(decimal(negative, whole, fraction, &exponent)))
    }

    fn hex(&mut self, digits: usize) -> Result<u32, String> {
        let end = self.at + digits;
        let code = self
            .text
            .get(self.at..end)
            .filter(|t| t.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|t| u32::from_str_radix(t, 16).ok())
            .ok_or_else(|| self.error("this escape cannot be read"))?;
        self.at = end;
        Ok(code)
    }

    fn string(&mut self) -> Result<String, String> {
        let quote = self.next();
        let mut out = String::new();
        loop {
            let c = match self.next() {
                None | Some('\n' | '\r') => return Err(self.error("this string is not closed")),
                c if c == quote => return Ok(out),
                Some('\\') => self.next(),
                Some(c) => {
                    out.push(c);
                    continue;
                }
            };
            out.push(match c {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('b') => '\u{8}',
                Some('f') => '\u{c}',
                Some('v') => '\u{b}',
                Some('0') if !self.peek().is_some_and(|c| c.is_ascii_digit()) => '\0',
                Some('0'..='9') => return Err(self.error("this escape cannot be read")),
                Some('\n' | '\u{2028}' | '\u{2029}') => continue,
                Some('\r') => {
                    self.take("\n");
                    continue;
                }
                Some('x') => char::from_u32(self.hex(2)?).unwrap_or('\u{fffd}'),
                Some('u') => {
                    let mut code = if self.take("{") {
                        let text = self.run(|c| c.is_ascii_hexdigit());
                        if !self.take("}") {
                            return Err(self.error("this escape cannot be read"));
                        }
                        u32::from_str_radix(text, 16).unwrap_or(u32::MAX)
                    } else {
                        self.hex(4)?
                    };
                    if (0xd800..0xdc00).contains(&code) && self.take("\\u") {
                        let low = self.hex(4)?;
                        if (0xdc00..0xe000).contains(&low) {
                            code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                        }
                    }
                    char::from_u32(code).ok_or_else(|| self.error("half of an emoji escape is missing"))?
                }
                Some(c) => c,
                None => return Err(self.error("this string is not closed")),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_json_keeps_every_token() {
        let input = r#" {"a":[ ],"s":"x: {\"y\", [1]}\\","n":12345678901234567890.10,"e":1E+2,"a":{ }, "l":[1,"\u00e9 é 👋"]} "#;
        let out = format(input).unwrap();
        assert_eq!(
            out,
            "{\n  \"a\": [],\n  \"s\": \"x: {\\\"y\\\", [1]}\\\\\",\n  \"n\": 12345678901234567890.10,\n  \"e\": 1E+2,\n  \"a\": {},\n  \"l\": [\n    1,\n    \"\\u00e9 é 👋\"\n  ]\n}"
        );
        assert_eq!(format(&out).unwrap(), out);
        assert_eq!(minify(&out).unwrap(), minify(input).unwrap());
    }

    #[test]
    fn minify_json_leaves_spaces_in_strings_and_rejects_bad_input() {
        assert_eq!(minify("[ 1 , \" a , b \" , { \"k\" : null } ]").unwrap(), r#"[1," a , b ",{"k":null}]"#);
        for bad in ["", "{'a':1}", "[1,]", "{\"a\":1", "[1] 2", "{\"a\" 1}", "\"\u{1}\"", "// c\n1"] {
            assert!(minify(bad).is_err() && format(bad).is_err(), "{bad}");
        }
        assert!(format(&"[".repeat(5000)).is_err());
        assert!(format(&format!("{}1{}", "[".repeat(5000), "]".repeat(5000))).is_err());
    }

    #[test]
    fn escape_and_unescape_are_inverse() {
        let text = "{\"a\": \"C:\\new\"}\n\tпривет 👋\u{1}";
        assert_eq!(escape("a\"b\\n\n").unwrap(), r#""a\"b\\n\n""#);
        assert_eq!(unescape(&escape(text).unwrap()).unwrap(), text);
        assert_eq!(unescape(r#""\ud83d\udc4b""#).unwrap(), "👋");
        assert!(unescape("{\"a\":1}").is_err());
        assert!(unescape("\"open").is_err());
    }

    #[test]
    fn js_object_to_json_reads_javascript_spelling() {
        let input = "{ // note: 'x'\n name: 'O\\'Neil, \"Al\"', $id: 0x1F, .5: 1 }";
        assert!(object_to_json(input).is_err());
        let input = "{ // note: 'x'\n name: 'O\\'Neil, \"Al\"', $id: 0x1F, 'half': .5, big: 12345678901234567890, e: 1.e-3, /* {} */ url: 'http://a//b', имя: \"\\u{1F44B}\\x41\\\nz\", 7: [+1, -2,], }";
        assert_eq!(
            object_to_json(input).unwrap(),
            "{\n  \"name\": \"O'Neil, \\\"Al\\\"\",\n  \"$id\": 31,\n  \"half\": 0.5,\n  \"big\": 12345678901234567890,\n  \"e\": 1e-3,\n  \"url\": \"http://a//b\",\n  \"имя\": \"👋Az\",\n  \"7\": [\n    1,\n    -2\n  ]\n}"
        );
        for bad in ["", "{a: b}", "{a: NaN}", "{a: `x`}", "{a: 1} x", "{a: 'x}", "{a 1}", "{a: 012}", "[1 2]", "{a: '\\ud800'}", "{a: '\\ud800\\u0041'}", "/* x", "{a: 1e}", "[,]"] {
            assert!(object_to_json(bad).is_err(), "{bad}");
        }
        assert!(object_to_json(&"[".repeat(100_000)).is_err());
    }

    #[test]
    fn json_to_js_object_round_trips() {
        let input = r#"{"ok":1.50,"a-b":"it's","both":"'\"","2x":[],"line":"a\nb\u2028","ключ":{"x":null}}"#;
        let out = json_to_object(input).unwrap();
        assert_eq!(
            out,
            "{\n  ok: 1.50,\n  'a-b': \"it's\",\n  both: '\\'\"',\n  '2x': [],\n  line: 'a\\nb\\u2028',\n  'ключ': {\n    x: null,\n  },\n}"
        );
        assert_eq!(parse_object(&out).unwrap(), parse(input).unwrap());
        assert!(json_to_object("{a: 1}").is_err());
    }
}
