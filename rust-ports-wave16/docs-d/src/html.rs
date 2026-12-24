//! Reads the parts of public web pages the ports need, and turns them into Markdown.
use tezbar_port_kit::ui;
use url::Url;

/// Longest Markdown made from one page.
const MAX_OUTPUT: usize = 300_000;

pub struct Tag<'a> {
    pub name: String,
    raw: &'a str,
}

pub enum Token<'a> {
    Open(Tag<'a>),
    Close(String),
    /// Text as written in the page; see `decode`.
    Text(&'a str),
}

/// Splits a page into tags and text. Scripts, styles and drawings are left out.
pub struct Tokens<'a> {
    html: &'a str,
    pub at: usize,
    /// Cleared when a quote is never closed, so that a broken page is not scanned again and again.
    quotes: bool,
}

pub fn tokens(html: &str) -> Tokens<'_> {
    Tokens { html, at: 0, quotes: true }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            let rest = &self.html[self.at..];
            if rest.is_empty() {
                return None;
            }
            if !rest.starts_with('<') {
                let end = rest.find('<').unwrap_or(rest.len());
                self.at += end;
                return Some(Token::Text(&rest[..end]));
            }
            if let Some(comment) = rest.strip_prefix("<!--") {
                self.at += 4 + comment.find("-->").map_or(comment.len(), |end| end + 3);
                continue;
            }
            let body = &rest[1..];
            let closing = body.starts_with('/');
            let name: String = body[usize::from(closing)..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if name.is_empty() && !body.starts_with(['!', '?', '/']) {
                self.at += 1;
                return Some(Token::Text("<"));
            }
            let end = match self.quotes.then(|| tag_end(body)).flatten() {
                Some(end) => end,
                None => {
                    self.quotes = false;
                    body.find('>').unwrap_or(body.len())
                }
            };
            self.at = (self.at + end + 2).min(self.html.len());
            if name.is_empty() {
                continue;
            }
            if closing {
                return Some(Token::Close(name));
            }
            let raw = &body[..end];
            if matches!(name.as_str(), "script" | "style" | "svg" | "title" | "textarea" | "noscript") && !raw.ends_with('/') {
                self.at = close_of(self.html, self.at, &name);
            }
            return Some(Token::Open(Tag { name, raw }));
        }
    }
}

/// Where `</name` starts, or the end of the page.
fn close_of(html: &str, mut at: usize, name: &str) -> usize {
    while let Some(next) = html[at..].find("</") {
        at += next;
        if html.get(at + 2..at + 2 + name.len()).is_some_and(|found| found.eq_ignore_ascii_case(name)) {
            return at;
        }
        at += 2;
    }
    html.len()
}

/// The `>` that ends a tag, skipping quoted values.
fn tag_end(body: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in body.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(index),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    None
}

impl Tag<'_> {
    pub fn attr(&self, wanted: &str) -> Option<String> {
        let mut rest = self.raw.trim_start_matches(|c: char| !c.is_whitespace() && c != '/');
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
            if rest.is_empty() {
                return None;
            }
            let end = rest.find(|c: char| c.is_whitespace() || c == '=' || c == '/').unwrap_or(rest.len());
            let name = &rest[..end];
            rest = rest[end..].trim_start();
            let mut value = "";
            if let Some(after) = rest.strip_prefix('=') {
                let after = after.trim_start();
                let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
                let (body, stop) = match quote {
                    Some(quote) => {
                        let body = &after[1..];
                        (body, body.find(quote).unwrap_or(body.len()))
                    }
                    None => (after, after.find(char::is_whitespace).unwrap_or(after.len())),
                };
                value = &body[..stop];
                rest = &body[stop..];
                if quote.is_some() {
                    rest = rest.strip_prefix(['"', '\'']).unwrap_or(rest);
                }
            } else if name.is_empty() {
                return None;
            }
            if name.eq_ignore_ascii_case(wanted) {
                return Some(decode(value));
            }
        }
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.attr("class").is_some_and(|value| value.split_whitespace().any(|c| c == class))
    }
}

/// The content of the first element that `wanted` accepts.
pub fn inner(html: &str, wanted: impl Fn(&Tag) -> bool) -> Option<&str> {
    all_inner(html, wanted, 1).pop()
}

