//! JSON the way Prettier prints it: comments stay, keys get double quotes (`json`) or lose them
//! where they can (`json5`), short objects and lists share a line.
use super::Style;

#[derive(Clone, Copy, PartialEq)]
pub enum Dialect {
    Json,
    Json5,
    Stringify,
}

const DEEPEST: usize = 400;

struct Comment {
    text: String,
    /// `// …`, which ends its line.
    line: bool,
    /// It stands on a line of its own, after the value before it.
    own: bool,
    /// An empty line comes before it.
    blank: bool,
    /// The line ends after it.
    ends: bool,
}

enum Kind {
    /// Printed as it is.
    Plain(String),
    Number(String),
    List(Vec<Item>),
    Object(Vec<Item>),
}

struct Node {
    kind: Kind,
    /// Comments between the brackets of an empty list or object.
    inside: Vec<Comment>,
    breaks: bool,
    /// Its width on one line, if it can be on one.
    flat: Option<usize>,
}

struct Item {
    lead: Vec<Comment>,
    key: Option<String>,
    /// Comments between the colon and the value.
    middle: Vec<Comment>,
    node: Node,
    trail: Vec<Comment>,
    blank: bool,
}

/// `None` when the text is not JSON.
pub fn format(text: &str, dialect: Dialect, style: &Style) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Some(String::new());
    }
    let mut reader = Reader { text, at: 0, dialect, single: style.single };
    let lead = reader.comments();
    let node = reader.value(0)?;
    let trail = reader.comments();
    if reader.at < text.len() || dialect == Dialect::Stringify && !(lead.is_empty() && trail.is_empty()) {
        return None;
    }
    let mut printer = Printer { out: String::new(), column: 0, style, dialect };
    printer.lead(&lead, 0);
    printer.node(&node, 0, trail.iter().take_while(|c| !c.own && !c.line).map(|c| 1 + width(&c.text)).sum());
    printer.trail(&trail, 0);
    printer.out.push('\n');
    Some(printer.out)
}

// ---------------------------------------------------------------- Reading

struct Reader<'a> {
    text: &'a str,
    at: usize,
    dialect: Dialect,
    single: bool,
}

