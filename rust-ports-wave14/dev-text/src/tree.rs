//! An ordered value tree with a JSON reader and writer and a YAML reader and writer.
//! saphyr-parser reads the YAML syntax; the core schema and merge keys live here.
use saphyr_parser::{Event, Parser, ScalarStyle, StrInput, Tag};
use std::{borrow::Cow, collections::{HashMap, HashSet}};

pub const DEPTH: usize = 200;
/// Aliases can multiply a small file into gigabytes, so the expanded size is limited.
const BUDGET: usize = 2 * 1024 * 1024;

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

impl Val {
    pub fn text(text: impl Into<String>) -> Val {
        Val::Str(text.into())
    }

    pub fn get(&self, key: &str) -> Option<&Val> {
        match self {
            Val::Map(rows) => rows.iter().find(|(known, _)| known == key).map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Val::List(rows) => rows.len(),
            Val::Map(rows) => rows.len(),
            _ => 0,
        }
    }

    pub fn is_container(&self) -> bool {
        matches!(self, Val::List(_) | Val::Map(_))
    }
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

fn pad(out: &mut String, spaces: usize) {
    out.extend(std::iter::repeat_n(' ', spaces));
}

/// Reads JSON that stands `depth` levels deep in something else.
pub fn json(text: &str, depth: usize) -> Result<Val, String> {
    let mut reader = Reader { text, at: 0 };
    reader.space();
    let value = reader.value(depth)?;
    reader.space();
    match reader.peek() {
        None => Ok(value),
        Some(_) => Err(reader.error("there is more text after the value")),
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn take(&mut self, wanted: u8) -> bool {
        let found = self.peek() == Some(wanted);
        self.at += usize::from(found);
        found
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    fn error(&self, message: &str) -> String {
        let before = self.text.get(..self.at).unwrap_or(self.text);
        let line = 1 + before.matches('\n').count();
        let column = 1 + before.rsplit('\n').next().unwrap_or_default().chars().count();
        let message = if self.at >= self.text.len() { "the text ends too early" } else { message };
        format!("Line {line}, column {column}: {message}")
    }

    fn value(&mut self, depth: usize) -> Result<Val, String> {
        if depth > DEPTH {
            return Err(self.error("the data is nested too deeply"));
        }
        match self.peek() {
            Some(b'{') => {
                self.at += 1;
                self.space();
                let mut entries = Entries::default();
                if self.take(b'}') {
                    return Ok(Val::Map(vec![]));
                }
                loop {
                    self.space();
                    if self.peek() != Some(b'"') {
                        return Err(self.error("expected a key in double quotes"));
                    }
                    let key = self.string()?;
                    self.space();
                    if !self.take(b':') {
                        return Err(self.error("expected ':' after the key"));
                    }
                    self.space();
                    entries.set(key, self.value(depth + 1)?);
                    self.space();
                    if self.take(b'}') {
                        return Ok(Val::Map(entries.rows));
                    }
                    if !self.take(b',') {
                        return Err(self.error("expected ',' or '}'"));
                    }
                }
            }
            Some(b'[') => {
                self.at += 1;
                self.space();
                let mut rows = vec![];
                if self.take(b']') {
                    return Ok(Val::List(rows));
                }
                loop {
                    self.space();
                    rows.push(self.value(depth + 1)?);
                    self.space();
                    if self.take(b']') {
                        return Ok(Val::List(rows));
                    }
                    if !self.take(b',') {
                        return Err(self.error("expected ',' or ']'"));
                    }
                }
            }
            Some(b'"') => self.string().map(Val::Str),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => {
                for (word, value) in [("null", Val::Null), ("true", Val::Bool(true)), ("false", Val::Bool(false))] {
                    if self.text[self.at..].starts_with(word) {
                        self.at += word.len();
                        return Ok(value);
                    }
                }
                Err(self.error("expected a value"))
            }
        }
    }

    fn digits(&mut self) -> Result<(), String> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        if self.at > start { Ok(()) } else { Err(self.error("expected a digit")) }
    }

    fn number(&mut self) -> Result<Val, String> {
        let start = self.at;
        self.take(b'-');
        if !self.take(b'0') {
            self.digits()?;
        }
        if self.take(b'.') {
            self.digits()?;
        }
        if self.take(b'e') || self.take(b'E') {
            let _ = self.take(b'+') || self.take(b'-');
            self.digits()?;
        }
        Ok(Val::Num(self.text[start..self.at].to_owned()))
    }

    fn hex(&mut self) -> Result<u32, String> {
        let digits = self.text.get(self.at..self.at + 4).filter(|text| text.bytes().all(|b| b.is_ascii_hexdigit()));
        let code = digits.and_then(|text| u32::from_str_radix(text, 16).ok());
        let code = code.ok_or_else(|| self.error("\\u needs four hexadecimal digits"))?;
        self.at += 4;
        Ok(code)
    }

    /// The string whose opening quote is next.
    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let rest = &self.text[self.at..];
            let stop = rest.find(|c: char| c == '"' || c == '\\' || c < ' ').unwrap_or(rest.len());
            out.push_str(&rest[..stop]);
            self.at += stop;
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => self.at += 1,
                Some(_) => return Err(self.error("a line break or control character inside a string must be escaped")),
                None => return Err(self.error("")),
            }
            let c = match self.peek() {
                Some(c @ (b'"' | b'\\' | b'/')) => char::from(c),
                Some(b'n') => '\n',
                Some(b'r') => '\r',
                Some(b't') => '\t',
                Some(b'b') => '\u{8}',
                Some(b'f') => '\u{c}',
                Some(b'u') => {
                    self.at += 1;
                    out.push(self.unicode()?);
                    continue;
                }
                _ => return Err(self.error("this escape does not exist in JSON")),
            };
            out.push(c);
            self.at += 1;
        }
    }

    /// Half of a surrogate pair stands for no character and becomes U+FFFD.
    fn unicode(&mut self) -> Result<char, String> {
        let code = self.hex()?;
        if (0xd800..0xdc00).contains(&code) && self.text[self.at..].starts_with("\\u") {
            let back = self.at;
            self.at += 2;
            let low = self.hex()?;
            if (0xdc00..0xe000).contains(&low) {
                let code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                return Ok(char::from_u32(code).unwrap_or('\u{fffd}'));
            }
            self.at = back;
        }
        Ok(char::from_u32(code).unwrap_or('\u{fffd}'))
    }
}

