//! Saved rules and what they do to a text.
use crate::{js, shared::TEXT_LIMIT};
use serde::{Deserialize, Serialize};

pub const DIRECT: &str = "directReplace";
pub const CUT: &str = "cutPaste";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Item {
    /// Only for `CUT`: the name in braces that stands for the match in the output.
    pub key: String,
    pub regex: String,
    /// Only for `DIRECT`.
    pub replacement: String,
    pub match_globally: bool,
    pub match_multiline: bool,
    pub match_case_insensitive: bool,
}

impl Default for Item {
    fn default() -> Self {
        Self {
            key: String::new(),
            regex: String::new(),
            replacement: String::new(),
            match_globally: true,
            match_multiline: true,
            match_case_insensitive: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub description: String,
    /// Milliseconds since 1970.
    pub last_used: i64,
    pub output: String,
    pub regex_items: Vec<Item>,
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Upper,
    Lower,
}

/// Collects the replacement for one match while `\U`, `\L`, `\u` and `\l` change letters.
#[derive(Default)]
struct Writer {
    text: String,
    until_end: Option<Case>,
    next_letter: Option<Case>,
}

impl Writer {
    fn push(&mut self, text: &str) {
        for c in text.chars() {
            match self.next_letter.take().or(self.until_end) {
                Some(Case::Upper) => self.text.extend(c.to_uppercase()),
                Some(Case::Lower) => self.text.extend(c.to_lowercase()),
                None => self.text.push(c),
            }
        }
    }
}

/// `$1` to `$99`: two digits only if there are that many groups, as in JavaScript.
fn group<'a>(digits: &str, found: &'a js::Found) -> (&'a str, usize) {
    let two = digits.get(..2).and_then(|text| text.parse::<usize>().ok()).filter(|n| (1..found.len()).contains(n));
    let length = if two.is_some() { 2 } else { 1 };
    let index = two.or_else(|| digits[..1].parse().ok().filter(|n| *n > 0)).unwrap_or(usize::MAX);
    (found.get(index).and_then(Option::as_deref).unwrap_or_default(), length)
}

fn expand(template: &str, found: &js::Found) -> String {
    let mut out = Writer::default();
    let mut rest = template;
    while let Some(at) = rest.find(['$', '\\']) {
        out.push(&rest[..at]);
        let digits = rest[at + 1..].bytes().take_while(u8::is_ascii_digit).count();
        let mut used = 2;
        match (&rest[at..=at], rest[at + 1..].chars().next()) {
            ("$", Some('&')) => out.push(found.first().and_then(Option::as_deref).unwrap_or_default()),
            ("$", Some('$')) => out.push("$"),
            ("$", _) if digits > 0 => {
                let (text, length) = group(&rest[at + 1..at + 1 + digits], found);
                out.push(text);
                used = 1 + length;
            }
            ("\\", Some('n')) => out.push("\n"),
            ("\\", Some('t')) => out.push("\t"),
            ("\\", Some('r')) => out.push("\r"),
            ("\\", Some('\\')) => out.push("\\"),
            ("\\", Some('U')) => out.until_end = Some(Case::Upper),
            ("\\", Some('L')) => out.until_end = Some(Case::Lower),
            ("\\", Some('u')) => out.next_letter = Some(Case::Upper),
            ("\\", Some('l')) => out.next_letter = Some(Case::Lower),
            ("\\", Some('E')) if out.until_end.is_some() => out.until_end = None,
            (mark, _) => {
                // Not a command: the sign is text.
                out.push(mark);
                used = 1;
            }
        }
        rest = &rest[at + used..];
    }
    out.push(rest);
    out.text
}

fn replace(text: &str, item: &Item) -> Result<String, String> {
    let flags = [(item.match_globally, "g"), (item.match_case_insensitive, "i"), (item.match_multiline, "m")];
    let flags: String = flags.into_iter().filter_map(|(on, flag)| on.then_some(flag)).collect();
    let pieces = js::split(text, &item.regex, &flags)?;
    let mut result = String::with_capacity(text.len());
    for (before, found) in &pieces.matches {
        result.push_str(before);
        result.push_str(&expand(&item.replacement, found));
        if result.len() > TEXT_LIMIT {
            return Err("The result is longer than 4 MB".into());
        }
    }
    Ok(result + &pieces.rest)
}

/// Puts the values in the place of their `{KEY}`. What a value contains is not looked at again.
fn fill(output: &str, values: &[(&str, String)]) -> String {
    let (mut result, mut rest) = (String::new(), output);
    while let Some(at) = rest.find('{') {
        result.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let known = values.iter().find(|(key, _)| rest.strip_prefix(key).is_some_and(|after| after.starts_with('}')));
        match known {
            Some((key, value)) => {
                result.push_str(value);
                rest = &rest[key.len() + 1..];
            }
            None => result.push('{'),
        }
    }
    result + rest
}

fn cut(text: &str, entry: &Entry) -> Result<Option<String>, String> {
    let mut values = vec![];
    for item in &entry.regex_items {
        if let Some((_, found)) = js::split(text, &item.regex, "m")?.matches.pop() {
            let value = found.get(1).cloned().flatten().or_else(|| found.first().cloned().flatten());
            values.push((item.key.as_str(), value.unwrap_or_default()));
        }
    }
    Ok((!values.is_empty()).then(|| fill(&entry.output, &values)))
}

/// The new text, or `None` if the rule changes nothing.
pub fn apply(text: &str, entry: &Entry) -> Result<Option<String>, String> {
    if entry.kind == CUT {
        return cut(text, entry);
    }
    let mut result = text.to_owned();
    for item in &entry.regex_items {
        result = replace(&result, item)?;
    }
    Ok((result != text).then_some(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(rules: &[(&str, &str)]) -> Entry {
        let item = |(regex, replacement): &(&str, &str)| Item { regex: (*regex).into(), replacement: (*replacement).into(), ..Default::default() };
        Entry { kind: DIRECT.into(), regex_items: rules.iter().map(item).collect(), ..Default::default() }
    }

    fn replaced(text: &str, regex: &str, replacement: &str) -> String {
        apply(text, &direct(&[(regex, replacement)])).unwrap().unwrap_or_else(|| text.into())
    }

    #[test]
    fn matches_are_replaced() {
        assert_eq!(replaced("раз  два 👋", r"\s+", "-"), "раз-два-👋");
        assert_eq!(replaced("John Smith", r"(\w+) (\w+)", "$2, $1 [$&] $3$$1 $"), "Smith, John [John Smith] $1 $");
        assert_eq!(replaced("ab", "(a)", "$10|$01"), "a0|ab");
        assert_eq!(replaced("a\nb", "^", "> "), "> a\n> b");
        assert_eq!(replaced("a,b", ",", r"\n\t\\\x"), "a\n\t\\\\xb");
        assert_eq!(replaced("abc", "b", ""), "ac");
        assert_eq!(apply("abc", &direct(&[("x", "y")])), Ok(None));
        assert_eq!(apply("a1", &direct(&[(r"\d", "b"), ("ab", "c")])), Ok(Some("c".into())));
        assert!(apply("a", &direct(&[("(", "y")])).is_err());
    }

    #[test]
    fn letters_change_their_case() {
        assert_eq!(replaced("привет мир", r"(\S+) (\S+)", r"\U$1\E \u$2"), "ПРИВЕТ Мир");
        assert_eq!(replaced("ABC", "(.)(.*)", r"\l$1\L$2"), "abc");
        assert_eq!(replaced("ab", "ab", r"\Ux\Ey\E"), r"Xy\E");
        assert_eq!(replaced("$1", r"\$1", r"\$"), r"\$");
    }

    #[test]
    fn options_of_an_item_count() {
        let mut entry = direct(&[("^A", "x")]);
        entry.regex_items[0].match_case_insensitive = true;
        assert_eq!(apply("a\na", &entry), Ok(Some("x\nx".into())));
        entry.regex_items[0].match_multiline = false;
        assert_eq!(apply("a\na", &entry), Ok(Some("x\na".into())));
        entry.regex_items[0] = Item { regex: "a".into(), match_globally: false, ..Default::default() };
        assert_eq!(apply("aa", &entry), Ok(Some("a".into())));
    }

    #[test]
    fn parts_are_cut_out() {
        let item = |key: &str, regex: &str| Item { key: key.into(), regex: regex.into(), ..Default::default() };
        let entry = Entry {
            kind: CUT.into(),
            output: "<b>{TITLE}</b> {N} {NO} {".into(),
            regex_items: vec![item("TITLE", "title=\"(.*?)\""), item("N", r"\d+"), item("NO", "zzz")],
            ..Default::default()
        };
        assert_eq!(apply("x title=\"{N} 👋\" 42 43", &entry), Ok(Some("<b>{N} 👋</b> 42 {NO} {".into())));
        assert_eq!(apply("nothing", &entry), Ok(None));
    }
}
