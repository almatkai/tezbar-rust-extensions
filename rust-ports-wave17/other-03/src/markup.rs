//! A small forgiving reader for HTML fragments and XML feeds.
//!
//! It walks through the text once and keeps no tree, so neither deep nesting nor broken markup
//! costs anything, and it never loads what a document refers to.
use crate::kit;
use tezbar_port_kit::ui;

#[derive(Debug, PartialEq)]
pub enum Piece<'a> {
    /// A start tag: its name and the raw text of its attributes.
    Open(&'a str, &'a str),
    Close(&'a str),
    /// Characters with entities still in them.
    Text(&'a str),
    /// Characters that mean only themselves.
    Data(&'a str),
}

pub struct Pieces<'a>(&'a str);

pub fn pieces(source: &str) -> Pieces<'_> {
    Pieces(source)
}

/// The text before `end` and after it; everything when it never ends.
fn until<'a>(text: &'a str, end: &str) -> (&'a str, &'a str) {
    text.split_once(end).unwrap_or((text, ""))
}

/// Where a tag ends. A `>` inside quotes does not count.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in tag.bytes().enumerate() {
        match (quote, byte) {
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            (None, b'>') => return Some(at),
            _ => {}
        }
    }
    None
}

impl<'a> Iterator for Pieces<'a> {
    type Item = Piece<'a>;

    fn next(&mut self) -> Option<Piece<'a>> {
        loop {
            let rest = self.0;
            if rest.is_empty() {
                return None;
            }
            if let Some(data) = rest.strip_prefix("<![CDATA[") {
                let (data, after) = until(data, "]]>");
                self.0 = after;
                return Some(Piece::Data(data));
            }
            let skipped = [("<!--", "-->"), ("<?", "?>"), ("<!", ">")].into_iter().find_map(|(start, end)| Some(until(rest.strip_prefix(start)?, end).1));
            if let Some(after) = skipped {
                self.0 = after;
                continue;
            }
            let tag = rest.strip_prefix('<').filter(|tag| tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/'));
            let Some(tag) = tag else {
                // A lonely `<` is a character like any other.
                let end = rest.get(1..).and_then(|tail| tail.find('<')).map_or(rest.len(), |at| at + 1);
                let end = if rest.is_char_boundary(1) { end } else { rest.find('<').unwrap_or(rest.len()) };
                self.0 = &rest[end..];
                return Some(Piece::Text(&rest[..end]));
            };
            let Some(end) = tag_end(tag) else {
                self.0 = "";
                return None;
            };
            self.0 = &tag[end + 1..];
            let tag = tag[..end].trim_end_matches('/');
            if let Some(name) = tag.strip_prefix('/') {
                return Some(Piece::Close(name.trim()));
            }
            let (name, attributes) = tag.split_at(tag.find(char::is_whitespace).unwrap_or(tag.len()));
            return Some(Piece::Open(name, attributes));
        }
    }
}

/// Turns `&amp;` and its relatives into the characters they stand for.
pub fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let end = rest.bytes().take(12).position(|byte| byte == b';');
        let named = end.and_then(|end| Some((entity(&rest[..end])?, end)));
        match named {
            Some((character, end)) => {
                out.push(character);
                rest = &rest[end + 1..];
            }
            None => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        };
        return char::from_u32(code.ok()?);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "hellip" => '…',
        "eacute" => 'é',
        "ntilde" => 'ñ',
        _ => return None,
    })
}

/// The value of an attribute from the raw text of a tag.
pub fn attribute(raw: &str, name: &str) -> Option<String> {
    let mut rest = raw.trim_start();
    while !rest.is_empty() {
        let end = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
        let (found, after) = rest.split_at(end);
        let after = after.trim_start();
        let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
            // An attribute without a value. `after` is shorter than `rest`, or the loop ends.
            rest = if found.is_empty() { "" } else { after };
            continue;
        };
        let (value, next) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => until(&value[1..], if quote == '"' { "\"" } else { "'" }),
            _ => value.split_at(value.find(char::is_whitespace).unwrap_or(value.len())),
        };
        if found.eq_ignore_ascii_case(name) {
            return Some(decode(value));
        }
        rest = next.trim_start();
    }
    None
}

/// The words of a fragment on one line, without any markup.
pub fn plain(source: &str) -> String {
    let mut out = String::new();
    for piece in pieces(source) {
        match piece {
            Piece::Text(text) => out.push_str(&decode(text)),
            Piece::Data(text) => out.push_str(text),
            Piece::Open("p" | "br" | "div" | "li", _) => out.push(' '),
            _ => {}
        }
    }
    ui::clean_line(&out, 4000)
}

/// A headline from a feed. Its entities may be encoded twice, and only real formatting is removed:
/// something like `Vec<T>` stays.
pub fn headline(text: &str) -> String {
    let text = decode(text);
    let formatted = ["</", "<b>", "<i>", "<em>", "<strong>", "<br"].iter().any(|tag| text.contains(tag));
    if formatted { plain(&text) } else { ui::clean_line(&text, 1000) }
}

