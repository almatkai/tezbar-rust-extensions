//! A style sheet as a JavaScript object. The reader is copied from the accepted `text-tools` lane
//! of wave 13: strings, `url(...)` and comments are never mistaken for structure.
use super::json::{self, Entries, Val};
use super::markup::react_name;

const DEPTH: usize = 100;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Space,
    Comment,
    /// A word, a quoted string or a whole `url(...)`.
    Word,
    Sign,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
    at: usize,
}

enum Item<'a> {
    /// A declaration or an at-statement such as `@import`.
    Line(Vec<Token<'a>>),
    Rule(Vec<Token<'a>>, Vec<Item<'a>>),
}

fn fail<T>(input: &str, at: usize, message: &str) -> Result<T, String> {
    let line = 1 + input[..at].matches('\n').count();
    Err(format!("Invalid CSS, line {line}: {message}"))
}

fn tokens(input: &str) -> Result<Vec<Token<'_>>, String> {
    let mut out = vec![];
    let mut at = 0;
    while let Some(c) = input[at..].chars().next() {
        let rest = &input[at..];
        let (kind, len) = if c.is_whitespace() || c == '\u{feff}' {
            (Kind::Space, rest.find(|c: char| !c.is_whitespace() && c != '\u{feff}').unwrap_or(rest.len()))
        } else if let Some(comment) = rest.strip_prefix("/*") {
            match comment.find("*/") {
                Some(end) => (Kind::Comment, end + 4),
                None => return fail(input, at, "this comment is not closed"),
            }
        } else if c == '"' || c == '\'' {
            match string_end(rest, c) {
                Some(end) => (Kind::Word, end),
                None => return fail(input, at, "this string is not closed"),
            }
        } else if "{}()[];:,>".contains(c) {
            (Kind::Sign, 1)
        } else {
            let mut len = word_end(rest);
            if rest[..len].eq_ignore_ascii_case("url") && rest[len..].starts_with('(') {
                let inside = rest[len + 1..].trim_start();
                if !inside.starts_with(['"', '\'']) {
                    match until(&rest[len + 1..], |c| c == ')') {
                        Some(end) => len += 1 + end + 1,
                        None => return fail(input, at, "this url( is not closed"),
                    }
                }
            }
            (Kind::Word, len)
        };
        out.push(Token { kind, text: &rest[..len], at });
        at += len;
    }
    Ok(out)
}

/// Offset of the first unescaped character that satisfies `stop`.
fn until(text: &str, stop: impl Fn(char) -> bool) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if stop(c) {
            return Some(i);
        }
    }
    None
}

fn string_end(rest: &str, quote: char) -> Option<usize> {
    let end = until(&rest[1..], |c| c == quote || c == '\n')?;
    rest[1 + end..].starts_with(quote).then_some(end + 2)
}

fn word_end(rest: &str) -> usize {
    let stop = until(rest, |c| c.is_whitespace() || "{}()[];:,>\"'".contains(c)).unwrap_or(rest.len());
    match rest[..stop].find("/*") {
        Some(comment) if comment > 0 => comment,
        _ => stop,
    }
}

struct Reader<'a> {
    input: &'a str,
    tokens: std::vec::IntoIter<Token<'a>>,
}

impl<'a> Reader<'a> {
    /// Reads up to the closing brace, or to the end at the top level.
    fn block(&mut self, depth: usize, opened: usize) -> Result<Vec<Item<'a>>, String> {
        if depth > DEPTH {
            return fail(self.input, opened, "it is nested too deeply");
        }
        let mut items = vec![];
        let mut line: Vec<Token> = vec![];
        let mut open: Vec<Token> = vec![];
        while let Some(token) = self.tokens.next() {
            let structural = token.kind == Kind::Sign && matches!(token.text, "{" | "}" | ";");
            if structural {
                if let Some(open) = open.last() {
                    return fail(self.input, open.at, &format!("'{}' is not closed", open.text));
                }
            }
            match (token.kind, token.text) {
                (Kind::Space | Kind::Comment, _) if line.is_empty() => {}
                (Kind::Sign, ";") => self.line(&mut items, std::mem::take(&mut line))?,
                (Kind::Sign, "{") => {
                    if line.is_empty() {
                        return fail(self.input, token.at, "this block has no selector");
                    }
                    let inside = self.block(depth + 1, token.at)?;
                    items.push(Item::Rule(std::mem::take(&mut line), inside));
                }
                (Kind::Sign, "}") => {
                    if depth == 0 {
                        return fail(self.input, token.at, "this '}' closes nothing");
                    }
                    self.line(&mut items, line)?;
                    return Ok(items);
                }
                (Kind::Sign, sign @ (")" | "]")) => {
                    let wanted = if sign == ")" { "(" } else { "[" };
                    if open.pop().map(|t| t.text) != Some(wanted) {
                        return fail(self.input, token.at, &format!("this '{sign}' closes nothing"));
                    }
                    line.push(token);
                }
                (kind, text) => {
                    if kind == Kind::Sign && matches!(text, "(" | "[") {
                        open.push(token);
                    }
                    line.push(token);
                }
            }
        }
        if let Some(open) = open.last() {
            return fail(self.input, open.at, &format!("'{}' is not closed", open.text));
        }
        if depth > 0 {
            return fail(self.input, opened, "this '{' is not closed");
        }
        self.line(&mut items, line)?;
        Ok(items)
    }

    fn line(&self, items: &mut Vec<Item<'a>>, line: Vec<Token<'a>>) -> Result<(), String> {
        let Some(first) = line.first() else {
            return Ok(());
        };
        if !first.text.starts_with('@') && split(&line).is_none() {
            return fail(self.input, first.at, "expected 'name: value' or a rule with braces");
        }
        items.push(Item::Line(line));
        Ok(())
    }
}

