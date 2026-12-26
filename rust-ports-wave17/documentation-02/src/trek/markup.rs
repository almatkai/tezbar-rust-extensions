//! Basecamp keeps notes and comments as HTML; the extension shows and takes Markdown. The reader
//! follows the accepted `productivity-12` lane.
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
    while let Some((before, after)) = rest.split_once('<') {
        text.push_str(before);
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
    let end = body.find(|c: char| !c.is_ascii_alphanumeric() && c != '-')?;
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
            (value, rest) = if let Some(inside) = tail.strip_prefix('"') {
                inside.split_once('"')?
            } else if let Some(inside) = tail.strip_prefix('\'') {
                inside.split_once('\'')?
            } else {
                tail.split_at(tail.find(|c: char| c.is_whitespace() || c == '>')?)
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
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let end = after.char_indices().take(12).find(|(_, c)| *c == ';').map(|(end, _)| end);
        let decoded = end.and_then(|end| {
            let (name, tail) = (after.get(..end)?, after.get(end + 1..)?);
            let number = name.strip_prefix('#').and_then(|digits| match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => digits.parse().ok(),
            });
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => number.and_then(char::from_u32)?,
            };
            Some((c, tail))
        });
        match decoded {
            Some((c, tail)) => {
                out.push(c);
                rest = tail;
            }
            None => {
                out.push('&');
                rest = after;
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
    // Lists around the current place; numbered ones count.
    let mut lists: Vec<Option<usize>> = vec![];
    let mut hidden = 0usize;
    let mut mention = false;
    for piece in pieces(input) {
        let (name, closing, attributes) = match &piece {
            Piece::Text(raw) => {
                if hidden == 0 && mention {
                    let who = ui::clean_line(raw, 200);
                    if !who.is_empty() {
                        out.push_str(&format!("**@{}** ", ui::escape_markdown(&who)));
                    }
                } else if hidden == 0 {
                    // Line breaks in the source are spaces, as in a browser.
                    let spaced = raw.replace(['\n', '\r', '\t'], " ");
                    out.push_str(&ui::escape_markdown(&spaced));
                }
                continue;
            }
            Piece::Tag { name, closing, attributes } => (name.as_str(), *closing, attributes),
        };
        match (name, closing) {
            ("script" | "style", false) => hidden += 1,
            ("script" | "style", true) => hidden = hidden.saturating_sub(1),
            ("bc-attachment", false) => mention = attributes.iter().any(|(key, value)| key == "content-type" && value == "application/vnd.basecamp.mention"),
            ("bc-attachment", true) => mention = false,
            ("br", _) => out.push_str("  \n"),
            ("hr", _) => out.push_str("\n\n---\n\n"),
            ("b" | "strong", _) => out.push_str("**"),
            ("i" | "em", _) => out.push('*'),
            ("ul", false) => lists.push(None),
            ("ol", false) => lists.push(Some(0)),
            ("ul" | "ol", true) => {
                lists.pop();
                out.push_str("\n\n");
            }
            ("li", false) => {
                out.push('\n');
                out.push_str(&"  ".repeat(lists.len().saturating_sub(1).min(8)));
                match lists.last_mut() {
                    Some(Some(count)) => {
                        *count += 1;
                        out.push_str(&format!("{count}. "));
                    }
                    _ => out.push_str("- "),
                }
            }
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => {
                let level = name.trim_start_matches('h').parse().unwrap_or(2);
                out.push_str(&format!("\n\n{} ", "#".repeat(level)));
            }
            ("p" | "div" | "blockquote" | "pre", _) | ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) if !mention => out.push_str("\n\n"),
            ("a", false) => {
                let target = attributes.iter().find(|(key, _)| key == "href").and_then(|(_, target)| web::safe_link(target));
                if target.is_some() {
                    out.push('[');
                }
                links.push(target);
            }
            ("a", true) => close(&mut out, links.pop().flatten()),
            _ => {}
        }
    }
    for target in links.into_iter().rev() {
        close(&mut out, target);
    }
    tidy(&out)
}

/// Ends a link. Brackets in an address would end it too early.
fn close(out: &mut String, target: Option<String>) {
    if let Some(target) = target {
        out.push_str(&format!("]({})", target.replace('(', "%28").replace(')', "%29")));
    }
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

fn escape(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Bold, italic, code and links within one line.
fn inline(line: &str, depth: usize) -> String {
    let mut out = String::new();
    let mut rest = line;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        let after = rest.get(c.len_utf8()..).unwrap_or_default();
        let found = if depth > 6 { None } else { span(rest, after, c, before, depth) };
        if let Some((html, tail)) = found {
            out.push_str(&html);
            rest = tail;
            before = ' ';
        } else {
            out.push_str(&escape(c.encode_utf8(&mut [0; 4])));
            rest = after;
            before = c;
        }
    }
    out
}

/// What starts at `rest`, as HTML, and the text after it.
fn span<'a>(rest: &'a str, after: &'a str, c: char, before: char, depth: usize) -> Option<(String, &'a str)> {
    let wrap = |tag: &str, inner: &str| (!inner.trim().is_empty()).then(|| format!("<{tag}>{}</{tag}>", inline(inner, depth + 1)));
    match c {
        '*' if after.starts_with('*') => {
            let (inner, tail) = rest.get(2..)?.split_once("**")?;
            Some((wrap("strong", inner)?, tail))
        }
        '*' => {
            let (inner, tail) = after.split_once('*')?;
            Some((wrap("em", inner).filter(|_| !inner.starts_with(' '))?, tail))
        }
        // Names such as `due_on_date` are no emphasis.
        '_' if !before.is_alphanumeric() => {
            let (inner, tail) = after.split_once('_')?;
            Some((wrap("em", inner).filter(|_| !tail.starts_with(char::is_alphanumeric))?, tail))
        }
        '`' => {
            let (inner, tail) = after.split_once('`')?;
            Some((escape(inner), tail))
        }
        '[' => {
            let (label, tail) = after.split_once("](")?;
            let (target, tail) = tail.split_once(')')?;
            let target = web::safe_link(target)?;
            Some((format!("<a href=\"{}\">{}</a>", escape(&target), inline(label, depth + 1)), tail))
        }
        _ => None,
    }
}