/// The content of up to `limit` elements that `wanted` accepts, without nested matches.
pub fn all_inner(html: &str, wanted: impl Fn(&Tag) -> bool, limit: usize) -> Vec<&str> {
    let mut found = vec![];
    let mut current: Option<(String, usize, usize)> = None;
    let mut stream = tokens(html);
    loop {
        let before = stream.at;
        let Some(token) = stream.next() else { break };
        match (&mut current, token) {
            (None, Token::Open(tag)) if wanted(&tag) => current = Some((tag.name, stream.at, 1)),
            (Some((name, _, depth)), Token::Open(tag)) if tag.name == *name && !tag.raw.ends_with('/') => *depth += 1,
            (Some((name, start, depth)), Token::Close(closed)) if closed == *name => {
                *depth -= 1;
                if *depth == 0 {
                    found.push(&html[*start..before]);
                    current = None;
                    if found.len() >= limit {
                        return found;
                    }
                }
            }
            _ => {}
        }
    }
    if let Some((_, start, _)) = current {
        found.push(&html[start..]);
    }
    found
}

/// Text without tags. `<br>` starts a new line and other white space stays as it is.
pub fn text(html: &str) -> String {
    let mut out = String::new();
    for token in tokens(html) {
        match token {
            Token::Text(raw) => out.push_str(&decode(raw)),
            Token::Open(tag) if tag.name == "br" => out.push('\n'),
            _ => {}
        }
    }
    out
}

/// The lines of a code block. Some sites wrap each line in an element without a line break.
pub fn code(html: &str) -> String {
    let mut out = String::new();
    for token in tokens(html) {
        match token {
            Token::Text(raw) => out.push_str(&decode(raw)),
            Token::Open(tag) => {
                let line = tag.name == "div" || tag.has_class("token-line");
                if tag.name == "br" || (line && !out.is_empty() && !out.ends_with('\n')) {
                    out.push('\n');
                }
            }
            Token::Close(_) => {}
        }
    }
    out.trim_end().trim_start_matches('\n').to_owned()
}

/// A code block whose fence is longer than any row of backticks inside it.
pub fn fenced(language: &str, code: &str) -> String {
    let (mut longest, mut row) = (0, 0);
    for c in code.chars() {
        row = if c == '`' { row + 1 } else { 0 };
        longest = longest.max(row);
    }
    let fence = "`".repeat(3.max(longest + 1));
    format!("{fence}{language}\n{}\n{fence}", code.trim_end())
}

struct Link {
    /// What the text was before the link, for a link that turns out to be empty.
    before: (usize, usize, bool),
    start: usize,
    target: Option<String>,
}

#[derive(Default)]
struct Writer {
    out: String,
    breaks: usize,
    space: bool,
    lists: Vec<Option<usize>>,
    links: Vec<Link>,
    cells: Option<usize>,
}

impl Writer {
    fn line_break(&mut self, count: usize) {
        let count = if self.lists.is_empty() { count } else { 1 };
        if self.cells.is_none() {
            self.breaks = self.breaks.max(count);
        } else {
            self.space = true;
        }
    }

    fn settle(&mut self) {
        if self.breaks > 0 && !self.out.is_empty() {
            self.out.push_str(if self.breaks == 1 { "\n" } else { "\n\n" });
            self.out.push_str(&"  ".repeat(self.lists.len().saturating_sub(1)));
        } else if self.space && !self.out.is_empty() && !self.out.ends_with([' ', '\n', '[']) {
            self.out.push(' ');
        }
        (self.breaks, self.space) = (0, false);
    }

    fn words(&mut self, raw: &str) {
        let words: Vec<&str> = raw.split_whitespace().collect();
        self.space |= raw.starts_with(char::is_whitespace);
        if words.is_empty() {
            return;
        }
        self.settle();
        self.out.push_str(&ui::escape_markdown(&words.join(" ")));
        self.space = raw.ends_with(char::is_whitespace);
    }

    fn mark(&mut self, mark: &str) {
        self.settle();
        self.out.push_str(mark);
    }

    fn close_link(&mut self) {
        let Some(link) = self.links.pop() else { return };
        // A link around nothing, such as an anchor mark.
        if self.out.get(link.start..).is_none_or(|label| matches!(label, "" | "[")) {
            let (length, breaks, space) = link.before;
            self.out.truncate(length);
            (self.breaks, self.space) = (self.breaks.max(breaks), self.space || space);
        } else if let Some(target) = link.target {
            self.out.push_str(&format!("]({})", link_target(&target)));
        }
    }
}

