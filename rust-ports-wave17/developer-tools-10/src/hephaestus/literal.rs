//! Reads JSON, and also object literals as they stand in JavaScript source. Numbers and strings
//! keep the form they were written in, and keys keep their order. Nothing is ever run.
use std::iter::Peekable;
use std::str::CharIndices;

const DEPTH: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// null, true, false or a number, as JSON writes it.
    Plain(String),
    /// A string with its quotes and escapes.
    Text(String),
    List(Vec<Node>),
    /// The keys have their quotes and escapes too.
    Map(Vec<(String, Node)>),
}

struct Reader<'a> {
    source: &'a str,
    chars: Peekable<CharIndices<'a>>,
    /// Accept what JavaScript accepts but JSON does not.
    loose: bool,
}

/// The value of a string as JSON writes it.
pub fn value(text: &str) -> String {
    serde_json::from_str(text).unwrap_or_else(|_| text.trim_matches('"').to_owned())
}

fn quoted(value: &str) -> String {
    serde_json::Value::from(value).to_string()
}

impl Reader<'_> {
    fn at(&mut self) -> usize {
        self.chars.peek().map_or(self.source.len(), |(at, _)| *at)
    }

    fn see(&mut self) -> Option<char> {
        self.chars.peek().map(|(_, c)| *c)
    }

    fn fail<T>(&mut self) -> Result<T, String> {
        let before = &self.source[..self.at()];
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        Err(match self.see() {
            Some(c) => format!("Unexpected \"{}\" in line {line}, column {column}", c.escape_debug()),
            None => format!("The JSON ends too early, in line {line}"),
        })
    }

    fn space(&mut self) -> Result<(), String> {
        while let Some(c) = self.see() {
            let rest = &self.source[self.at()..];
            let end = if self.loose && rest.starts_with("//") {
                rest.find('\n').unwrap_or(rest.len())
            } else if self.loose && rest.starts_with("/*") {
                match rest.find("*/") {
                    Some(end) => end + 2,
                    None => return self.fail(),
                }
            } else if matches!(c, ' ' | '\t' | '\n' | '\r') || (self.loose && (c.is_whitespace() || c == '\u{feff}')) {
                c.len_utf8()
            } else {
                return Ok(());
            };
            let stop = self.at() + end;
            while self.at() < stop {
                self.chars.next();
            }
        }
        Ok(())
    }

    fn eat(&mut self, wanted: char) -> bool {
        self.chars.next_if(|(_, c)| *c == wanted).is_some()
    }

    fn string(&mut self) -> Result<String, String> {
        let start = self.at();
        let Some(quote) = self.see().filter(|c| *c == '"' || (self.loose && matches!(c, '\'' | '`'))) else { return self.fail() };
        self.chars.next();
        let mut out = String::new();
        loop {
            let c = match self.see() {
                None => return self.fail(),
                Some(c) if c < ' ' && quote != '`' => return self.fail(),
                Some(c) => c,
            };
            if quote == '`' && self.source[self.at()..].starts_with("${") {
                return self.fail();
            }
            self.chars.next();
            if c == quote {
                break;
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            match self.see() {
                Some('u') => {
                    self.chars.next();
                    let code = self.code(4)?;
                    let pair = (0xd800..0xdc00).contains(&code) && self.source[self.at()..].starts_with("\\u");
                    let low = if pair {
                        self.chars.next();
                        self.chars.next();
                        self.code(4)?
                    } else {
                        0
                    };
                    let units = [u16::try_from(code).unwrap_or(0xfffd), u16::try_from(low).unwrap_or(0xfffd)];
                    out.push_str(&String::from_utf16_lossy(&units[..if pair { 2 } else { 1 }]));
                }
                Some('x') if self.loose => {
                    self.chars.next();
                    let code = self.code(2)?;
                    out.extend(char::from_u32(code));
                }
                Some(c) => {
                    out.push(match c {
                        '"' | '\\' | '/' => c,
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '\'' | '`' | '$' if self.loose => c,
                        _ => return self.fail(),
                    });
                    self.chars.next();
                }
                None => return self.fail(),
            }
        }
        Ok(if quote == '"' && !self.loose { self.source[start..self.at()].to_owned() } else { quoted(&out) })
    }

    fn code(&mut self, digits: usize) -> Result<u32, String> {
        let mut code = 0;
        for _ in 0..digits {
            let Some(digit) = self.see().and_then(|c| c.to_digit(16)) else { return self.fail() };
            code = code * 16 + digit;
            self.chars.next();
        }
        Ok(code)
    }

    /// A number or a word, up to the next character that belongs to neither.
    fn word(&mut self) -> String {
        let mut word = String::new();
        while let Some((_, c)) = self.chars.next_if(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '+' | '-')) {
            word.push(c);
        }
        word
    }

    fn plain(&mut self) -> Result<Option<Node>, String> {
        let mut ahead = Reader { source: self.source, chars: self.chars.clone(), loose: self.loose };
        let word = ahead.word();
        let known = match word.as_str() {
            "null" | "true" | "false" => Some(word.clone()),
            "undefined" if self.loose => {
                self.chars = ahead.chars;
                return Ok(None);
            }
            _ => number(&word, self.loose),
        };
        let Some(known) = known else { return self.fail() };
        self.chars = ahead.chars;
        Ok(Some(Node::Plain(known)))
    }

    /// `None` is JavaScript's "undefined".
    fn node(&mut self, depth: usize) -> Result<Option<Node>, String> {
        if depth > DEPTH {
            return Err("This JSON is nested too deeply".into());
        }
        self.space()?;
        match self.see() {
            Some('{') => {
                self.chars.next();
                let mut entries = vec![];
                loop {
                    self.space()?;
                    if (entries.is_empty() || self.loose) && self.eat('}') {
                        break;
                    }
                    let word = self.loose && self.see().is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$'));
                    let key = if word { quoted(&self.word()) } else { self.string()? };
                    self.space()?;
                    if !self.eat(':') {
                        return self.fail();
                    }
                    if let Some(node) = self.node(depth + 1)? {
                        entries.push((key, node));
                    }
                    if self.last('}')? {
                        break;
                    }
                }
                Ok(Some(Node::Map(entries)))
            }
            Some('[') => {
                self.chars.next();
                let mut entries = vec![];
                loop {
                    self.space()?;
                    if (entries.is_empty() || self.loose) && self.eat(']') {
                        break;
                    }
                    entries.push(self.node(depth + 1)?.unwrap_or_else(|| Node::Plain("null".into())));
                    if self.last(']')? {
                        break;
                    }
                }
                Ok(Some(Node::List(entries)))
            }
            Some('"' | '\'' | '`') => self.string().map(|text| Some(Node::Text(text))),
            _ => self.plain(),
        }
    }

    /// After an entry: is this the end of the list? Otherwise a comma must follow.
    fn last(&mut self, end: char) -> Result<bool, String> {
        self.space()?;
        if self.eat(end) {
            return Ok(true);
        }
        if !self.eat(',') {
            return self.fail();
        }
        self.space()?;
        if !self.loose && self.see() == Some(end) {
            return self.fail();
        }
        Ok(false)
    }
}