impl Reader<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn eat(&mut self, sign: char) -> bool {
        let found = self.peek() == Some(sign);
        if found {
            self.at += sign.len_utf8();
        }
        found
    }

    /// Skips spaces; how many line ends were among them.
    fn space(&mut self) -> usize {
        let rest = self.rest();
        let kept = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        let skipped = &rest[..rest.len() - kept.len()];
        let lines = skipped.matches('\n').count();
        self.at += skipped.len();
        lines
    }

    fn comments(&mut self) -> Vec<Comment> {
        let mut found = vec![];
        loop {
            let lines = self.space();
            let rest = self.rest();
            let (line, end) = if rest.starts_with("//") {
                (true, rest.find('\n').unwrap_or(rest.len()))
            } else if let Some(inside) = rest.strip_prefix("/*") {
                let Some(end) = inside.find("*/") else { return found };
                (false, end + 4)
            } else {
                // Spaces before a value matter to the caller only through `blank_ahead`.
                return found;
            };
            let text = rest[..end].trim_end().to_owned();
            self.at += end;
            let after = self.rest().trim_start_matches([' ', '\t', '\r']);
            let ends = line || after.starts_with('\n');
            found.push(Comment { text, line, own: lines > 0, blank: lines > 1, ends });
        }
    }

    /// Whether an empty line comes before what is next.
    fn blank_ahead(&self) -> bool {
        let rest = self.rest();
        let kept = rest.trim_start();
        rest[..rest.len() - kept.len()].matches('\n').count() > 1
    }

    fn value(&mut self, depth: usize) -> Option<Node> {
        if depth > DEEPEST {
            return None;
        }
        let node = |kind| Node { kind, inside: vec![], breaks: false, flat: None };
        let mut node = match self.peek()? {
            '{' => self.container(depth, '}')?,
            '[' => self.container(depth, ']')?,
            '"' | '\'' => node(Kind::Plain(self.string()?)),
            c if c.is_ascii_digit() || matches!(c, '.' | '+' | '-') => {
                let sign = if self.eat('-') { "-" } else if self.eat('+') { "+" } else { "" };
                self.space();
                if self.peek()?.is_ascii_alphabetic() {
                    let word = self.word();
                    if !matches!(word.as_str(), "NaN" | "Infinity") {
                        return None;
                    }
                    node(Kind::Plain(format!("{sign}{word}")))
                } else {
                    let digits = self.number()?;
                    let plus = if self.dialect == Dialect::Stringify && sign == "+" { "" } else { sign };
                    node(Kind::Number(format!("{plus}{digits}")))
                }
            }
            _ => {
                let word = self.word();
                if !matches!(word.as_str(), "null" | "true" | "false" | "undefined" | "NaN" | "Infinity") {
                    return None;
                }
                node(Kind::Plain(word))
            }
        };
        node.flat = self.measure(&node);
        Some(node)
    }

    fn word(&mut self) -> String {
        let rest = self.rest();
        let end = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$'))).unwrap_or(rest.len());
        let word = rest[..end].to_owned();
        self.at += end;
        word
    }

    fn number(&mut self) -> Option<String> {
        let rest = self.rest();
        let mut end = 0;
        for (index, c) in rest.char_indices() {
            let exponent = matches!(c, '+' | '-') && rest[..index].ends_with(['e', 'E']) && !rest.starts_with("0x") && !rest.starts_with("0X");
            if !(c.is_ascii_alphanumeric() || c == '.' || exponent) {
                break;
            }
            end = index + 1;
        }
        let raw = rest[..end].to_lowercase();
        let hex = raw.strip_prefix("0x").is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()));
        let decimal = raw.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'+' | b'-')) && raw.parse::<f64>().is_ok();
        if !(hex || decimal) {
            return None;
        }
        self.at += end;
        if self.dialect == Dialect::Stringify {
            return Some(script_number(&raw));
        }
        Some(if hex { raw } else { tidy_number(&raw) })
    }

    /// A string in the quotes that Prettier would use.
    fn string(&mut self) -> Option<String> {
        let raw = self.raw_string()?;
        if self.dialect == Dialect::Stringify {
            return serde_json::to_string(&unescape(&raw)?).ok();
        }
        let (double, single) = (raw.matches('"').count(), raw.matches('\'').count());
        let quote = match self.dialect {
            Dialect::Json5 if self.single => if single > double { '"' } else { '\'' },
            Dialect::Json5 if double > single => '\'',
            _ => '"',
        };
        Some(quoted(&raw, quote))
    }

    fn raw_string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        let rest = &self.rest()[1..];
        let mut escaped = false;
        for (index, c) in rest.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '\n' => return None,
                c if c == quote => {
                    let raw = rest[..index].to_owned();
                    self.at += index + 2;
                    return Some(raw);
                }
                _ => {}
            }
        }
        None
    }

    fn key(&mut self) -> Option<String> {
        let first = self.peek()?;
        if matches!(first, '"' | '\'') {
            let start = self.at;
            let raw = self.raw_string()?;
            if self.dialect == Dialect::Json5 && is_name(&raw) {
                return Some(raw);
            }
            self.at = start;
            return self.string();
        }
        let name = if first.is_ascii_digit() || first == '.' { self.number()? } else { self.word() };
        if name.is_empty() {
            return None;
        }
        Some(if self.dialect == Dialect::Json5 { name } else { format!("\"{name}\"") })
    }

    fn container(&mut self, depth: usize, close: char) -> Option<Node> {
        let object = close == '}';
        let start = self.at;
        self.at += 1;
        let mut items: Vec<Item> = vec![];
        let mut inside = vec![];
        let mut breaks = false;
        let mut lead = vec![];
        loop {
            let blank = self.blank_ahead();
            let mut found = self.comments();
            if self.eat(close) {
                lead.append(&mut found);
                match items.last_mut() {
                    Some(last) => last.trail.append(&mut lead),
                    None => inside = std::mem::take(&mut lead),
                }
                break;
            }
            // After a comma a comment on the same line still belongs to the item before it.
            if let Some(last) = items.last_mut() {
                while found.first().is_some_and(|c| !c.own && c.ends) {
                    last.trail.push(found.remove(0));
                }
            }
            lead.append(&mut found);
            if object && items.is_empty() {
                breaks = self.text[start..self.at].contains('\n');
            }
            let mut item = Item { blank, lead: std::mem::take(&mut lead), key: None, middle: vec![], node: Node { kind: Kind::List(vec![]), inside: vec![], breaks: false, flat: None }, trail: vec![] };
            if object {
                item.key = Some(self.key()?);
                item.middle = self.comments();
                if !self.eat(':') {
                    return None;
                }
                item.middle.append(&mut self.comments());
            }
            item.node = self.value(depth + 1)?;
            let after = self.comments();
            let comma = self.eat(',');
            for comment in after {
                // On a line of its own it belongs to the next item, or to the end of the list.
                if comment.own { lead.push(comment) } else { item.trail.push(comment) }
            }
            items.push(item);
            if !comma {
                self.space();
                if self.peek() != Some(close) {
                    return None;
                }
            }
        }
        let several = |node: &Node| match &node.kind {
            Kind::List(items) if items.len() > 1 => 1,
            Kind::Object(items) if items.len() > 1 => 2,
            _ => 0,
        };
        let blanks = items.iter().skip(1).any(|item| item.blank);
        breaks |= if object {
            blanks
        } else {
            let first = items.first().map_or(0, |item| several(&item.node));
            let alike = items.len() > 1 && first > 0 && items.iter().all(|item| several(&item.node) == first);
            alike || blanks && numbers(&items)
        };
        breaks |= !inside.is_empty();
        if self.dialect == Dialect::Stringify {
            let empty = |list: &[Comment]| list.is_empty();
            if !empty(&inside) || !items.iter().all(|i| empty(&i.lead) && empty(&i.middle) && empty(&i.trail)) {
                return None;
            }
            breaks = !items.is_empty();
            items.iter_mut().for_each(|item| item.blank = false);
        }
        let kind = if object { Kind::Object(items) } else { Kind::List(items) };
        Some(Node { kind, inside, breaks, flat: None })
    }

    fn measure(&self, node: &Node) -> Option<usize> {
        let (items, object) = match &node.kind {
            Kind::Plain(text) | Kind::Number(text) => return (!text.contains('\n')).then(|| width(text)),
            Kind::List(items) => (items, false),
            Kind::Object(items) => (items, true),
        };
        if node.breaks {
            return None;
        }
        // Brackets, spaces inside an object's brackets, and `, ` between the items.
        let mut sum = 2 + if object && !items.is_empty() { 2 } else { 0 } + 2 * items.len().saturating_sub(1);
        for item in items {
            for comment in item.lead.iter().chain(&item.middle).chain(&item.trail) {
                if comment.line || comment.own || comment.text.contains('\n') {
                    return None;
                }
                sum += 1 + width(&comment.text);
            }
            sum += item.key.as_ref().map_or(0, |key| width(key) + 2) + item.node.flat?;
        }
        Some(sum)
    }
}

