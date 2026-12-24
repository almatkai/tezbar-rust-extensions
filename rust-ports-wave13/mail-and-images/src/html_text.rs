//! Turns an untrusted HTML mail into readable text. Nothing in the message is ever rendered,
//! run or fetched: pictures become a note, and links are listed with the host they lead to.
use tezbar_port_kit::{ui, web};

const MAX_INPUT: usize = 2 * 1024 * 1024;
const MAX_OUTPUT: usize = 100 * 1024;

#[derive(Debug, Default)]
pub struct Text {
    pub plain: String,
    pub markdown: String,
}

/// Writes the plain and the Markdown version side by side, collapsing white space.
#[derive(Default)]
struct Writer {
    out: Text,
    breaks: usize,
    space: bool,
    cut: bool,
    link: Option<(String, String)>,
}

impl Writer {
    fn full(&self) -> bool {
        self.cut || self.out.plain.len() >= MAX_OUTPUT
    }

    fn line_break(&mut self, count: usize) {
        match &mut self.link {
            Some((label, _)) => label.push(' '),
            None => self.breaks = self.breaks.max(count),
        }
    }

    /// Settles pending breaks and spaces before new content.
    fn settle(&mut self) {
        if !self.out.plain.is_empty() {
            match self.breaks {
                0 if self.space => {
                    self.out.plain.push(' ');
                    self.out.markdown.push(' ');
                }
                0 => {}
                1 => {
                    self.out.plain.push('\n');
                    self.out.markdown.push_str("  \n");
                }
                _ => {
                    self.out.plain.push_str("\n\n");
                    self.out.markdown.push_str("\n\n");
                }
            }
        }
        (self.breaks, self.space) = (0, false);
    }

    fn text(&mut self, raw: &str) {
        let clean: String = raw.chars().filter(|c| !invisible(*c)).collect();
        if let Some((label, _)) = &mut self.link {
            label.push_str(&clean);
            return;
        }
        let words: Vec<&str> = clean.split_whitespace().collect();
        self.space |= clean.starts_with(char::is_whitespace);
        if words.is_empty() {
            return;
        }
        self.settle();
        let mut line = words.join(" ");
        let room = MAX_OUTPUT.saturating_sub(self.out.plain.len());
        if line.len() > room {
            line = ui::bounded(&line, room);
            self.cut = true;
        }
        self.out.plain.push_str(&line);
        self.out.markdown.push_str(&ui::escape_markdown(&line));
        self.space = clean.ends_with(char::is_whitespace);
    }

    fn open_link(&mut self, href: &str) {
        self.close_link();
        if let Some(url) = web::safe_link(href) {
            self.link = Some((String::new(), url));
        }
    }

    fn close_link(&mut self) {
        let Some((label, url)) = self.link.take() else {
            return;
        };
        let host = url::Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        self.space |= label.starts_with(char::is_whitespace);
        let trailing = label.ends_with(char::is_whitespace);
        let mut label = ui::clean_line(&label, 300);
        if label.is_empty() {
            label = host.clone();
        }
        self.settle();
        // The real host is always visible, so a label cannot pretend to be another site.
        let shows_target = label == host || web::safe_link(&label).as_deref() == Some(url.as_str());
        self.out.plain.push_str(&if shows_target { url.clone() } else { format!("{label} ({url})") });
        let target = url.replace('(', "%28").replace(')', "%29").replace('\\', "%5C");
        self.out.markdown.push_str(&format!("[{}]({target})", ui::escape_markdown(&label)));
        if !shows_target {
            self.out.markdown.push_str(&format!(" \\({}\\)", ui::escape_markdown(&host)));
        }
        self.space = trailing;
    }

    fn finish(mut self) -> Text {
        self.close_link();
        if self.full() {
            for text in [&mut self.out.plain, &mut self.out.markdown] {
                text.push_str("\n\nThis message is longer than what is shown here.");
            }
        }
        self.out
    }
}

/// Padding that newsletters use, and direction marks that can disguise text.
fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{200b}' | '\u{200c}' | '\u{200e}' | '\u{200f}' | '\u{2060}' | '\u{feff}'
        | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub fn from_plain(text: &str) -> Text {
    let mut writer = Writer::default();
    let mut gap = 0;
    for line in ui::bounded(&text.replace("\r\n", "\n"), MAX_INPUT).lines() {
        if writer.full() {
            break;
        }
        if line.trim().is_empty() {
            gap = 2;
            continue;
        }
        writer.line_break(gap.max(1));
        gap = 0;
        for word in line.split_whitespace() {
            let bare = word.trim_matches(|c| "<>()[],.;\"'".contains(c));
            if (bare.starts_with("https://") || bare.starts_with("http://")) && web::safe_link(bare).is_some() {
                writer.open_link(bare);
                writer.text(bare);
                writer.close_link();
            } else {
                writer.text(word);
            }
            writer.space = true;
        }
    }
    writer.finish()
}