/// JSON with an indent of `step` spaces, or on one line without spaces.
pub fn to_json(value: &Val, step: Option<usize>) -> String {
    json_head(value, step, usize::MAX).0
}

/// The first `limit` bytes of the JSON text, and whether that is all of it.
pub fn json_head(value: &Val, step: Option<usize>, limit: usize) -> (String, bool) {
    let mut out = String::new();
    let whole = write_json(value, step, 0, limit, &mut out) && out.len() <= limit;
    if !whole {
        out.truncate(crate::shared::head(&out, limit).len());
    }
    (out, whole)
}

fn write_json(value: &Val, step: Option<usize>, depth: usize, limit: usize, out: &mut String) -> bool {
    let string = |text: &str, out: &mut String| {
        // A string of megabytes is not worth escaping for a short preview.
        let room = limit.saturating_sub(out.len()).saturating_add(8);
        out.push_str(&quoted(crate::shared::head(text, room)));
    };
    let line = |out: &mut String, depth: usize| {
        if let Some(step) = step {
            out.push('\n');
            pad(out, depth * step);
        }
    };
    let (open, close) = match value {
        Val::Null => ("null", ""),
        Val::Bool(true) => ("true", ""),
        Val::Bool(false) => ("false", ""),
        Val::Num(number) => (number.as_str(), ""),
        Val::Str(text) => {
            string(text, out);
            return out.len() <= limit;
        }
        Val::List(_) => ("[", "]"),
        Val::Map(_) => ("{", "}"),
    };
    out.push_str(open);
    for at in 0..value.len() {
        if at > 0 {
            out.push(',');
        }
        line(out, depth + 1);
        let child = match value {
            Val::List(rows) => &rows[at],
            Val::Map(rows) => {
                string(&rows[at].0, out);
                out.push_str(if step.is_some() { ": " } else { ":" });
                &rows[at].1
            }
            _ => value,
        };
        if out.len() > limit || !write_json(child, step, depth + 1, limit, out) {
            return false;
        }
    }
    if value.len() > 0 {
        line(out, depth);
    }
    out.push_str(close);
    out.len() <= limit
}