fn numbers(items: &[Item]) -> bool {
    items.len() > 1 && items.iter().all(|i| matches!(i.node.kind, Kind::Number(_)) && i.lead.is_empty() && i.trail.is_empty())
}

fn is_name(raw: &str) -> bool {
    !raw.is_empty() && !raw.starts_with(|c: char| c.is_ascii_digit()) && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
}

/// Changes the quotes around a string and drops escapes that do nothing.
fn quoted(raw: &str, quote: char) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push(quote);
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next @ ('"' | '\'')) => {
                    if next == quote {
                        out.push('\\');
                    }
                    out.push(next);
                }
                Some(next) => {
                    let needed = matches!(next, '\n' | '\r' | '0'..='7' | '\\' | 'b' | 'f' | 'n' | 'r'..='v' | 'x' | '\u{2028}' | '\u{2029}');
                    if needed {
                        out.push('\\');
                    }
                    out.push(next);
                }
                None => {}
            },
            c if c == quote => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// The text a string stands for.
fn unescape(raw: &str) -> Option<String> {
    let mut units: Vec<u16> = vec![];
    let mut chars = raw.chars();
    let mut put = |c: char| units.extend(c.encode_utf16(&mut [0; 2]).iter());
    while let Some(c) = chars.next() {
        if c != '\\' {
            put(c);
            continue;
        }
        match chars.next()? {
            'n' => put('\n'),
            'r' => put('\r'),
            't' => put('\t'),
            'b' => put('\u{8}'),
            'f' => put('\u{c}'),
            'v' => put('\u{b}'),
            '0' => put('\0'),
            '\n' => {}
            kind @ ('u' | 'x') => {
                let digits: String = chars.by_ref().take(if kind == 'u' { 4 } else { 2 }).collect();
                let unit = u16::from_str_radix(&digits, 16).ok()?;
                // Halves of a pair come as two escapes, so units are collected and joined below.
                match char::from_u32(unit.into()) {
                    Some(c) => put(c),
                    None => return unescape_pairs(raw),
                }
            }
            other => put(other),
        }
    }
    String::from_utf16(&units).ok()
}

