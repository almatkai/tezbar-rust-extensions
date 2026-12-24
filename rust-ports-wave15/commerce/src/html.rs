//! HTML from product pages and emails, turned into Markdown or plain text.
//! Images are left out: in an email they tell the sender that it was opened.
use tezbar_port_kit::{ui, web};

const SKIPPED: [&str; 6] = ["script", "style", "head", "title", "noscript", "template"];
const PARAGRAPHS: [&str; 16] = [
    "p", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "table", "blockquote", "pre", "hr", "article", "section", "form",
];
const LINES: [&str; 8] = ["br", "div", "tr", "li", "dt", "dd", "header", "footer"];

/// The first `;` within the length an entity can have ends it; anything else is plain text.
pub fn decode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|end| Some((entity(rest.get(1..end)?)?, end))) {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control() || *c == '\n');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" | "ensp" | "emsp" | "thinsp" => ' ',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "hellip" => '\u{2026}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "bull" => '\u{2022}',
        "middot" => '\u{b7}',
        "times" => '\u{d7}',
        "deg" => '\u{b0}',
        "euro" => '\u{20ac}',
        "pound" => '\u{a3}',
        "yen" => '\u{a5}',
        "cent" => '\u{a2}',
        "zwnj" => '\u{200c}',
        _ => return None,
    })
}

enum Piece<'a> {
    Text(&'a str),
    Open(String, &'a str),
    Close(String),
}

/// Calls `use_piece` for every tag and text between tags. Broken markup ends up as text.
fn pieces<'a>(html: &'a str, mut use_piece: impl FnMut(Piece<'a>)) {
    let mut rest = html;
    while !rest.is_empty() {
        let Some(start) = rest.find('<') else {
            use_piece(Piece::Text(rest));
            return;
        };
        if start > 0 {
            use_piece(Piece::Text(&rest[..start]));
        }
        rest = &rest[start..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let begins = rest[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
        let Some(end) = tag_end(rest).filter(|_| begins) else {
            use_piece(Piece::Text("<"));
            rest = &rest[1..];
            continue;
        };
        let inside = &rest[1..end];
        rest = &rest[end + 1..];
        let closing = inside.starts_with('/');
        let inside = inside.trim_start_matches('/');
        let length = inside.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(inside.len());
        let name = inside[..length].to_ascii_lowercase();
        if closing {
            use_piece(Piece::Close(name));
        } else if SKIPPED.contains(&name.as_str()) {
            rest = after_closing(rest, &name);
        } else if !name.is_empty() {
            use_piece(Piece::Open(name, &inside[length..]));
        }
    }
}

/// The `>` that ends a tag, looking past quoted attributes.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in tag.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(index),
            (None, b'"' | b'\'') if tag.as_bytes().get(index.wrapping_sub(1)) == Some(&b'=') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    tag.find('>')
}

fn after_closing<'a>(rest: &'a str, name: &str) -> &'a str {
    let close = format!("</{name}");
    let found = rest.as_bytes().windows(close.len()).position(|w| w.eq_ignore_ascii_case(close.as_bytes()));
    // `found` points at an ASCII `<`, so it is a character boundary.
    found.map_or("", |at| rest[at..].find('>').map_or("", |end| &rest[at + end + 1..]))
}

fn attribute(attributes: &str, name: &str) -> Option<String> {
    let lower = attributes.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(name) {
        let start = from + found;
        let end = start + name.len();
        from = end;
        let separate = start == 0 || lower.as_bytes()[start - 1].is_ascii_whitespace();
        let Some(value) = attributes[end..].trim_start().strip_prefix('=').filter(|_| separate) else { continue };
        let value = value.trim_start();
        let raw = match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split(quote).next()?,
            _ => value.split_whitespace().next()?,
        };
        return Some(decode(raw).trim().to_owned());
    }
    None
}

fn gap(out: &mut String, lines: usize) {
    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        return;
    }
    let have = out.bytes().rev().take_while(|b| *b == b'\n').count();
    out.extend(std::iter::repeat_n('\n', lines.saturating_sub(have)));
}

