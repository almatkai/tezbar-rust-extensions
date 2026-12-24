//! CSS formatter and minifier. Both read the sheet into rules and declarations first, so
//! strings, `url(...)` and comments are never mistaken for structure.
use super::json::pad;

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
    Comment { text: &'a str, beside: bool },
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
        let mut fresh = true;
        while let Some(token) = self.tokens.next() {
            let structural = token.kind == Kind::Sign && matches!(token.text, "{" | "}" | ";");
            if structural {
                if let Some(open) = open.last() {
                    return fail(self.input, open.at, &format!("'{}' is not closed", open.text));
                }
            }
            match (token.kind, token.text) {
                (Kind::Space, text) if line.is_empty() => fresh |= text.contains('\n'),
                (Kind::Comment, text) if line.is_empty() => {
                    items.push(Item::Comment { text, beside: !fresh });
                    fresh = false;
                }
                (Kind::Sign, ";") => {
                    self.line(&mut items, std::mem::take(&mut line))?;
                    fresh = false;
                }
                (Kind::Sign, "{") => {
                    if line.is_empty() {
                        return fail(self.input, token.at, "this block has no selector");
                    }
                    let inside = self.block(depth + 1, token.at)?;
                    items.push(Item::Rule(std::mem::take(&mut line), inside));
                    fresh = false;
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

/// Everything as written, with each run of whitespace reduced to one space.
fn join(tokens: &[Token]) -> String {
    let text: String =
        tokens.iter().map(|t| if t.kind == Kind::Space { " " } else { t.text }).collect();
    text.trim().to_owned()
}

pub fn format(input: &str) -> Result<String, String> {
    let mut out = String::new();
    pretty(&read(input)?, 0, &mut out);
    Ok(out)
}

fn pretty(items: &[Item], indent: usize, out: &mut String) {
    for (i, item) in items.iter().enumerate() {
        if let (Item::Comment { text, beside: true }, true) = (item, i > 0) {
            out.push(' ');
            out.push_str(text);
            continue;
        }
        if i > 0 {
            out.push('\n');
            let after_rule = matches!(items[i - 1], Item::Rule(..));
            if indent == 0 && (after_rule || matches!((&items[i - 1], item), (Item::Line(_), Item::Rule(..)))) {
                out.push('\n');
            }
        }
        pad(out, indent);
        match item {
            Item::Comment { text, .. } => out.push_str(text),
            Item::Line(line) => {
                match split(line).filter(|_| !line[0].text.starts_with('@')) {
                    Some((name, value)) => {
                        out.push_str(format!("{}: {}", join(name), join(value)).trim_end())
                    }
                    None => out.push_str(&join(line)),
                }
                out.push(';');
            }
            Item::Rule(prelude, inside) => {
                out.push_str(&join(prelude));
                out.push_str(" {");
                if !inside.is_empty() {
                    out.push('\n');
                    pretty(inside, indent + 2, out);
                    out.push('\n');
                    pad(out, indent);
                }
                out.push('}');
            }
        }
    }
}

pub fn minify(input: &str) -> Result<String, String> {
    let mut out = String::new();
    small(&read(input)?, &mut out);
    Ok(out)
}

/// Comments that start with `/*!` hold licenses; minifiers keep them.
fn kept(text: &str) -> bool {
    text.starts_with("/*!")
}

fn small(items: &[Item], out: &mut String) {
    let mut line_open = false;
    for item in items {
        if let Item::Comment { text, .. } = item {
            if kept(text) {
                out.push_str(if line_open { ";" } else { "" });
                line_open = false;
                out.push_str(text);
            }
            continue;
        }
        if line_open {
            out.push(';');
        }
        line_open = false;
        match item {
            Item::Line(line) => {
                line_open = true;
                match split(line).filter(|_| !line[0].text.starts_with('@')) {
                    Some((name, value)) => {
                        let name = squeeze(name, Mode::Value);
                        out.push_str(&name);
                        out.push(':');
                        // Scripts can read custom properties, so their text stays.
                        out.push_str(&if name.starts_with("--") { join(value) } else { squeeze(value, Mode::Value) });
                    }
                    None => out.push_str(&squeeze(line, Mode::At)),
                }
            }
            Item::Rule(prelude, inside) => {
                let at = prelude[0].text.starts_with('@');
                out.push_str(&squeeze(prelude, if at { Mode::At } else { Mode::Selector }));
                out.push('{');
                small(inside, out);
                out.push('}');
            }
            Item::Comment { .. } => {}
        }
    }
    // The last declaration of a block needs no semicolon, but an at-statement at the end of
    // a sheet does.
    if line_open && matches!(items.iter().rev().find(|i| !matches!(i, Item::Comment { .. })), Some(Item::Line(l)) if l[0].text.starts_with('@')) {
        out.push(';');
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Selector,
    At,
    Value,
}

fn squeeze(tokens: &[Token], mode: Mode) -> String {
    let mut out = String::new();
    let (mut depth, mut previous, mut space, mut comment) = (0usize, "", false, false);
    for token in tokens {
        match token.kind {
            Kind::Space => space = true,
            Kind::Comment if !kept(token.text) => comment = true,
            _ => {
                let text = token.text;
                let combinator = |t: &str| mode == Mode::Selector && depth == 0 && matches!(t, ">" | "+" | "~");
                let tight = previous.is_empty()
                    || matches!(previous, "," | "(" | "[")
                    || matches!(text, "," | ")" | "]")
                    || combinator(previous)
                    || combinator(text);
                // A comment separates words without being a space: `a/**/.b` is `a.b`.
                let gap = space || (comment && (mode != Mode::Selector || token.kind == Kind::Word && !text.starts_with(['.', '#'])));
                if gap && !tight {
                    out.push(' ');
                }
                match text {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                out.push_str(text);
                (previous, space, comment) = (text, false, false);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRICKY: &str = "@charset \"utf-8\";@import url(//a.b/c;d.css) screen;\n/* head } */\na:hover , a > b[title=\"} ; /* x */\"]{color:red;/* why: { */ background:url( data:image/png;base64,iV/*x*/ ) no-repeat;content:'\\'}' /*in*/ }\n@media (min-width:1px) and (max-width : 9px){.a\\:b .c{margin:0 8px;;--x:{a:b}width:calc( 1px + 2px )}}.empty{}";

    #[test]
    fn format_css_keeps_strings_urls_and_comments() {
        let out = format(TRICKY).unwrap();
        assert_eq!(
            out,
            "@charset \"utf-8\";\n@import url(//a.b/c;d.css) screen;\n/* head } */\na:hover , a > b[title=\"} ; /* x */\"] {\n  color: red; /* why: { */\n  background: url( data:image/png;base64,iV/*x*/ ) no-repeat;\n  content: '\\'}' /*in*/;\n}\n\n@media (min-width:1px) and (max-width : 9px) {\n  .a\\:b .c {\n    margin: 0 8px;\n    --x: {\n      a: b;\n    }\n    width: calc( 1px + 2px );\n  }\n}\n\n.empty {}"
        );
    }

    #[test]
    fn format_css_is_stable_and_reports_broken_sheets() {
        let sheet = "/* a\n   b */\n.x, .y{color:red;\n/* own line */\nmargin:0}\n@font-face{font-family:\"A {B}\"}";
        let out = format(sheet).unwrap();
        assert_eq!(out, "/* a\n   b */\n.x, .y {\n  color: red;\n  /* own line */\n  margin: 0;\n}\n\n@font-face {\n  font-family: \"A {B}\";\n}");
        assert_eq!(format(&out).unwrap(), out);
        for bad in ["", "  ", "a{", "a{color:red}}", "a{color:'red}", "a{color:red/*", "a{width:calc(1px}", "a{b)}", "a{foo}", "{color:red}", "a{b:url(x}", "hello"] {
            assert!(format(bad).is_err() && minify(bad).is_err(), "{bad:?}");
        }
        assert!(format(&"a{".repeat(100_000)).is_err());
    }

    #[test]
    fn minify_css_keeps_the_spaces_that_matter() {
        assert_eq!(
            minify("/* gone */ /*! kept */\na :hover , b > c + d~e , f/**/.g { margin : 0/**/8px ; content : \" a  ;  b \" ; width: calc( 1px + 2px ) ; --y:  a ,  b ; }\n@media screen and ( min-width : 1px ) { p { color : rgb( 1 , 2 , 3 ) !important } }").unwrap(),
            "/*! kept */a :hover,b>c+d~e,f.g{margin:0 8px;content:\" a  ;  b \";width:calc(1px + 2px);--y:a , b}@media screen and (min-width : 1px){p{color:rgb(1,2,3) !important}}"
        );
        assert_eq!(minify("@import 'a  b.css' ;\n.я::after{content:'👋'}").unwrap(), "@import 'a  b.css';.я::after{content:'👋'}");
        assert_eq!(minify("@import 'a.css'").unwrap(), "@import 'a.css';");
        assert_eq!(minify(".headbg{margin:0 8px /*display:none*/ }").unwrap(), ".headbg{margin:0 8px}");
    }
}
