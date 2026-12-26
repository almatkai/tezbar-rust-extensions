//! Reads one value written as JSON or as a JavaScript literal: names without quotes, single
//! quotes, comments and commas at the end are fine. Nothing is ever run as code.
//!
//! Numbers stay as they were written, because the hashes need every digit.
use std::{collections::HashMap, fmt::Write};

const DEEPEST: usize = 100;
/// The largest contract classes have fewer values than this.
const MOST: usize = 3_000_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    List(Vec<Literal>),
    Object(Vec<(String, Literal)>),
}

impl Literal {
    /// The whole text as one value.
    pub fn read(raw: &str) -> Result<Self, String> {
        let mut reader = Reader::new(raw);
        let value = reader.value(0)?;
        reader.space()?;
        if reader.take(';') {
            reader.space()?;
        }
        if reader.rest.is_empty() { Ok(value) } else { Err(reader.wrong()) }
    }

    /// The value a text starts with.
    pub fn start(raw: &str) -> Result<Self, String> {
        Reader::new(raw).value(0)
    }

    pub fn get(&self, name: &str) -> Option<&Self> {
        match self {
            Self::Object(fields) => fields.iter().find(|(field, _)| field == name).map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn list(&self) -> Option<&[Self]> {
        match self {
            Self::List(items) => Some(items),
            _ => None,
        }
    }

    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            _ => "",
        }
    }

    /// JSON without spaces, with the digits of the source. `keep` may leave out or replace a field.
    pub fn json(&self, keep: &impl Fn(&str, &Self) -> Option<Self>) -> String {
        let mut out = String::new();
        self.write(&mut out, keep);
        out
    }

    fn write(&self, out: &mut String, keep: &impl Fn(&str, &Self) -> Option<Self>) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(digits) => out.push_str(digits),
            Self::Text(text) => quote(text, out),
            Self::List(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out, keep);
                }
                out.push(']');
            }
            Self::Object(fields) => {
                out.push('{');
                let mut first = true;
                for (name, value) in fields {
                    let Some(value) = keep(name, value) else { continue };
                    if !std::mem::take(&mut first) {
                        out.push(',');
                    }
                    quote(name, out);
                    out.push(':');
                    value.write(out, keep);
                }
                out.push('}');
            }
        }
    }
}

/// A JSON string with the escapes JavaScript writes.
fn quote(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct Reader<'a> {
    whole: usize,
    rest: &'a str,
    values: usize,
}

impl<'a> Reader<'a> {
    fn new(raw: &'a str) -> Self {
        Self { whole: raw.len(), rest: raw, values: 0 }
    }

    fn wrong(&self) -> String {
        match self.rest.chars().next() {
            Some(c) => format!("This is not valid JSON: “{}” at position {} does not belong there", c.escape_default(), self.whole - self.rest.len() + 1),
            None => "This is not valid JSON: it ends too early".into(),
        }
    }

    fn take(&mut self, wanted: char) -> bool {
        match self.rest.strip_prefix(wanted) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn need(&mut self, wanted: char) -> Result<(), String> {
        if self.take(wanted) { Ok(()) } else { Err(self.wrong()) }
    }

    /// Skips white space and comments.
    fn space(&mut self) -> Result<(), String> {
        loop {
            self.rest = self.rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            if let Some(comment) = self.rest.strip_prefix("//") {
                self.rest = comment.find('\n').map_or("", |end| &comment[end..]);
            } else if let Some(comment) = self.rest.strip_prefix("/*") {
                let Some((_, rest)) = comment.split_once("*/") else { return Err(self.wrong()) };
                self.rest = rest;
            } else {
                return Ok(());
            }
        }
    }

    /// Letters, digits, `_`, `$` and what a number is made of.
    fn word(&mut self, also: &[char]) -> &'a str {
        let end = self.rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$' || also.contains(&c))).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        word
    }

    fn value(&mut self, depth: usize) -> Result<Literal, String> {
        self.values += 1;
        if depth > DEEPEST || self.values > MOST {
            return Err("This value is too large or nested too deeply".into());
        }
        self.space()?;
        match self.rest.chars().next() {
            Some('[') => self.items(depth),
            Some('{') => self.fields(depth),
            Some('"' | '\'' | '`') => self.string().map(Literal::Text),
            _ => self.scalar(),
        }
    }