pub fn to_markdown(html: &str, max: usize) -> String {
    let mut out = String::new();
    let mut open: Vec<(String, usize, String)> = vec![];
    let mut lists: Vec<Option<usize>> = vec![];
    pieces(html, |piece| {
        if out.len() > max {
            return;
        }
        match piece {
            Piece::Text(raw) => {
                let decoded = decode(raw);
                if decoded.starts_with(char::is_whitespace) && !out.is_empty() && !out.ends_with([' ', '\n']) {
                    out.push(' ');
                }
                let words: Vec<&str> = decoded.split_whitespace().collect();
                out.push_str(&ui::escape_markdown(&words.join(" ")));
                if !words.is_empty() && decoded.ends_with(char::is_whitespace) {
                    out.push(' ');
                }
            }
            Piece::Open(name, attributes) => {
                let name = name.as_str();
                let in_item = open.iter().any(|(tag, ..)| tag == "li");
                if PARAGRAPHS.contains(&name) {
                    gap(&mut out, if in_item { 1 } else { 2 });
                } else if LINES.contains(&name) {
                    gap(&mut out, 1);
                }
                match name {
                    "h1" | "h2" => out.push_str("## "),
                    "h3" | "h4" | "h5" | "h6" => out.push_str("### "),
                    "hr" => out.push_str("---\n\n"),
                    "br" if !out.is_empty() && !out.ends_with("\n\n") => out.push('\n'),
                    "ul" => lists.push(None),
                    "ol" => lists.push(Some(0)),
                    "li" => {
                        out.push_str(&"  ".repeat(lists.len().saturating_sub(1).min(4)));
                        match lists.last_mut() {
                            Some(Some(number)) => {
                                *number += 1;
                                out.push_str(&format!("{number}. "));
                            }
                            _ => out.push_str("- "),
                        }
                    }
                    "td" | "th" if !out.is_empty() && !out.ends_with(['\n', ' ']) => out.push(' '),
                    _ => {}
                }
                if matches!(name, "a" | "b" | "strong" | "i" | "em" | "blockquote" | "li") {
                    let link = if name == "a" { attribute(attributes, "href") } else { None };
                    open.push((name.to_owned(), out.len(), link.and_then(|l| web::safe_link(&l)).unwrap_or_default()));
                }
            }
            Piece::Close(name) => {
                if let Some(index) = open.iter().rposition(|(tag, ..)| *tag == name) {
                    let (_, from, link) = open.swap_remove(index);
                    open.truncate(index);
                    // An element that was closed out of order may have rewritten this part.
                    if out.is_char_boundary(from) && from <= out.len() {
                        let inner = out.split_off(from);
                        out.push_str(&wrap(&name, &inner, &link));
                    }
                }
                if matches!(name.as_str(), "ul" | "ol") {
                    lists.pop();
                }
                if PARAGRAPHS.contains(&name.as_str()) {
                    gap(&mut out, if lists.is_empty() { 2 } else { 1 });
                } else if LINES.contains(&name.as_str()) {
                    gap(&mut out, 1);
                }
            }
        }
    });
    let mut shown = ui::bounded(&out, max).trim().to_owned();
    if out.len() > max {
        shown.push_str("\n\n*Only the first part is shown.*");
    }
    shown
}

fn wrap(name: &str, inner: &str, link: &str) -> String {
    let text = inner.trim();
    let mark = match name {
        "b" | "strong" => "**",
        "i" | "em" => "*",
        "blockquote" => {
            return text.lines().map(|line| format!("{}\n", format!("> {line}").trim_end())).collect();
        }
        "a" if !link.is_empty() => "",
        _ => return inner.to_owned(),
    };
    if text.is_empty() || text.contains('\n') {
        return inner.to_owned();
    }
    let before = if inner.starts_with(' ') { " " } else { "" };
    let after = if inner.ends_with(' ') { " " } else { "" };
    if name == "a" {
        let link = link.replace('(', "%28").replace(')', "%29");
        return format!("{before}[{text}]({link}){after}");
    }
    format!("{before}{mark}{text}{mark}{after}")
}

/// One line of text without any markup, for previews.
pub fn plain(html: &str, max: usize) -> String {
    let mut out = String::new();
    pieces(html, |piece| {
        if out.len() <= max {
            match piece {
                Piece::Text(raw) => out.push_str(&decode(raw)),
                Piece::Open(name, _) | Piece::Close(name) if PARAGRAPHS.contains(&name.as_str()) || LINES.contains(&name.as_str()) => out.push(' '),
                _ => {}
            }
        }
    });
    ui::clean_line(&out, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities() {
        assert_eq!(decode("a &amp; b&nbsp;&#8381;&#x20b8; &euro;5 &bogus; & &#0; &"), "a & b \u{20bd}\u{20b8} \u{20ac}5 &bogus; & &#0; &");
        assert_eq!(decode("Привет &laquo;мир&raquo; &\u{1F600}\u{1F600}\u{1F600};"), "Привет «мир» &\u{1F600}\u{1F600}\u{1F600};");
    }

    #[test]
    fn markup_becomes_markdown() {
        let html = "<head><title>x</title></head><h1>Hello</h1><p>One <b>bold </b>and\n <a href='https://a.example/x(1)'>link</a>.</p>\
            <ul><li>first</li><li><i>second</i></li></ul><ol><li>a<li>b</ol><script>alert('<p>')</script>\
            <blockquote>said<br>twice</blockquote><a href=\"javascript:alert(1)\">bad</a><img src=x onerror=1>";
        let shown = to_markdown(html, 10_000);
        assert_eq!(
            shown,
            "## Hello\n\nOne **bold** and [link](https://a.example/x%281%29)\\.\n\n- first\n- *second*\n\n1. a\n2. b\n\n> said\n>\n> twice\n\nbad"
        );
    }

    #[test]
    fn broken_markup_is_harmless() {
        for html in ["<", "<<<", "a < b", "<a href=", "<p", "</", "<!--", "<b>\u{1F600}", "</b></p>", "<a href='x>y", "<script>", "<>\u{44f}</>", "<b><i>x</b></i>", "&", "<a hrefhref=>x</a>"] {
            to_markdown(html, 100);
            plain(html, 100);
        }
        assert_eq!(to_markdown("a < b", 100), "a \\< b");
        assert!(to_markdown(&"\u{44f}<p>".repeat(5000), 200).ends_with("Only the first part is shown.*"));
        assert!(plain(&"<p>Чай \u{1F375}</p>".repeat(100), 50).len() <= 50);
        assert_eq!(plain("<p>One</p><p>two&amp;<b>three</b></p>", 100), "One two&three");
    }
}