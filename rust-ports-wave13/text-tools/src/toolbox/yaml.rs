//! YAML to JSON and back. saphyr-parser reads the syntax; the core schema, merge keys and
//! the writer live here.
use super::json::{self, decimal, pad, quoted, Entries, Val};
use saphyr_parser::{Event, Parser, ScalarStyle, StrInput, Tag};
use std::{borrow::Cow, collections::{HashMap, HashSet}};

const DEPTH: usize = 200;
/// Aliases can multiply a small file into gigabytes, so the expanded size is limited.
const BUDGET: usize = 2 * 1024 * 1024;

pub fn to_json(input: &str) -> Result<String, String> {
    parse(input).map(|value| json::to_json(&value))
}

pub fn parse(input: &str) -> Result<Val, String> {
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
            Some(Err(error)) => {
                Err(format!("Invalid YAML, line {}: {}", error.marker().line(), error.info()))
            }
            None => Ok(Event::StreamEnd),
        }
    }

    fn node(&mut self, event: Event<'a>, depth: usize) -> Result<Val, String> {
        if depth > DEPTH {
            return Err("This YAML is nested too deeply".into());
        }
        let (value, anchor) = match event {
            Event::Scalar(text, style, anchor, tag) => (scalar(&text, style, tag)?, anchor),
            Event::SequenceStart(anchor, tag) => {
                collection(tag, "seq")?;
                let mut rows = vec![];
                loop {
                    match self.next()? {
                        Event::SequenceEnd => break (Val::List(rows), anchor),
                        event => rows.push(self.node(event, depth + 1)?),
                    }
                }
            }
            Event::MappingStart(anchor, tag) => {
                collection(tag, "map")?;
                (self.mapping(depth)?, anchor)
            }
            Event::Alias(anchor) => {
                let value = self.anchors.get(&anchor).ok_or("This YAML refers to itself, which JSON cannot hold")?;
                self.spent += weight(value);
                if self.spent > BUDGET {
                    return Err("The aliases in this YAML expand to too much data".into());
                }
                return Ok(value.clone());
            }
            _ => return Err("This YAML ends too early".into()),
        };
        if anchor > 0 {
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
                Val::List(_) | Val::Map(_) => return Err("JSON keys must be text, but this YAML uses a list or map as a key".into()),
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

fn tag_name(tag: &Tag) -> String {
    let full = format!("{}{}", tag.handle, tag.suffix);
    full.strip_prefix("tag:yaml.org,2002:").map(|name| format!("!!{name}")).unwrap_or(full)
}

fn collection(tag: Option<Cow<'_, Tag>>, kind: &str) -> Result<(), String> {
    match tag.map(|tag| tag_name(&tag)) {
        Some(name) if name != "!" && name != format!("!!{kind}") => {
            Err(format!("The YAML tag {name} has no JSON equivalent"))
        }
        _ => Ok(()),
    }
}

fn scalar(text: &str, style: ScalarStyle, tag: Option<Cow<'_, Tag>>) -> Result<Val, String> {
    let string = || Ok(Val::Str(text.to_owned()));
    match tag.map(|tag| tag_name(&tag)).as_deref() {
        None if style == ScalarStyle::Plain => resolve(text),
        // Binary data and dates have no JSON type; their text is the closest honest form.
        None | Some("!" | "!!str" | "!!binary" | "!!timestamp") => string(),
        Some(name @ ("!!int" | "!!float" | "!!bool" | "!!null")) => match (name, resolve(text)?) {
            ("!!int" | "!!float", value @ Val::Num(_))
            | ("!!bool", value @ Val::Bool(_))
            | ("!!null", value @ Val::Null) => Ok(value),
            _ => Err(format!("{} does not match its YAML tag {name}", quoted(text))),
        },
        Some(name) => Err(format!("The YAML tag {name} has no JSON equivalent")),
    }
}

/// The YAML 1.2 core schema.
fn resolve(text: &str) -> Result<Val, String> {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Ok(Val::Null),
        "true" | "True" | "TRUE" => return Ok(Val::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(Val::Bool(false)),
        _ => {}
    }
    let negative = text.starts_with('-');
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    if matches!(body, ".inf" | ".Inf" | ".INF") || matches!(text, ".nan" | ".NaN" | ".NAN") {
        return Err("JSON has no way to write YAML's infinity or NaN".into());
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8)] {
        if let Some(digits) = text.strip_prefix(prefix) {
            if !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix)) {
                return u128::from_str_radix(digits, radix)
                    .map(|n| Val::Num(n.to_string()))
                    .map_err(|_| "A number in this YAML is too large".into());
            }
        }
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (body, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let number = (digits(whole) || (whole.is_empty() && digits(fraction)))
        && (fraction.is_empty() || digits(fraction))
        && exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    Ok(if number {
        Val::Num(decimal(negative, whole, fraction, exponent.unwrap_or_default()))
    } else {
        Val::Str(text.to_owned())
    })
}

pub fn from_json(input: &str) -> Result<String, String> {
    let value = json::parse(input)?;
    let mut out = String::new();
    write(&value, 0, &mut out);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

/// Writes `value` where the cursor already stands at column `indent`.
fn write(value: &Val, indent: usize, out: &mut String) {
    match value {
        Val::List(rows) if !rows.is_empty() => {
            for (i, row) in rows.iter().enumerate() {
                if i > 0 {
                    pad(out, indent);
                }
                out.push_str("- ");
                write(row, indent + 2, out);
                end_line(out);
            }
        }
        Val::Map(rows) if !rows.is_empty() => {
            for (i, (key, value)) in rows.iter().enumerate() {
                if i > 0 {
                    pad(out, indent);
                }
                let key = text(key, None);
                if key.chars().count() > 1000 {
                    // Longer keys are only allowed in the explicit form.
                    out.push_str(&format!("? {key}\n"));
                    pad(out, indent);
                } else {
                    out.push_str(&key);
                }
                out.push(':');
                if matches!(value, Val::List(rows) if !rows.is_empty())
                    || matches!(value, Val::Map(rows) if !rows.is_empty())
                {
                    out.push('\n');
                    pad(out, indent + 2);
                } else {
                    out.push(' ');
                }
                write(value, indent + 2, out);
                end_line(out);
            }
        }
        Val::List(_) => out.push_str("[]"),
        Val::Map(_) => out.push_str("{}"),
        Val::Null => out.push_str("null"),
        Val::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Val::Num(number) => out.push_str(number),
        // At the top level the lines of a block still need an indent.
        Val::Str(value) => out.push_str(&text(value, Some(indent.max(2)))),
    }
}

fn end_line(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

/// The plainest spelling that every YAML reader takes back as this exact text.
/// `block` is the indent for a multi-line block, or `None` where one is not allowed.
fn text(value: &str, block: Option<usize>) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}');
    if !value.contains(odd) {
        return if plain(value) { value.to_owned() } else { format!("'{}'", value.replace('\'', "''")) };
    }
    let lines = value.strip_suffix('\n').unwrap_or(value);
    if let Some(indent) = block.filter(|_| {
        !lines.contains(|c| odd(c) && c != '\n')
            && !lines.starts_with([' ', '\n'])
            && !lines.is_empty()
            && lines.split('\n').all(|line| !line.ends_with(' '))
            && !lines.ends_with('\n')
    }) {
        let mut out = String::from(if value.ends_with('\n') { "|" } else { "|-" });
        for line in lines.split('\n') {
            out.push('\n');
            if !line.is_empty() {
                pad(&mut out, indent);
                out.push_str(line);
            }
        }
        out.push('\n');
        return out;
    }
    let mut out = String::new();
    for c in quoted(value).chars() {
        if odd(c) {
            out.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

fn plain(value: &str) -> bool {
    // YAML 1.1 readers still turn these words into booleans.
    const WORDS: &[&str] = &["y", "n", "yes", "no", "on", "off"];
    value.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '/')
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.ends_with([':', ' '])
        && !WORDS.contains(&value.to_ascii_lowercase().as_str())
        && matches!(resolve(value), Ok(Val::Str(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_to_json_follows_the_core_schema() {
        let input = "# note\nbase: &b {x: 1, y: 2}\nmerged:\n  <<: *b\n  y: 3\nlist:\n- 'it''s'\n- \"\\u00e9\\n\"\n- no\n- 007\n- +1.50\n- 0x1F\n- .5\n- ~\n- 2001-12-14\n- !!str 12\nurl: http://a.b/#c # comment\ntext: |\n  line 1\n    two\n\n  имя 👋\nfold: >-\n  a\n  b\n";
        assert_eq!(
            to_json(input).unwrap(),
            "{\n  \"base\": {\n    \"x\": 1,\n    \"y\": 2\n  },\n  \"merged\": {\n    \"x\": 1,\n    \"y\": 3\n  },\n  \"list\": [\n    \"it's\",\n    \"é\\n\",\n    \"no\",\n    7,\n    1.50,\n    31,\n    0.5,\n    null,\n    \"2001-12-14\",\n    \"12\"\n  ],\n  \"url\": \"http://a.b/#c\",\n  \"text\": \"line 1\\n  two\\n\\nимя 👋\\n\",\n  \"fold\": \"a b\"\n}"
        );
    }

    #[test]
    fn yaml_to_json_reports_what_json_cannot_hold() {
        for bad in ["", "# only a comment", "a: 1\na: 2", "a: [1", "a: .inf", "? [1]\n: 2", "a: !color red", "a: 1\n---\nb: 2", "a: &x [*x]", "a: b: c", "a:\n\tb: 1", "a: !!int x", "a: *none"] {
            assert!(to_json(bad).is_err(), "{bad:?}");
        }
        let bomb: String = (1..30).map(|i| format!("a{i}: &a{i} [{}]\n", vec![format!("*a{}", i - 1); 9].join(","))).collect();
        assert!(to_json(&format!("a0: &a0 lol\n{bomb}")).unwrap_err().contains("too much data"));
        assert!(to_json(&"[".repeat(5000)).is_err());
        assert!(to_json(&format!("{}1{}", "[".repeat(5000), "]".repeat(5000))).is_err());
    }

    #[test]
    fn json_to_yaml_is_readable_and_round_trips() {
        let input = r##"{"photos":{"total":10000,"tags":["a",["b","c"],{"k":1,"m":[]}]},"no":"no","n":"12","v":"1.0","sp":" x","hash":"a #b","colon":"a: b","q":"it's","multi":"one\n  two\n\nthree\n","strip":"a\nb","trail":"a \nb","tab":"a\tb","empty":"","dash":"- x","nul":"null","star":"*x","date":"2001-12-14","é":"привет 👋","\n":"\u2028\u0085\u0000","big":12345678901234567890,"f":1.50e3,"end":"a\n\n","lead":"\n a","<<":"m","crlf":"a\r\nb","nl":"\n"}"##;
        let out = from_json(input).unwrap();
        assert!(out.starts_with("photos:\n  total: 10000\n  tags:\n    - a\n    - - b\n      - c\n    - k: 1\n      m: []\n'no': 'no'\n'n': '12'\n"), "{out}");
        assert!(out.contains("multi: |\n  one\n    two\n\n  three\nstrip: |-\n  a\n  b\n"), "{out}");
        assert_eq!(parse(&out).unwrap(), json::parse(input).unwrap(), "{out}");
        for single in ["\"a\\nb\"", "[]", "{}", "null", "[[[1]],\"x\\ny\\n\"]", "\"---\"", "[{\"a\":{\"b\":\"c\\nd\"}}]"] {
            let out = from_json(single).unwrap();
            assert_eq!(parse(&out).unwrap(), json::parse(single).unwrap(), "{out}");
        }
        let long = format!("{{\"{}\":{{\"a\":[1]}}}}", "k".repeat(2000));
        assert_eq!(parse(&from_json(&long).unwrap()).unwrap(), json::parse(&long).unwrap());
        assert!(from_json("{a: 1}").is_err());
    }
}