/// The text after the number of a line such as "2. Second".
fn numbered(line: &str) -> Option<&str> {
    let (number, item) = line.split_once(". ")?;
    (!number.is_empty() && number.len() < 4 && number.bytes().all(|b| b.is_ascii_digit())).then_some(item)
}

fn heading(line: &str) -> Option<&str> {
    let text = line.trim_start_matches('#');
    let level = line.len() - text.len();
    text.strip_prefix(' ').filter(|_| (1..=6).contains(&level))
}

/// Markdown as the HTML that Basecamp accepts. HTML in the input stays visible text.
pub fn to_html(input: &str) -> String {
    let mut out = String::new();
    let mut lines = input.lines().map(str::trim_end).peekable();
    // Lines of the same kind that follow each other make one block.
    while let Some(line) = lines.next() {
        if line.starts_with("```") {
            let code: Vec<&str> = lines.by_ref().take_while(|line| !line.starts_with("```")).collect();
            out += &format!("<pre>{}</pre>", escape(&code.join("\n")));
        } else if let Some(title) = heading(line) {
            out += &format!("<h1>{}</h1>", inline(title.trim(), 0));
        } else if let Some(first) = line.strip_prefix("> ") {
            let mut quote = vec![inline(first, 0)];
            while let Some(next) = lines.peek().and_then(|line| line.strip_prefix("> ")) {
                quote.push(inline(next, 0));
                lines.next();
            }
            out += &format!("<blockquote>{}</blockquote>", quote.join("<br>"));
        } else if bullet(line).is_some() || numbered(line).is_some() {
            let (tag, item): (&str, fn(&str) -> Option<&str>) = if bullet(line).is_some() { ("ul", bullet) } else { ("ol", numbered) };
            let mut items = item(line).map(|text| inline(text, 0)).into_iter().collect::<Vec<_>>();
            while let Some(next) = lines.peek().and_then(|line| item(line)) {
                items.push(inline(next, 0));
                lines.next();
            }
            out += &format!("<{tag}><li>{}</li></{tag}>", items.join("</li><li>"));
        } else {
            out += &format!("<div>{}</div>", if line.trim().is_empty() { "<br>".into() } else { inline(line, 0) });
        }
    }
    out
}

fn bullet(line: &str) -> Option<&str> {
    line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_markdown() {
        let html = "<div>a_b\n<em>c</em></div><p></p><p></p><ul><li>Мост &amp; co</li><li><a href='https://x.example/(1)?a=1&amp;b=2'>link</a></li></ul><ol><li>x</li><li>y</li></ol><a href=\"javascript:1\">no</a><script>bad()</script>";
        assert_eq!(to_markdown(html), "a\\_b *c*\n\n- Мост \\& co\n- [link](https://x.example/%281%29?a=1&b=2)\n\n1. x\n2. y\n\nno");
        let mention = "<div>Hi <bc-attachment sgid=\"x\" content-type=\"application/vnd.basecamp.mention\"><figure><img src=\"https://e.org/a.png\"><figcaption>\n Анна </figcaption></figure></bc-attachment>!</div>";
        assert_eq!(to_markdown(mention), "Hi **@Анна** \\!");
        for broken in ["<", "<a", "<a href=", "<a href='x", "</", "<!--", "<!", "&", "&#;", "&#x;", "<a b=>", "&#xD800;", "<é>", "&éééééééééééé;", "</ul></a></li>"] {
            to_markdown(broken);
        }
    }

    #[test]
    fn markdown_becomes_html() {
        for (raw, html) in [
            ("", ""),
            ("Привет **мир** & *я*", "<div>Привет <strong>мир</strong> &amp; <em>я</em></div>"),
            ("due_on_date _yes_ 2 * 3 * 4", "<div>due_on_date <em>yes</em> 2 * 3 * 4</div>"),
            ("<b>x</b> `a<b`", "<div>&lt;b&gt;x&lt;/b&gt; a&lt;b</div>"),
            ("[site](https://e.org/?a=1&b=2) [bad](javascript:1)", "<div><a href=\"https://e.org/?a=1&amp;b=2\">site</a> [bad](javascript:1)</div>"),
            ("# Title\n- one\n* two\n1. a\n2. b\n\n> q\n> r", "<h1>Title</h1><ul><li>one</li><li>two</li></ul><ol><li>a</li><li>b</li></ol><div><br></div><blockquote>q<br>r</blockquote>"),
            ("```\nx < y\n```\nz", "<pre>x &lt; y</pre><div>z</div>"),
            ("**", "<div>**</div>"),
            ("****", "<div>****</div>"),
        ] {
            assert_eq!(to_html(raw), html, "{raw}");
        }
        to_html(&"**_[".repeat(500));
        to_html("```");
    }
}