pub fn yaml(input: &str) -> Result<Val, String> {
    let mut loader = Loader { parser: Parser::new_from_str(input), anchors: HashMap::new(), spent: 0 };
    let mut value = None;
    loop {
        match loader.next()? {
            Event::StreamEnd => break,
            Event::StreamStart | Event::DocumentStart(_) | Event::DocumentEnd | Event::Nothing => {}
            event if value.is_none() => value = Some(loader.node(event, 0)?),
            _ => return Err("This text holds several YAML documents. Convert one at a time.".into()),
        }
    }
    value.ok_or_else(|| "There is no YAML to read".into())
}

struct Loader<'a> {
    parser: Parser<'a, StrInput<'a>>,
    anchors: HashMap<usize, Val>,
    spent: usize,
}

fn weight(value: &Val) -> usize {
    match value {
        Val::Null | Val::Bool(_) => 1,
        Val::Num(text) | Val::Str(text) => 1 + text.len(),
        Val::List(rows) => 1 + rows.iter().map(weight).sum::<usize>(),
        Val::Map(rows) => 1 + rows.iter().map(|(key, value)| key.len() + weight(value)).sum::<usize>(),
    }
}

impl<'a> Loader<'a> {
    fn next(&mut self) -> Result<Event<'a>, String> {
        match self.parser.next_event() {
            Some(Ok((event, _))) => Ok(event),
            Some(Err(error)) => Err(format!("Invalid YAML, line {}: {}", error.marker().line(), error.info())),
            None => Ok(Event::StreamEnd),
        }
    }

    fn node(&mut self, event: Event<'a>, depth: usize) -> Result<Val, String> {
        if depth > DEPTH {
            return Err("This YAML is nested too deeply".into());
        }
        let (value, anchor) = match event {
            Event::Scalar(text, style, anchor, tag) => (scalar(&text, style, tag), anchor),
            Event::SequenceStart(anchor, _) => {
                let mut rows = vec![];
                loop {
                    match self.next()? {
                        Event::SequenceEnd => break (Val::List(rows), anchor),
                        event => rows.push(self.node(event, depth + 1)?),
                    }
                }
            }
            Event::MappingStart(anchor, _) => (self.mapping(depth)?, anchor),
            Event::Alias(anchor) => {
                let value = self.anchors.get(&anchor).ok_or("This YAML refers to itself")?;
                self.spent += weight(value);
                if self.spent > BUDGET {
                    return Err("The aliases in this YAML expand to too much data".into());
                }
                return Ok(value.clone());
            }
            _ => return Err("This YAML ends too early".into()),
        };
        if anchor > 0 {
            // Every anchor keeps a copy, so nested anchors count against the budget too.
            self.spent += weight(&value);
            if self.spent > BUDGET {
                return Err("The anchors in this YAML hold too much data".into());
            }
            self.anchors.insert(anchor, value.clone());
        }
        Ok(value)
    }

    fn mapping(&mut self, depth: usize) -> Result<Val, String> {
        let mut entries = Entries::default();
        let mut merged = HashSet::new();
        loop {
            let event = match self.next()? {
                Event::MappingEnd => return Ok(Val::Map(entries.rows)),
                event => event,
            };
            let merge = matches!(&event, Event::Scalar(text, ScalarStyle::Plain, _, None) if text == "<<");
            let key = match self.node(event, depth + 1)? {
                Val::Str(text) | Val::Num(text) => text,
                Val::Bool(flag) => flag.to_string(),
                Val::Null => "null".into(),
                Val::List(_) | Val::Map(_) => return Err("This YAML uses a list or map as a key".into()),
            };
            let event = self.next()?;
            let value = self.node(event, depth + 1)?;
            if merge {
                let sources = match value {
                    Val::List(rows) => rows,
                    value => vec![value],
                };
                for source in sources {
                    let Val::Map(rows) = source else {
                        return Err("A YAML merge key (<<) needs a map".into());
                    };
                    for (key, value) in rows {
                        if !entries.has(&key) {
                            merged.insert(key.clone());
                            entries.set(key, value);
                        }
                    }
                }
            } else if entries.has(&key) && !merged.remove(&key) {
                return Err(format!("The key {} appears twice in one map", quoted(&key)));
            } else {
                entries.set(key, value);
            }
        }
    }
}