/// An address that can stand inside `](...)` without closing it.
pub fn link_target(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29").replace(' ', "%20").replace('\\', "%5C")
}

/// Turns part of a page into Markdown. Relative links are resolved against `base`; code blocks
/// without a language of their own get `language`.
pub fn markdown(html: &str, base: &str, language: &str) -> String {
    let base = Url::parse(base).ok();
    let mut writer = Writer::default();
    let mut stream = tokens(html);
    while let Some(token) = stream.next() {
        if writer.out.len() > MAX_OUTPUT {
            writer.out.push_str("\n\nThe rest of this page is not shown here. Open it in the browser to read on.");
            break;
        }
        match token {
            Token::Text(raw) => writer.words(&decode(raw)),
            Token::Open(tag) => match tag.name.as_str() {
                "pre" => {
                    let end = close_of(stream.html, stream.at, "pre");
                    let block = fenced(language, &code(&stream.html[stream.at..end]));
                    stream.at = end;
                    writer.line_break(2);
                    writer.settle();
                    writer.out.push_str(&block);
                    writer.line_break(2);
                }
                "code" => {
                    let end = close_of(stream.html, stream.at, "code");
                    let code = ui::clean_line(&text(&stream.html[stream.at..end]), 4000);
                    stream.at = end;
                    if !code.is_empty() {
                        writer.settle();
                        let ticks = if code.contains('`') { "`` " } else { "`" };
                        let close: String = ticks.chars().rev().collect();
                        writer.out.push_str(&format!("{ticks}{code}{close}"));
                    }
                }
                "a" => {
                    let target = tag
                        .attr("href")
                        .filter(|_| !tag.has_class("doc-anchor") && !tag.has_class("anchor"))
                        .and_then(|href| base.as_ref()?.join(&href).ok())
                        .filter(|url| matches!(url.scheme(), "http" | "https"));
                    if tag.has_class("doc-anchor") || tag.has_class("anchor") {
                        stream.at = close_of(stream.html, stream.at, "a");
                    }
                    let before = (writer.out.len(), writer.breaks, writer.space);
                    writer.settle();
                    let start = writer.out.len();
                    if target.is_some() {
                        writer.out.push('[');
                    }
                    writer.links.push(Link { before, start, target: target.map(String::from) });
                }
                "strong" | "b" => writer.mark("**"),
                "br" => writer.line_break(1),
                "ul" => {
                    writer.line_break(if writer.lists.is_empty() { 2 } else { 1 });
                    writer.lists.push(None);
                }
                "ol" => {
                    writer.line_break(if writer.lists.is_empty() { 2 } else { 1 });
                    writer.lists.push(Some(0));
                }
                "li" => {
                    writer.line_break(1);
                    writer.settle();
                    let bullet = match writer.lists.last_mut() {
                        Some(Some(number)) => {
                            *number += 1;
                            format!("{number}. ")
                        }
                        _ => "- ".to_owned(),
                    };
                    writer.out.push_str(&bullet);
                }
                "tr" => {
                    writer.line_break(1);
                    writer.settle();
                    writer.out.push('|');
                    writer.cells = Some(0);
                }
                "td" | "th" => writer.space = true,
                "table" => writer.line_break(2),
                name => {
                    if let Some(level) = heading(name) {
                        writer.line_break(2);
                        writer.mark(&format!("{} ", "#".repeat(level)));
                    } else if is_block(name) && !writer.out.ends_with([' ']) {
                        writer.line_break(2);
                    }
                }
            },
            Token::Close(name) => match name.as_str() {
                "a" => writer.close_link(),
                "strong" | "b" => writer.out.push_str("**"),
                "ul" | "ol" => {
                    writer.lists.pop();
                    writer.line_break(if writer.lists.is_empty() { 2 } else { 1 });
                }
                "td" | "th" => {
                    writer.out.push_str(" |");
                    writer.cells = writer.cells.map(|n| n + 1);
                }
                "tr" => {
                    let cells = writer.cells.take().unwrap_or(0);
                    // Markdown needs a line below the first row of a table.
                    let first = writer.out.lines().rev().nth(1).is_none_or(|line| !line.starts_with('|'));
                    if first {
                        writer.out.push_str(&format!("\n|{}", " --- |".repeat(cells)));
                    }
                    writer.line_break(1);
                }
                "table" => writer.line_break(2),
                name if heading(name).is_some() || is_block(name) => writer.line_break(2),
                _ => {}
            },
        }
    }
    writer.out.trim().to_owned()
}

