//! HTML of others as Markdown, and the title of a web page. After the accepted `games-info` lane.
use tezbar_port_kit::{ui, web};

enum Piece {
    Text(String),
    Tag { name: String, closing: bool, attributes: Vec<(String, String)> },
}

/// Splits HTML into tags and decoded text. Comments and declarations are dropped. A `<` that
/// starts no tag stays text.
fn pieces(input: &str) -> Vec<Piece> {
    let mut out = vec![];
    let mut text = String::new();
    let mut rest = input;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(comment) = after.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, tail)| tail);
            continue;
        }
        match tag(after) {
            Some((piece, tail)) => {
                if !text.is_empty() {
                    out.push(Piece::Text(entities(&std::mem::take(&mut text))));
                }
                out.extend(piece);
                rest = tail;
            }
            None => {
                text.push('<');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    if !text.is_empty() {
        out.push(Piece::Text(entities(&text)));
    }
    out
}

/// Reads one tag after its `<`. The piece is `None` for a declaration.
fn tag(after: &str) -> Option<(Option<Piece>, &str)> {
    if after.starts_with(['!', '?']) {
        return after.split_once('>').map(|(_, tail)| (None, tail));
    }
    let (closing, body) = after.strip_prefix('/').map_or((false, after), |body| (true, body));
    if !body.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let end = body.find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))?;
    let (name, mut rest) = body.split_at(end);
    let mut attributes = vec![];
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if let Some(tail) = rest.strip_prefix('>') {
            return Some((Some(Piece::Tag { name: name.to_ascii_lowercase(), closing, attributes }), tail));
        }
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'))?;
        let (key, tail) = rest.split_at(end);
        rest = tail.trim_start();
        let mut value = "";
        if let Some(tail) = rest.strip_prefix('=') {
            let tail = tail.trim_start();
            let quote = tail.chars().next().filter(|c| matches!(c, '"' | '\''));
            (value, rest) = match quote {
                Some(quote) => tail[1..].split_once(quote)?,
                None => tail.split_at(tail.find(|c: char| c.is_whitespace() || c == '>')?),
            };
        } else if key.is_empty() {
            return None;
        }
        attributes.push((key.to_ascii_lowercase(), entities(value)));
    }
}

fn entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(end, _)| end);
        let decoded = end.and_then(|end| {
            let name = &rest[1..end];
            let number = match name.strip_prefix('#') {
                Some(hex) if hex.starts_with(['x', 'X']) => u32::from_str_radix(&hex[1..], 16).ok(),
                Some(digits) => digits.parse().ok(),
                None => None,
            };
            let named = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "ndash" => '\u{2013}',
                "mdash" => '\u{2014}',
                "lsquo" => '\u{2018}',
                "rsquo" => '\u{2019}',
                "ldquo" => '\u{201c}',
                "rdquo" => '\u{201d}',
                "laquo" => '\u{ab}',
                "raquo" => '\u{bb}',
                "middot" => '\u{b7}',
                "bull" => '\u{2022}',
                "hellip" => '\u{2026}',
                _ => number.and_then(char::from_u32)?,
            };
            Some((named, end + 1))
        });
        match decoded {
            Some((c, length)) => {
                out.push(c);
                rest = &rest[length..];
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

/// HTML as Markdown. The text in it is escaped, scripts are left out, and only web links stay.
pub fn to_markdown(input: &str) -> String {
    let mut out = String::new();
    let mut links: Vec<Option<String>> = vec![];
    let mut hidden = 0usize;
    for piece in pieces(input) {
        let (name, closing, attributes) = match &piece {
            Piece::Text(raw) => {
                if hidden == 0 {
                    out.push_str(&ui::escape_markdown(raw));
                }
                continue;
            }
            Piece::Tag { name, closing, attributes } => (name.as_str(), *closing, attributes),
        };
        match (name, closing) {
            ("script" | "style" | "iframe", false) => hidden += 1,
            ("script" | "style" | "iframe", true) => hidden = hidden.saturating_sub(1),
            ("br", _) => out.push_str("  \n"),
            ("hr", _) => out.push_str("\n\n---\n\n"),
            ("b" | "strong", _) => out.push_str("**"),
            ("i" | "em", _) => out.push('*'),
            ("li", false) => out.push_str("\n- "),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => {
                let level = name[1..].parse().unwrap_or(2);
                out.push_str(&format!("\n\n{} ", "#".repeat(level)));
            }
            ("p" | "div" | "ul" | "ol" | "table" | "tr" | "blockquote" | "pre", _) | ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => out.push_str("\n\n"),
            ("td" | "th", true) => out.push_str("  "),
            ("a", false) => {
                let target = attributes.iter().find(|(key, _)| key == "href").and_then(|(_, target)| web::safe_link(target));
                if target.is_some() {
                    out.push('[');
                }
                links.push(target);
            }
            ("a", true) => {
                if let Some(target) = links.pop().flatten() {
                    out.push_str(&format!("]({target})"));
                }
            }
            _ => {}
        }
    }
    for target in links.into_iter().rev().flatten() {
        out.push_str(&format!("]({target})"));
    }
    tidy(&out)
}

/// At most one empty line in a row.
fn tidy(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blank = 0;
    for line in input.lines() {
        blank = if line.trim().is_empty() { blank + 1 } else { 0 };
        if blank < 2 {
            out.push_str(if blank == 1 { "" } else { line });
            out.push('\n');
        }
    }
    out.trim().to_owned()
}

/// The text of the first `<title>`.
pub fn title(html: &str) -> String {
    let mut inside = false;
    for piece in pieces(html) {
        match piece {
            Piece::Tag { name, closing, .. } if name == "title" => {
                if closing {
                    break;
                }
                inside = true;
            }
            Piece::Text(text) if inside => return ui::clean_line(&text, 200),
            _ => {}
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_markdown() {
        let html = "<p>a_b <i>c</i></p><p></p><p></p><ul><li>Мост &amp; co<li><a href='https://x.example/?a=1&amp;b=2'>link</a></ul><a href=\"javascript:1\">no</a><script>bad()</script>";
        assert_eq!(to_markdown(html), "a\\_b *c*\n\n- Мост \\& co\n- [link](https://x.example/?a=1&b=2)\n\nno");
        assert_eq!(to_markdown("1 < 2 <a href='https://x.example'>open"), "1 \\< 2 [open](https://x.example/)");
        for broken in ["<", "<a", "<a href=", "<a href='x", "</", "<!--", "<!", "&", "&#;", "&#x;", "<a b=>", "&#xD800;", "<é>", "&éééééééééééé;"] {
            to_markdown(broken);
        }
    }

    #[test]
    fn a_page_title_is_found() {
        assert_eq!(title("<html><!-- <title>x</title> --><head><TITLE lang=ru>\n Мост &#38; “co” </TITLE>"), "Мост & “co”");
        assert_eq!(title("<title></title><p>text</p>"), "");
        assert_eq!(title("no title"), "");
    }
}