    fn scalar(&mut self) -> Result<Literal, String> {
        let before = self.rest;
        let word = self.word(&['-', '+', '.']);
        Ok(match word {
            "null" | "undefined" => Literal::Null,
            "true" => Literal::Bool(true),
            "false" => Literal::Bool(false),
            _ => {
                let digits = word.strip_suffix('n').filter(|_| !word.starts_with("0x")).unwrap_or(word);
                let hex = digits.strip_prefix("0x").is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()));
                // Everything Rust reads as a number, but not words such as “inf”.
                if !hex && (digits.parse::<f64>().is_err() || !digits.ends_with(|c: char| c.is_ascii_digit() || c == '.')) {
                    self.rest = before;
                    return Err(self.wrong());
                }
                Literal::Number(digits.into())
            }
        })
    }

    fn items(&mut self, depth: usize) -> Result<Literal, String> {
        self.need('[')?;
        let mut items = vec![];
        loop {
            self.space()?;
            if self.take(']') {
                return Ok(Literal::List(items));
            }
            items.push(self.value(depth + 1)?);
            self.space()?;
            if !self.take(',') && !self.rest.starts_with(']') {
                return Err(self.wrong());
            }
        }
    }

    fn fields(&mut self, depth: usize) -> Result<Literal, String> {
        self.need('{')?;
        let mut fields: Vec<(String, Literal)> = vec![];
        let mut places = HashMap::new();
        loop {
            self.space()?;
            if self.take('}') {
                break;
            }
            let name = if self.rest.starts_with(['"', '\'']) { self.string()? } else { self.word(&[]).to_owned() };
            self.space()?;
            self.need(':')?;
            let value = self.value(depth + 1)?;
            // As in JavaScript, the last of two values with the same name counts.
            match places.get(&name) {
                Some(&place) => {
                    let field: &mut (String, Literal) = &mut fields[place];
                    field.1 = value;
                }
                None => {
                    places.insert(name.clone(), fields.len());
                    fields.push((name, value));
                }
            }
            self.space()?;
            if !self.take(',') && !self.rest.starts_with('}') {
                return Err(self.wrong());
            }
        }
        // JavaScript puts names that are whole numbers first.
        fields.sort_by_key(|(name, _)| name.parse::<u32>().ok().filter(|n| *n < u32::MAX && n.to_string() == *name).map_or(u64::MAX, u64::from));
        Ok(Literal::Object(fields))
    }

    fn string(&mut self) -> Result<String, String> {
        let mut chars = self.rest.char_indices();
        let quote = chars.next().map(|(_, c)| c);
        // Two escapes can make one character, so the text is put together from its UTF-16 units.
        let mut units: Vec<u16> = vec![];
        let too_early = "This is not valid JSON: a text does not end";
        while let Some((at, c)) = chars.next() {
            if Some(c) == quote {
                self.rest = &self.rest[at + c.len_utf8()..];
                return Ok(String::from_utf16_lossy(&units));
            }
            let c = match c {
                '\\' => match chars.next().ok_or(too_early)?.1 {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    '\n' => continue,
                    'u' => {
                        let hex: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                        let unit = u16::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 4 && !hex.starts_with('+'));
                        units.push(unit.ok_or("This is not valid JSON: \\u needs four hexadecimal digits")?);
                        continue;
                    }
                    c => c,
                },
                c => c,
            };
            units.extend(c.encode_utf16(&mut [0; 2]).iter());
        }
        Err(too_early.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(raw: &str) -> String {
        Literal::read(raw).unwrap_or_else(|error| panic!("{raw}: {error}")).json(&|_, value| Some(value.clone()))
    }

    #[test]
    fn json_and_literals_read_the_same() {
        assert_eq!(all(r#"{"a": [1, 0x2f, -3, 1.50], "b": {"c": null, "d": true}, "e": "x\n\"\u00e9\ud83d\ude00"}"#), r#"{"a":[1,0x2f,-3,1.50],"b":{"c":null,"d":true},"e":"x\n\"é😀"}"#);
        assert_eq!(all("// first\n{ a: 'it\\'s', /* two */ $b_1: [1, 2,], } ;\n"), r#"{"a":"it's","$b_1":[1,2]}"#);
        // Every digit stays, also of a BigInt.
        assert_eq!(all("[123456789012345678901234567890, 5n]"), "[123456789012345678901234567890,5]");
        assert_eq!(all("{\"b\": 1, \"10\": 2, \"2\": 3, \"02\": 4, \"b\": 5}"), r#"{"2":3,"10":2,"b":5,"02":4}"#);
    }

    #[test]
    fn code_is_refused() {
        for raw in ["", "[1", "{a}", "{a: 1", "[1 2]", "alert(1)", "[f()]", "1 + 1", "'x", "{a: `x` b}", "NaN", "inf", "-", "0x", "[1]]", "/* x", "\"\\u12\"", "1e", "process.env"] {
            assert!(Literal::read(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn depth_is_limited() {
        assert!(Literal::read(&"[".repeat(100_000)).is_err());
        assert_eq!(Literal::start("[1, 2]; more code").unwrap().list().map(<[_]>::len), Some(2));
    }
}