/// Paragraphs, lists, bold and italic words and links of a fragment as markdown.
pub fn markdown(source: &str) -> String {
    let mut out = String::new();
    // Where the innermost open mark of each kind begins.
    let (mut bold, mut italic, mut link) = (None, None, None::<(usize, String)>);
    for piece in pieces(source) {
        match piece {
            Piece::Text(text) => out.push_str(&ui::escape_markdown(&decode(text).replace(['\n', '\r', '\t'], " "))),
            Piece::Data(text) => out.push_str(&ui::escape_markdown(text)),
            Piece::Open("strong" | "b", _) => bold = Some(out.len()),
            Piece::Open("em" | "i", _) => italic = Some(out.len()),
            Piece::Open("a", raw) => link = attribute(raw, "href").map(|target| (out.len(), target)),
            Piece::Close("strong" | "b") => wrap(&mut out, bold.take(), "**"),
            Piece::Close("em" | "i") => wrap(&mut out, italic.take(), "*"),
            Piece::Close("a") => {
                if let Some((start, target)) = link.take() {
                    let label = out.get(start..).unwrap_or_default().replace('\\', "");
                    out.truncate(start);
                    out.push_str(&kit::md_link(&label, &target));
                }
            }
            Piece::Open("li", _) => out.push_str("\n- "),
            Piece::Open("br", _) => out.push('\n'),
            Piece::Open("p" | "div" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4", _) | Piece::Close("p" | "div" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4") => {
                out.push_str("\n\n");
                (bold, italic, link) = (None, None, None);
            }
            _ => {}
        }
    }
    let mut lines: Vec<&str> = vec![];
    for line in out.lines().map(str::trim) {
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_owned()
}

/// Puts `mark` around the words from `start` on.
fn wrap(out: &mut String, start: Option<usize>, mark: &str) {
    let Some(words) = start.and_then(|start| out.get(start..)) else { return };
    let trimmed = words.trim();
    if trimmed.is_empty() || trimmed.contains('\n') {
        return;
    }
    let (lead, tail) = (if words.starts_with(' ') { " " } else { "" }, if words.ends_with(' ') { " " } else { "" });
    let marked = format!("{lead}{mark}{trimmed}{mark}{tail}");
    out.truncate(start.unwrap_or_default());
    out.push_str(&marked);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_falls_into_pieces() {
        let found: Vec<Piece> = pieces("<?xml v?><!DOCTYPE x><a href='1>2'>т &lt;<!-- <b> --><![CDATA[<i>&amp;]]></a><br/>1 < 2").collect();
        let expected = [
            Piece::Open("a", " href='1>2'"),
            Piece::Text("т &lt;"),
            Piece::Data("<i>&amp;"),
            Piece::Close("a"),
            Piece::Open("br", ""),
            Piece::Text("1 "),
            Piece::Text("< 2"),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn broken_markup_ends_and_never_panics() {
        for source in ["<", "<a", "<a href='", "<![CDATA[x", "<!--", "й<", "<й>", "&", "&#xFFFFFFFF;", "&#", "🎉<🎉", "</", "<a b= c", "<a =x>"] {
            let count = pieces(source).count();
            assert!(count <= 3, "{source}");
            plain(source);
            markdown(source);
            decode(source);
            attribute(source, "b");
        }
        assert_eq!(pieces(&"<a>".repeat(100_000)).count(), 100_000);
        assert_eq!(markdown(&"<ul><li>".repeat(50_000)).lines().count() > 1, true);
    }

    #[test]
    fn entities() {
        assert_eq!(decode("Tom &amp; Jerry&#039;s &#x1F389; &unknown; & more"), "Tom & Jerry's 🎉 &unknown; & more");
    }

    #[test]
    fn attributes() {
        assert_eq!(attribute(" x data-href='no' href=\"a&amp;b\"", "href").as_deref(), Some("a&b"));
        assert_eq!(attribute(" href=plain other", "href").as_deref(), Some("plain"));
        assert_eq!(attribute(" hidden", "href"), None);
    }

    #[test]
    fn headlines() {
        assert_eq!(headline("Nature&#039;s <em>wild</em> &amp;amp; wacky"), "Nature's wild & wacky");
        assert_eq!(headline("Vec<T> is\n fine 🦀"), "Vec<T> is fine 🦀");
    }

    #[test]
    fn a_fragment_becomes_markdown() {
        let text = markdown("<p>He <strong>won </strong>it*</p><ul><li>one</li><li><a href=\"https://e.org\">two</a></li></ul><p><a href='javascript:x'>no</a></p>");
        assert_eq!(text, "He **won** it\\*\n\n- one\n- [two](https://e.org/)\n\nno");
    }
}