/// The same for a string with `\ud83d\ude00` in it, which plain JSON rules cover.
fn unescape_pairs(raw: &str) -> Option<String> {
    serde_json::from_str(&quoted(raw, '"')).ok()
}

/// `1E+05` becomes `1e05`, `.50` becomes `0.5`, `5.` becomes `5`.
fn tidy_number(raw: &str) -> String {
    let (mantissa, exponent) = raw.split_once('e').map_or((raw, None), |(m, e)| (m, Some(e)));
    let mut mantissa = if mantissa.starts_with('.') { format!("0{mantissa}") } else { mantissa.to_owned() };
    if let Some(dot) = mantissa.find('.') {
        while mantissa.len() > dot + 2 && mantissa.ends_with('0') {
            mantissa.pop();
        }
        if mantissa.ends_with('.') {
            mantissa.pop();
        }
    }
    match exponent.map(|e| e.trim_start_matches('+')) {
        Some(e) if !e.trim_start_matches('-').bytes().all(|b| b == b'0') => format!("{mantissa}e{e}"),
        _ => mantissa,
    }
}

/// A number as JavaScript prints it, without rounding long whole numbers.
fn script_number(raw: &str) -> String {
    let whole = raw.trim_start_matches('0');
    if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        return if whole.is_empty() { "0".into() } else { whole.into() };
    }
    let value = match raw.strip_prefix("0x") {
        Some(hex) => match u128::from_str_radix(hex, 16) {
            Ok(value) => return value.to_string(),
            Err(_) => return raw.into(),
        },
        None => raw.parse::<f64>().unwrap_or_default(),
    };
    if value == 0.0 {
        "0".into()
    } else if value >= 1e21 {
        format!("{value:e}").replace('e', "e+")
    } else if value < 1e-6 {
        format!("{value:e}")
    } else {
        value.to_string()
    }
}

/// Columns a text takes. Chinese, Japanese, Korean and emoji take two each.
fn width(text: &str) -> usize {
    text.chars()
        .map(|c| match c as u32 {
            0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f => 0,
            0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f | 0xff00..=0xff60 | 0x1f300..=0x1faff | 0x20000..=0x3fffd => 2,
            _ => 1,
        })
        .sum()
}

// ---------------------------------------------------------------- Printing

struct Printer<'a> {
    out: String,
    column: usize,
    style: &'a Style,
    dialect: Dialect,
}