/// A number as JSON writes it.
fn number(word: &str, loose: bool) -> Option<String> {
    if serde_json::from_str::<serde_json::Number>(word).is_ok() {
        return Some(word.to_owned());
    }
    if !loose {
        // Numbers too big for this computer's arithmetic are still correct JSON.
        return huge(word).then(|| word.to_owned());
    }
    let (sign, digits) = match word.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", word.strip_prefix('+').unwrap_or(word)),
    };
    let lower = digits.to_ascii_lowercase();
    for (prefix, base) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            return u64::from_str_radix(digits, base).ok().map(|number| format!("{sign}{number}"));
        }
    }
    match digits {
        // JSON has no word for these; JavaScript writes null.
        "NaN" | "Infinity" => Some("null".into()),
        _ if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') => None,
        _ => {
            let number: f64 = format!("{sign}{digits}").parse().ok()?;
            serde_json::Number::from_f64(number).map(|number| number.to_string().trim_end_matches(".0").to_owned())
        }
    }
}

fn huge(word: &str) -> bool {
    let digits = word.strip_prefix('-').unwrap_or(word);
    let (mantissa, exponent) = digits.split_once(['e', 'E']).map_or((digits, None), |(mantissa, exponent)| (mantissa, Some(exponent)));
    let (whole, part) = mantissa.split_once('.').map_or((mantissa, None), |(whole, part)| (whole, Some(part)));
    let all_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let exponent = exponent.map(|exponent| exponent.strip_prefix(['+', '-']).unwrap_or(exponent));
    all_digits(whole) && (whole == "0" || !whole.starts_with('0')) && part.is_none_or(all_digits) && exponent.is_none_or(all_digits)
}

pub fn parse(source: &str, loose: bool) -> Result<Node, String> {
    let source = source.trim_start_matches('\u{feff}');
    let mut reader = Reader { source, chars: source.char_indices().peekable(), loose };
    let node = reader.node(0)?;
    reader.space()?;
    if loose {
        reader.eat(';');
        reader.space()?;
    }
    match node {
        Some(node) if reader.see().is_none() => Ok(node),
        _ => reader.fail(),
    }
}

/// Takes away one level of escapes, for JSON that was copied out of a string.
fn unescape(text: &str) -> Option<String> {
    let inside = text.replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t");
    let mut out = String::with_capacity(inside.len() + 2);
    let mut escaped = false;
    out.push('"');
    for c in inside.chars() {
        // Quotes that were never escaped are part of the text as well.
        if c == '"' && !escaped {
            out.push('\\');
        }
        escaped = c == '\\' && !escaped;
        out.push(c);
    }
    out.push('"');
    serde_json::from_str(&out).ok()
}