pub fn from_html(html: &str) -> Text {
    let html = &html[..floor_boundary(html, MAX_INPUT)];
    match convert(html, true) {
        Some(text) => text,
        // A hidden element was never closed. Show everything instead of losing the message.
        None => convert(html, false).unwrap_or_default(),
    }
}

fn floor_boundary(text: &str, limit: usize) -> usize {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn convert(html: &str, honour_hidden: bool) -> Option<Text> {
    let lower = html.to_ascii_lowercase();
    let mut writer = Writer::default();
    let mut hidden: Option<(String, usize)> = None;
    let (mut at, mut pre, mut quotes_work) = (0, false, true);
    while at < html.len() && !writer.full() {
        let next = html[at..].find('<').map_or(html.len(), |n| at + n);
        if next > at {
            if hidden.is_none() {
                let text = decode(&html[at..next]);
                if pre {
                    for (index, line) in text.split('\n').enumerate() {
                        if index > 0 {
                            writer.line_break(1);
                        }
                        writer.text(line);
                    }
                } else {
                    writer.text(&text);
                }
            }
            at = next;
            continue;
        }
        let rest = &lower[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            let Some(end) = comment.find("-->") else { break };
            at += 4 + end + 3;
            continue;
        }
        let closing = rest.starts_with('/');
        let name: String = rest[usize::from(closing)..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-')
            .collect();
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) && !rest.starts_with(['!', '?', '/']) {
            if hidden.is_none() {
                writer.text("<");
            }
            at += 1;
            continue;
        }
        let mut end = if quotes_work { tag_end(rest) } else { rest.find('>') };
        if end.is_none() && quotes_work {
            quotes_work = false;
            end = rest.find('>');
        }
        let Some(end) = end else { break };
        let tag = &html[at + 1..at + 1 + end];
        at += end + 2;
        if name.is_empty() {
            continue;
        }
        let is_void = matches!(name.as_str(), "br" | "img" | "hr" | "meta" | "link" | "input" | "col" | "wbr" | "area" | "base" | "source")
            || tag.ends_with('/');
        if !closing && matches!(name.as_str(), "script" | "style" | "title" | "textarea" | "xmp" | "iframe" | "noembed") {
            let Some(close) = lower[at..].find(&format!("</{name}")) else { break };
            at += close;
            continue;
        }
        if let Some((element, depth)) = &mut hidden {
            if *element == name && !is_void {
                *depth = if closing { *depth - 1 } else { *depth + 1 };
                if *depth == 0 {
                    hidden = None;
                }
            }
            continue;
        }
        if !closing && !is_void && (is_ignored(&name) || (honour_hidden && is_hidden(tag))) {
            hidden = Some((name, 1));
            continue;
        }
        match name.as_str() {
            "a" if closing => writer.close_link(),
            "a" => writer.open_link(attribute(tag, "href").unwrap_or_default().trim()),
            "br" if writer.link.is_none() => writer.breaks = (writer.breaks + 1).min(2),
            "br" => writer.line_break(1),
            "img" => {
                let alt = ui::clean_line(&attribute(tag, "alt").unwrap_or_default(), 200);
                if !alt.is_empty() {
                    writer.text(&format!("[{alt}]"));
                }
            }
            "li" if !closing => {
                writer.line_break(1);
                writer.text("\u{2022} ");
            }
            "td" | "th" => writer.text(" "),
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "hr" => writer.line_break(2),
            "pre" => {
                pre = !closing;
                writer.line_break(2);
            }
            "div" | "tr" | "table" | "ul" | "ol" | "li" | "dl" | "dt" | "dd" | "section" | "article" | "header"
            | "footer" | "center" | "address" | "form" | "body" => writer.line_break(1),
            _ => {}
        }
    }
    if hidden.is_some_and(|(name, _)| !is_ignored(&name)) && honour_hidden && at >= html.len() {
        return None;
    }
    Some(writer.finish())
}

fn is_ignored(name: &str) -> bool {
    matches!(name, "head" | "svg" | "math" | "object" | "template" | "noscript" | "select" | "audio" | "video")
}

fn is_hidden(tag: &str) -> bool {
    let style: String = attribute(tag, "style")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect();
    style.contains("display:none") || style.contains("visibility:hidden")
}

/// The `>` that ends a tag, skipping quoted attribute values.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in rest.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(index),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    None
}