fn heading(name: &str) -> Option<usize> {
    name.strip_prefix('h')?.parse().ok().filter(|level| (1..=6).contains(level))
}

fn is_block(name: &str) -> bool {
    matches!(name, "p" | "div" | "blockquote" | "section" | "article" | "details" | "dl" | "dt" | "dd" | "hr")
}

pub fn decode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|end| Some((end, entity(&rest[1..end])?))) {
            Some((end, c)) => {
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
        return char::from_u32(code).filter(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" | "ensp" | "emsp" | "thinsp" => ' ',
        "hellip" => '\u{2026}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "larr" => '\u{2190}',
        "rarr" => '\u{2192}',
        "middot" => '\u{b7}',
        "copy" => '\u{a9}',
        "times" => '\u{d7}',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquoted_and_quoted_attributes_are_read() {
        let html = "<a class=\"one two\" data-x href=/docs/a/b title='A &amp; B'>x</a>";
        let Some(Token::Open(tag)) = tokens(html).next() else { panic!("no tag") };
        assert_eq!(tag.attr("href").as_deref(), Some("/docs/a/b"));
        assert_eq!(tag.attr("title").as_deref(), Some("A & B"));
        assert!(tag.has_class("two") && !tag.has_class("tw") && tag.attr("id").is_none());
    }

    #[test]
    fn elements_are_found_by_nesting() {
        let html = "<script>'<div id=x>'</script><div id=x>a<div>b</div>c</div><div id=x>d";
        assert_eq!(inner(html, |t| t.attr("id").as_deref() == Some("x")), Some("a<div>b</div>c"));
        assert_eq!(all_inner(html, |t| t.attr("id").as_deref() == Some("x"), 9), ["a<div>b</div>c", "d"]);
        assert_eq!(inner(html, |t| t.name == "main"), None);
    }

    #[test]
    fn a_docs_page_becomes_markdown() {
        let html = "<p>Short for <code>Vec&lt;T&gt;</code>, see <a href=\"../a_(b).html\">the <b>docs</b></a>.</p>\
            <h2 id=ex><a class=\"doc-anchor\" href=\"#ex\">\u{a7}</a>Examples</h2>\
            <pre class=rust><code><span>let</span> a = 1;\n    b();</code></pre><a class=\"test-arrow\" href=\"https://x.y\"></a>\
            <ul><li>one<li><p>two</p><ol><li>in</li></ol></li></ul>\
            <table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr><tr><td>3</td><td>4</td></tr></table>End";
        assert_eq!(
            markdown(html, "https://doc.example/std/vec/x.html", "rust"),
            "Short for `Vec<T>`, see [the **docs**](https://doc.example/std/a_%28b%29.html)\\.\n\n\
             ## Examples\n\n```rust\nlet a = 1;\n    b();\n```\n\n- one\n- two\n  1. in\n\n\
             | A | B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\nEnd"
        );
    }

    #[test]
    fn code_keeps_its_lines() {
        assert_eq!(code("<code><div class=token-line><span>a</span> b<br/></div><div class=token-line>  c<br/></div></code>"), "a b\n  c");
        assert_eq!(code("<code><div class=token-line>a</div><div class=token-line>b</div></code>"), "a\nb");
        assert_eq!(code("<code>a &lt; b\n\nc</code>"), "a < b\n\nc");
        assert_eq!(fenced("sql", "a ``` b"), "````sql\na ``` b\n````");
    }

    #[test]
    fn broken_and_huge_pages_are_survived() {
        for raw in ["", "<", "a < b", "<a href=\"x", "<p title=\"never>closed</p>text", "&#xffffffff; &bogus; &", "<!-- open",
            "<script>", "</>", "<a", "\u{e9}<\u{e9}>", "<a href=>x", "<p =x>y", "</a></li></tr>", "<pre>", "<code>\u{1f642}", "<svg/>"] {
            let _ = (markdown(raw, "nope", ""), text(raw), code(raw), inner(raw, |t| t.name == "a"));
        }
        assert_eq!(text("a < b &amp; c"), "a < b & c");
        assert!(markdown(&"<b title=\"".repeat(100_000), "", "").len() < 10);
        let long = markdown(&"<p>\u{41f}\u{440}\u{438} \u{1f642}</p>".repeat(60_000), "", "");
        assert!(long.len() < MAX_OUTPUT + 200 && long.ends_with("read on."), "{}", long.len());
    }
}