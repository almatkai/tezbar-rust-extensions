//! What each line of a Markdown text is, so that only running text is wrapped or joined.
use super::units;
use regex::Regex;
use std::{collections::HashMap, sync::LazyLock};

/// The white space of JavaScript's `\s`.
pub const SPACE: &str = r"\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

pub fn is_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `~` stands for one white space character in these patterns.
fn pattern(raw: &str) -> Regex {
    Regex::new(&raw.replace('~', &format!("[{SPACE}]"))).expect("a fixed pattern")
}

static HEADING: LazyLock<Regex> = LazyLock::new(|| pattern(r"^ {0,3}#{1,6}(~|$)"));
static UNDERLINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^ {0,3}(=+|-+)~*$"));
static DEFINITION: LazyLock<Regex> = LazyLock::new(|| pattern(&format!(r"^ {{0,3}}\[[^\]]+\]:~+[^{SPACE}]")));
static ITEM: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(~*)([-*+]|[•‣▪▸–—]|[0-9]{1,9}[.)])(~+)"));
static TASK: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\[([ xX])\]~"));
static COLUMNS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^~*\|?(~*:?-+:?~*\|)+~*:?-+:?~*\|?~*$"));
static TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"^</?([a-zA-Z][a-zA-Z0-9-]*)"));

/// Tags that begin a block of their own.
const BLOCKS: [&str; 30] = [
    "address", "article", "aside", "blockquote", "details", "dialog", "div", "dl", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4",
    "h5", "h6", "header", "hr", "iframe", "main", "nav", "ol", "p", "pre", "section", "table", "ul",
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Blank,
    /// Running text; it may go on with the next line.
    Prose,
    /// The first line of a list item.
    Item,
    /// Code, headings, tables, HTML and the like stay as they are.
    Kept,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Break {
    Spaces,
    Backslash,
}

impl Break {
    pub fn mark(self) -> &'static str {
        match self {
            Self::Spaces => "  ",
            Self::Backslash => "\\",
        }
    }
}

/// The parts in front of the text of a list item.
#[derive(Debug, Clone, Default)]
pub struct Marker<'a> {
    pub indent: &'a str,
    pub sign: &'a str,
    pub gap: &'a str,
    pub task: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct Line<'a> {
    pub kind: Kind,
    /// How deep the line is quoted.
    pub quotes: usize,
    /// The quote marks as they were written.
    pub prefix: &'a str,
    /// The text behind the quote marks and, for an item, behind its marker.
    pub body: &'a str,
    /// A quote that belongs to an open list item.
    pub nested: bool,
    pub marker: Marker<'a>,
    pub hard: Option<Break>,
}

impl Line<'_> {
    pub fn reflows(&self) -> bool {
        matches!(self.kind, Kind::Prose | Kind::Item)
    }

    pub fn beside(&self, other: &Line) -> bool {
        self.quotes == other.quotes && self.nested == other.nested
    }

    /// Everything in front of the first word of an item.
    pub fn lead(&self) -> String {
        let Marker { indent, sign, gap, task } = &self.marker;
        let task = task.map(|state| format!("[{state}] ")).unwrap_or_default();
        format!("{}{indent}{sign}{gap}{task}", self.prefix)
    }
}

/// How many columns a prefix takes: a tab goes on to the next multiple of four.
pub fn columns(prefix: &str) -> usize {
    prefix.chars().fold(0, |column, c| if c == '\t' { column + 4 - column % 4 } else { column + 1 })
}

/// One quote mark at the start: its length, with the spaces around it.
fn quote(line: &str) -> Option<usize> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    let rest = rest.strip_prefix('>').filter(|_| indent <= 3)?;
    Some(indent + 1 + usize::from(rest.starts_with(' ')))
}

/// The sign and the length of a code fence, and what follows it.
fn fence(body: &str) -> Option<(char, usize, &str)> {
    let rest = body.trim_start_matches(' ');
    let sign = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let after = rest.trim_start_matches(sign);
    let length = rest.len() - after.len();
    (body.len() - rest.len() <= 3 && length >= 3).then_some((sign, length, after))
}

/// Three or more of the same sign, with or without spaces between them.
fn rule(body: &str) -> bool {
    let rest = body.trim_start_matches(' ');
    let Some(sign) = rest.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else { return false };
    body.len() - rest.len() <= 3 && rest.chars().all(|c| c == sign || is_space(c)) && rest.matches(sign).count() >= 3
}

fn html(body: &str) -> bool {
    ["<!--", "<![CDATA[", "<?"].iter().any(|start| body.starts_with(start))
        || TAG.captures(body).is_some_and(|found| BLOCKS.contains(&found[1].to_lowercase().as_str()))
}

fn indent_of(body: &str) -> &str {
    &body[..body.len() - body.trim_start_matches([' ', '\t']).len()]
}

fn indented_code(body: &str) -> bool {
    let indent = indent_of(body);
    body[indent.len()..].chars().next().is_some_and(|c| !is_space(c)) && columns(indent) >= 4
}

fn item(body: &str, dashes: bool) -> Option<(Marker<'_>, &str)> {
    let found = ITEM.captures(body)?;
    let part = |number| found.get(number).map_or("", |part| part.as_str());
    let (indent, sign, gap) = (part(1), part(2), part(3));
    if matches!(sign, "–" | "—") && !dashes {
        return None;
    }
    let text = &body[indent.len() + sign.len() + gap.len()..];
    let task = TASK.captures(text);
    let (task, text) = match &task {
        Some(found) => (found.get(1).map(|state| state.as_str()), &text[found[0].len()..]),
        None => (None, text),
    };
    Some((Marker { indent, sign, gap, task }, text))
}