fn attribute(tag: &str, wanted: &str) -> Option<String> {
    let mut rest = tag.trim_start_matches(|c: char| !c.is_whitespace() && c != '/');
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
            let quoted = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (body, stop) = match quoted {
                Some(quote) => {
                    let body = &after[1..];
                    (body, body.find(quote).unwrap_or(body.len()))
                }
                None => (after, after.find(char::is_whitespace).unwrap_or(after.len())),
            };
            value = &body[..stop];
            rest = body[stop..].strip_prefix(['"', '\'']).unwrap_or(&body[stop..]);
        } else if name.is_empty() {
            return None;
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(decode(value));
        }
    }
}

fn decode(raw: &str) -> String {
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
        "zwnj" | "shy" => '\u{200b}',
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
        "deg" => '\u{b0}',
        "times" => '\u{d7}',
        "euro" => '\u{20ac}',
        "pound" => '\u{a3}',
        "yen" => '\u{a5}',
        "cent" => '\u{a2}',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_styles_and_hidden_parts_are_dropped() {
        let text = from_html(
            "<html><head><title>T</title><style>p{color:red}</style></head><body><!-- <b>no</b> -->\
             <script>if (1 < 2) alert('x')</script><div style='DISPLAY: none'>pre<div>header</div></div>\
             <p>Hello <b>world</b></p><p>Привет 👋🏽</p></body></html>",
        );
        assert_eq!(text.plain, "Hello world\n\nПривет 👋🏽");
    }

    #[test]
    fn links_show_where_they_lead_and_unsafe_ones_are_plain_text() {
        let text = from_html(
            "<a href=\"https://evil.example/a_(1)?x=1&amp;y=2\">https://bank.example</a> \
             <a href='javascript:alert(1)'>click</a> <a href=https://ok.example/>ok.example</a>",
        );
        assert_eq!(
            text.plain,
            "https://bank.example (https://evil.example/a_(1)?x=1&y=2) click https://ok.example/"
        );
        assert!(text.markdown.contains("(https://evil.example/a_%281%29?x=1&y=2) \\(evil\\.example\\)"), "{}", text.markdown);
        assert!(!text.markdown.contains("javascript"));
    }

    #[test]
    fn markup_inside_text_cannot_become_markdown() {
        let text = from_html("<p>![x](https://t.example/p.png) &lt;script&gt; # no</p><img src='https://t.example/p.gif' alt='Logo'>");
        assert!(text.markdown.starts_with("\\!\\[x\\]\\("), "{}", text.markdown);
        assert!(text.markdown.contains("\\<script\\>"));
        assert!(text.plain.ends_with("[Logo]") && !text.plain.contains("p.gif"));
    }

    #[test]
    fn layout_becomes_lines() {
        let text = from_html("<table><tr><td>Code</td><td>123&nbsp;456</td></tr></table>a<br>b<br><br>c<ul><li>one<li>two</ul><pre>x\ny</pre>");
        assert_eq!(text.plain, "Code 123 456\na\nb\n\nc\n\u{2022} one\n\u{2022} two\n\nx\ny");
    }

    #[test]
    fn broken_and_huge_input_is_survived() {
        for raw in ["", "<", "a < b", "<a href=\"x", "<p title=\"never>closed</p>text", "&#xffffffff; &bogus; &", "<!-- open", "<script>", "</>", "<a", "é<é>", "<a href=>x", "<p =x>y"] {
            from_html(raw);
        }
        assert_eq!(from_html("a < b").plain, "a < b");
        assert_eq!(from_html("<div style='display:none'>x<p>still here").plain, "x\n\nstill here");
        assert!(from_html(&"<b title=\"".repeat(100_000)).plain.is_empty());
        let long = from_html(&"привет 🙂 ".repeat(50_000));
        assert!(long.plain.len() < MAX_OUTPUT + 200 && long.plain.ends_with("shown here."));
    }

    #[test]
    fn a_long_message_is_cut_with_a_note() {
        let long = from_html(&"<p>Привет 🙂</p>".repeat(20_000));
        assert!(long.plain.len() < MAX_OUTPUT + 200, "{}", long.plain.len());
        assert!(long.plain.ends_with("longer than what is shown here."));
    }

    #[test]
    fn plain_messages_keep_lines_and_link_addresses() {
        let text = from_plain("Hi *you*\r\nGo to <https://a.example/x>.\n\n\nBye");
        assert_eq!(text.plain, "Hi *you*\nGo to https://a.example/x\n\nBye");
        assert!(text.markdown.contains("[https://a\\.example/x](https://a.example/x)"), "{}", text.markdown);
    }
}