/// Compose files keep `0x1F` or `007` as the user wrote them where only their text matters, so a
/// number that JSON would spell differently stays text.
fn scalar(text: &str, style: ScalarStyle, tag: Option<Cow<'_, Tag>>) -> Val {
    let plain = style == ScalarStyle::Plain;
    // `!reset` and other tags of Compose have no meaning in a single command.
    if plain && tag.is_none_or(|tag| tag.suffix != "str" && tag.suffix != "!") { resolve(text) } else { Val::text(text) }
}

fn resolve(text: &str) -> Val {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => Val::Null,
        "true" | "True" | "TRUE" => Val::Bool(true),
        "false" | "False" | "FALSE" => Val::Bool(false),
        _ => match json(text, 0) {
            Ok(number @ Val::Num(_)) => number,
            _ => Val::text(text),
        },
    }
}

pub fn to_yaml(value: &Val) -> String {
    let mut out = String::new();
    write_yaml(value, 0, &mut out);
    end_line(&mut out);
    out
}

/// Writes `value` where the cursor already stands at column `indent`.
fn write_yaml(value: &Val, indent: usize, out: &mut String) {
    match value {
        Val::List(rows) if !rows.is_empty() => {
            for (at, row) in rows.iter().enumerate() {
                if at > 0 {
                    pad(out, indent);
                }
                out.push_str("- ");
                write_yaml(row, indent + 2, out);
                end_line(out);
            }
        }
        Val::Map(rows) if !rows.is_empty() => {
            for (at, (key, value)) in rows.iter().enumerate() {
                if at > 0 {
                    pad(out, indent);
                }
                out.push_str(&word(key));
                out.push(':');
                if value.len() > 0 {
                    out.push('\n');
                    pad(out, indent + 2);
                } else if *value != Val::Null {
                    out.push(' ');
                }
                if *value != Val::Null {
                    write_yaml(value, indent + 2, out);
                }
                end_line(out);
            }
        }
        Val::List(_) => out.push_str("[]"),
        Val::Map(_) => out.push_str("{}"),
        Val::Null => out.push_str("null"),
        Val::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Val::Num(number) => out.push_str(number),
        Val::Str(text) => out.push_str(&word(text)),
    }
}