/// JSON, JSON inside a string, JSON with escaped quotes, or an object literal, neatly laid out.
pub fn format(source: &str) -> Result<String, String> {
    let source = source.trim();
    let strict = parse(source, false);
    let text = match &strict {
        Ok(Node::Text(text)) => value(text),
        Ok(node) => return Ok(lay_out(node)),
        Err(_) => source.to_owned(),
    };
    let text = text.trim();
    let unescaped = unescape(text).filter(|_| text.contains('\\'));
    let tries = [parse(text, false), unescaped.map_or_else(|| Err(String::new()), |text| parse(&text, false)), parse(text, true)];
    let found = tries.into_iter().find_map(Result::ok).filter(|node| !matches!(node, Node::Text(_)));
    match (found, strict) {
        (Some(node), _) => Ok(lay_out(&node)),
        // A string that holds no JSON is JSON itself.
        (None, Ok(node)) => Ok(lay_out(&node)),
        (None, Err(why)) => Err(why),
    }
}

fn lay_out(node: &Node) -> String {
    let mut out = String::new();
    write(node, 0, &mut out);
    out
}

/// Tabs for every level; a list of simple values stays on one line.
fn write(node: &Node, depth: usize, out: &mut String) {
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n('\t', depth));
    };
    match node {
        Node::Plain(text) | Node::Text(text) => out.push_str(text),
        Node::List(entries) => {
            let simple = entries.iter().all(|entry| matches!(entry, Node::Plain(_) | Node::Text(_)));
            out.push('[');
            for (at, entry) in entries.iter().enumerate() {
                if at > 0 {
                    out.push_str(if simple { ", " } else { "," });
                }
                if !simple {
                    line(out, depth + 1);
                }
                write(entry, depth + 1, out);
            }
            if !simple {
                line(out, depth);
            }
            out.push(']');
        }
        Node::Map(entries) => {
            out.push('{');
            for (at, (key, entry)) in entries.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                line(out, depth + 1);
                out.push_str(key);
                out.push_str(": ");
                write(entry, depth + 1, out);
            }
            if !entries.is_empty() {
                line(out, depth);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_laid_out_and_kept() {
        for (source, expected) in [
            ("{\"b\":1.50,\"a\":[1,2,\"x\"]}", "{\n\t\"b\": 1.50,\n\t\"a\": [1, 2, \"x\"]\n}"),
            ("[{\"a\":{}},[]]", "[\n\t{\n\t\t\"a\": {}\n\t},\n\t[]\n]"),
            ("{\"n\":123456789012345678901234567890,\"e\":1e999}", "{\n\t\"n\": 123456789012345678901234567890,\n\t\"e\": 1e999\n}"),
            ("{\"t\":\"a\\nb \\u0041 \\ud83d\"}", "{\n\t\"t\": \"a\\nb \\u0041 \\ud83d\"\n}"),
            (" [] ", "[]"),
            ("null", "null"),
            ("\"Привет 🚀\"", "\"Привет 🚀\""),
        ] {
            assert_eq!(format(source).as_deref(), Ok(expected), "{source}");
        }
    }

    #[test]
    fn json_inside_a_string_is_found() {
        let expected = "{\n\t\"a\": \"да\"\n}";
        for source in ["\"{\\\"a\\\":\\\"да\\\"}\"", "{\\\"a\\\":\\\"да\\\"}", "{\\\"a\\\":\\n\\\"да\\\"}"] {
            assert_eq!(format(source).as_deref(), Ok(expected), "{source}");
        }
    }

    #[test]
    fn object_literals_are_read_and_not_run() {
        assert_eq!(format("{a: 'x', \"b\": [1,], $c: .5, d: 0x10, e: undefined, /* no */ f: -Infinity, g: `it's`};").as_deref(), Ok("{\n\t\"a\": \"x\",\n\t\"b\": [1],\n\t\"$c\": 0.5,\n\t\"d\": 16,\n\t\"f\": null,\n\t\"g\": \"it's\"\n}"));
        for bad in ["{a: f()}", "{a: 1 + 1}", "`${x}`", "{a: b}", "process.exit()", "{a}", "{'a': 1", "[1 2]", ""] {
            assert!(format(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mistakes_are_located() {
        assert_eq!(parse("{\n  \"a\": x\n}", false), Err("Unexpected \"x\" in line 2, column 8".into()));
        assert_eq!(parse("{\"a\": 1", false), Err("The JSON ends too early, in line 1".into()));
        for bad in ["{'a': 1}", "[1,]", "{\"a\":1,}", "01", "1.", "+1", "NaN", "\"a\nb\"", "\"\\x41\"", "{} {}", "//\n1"] {
            assert!(parse(bad, false).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(5000), false).is_err());
    }
}