impl Printer<'_> {
    fn put(&mut self, text: &str) {
        self.out.push_str(text);
        match text.rsplit_once('\n') {
            Some((_, last)) => self.column = width(last),
            None => self.column += width(text),
        }
    }

    fn line(&mut self, depth: usize, blank: bool) {
        self.out.push_str(if blank { "\n\n" } else { "\n" });
        let indent = usize::from(self.style.indent);
        self.out.push_str(&if self.style.tabs { "\t".repeat(depth) } else { " ".repeat(indent * depth) });
        self.column = indent * depth;
    }

    fn lead(&mut self, comments: &[Comment], depth: usize) {
        for comment in comments {
            self.put(&comment.text);
            if comment.ends { self.line(depth, false) } else { self.put(" ") }
        }
    }

    fn trail(&mut self, comments: &[Comment], depth: usize) {
        for comment in comments {
            if comment.own { self.line(depth, comment.blank) } else { self.put(" ") }
            self.put(&comment.text);
        }
    }

    /// `after` is the width of what follows on the same line.
    fn node(&mut self, node: &Node, depth: usize, after: usize) {
        let (items, open, close) = match &node.kind {
            Kind::Plain(text) | Kind::Number(text) => return self.put(text),
            Kind::List(items) => (items, "[", "]"),
            Kind::Object(items) => (items, "{", "}"),
        };
        if node.flat.is_some_and(|flat| self.column + flat + after <= self.style.width.into()) {
            return self.flat(items, open, close);
        }
        self.put(open);
        let comma = self.dialect == Dialect::Json5 && self.style.commas != super::Commas::None;
        for comment in &node.inside {
            self.line(depth + 1, false);
            self.put(&comment.text);
        }
        let fill = open == "[" && self.dialect != Dialect::Stringify && numbers(items);
        for (index, item) in items.iter().enumerate() {
            let last = index + 1 == items.len();
            let blank = index > 0 && item.blank;
            let next = item.node.flat.unwrap_or(0) + usize::from(!last);
            if fill && index > 0 && !blank && self.column + 1 + next <= self.style.width.into() {
                self.put(" ");
            } else {
                self.line(depth + 1, blank);
            }
            self.lead(&item.lead, depth + 1);
            if let Some(key) = &item.key {
                self.put(key);
                self.put(": ");
            }
            self.lead(&item.middle, depth + 1);
            let comma = !last || comma;
            // Block comments on the same line stay before the comma, the others follow it.
            let split = item.trail.iter().position(|c| c.own || c.line).unwrap_or(item.trail.len());
            let near: usize = item.trail[..split].iter().map(|c| 1 + width(&c.text)).sum();
            self.node(&item.node, depth + 1, near + usize::from(comma));
            self.trail(&item.trail[..split], depth + 1);
            if comma {
                self.put(",");
            }
            self.trail(&item.trail[split..], depth + 1);
        }
        if !items.is_empty() || !node.inside.is_empty() {
            self.line(depth, false);
        }
        self.put(close);
    }

    fn flat(&mut self, items: &[Item], open: &str, close: &str) {
        let pad = open == "{" && !items.is_empty() && self.style.bracket_spacing;
        self.put(open);
        if pad {
            self.put(" ");
        }
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.put(", ");
            }
            self.lead(&item.lead, 0);
            if let Some(key) = &item.key {
                self.put(key);
                self.put(": ");
            }
            self.lead(&item.middle, 0);
            match &item.node.kind {
                Kind::Plain(text) | Kind::Number(text) => self.put(text),
                Kind::List(items) => self.flat(items, "[", "]"),
                Kind::Object(items) => self.flat(items, "{", "}"),
            }
            self.trail(&item.trail, 0);
        }
        if pad {
            self.put(" ");
        }
        self.put(close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Prettier 2.8.8 makes of small texts, one `[parser, text, result]` per line.
    const CASES: &str = include_str!("../../tests/prettier-json.txt");

    #[test]
    fn output_is_the_same_as_that_of_prettier() {
        // Prettier reads these as JavaScript. They are not JSON in any dialect, so they are refused here.
        let refused = ["(1)", "`x`", "[1,,2]", "[,]"];
        let mut wrong = vec![];
        for case in CASES.lines() {
            let case: Vec<String> = serde_json::from_str(case).unwrap();
            let (text, expected) = (case[1].as_str(), case[2].trim_start_matches('\u{feff}'));
            let dialect = match case[0].as_str() {
                "json" => Dialect::Json,
                "json5" => Dialect::Json5,
                _ => Dialect::Stringify,
            };
            let expected = if refused.contains(&text) { "ERROR" } else { expected };
            let result = format(text, dialect, &Style::default()).unwrap_or_else(|| "ERROR".into());
            if result != expected {
                wrong.push(format!("{} {text:?}\n  is {result:?}\n not {expected:?}", case[0]));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_result_stays_the_same_when_formatted_again() {
        for case in CASES.lines() {
            let case: Vec<String> = serde_json::from_str(case).unwrap();
            if let Some(once) = format(&case[1], Dialect::Json, &Style::default()) {
                assert_eq!(format(&once, Dialect::Json, &Style::default()).as_deref(), Some(once.as_str()));
            }
        }
    }

    #[test]
    fn odd_input_is_refused_without_a_crash() {
        let deep = "[".repeat(100_000);
        for bad in [deep.as_str(), "{", "[1", "\"a", "/* a", "{\"a\"", "{\"a\":", "-", "\u{1F600}", "{\u{442}", "\\", "[1 2]", "0x", "1e", "{:1}", "'\\"] {
            for dialect in [Dialect::Json, Dialect::Json5, Dialect::Stringify] {
                assert!(format(bad, dialect, &Style::default()).is_none(), "{}", &bad.chars().take(9).collect::<String>());
            }
        }
    }

    #[test]
    fn long_whole_numbers_keep_their_digits() {
        let format = |text| format(text, Dialect::Stringify, &Style::default()).unwrap();
        assert_eq!(format("12345678901234567890"), "12345678901234567890\n");
        assert_eq!(format("\"\\ud83d\\ude00\""), "\"\u{1F600}\"\n");
        assert_eq!(format("1e21"), "1e+21\n");
        assert_eq!(format("1e-7"), "1e-7\n");
    }
}