/// The lists that are open: by depth of quoting, the column where the text of the last item begins.
#[derive(Default)]
struct Lists(HashMap<usize, usize>);

impl Lists {
    fn take(&mut self, line: &mut Line) {
        let at_margin = line.quotes == 0 && indent_of(line.body).is_empty();
        if line.kind == Kind::Blank || (line.kind != Kind::Item && at_margin) {
            self.0.clear();
        } else if line.kind == Kind::Item {
            let Marker { indent, sign, gap, .. } = &line.marker;
            self.0.insert(line.quotes, columns(indent) + units(sign) + units(gap));
        } else if line.quotes > 0 {
            // How far the innermost quote mark is indented within what is around it.
            let before = line.prefix.rfind('>').map_or("", |at| &line.prefix[..at]);
            let indent = columns(&before[before.trim_end_matches([' ', '\t']).len()..]);
            line.nested = self.0.get(&(line.quotes - 1)).is_some_and(|column| indent >= *column);
        }
    }
}

/// `dashes` says whether – and — begin a list item, too.
pub fn read(text: &str, dashes: bool) -> Vec<Line<'_>> {
    let mut out: Vec<Line> = vec![];
    let mut open: Option<(char, usize)> = None;
    let mut lists = Lists::default();
    for raw in text.split('\n') {
        let (mut body, mut quotes) = (raw, 0);
        while let Some(length) = quote(body) {
            body = &body[length..];
            quotes += 1;
        }
        let mut line = Line { kind: Kind::Kept, quotes, prefix: &raw[..raw.len() - body.len()], body, nested: false, marker: Marker::default(), hard: None };
        if let Some((sign, length)) = open {
            // Only a fence at least as long and without other text closes the block.
            if fence(body).is_some_and(|(s, l, rest)| s == sign && l >= length && rest.chars().all(is_space)) {
                open = None;
            }
        } else if body.chars().all(is_space) {
            line.kind = Kind::Blank;
        } else if let Some((sign, length, _)) = fence(body) {
            open = Some((sign, length));
        } else if HEADING.is_match(body) || rule(body) || DEFINITION.is_match(body) {
        } else if let Some((marker, text)) = item(body, dashes) {
            (line.kind, line.marker, line.body) = (Kind::Item, marker, text);
        } else if indented_code(body) {
            // Below an open list item this is the rest of the item.
            if lists.0.contains_key(&quotes) {
                line.kind = Kind::Prose;
            }
        } else if !html(body) {
            line.kind = Kind::Prose;
        }
        lists.take(&mut line);
        out.push(line);
    }
    underlined_headings(&mut out);
    tables(&mut out);
    for line in out.iter_mut().filter(|line| line.reflows()) {
        line.hard = hard_break(line.body);
    }
    out
}

/// A line of = or - below running text makes both a heading.
fn underlined_headings(lines: &mut [Line]) {
    for at in 1..lines.len() {
        let (above, line) = (&lines[at - 1], &lines[at]);
        if above.kind == Kind::Prose && above.quotes == line.quotes && underline(line.body) {
            (lines[at - 1].kind, lines[at].kind) = (Kind::Kept, Kind::Kept);
        }
    }
}

pub fn underline(body: &str) -> bool {
    UNDERLINE.is_match(body)
}

fn tables(lines: &mut [Line]) {
    let mut at = 0;
    while at < lines.len() {
        let line = &lines[at];
        let quotes = line.quotes;
        let separator = |line: &Line| line.quotes == quotes && COLUMNS.is_match(line.body);
        let begins = line.kind == Kind::Prose && line.body.contains('|') && (separator(line) || lines.get(at + 1).is_some_and(separator));
        if !begins {
            at += 1;
            continue;
        }
        let rows = lines[at + 1..].iter().take_while(|row| row.quotes == quotes && row.kind == Kind::Prose && row.body.contains('|')).count();
        for row in &mut lines[at..=at + rows] {
            row.kind = Kind::Kept;
        }
        at += rows + 1;
    }
}

fn hard_break(body: &str) -> Option<Break> {
    if body.ends_with("  ") {
        return Some(Break::Spaces);
    }
    // Two backslashes are one written backslash and no break.
    let slashes = body.len() - body.trim_end_matches('\\').len();
    (slashes % 2 == 1).then_some(Break::Backslash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_told_apart() {
        use Kind::*;
        for (line, kind) in [
            ("text", Prose), ("", Blank), ("\u{a0} \u{feff}", Blank), ("# h", Kept), ("#h", Prose), ("- a", Item), ("-a", Prose), ("- - -", Kept), ("***", Kept), ("**", Prose),
            ("    code", Kept), (" \t code", Kept), ("   three", Prose), ("```", Kept), ("``", Prose), ("[a]: b", Kept), ("<P class", Kept), ("<b>", Prose), ("— x", Prose),
            ("• x", Item), ("123456789. x", Item), ("1234567890. x", Prose), ("|--|--|", Kept), ("|--|", Prose),
        ] {
            assert_eq!(read(line, false)[0].kind, kind, "{line:?}");
        }
        assert_eq!(read("— x", true)[0].kind, Item);
        assert_eq!((columns("\t"), columns("  \t "), columns("   ")), (4, 5, 3));
    }

    #[test]
    fn breaks_at_the_end_of_a_line() {
        assert_eq!([" ", "a  ", "a\\", "a\\\\", "\\"].map(hard_break), [None, Some(Break::Spaces), Some(Break::Backslash), None, Some(Break::Backslash)]);
    }
}