fn end_line(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

/// The plainest spelling that every YAML reader takes back as this exact text.
fn word(text: &str) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}');
    if text.contains(odd) {
        let escape = |c: char| if odd(c) { format!("\\u{:04x}", c as u32) } else { c.to_string() };
        return quoted(text).chars().map(escape).collect();
    }
    // YAML 1.1 readers still turn these words into booleans.
    const WORDS: &[&str] = &["y", "n", "yes", "no", "on", "off"];
    let plain = text.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '/' | '.' | '$'))
        && !text.contains(": ")
        && !text.contains(" #")
        && !text.ends_with([':', ' '])
        && !text.starts_with("...")
        && !(text.starts_with('.') && text.len() < 6)
        && !WORDS.contains(&text.to_ascii_lowercase().as_str())
        && matches!(resolve(text), Val::Str(_));
    if plain { text.to_owned() } else { format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trips_with_every_digit_and_key_order() {
        let text = r#"{"b":12345678901234567890.10,"a":[1E+2,-0,true,null,{}],"":"\"\\\n\u0001 é 👋","c":[]}"#;
        let value = json(text, 0).unwrap();
        assert_eq!(to_json(&value, None), text);
        assert_eq!(json(&to_json(&value, Some(2)), 0).unwrap(), value);
        assert_eq!(json(r#" "\u00e9\ud83d\udc4b\/" "#, 0).unwrap(), Val::text("é👋/"));
        assert_eq!(json(r#""\ud83dx\udc4b\ud83d\u0041""#, 0).unwrap(), Val::text("\u{fffd}x\u{fffd}\u{fffd}A"));
        assert_eq!(to_json(&json(r#"{"a":1,"b":2,"a":3}"#, 0).unwrap(), None), r#"{"a":3,"b":2}"#);
    }

    #[test]
    fn json_errors_name_their_place() {
        for (bad, place) in [
            ("{\n  \"é\": x}", "Line 2, column 8: expected a value"),
            ("[1 2]", "Line 1, column 4: expected ',' or ']'"),
            ("{'a':1}", "Line 1, column 2: expected a key"),
            ("[1", "Line 1, column 3: the text ends too early"),
            ("[1] 👋", "Line 1, column 5: there is more"),
            ("\"a\nb\"", "Line 1, column 3: a line break"),
        ] {
            let error = json(bad, 0).unwrap_err();
            assert!(error.starts_with(place), "{error}");
        }
        for bad in ["", "01", "1.", "-", "1e", "\"\\x\"", "\"\\u12", "\"\\u12é4\"", "[1,]", "{\"a\"}", "tru", "\"\\"] {
            assert!(json(bad, 0).is_err(), "{bad}");
        }
        assert!(json(&"[".repeat(100_000), 0).unwrap_err().contains("deeply"));
    }

    #[test]
    fn a_preview_stops_early_between_characters() {
        let value = json(r#"["привет",[1,2],"b"]"#, 0).unwrap();
        for limit in 0..40 {
            let (text, whole) = json_head(&value, None, limit);
            let full = to_json(&value, None);
            assert!(full.starts_with(&text) && text.len() <= limit && whole == (limit >= full.len()), "{limit} {text}");
        }
    }

    #[test]
    fn yaml_is_read_with_anchors_merges_and_plain_scalars() {
        let text = "x: &x {a: 1, b: [~, yes, 1.10, 007]}\ny:\n  <<: *x\n  a: !!str 2\n  t: |\n    line\nz: \"8080:80\"\n";
        let value = yaml(text).unwrap();
        assert_eq!(to_json(&value, None), r#"{"x":{"a":1,"b":[null,"yes",1.10,"007"]},"y":{"a":"2","b":[null,"yes",1.10,"007"],"t":"line\n"},"z":"8080:80"}"#);
        for bad in ["", "a: [1", "a: 1\na: 2", "a: &x [*x]", "a: 1\n---\nb: 2", "a: *none"] {
            assert!(yaml(bad).is_err(), "{bad}");
        }
        assert!(yaml(&"[".repeat(5000)).is_err());
        let bomb: String = (1..30).map(|i| format!("a{i}: &a{i} [{}]\n", vec![format!("*a{}", i - 1); 9].join(","))).collect();
        assert!(yaml(&format!("a0: &a0 lol\n{bomb}")).unwrap_err().contains("too much data"));
    }

    #[test]
    fn yaml_round_trips() {
        let text = r##"{"a":{"image":"nginx:latest","ports":["80:80","1"],"no":"no","v":"1.0","n":2,"t":true,"e":"","s":" x","h":"a #b","c":"a: b","q":"it's \"\\","m":"one\ntwo\t","d":"./x:/y","dot":".","u":"привет 👋\u2028","star":"*x","nil":"null","at":"@a","l":[["a"],{"k":{"z":"~"}}],"em":[],"eo":{}}}"##;
        let value = json(text, 0).unwrap();
        let out = to_yaml(&value);
        assert_eq!(yaml(&out).unwrap(), value, "{out}");
        assert!(out.starts_with("a:\n  image: nginx:latest\n  ports:\n    - \"80:80\"\n    - \"1\"\n"), "{out}");
        assert_eq!(to_yaml(&json(r#"{"v":{"data":null}}"#, 0).unwrap()), "v:\n  data:\n");
    }
}