/// The name and value tokens of a declaration.
fn split<'a, 'b>(line: &'b [Token<'a>]) -> Option<(&'b [Token<'a>], &'b [Token<'a>])> {
    let colon = line.iter().position(|t| t.kind == Kind::Sign && t.text == ":")?;
    (colon > 0).then(|| (&line[..colon], &line[colon + 1..]))
}

fn read(input: &str) -> Result<Vec<Item<'_>>, String> {
    let mut reader = Reader { input, tokens: tokens(input)?.into_iter() };
    let items = reader.block(0, 0)?;
    if items.is_empty() {
        return Err("There is no CSS to read".into());
    }
    Ok(items)
}

/// Properties whose plain numbers are numbers and not lengths.
const NUMBERS: &[&str] = &[
    "animationIterationCount", "boxFlex", "columnCount", "columns", "fillOpacity", "flex", "flexGrow", "flexShrink", "fontWeight",
    "lineClamp", "lineHeight", "opacity", "order", "orphans", "strokeDashoffset", "strokeOpacity", "strokeWidth", "tabSize", "widows",
    "zIndex", "zoom", "WebkitLineClamp",
];

/// The text of some tokens, without comments and with single spaces.
fn joined(tokens: &[Token]) -> String {
    let mut out = String::new();
    for token in tokens {
        match token.kind {
            Kind::Comment => {}
            Kind::Space if out.is_empty() || out.ends_with(' ') => {}
            Kind::Space => out.push(' '),
            _ => out.push_str(token.text),
        }
    }
    out.trim_end().to_owned()
}

/// Adds an entry. What has the same name already becomes a list, so that nothing is lost.
fn add(entries: &mut Entries, key: String, value: Val) {
    let old = entries.rows.iter_mut().find(|(known, _)| *known == key);
    match (old, value) {
        (Some((_, Val::Map(old))), Val::Map(new)) => {
            let mut both = Entries::default();
            for (key, value) in std::mem::take(old) {
                both.set(key, value);
            }
            for (key, value) in new {
                match value {
                    Val::Map(_) => add(&mut both, key, value),
                    value => both.set(key, value),
                }
            }
            *old = both.rows;
        }
        (Some((_, Val::List(old))), value) => old.push(value),
        (Some((_, old)), value) => *old = Val::List(vec![std::mem::replace(old, Val::Null), value]),
        (None, value) => entries.set(key, value),
    }
}

fn object(items: &[Item]) -> Val {
    let mut entries = Entries::default();
    for item in items {
        match item {
            Item::Rule(name, inside) => add(&mut entries, joined(name), object(inside)),
            Item::Line(line) => match split(line).filter(|_| !line.first().is_some_and(|first| first.text.starts_with('@'))) {
                None => add(&mut entries, joined(line), Val::Bool(true)),
                Some((name, value)) => {
                    let (name, value) = (joined(name), joined(value));
                    let custom = name.starts_with("--");
                    let lower = name.to_ascii_lowercase();
                    let key = if custom { name } else { react_name(lower.strip_prefix("-ms-").map(|rest| format!("ms-{rest}")).as_deref().unwrap_or(&lower)) };
                    let number = NUMBERS.contains(&key.as_str()).then(|| json::parse(&value).ok()).flatten();
                    add(&mut entries, key, number.filter(|value| matches!(value, Val::Num(_))).unwrap_or(Val::Str(value)));
                }
            },
        }
    }
    Val::Map(entries.rows)
}

pub fn to_object(input: &str) -> Result<String, String> {
    read(input).map(|items| json::to_json(&object(&items)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_become_objects() {
        for (css, wanted) in [
            ("a,\n b { color: red; /* x */ z-index: 5; --My-Var: 1 }", r##"{"a, b":{"color":"red","zIndex":5,"--My-Var":"1"}}"##),
            ("background: url(a;b.png) no-repeat; -webkit-box-flex: 1; -ms-flex: 1", r##"{"background":"url(a;b.png) no-repeat","WebkitBoxFlex":"1","msFlex":"1"}"##),
            ("a{color:red}a{color:blue;margin:0 auto!important}", r##"{"a":{"color":"blue","margin":"0 auto!important"}}"##),
            ("a{display:-webkit-box;display:flex;display:grid}", r##"{"a":{"display":["-webkit-box","flex","grid"]}}"##),
            ("@import 'x.css'; @media (min-width: 1px) { a:hover { content: \"й}\" } }", r##"{"@import 'x.css'":true,"@media (min-width: 1px)":{"a:hover":{"content":"\"й}\""}}}"##),
        ] {
            // Compared as text, because the order counts.
            assert_eq!(to_object(css), json::parse(wanted).map(|value| json::to_json(&value)), "{css}");
        }
        for wrong in ["", "a {", "a { color }", "}", "a { b: 'c }"] {
            assert!(to_object(wrong).is_err(), "{wrong}");
        }
    }
}
