//! The rich text fields of Azure DevOps are HTML. This turns them into Markdown for the screen and
//! into plain text for the clipboard, and typed text into HTML for a comment.
use tezbar_port_kit::{ui, web};

struct Writer<'a> {
    out: String,
    plain: bool,
    pre: bool,
    /// The number of the next entry, or none for a bullet list.
    lists: Vec<Option<usize>>,
    /// Bold and italic text that is still open: its marker and where it began.
    marks: Vec<(&'static str, usize)>,
    links: Vec<(String, usize)>,
    image: &'a mut dyn FnMut(&str) -> Option<String>,
}

/// `image` gives the address to show for a picture, or none to leave a note instead.
pub fn markdown(html: &str, image: &mut dyn FnMut(&str) -> Option<String>) -> String {
    write(html, false, image)
}

pub fn plain(html: &str) -> String {
    write(html, true, &mut |_| None)
}

pub fn from_text(text: &str) -> String {
    let safe = text.trim().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    safe.replace("\r\n", "\n").replace('\n', "<br>")
}

fn write(html: &str, plain: bool, image: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let mut writer = Writer { out: String::new(), plain, pre: false, lists: vec![], marks: vec![], links: vec![], image };
    let mut rest = html;
    let mut hidden: Option<String> = None;
    while !rest.is_empty() {
        let Some(at) = rest.find('<') else {
            writer.text(rest);
            break;
        };
        if at > 0 {
            if hidden.is_none() {
                writer.text(&rest[..at]);
            }
            rest = &rest[at..];
            continue;
        }
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map_or("", |end| &rest[end + 3..]);
            continue;
        }
        let named = rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!'));
        let Some(end) = tag_end(rest).filter(|_| named) else {
            writer.text("<");
            rest = &rest[1..];
            continue;
        };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let name: String = tag.trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        let closing = tag.starts_with('/');
        if let Some(waiting) = &hidden {
            if closing && *waiting == name {
                hidden = None;
            }
            continue;
        }
        if !closing && matches!(name.as_str(), "script" | "style" | "title") {
            hidden = Some(name);
            continue;
        }
        writer.tag(&name, closing, tag);
    }
    writer.finish()
}

fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in rest.char_indices() {
        match (quote, c) {
            (None, '>') => return Some(at),
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), c) if open == c => quote = None,
            _ => {}
        }
    }
    // A quote that never ends: take the tag up to its bracket.
    rest.find('>')
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        let separate = lower[..at].ends_with(|c: char| c.is_ascii_whitespace() || matches!(c, '"' | '\''));
        let Some(value) = tag[from..].trim_start().strip_prefix('=').map(str::trim_start).filter(|_| separate) else { continue };
        let value = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split(quote).next(),
            _ => value.split(|c: char| c.is_ascii_whitespace()).next(),
        };
        return value.map(|value| entities(value).trim().to_owned());
    }
    None
}

fn entities(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let name = rest[1..].split(';').next().unwrap_or_default();
        let known = (name.len() < 10 && rest[1..].len() > name.len()).then(|| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            "hellip" => Some('…'),
            _ => {
                let code = name.strip_prefix('#')?;
                let code = match code.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => code.parse().ok()?,
                };
                char::from_u32(code).map(|c| if c == '\u{a0}' { ' ' } else { c })
            }
        });
        match known.flatten() {
            Some(c) => {
                out.push(c);
                rest = &rest[name.len() + 2..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

impl Writer<'_> {
    fn text(&mut self, raw: &str) {
        let decoded = entities(raw);
        if self.pre {
            self.out.push_str(&decoded);
            return;
        }
        let words = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
        let gap = |c: Option<char>| c.is_some_and(char::is_whitespace);
        if gap(decoded.chars().next()) {
            self.space();
        }
        if words.is_empty() {
            return;
        }
        self.out.push_str(&if self.plain { words } else { ui::escape_markdown(&words) });
        if gap(decoded.chars().last()) {
            self.space();
        }
    }

    fn space(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with(char::is_whitespace) {
            self.out.push(' ');
        }
    }

    /// Ends the current line and leaves `empty` lines after it.
    fn line(&mut self, empty: usize) {
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        if self.out.is_empty() {
            return;
        }
        let have = self.out.chars().rev().take_while(|c| *c == '\n').count();
        for _ in have..=empty {
            self.out.push('\n');
        }
    }

    fn mark(&mut self, marker: &'static str, closing: bool) {
        if self.plain || self.pre {
            return;
        }
        if !closing {
            self.marks.push((marker, self.out.len()));
            return;
        }
        let Some(index) = self.marks.iter().rposition(|(open, _)| *open == marker) else { return };
        let (_, start) = self.marks.remove(index);
        let Some(inner) = self.out.get(start..).map(str::to_owned) else { return };
        let core = inner.trim();
        if core.is_empty() || core.contains('\n') {
            return;
        }
        let lead = &inner[..inner.len() - inner.trim_start().len()];
        let tail = &inner[inner.trim_end().len()..];
        self.out.truncate(start);
        self.out.push_str(&format!("{lead}{marker}{core}{marker}{tail}"));
    }

    fn tag(&mut self, name: &str, closing: bool, tag: &str) {
        match name {
            "br" => self.out.push_str(if self.pre || self.plain { "\n" } else { "  \n" }),
            "p" | "blockquote" | "table" => self.line(1),
            "div" | "tr" | "section" => self.line(0),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.line(1);
                if !closing && !self.plain {
                    self.out.push_str("### ");
                }
            }
            "td" | "th" if !closing => {
                if !self.out.is_empty() && !self.out.ends_with('\n') {
                    self.out.push_str(if self.plain { " | " } else { " \\| " });
                }
            }
            "hr" => {
                self.line(1);
                self.out.push_str("---");
                self.line(1);
            }
            "ul" | "ol" => {
                if closing {
                    self.lists.pop();
                } else {
                    self.lists.push((name == "ol").then_some(1));
                }
                self.line(usize::from(self.lists.is_empty()));
            }
            "li" if !closing => {
                self.line(0);
                let depth = self.lists.len().clamp(1, 8) - 1;
                self.out.push_str(&"   ".repeat(depth));
                match self.lists.last_mut() {
                    Some(Some(number)) => {
                        self.out.push_str(&format!("{number}. "));
                        *number += 1;
                    }
                    _ => self.out.push_str("- "),
                }
            }
            "b" | "strong" => self.mark("**", closing),
            "i" | "em" => self.mark("*", closing),
            "pre" => self.block(closing),
            "a" => self.link(closing, tag),
            "img" if !closing => self.picture(tag),
            _ => {}
        }
    }

    fn block(&mut self, closing: bool) {
        if closing == self.pre {
            self.pre = !closing;
            if !self.plain {
                self.line(if closing { 0 } else { 1 });
                self.out.push_str("```");
            }
            self.line(usize::from(closing));
        }
    }

    fn link(&mut self, closing: bool, tag: &str) {
        if self.plain || self.pre {
            return;
        }
        if !closing {
            self.links.push((attribute(tag, "href").unwrap_or_default(), self.out.len()));
            return;
        }
        let Some((target, start)) = self.links.pop() else { return };
        let Some(inner) = self.out.get(start..).map(str::to_owned) else { return };
        let label = inner.trim();
        if let Some(url) = web::safe_link(&target).filter(|_| !label.is_empty() && !label.contains('\n')) {
            self.out.truncate(start);
            self.out.push_str(&format!("[{label}]({})", url.replace('(', "%28").replace(')', "%29")));
        }
    }

    fn picture(&mut self, tag: &str) {
        let source = attribute(tag, "src").unwrap_or_default();
        match (self.image)(&source).filter(|_| !self.plain && !self.pre) {
            Some(address) => {
                self.line(1);
                self.out.push_str(&format!("![picture]({address})"));
                self.line(1);
            }
            None => self.out.push_str("(picture)"),
        }
    }

    fn finish(mut self) -> String {
        if self.pre && !self.plain {
            self.block(true);
        }
        let mut text = self.out;
        while text.contains("\n\n\n") {
            text = text.replace("\n\n\n", "\n\n");
        }
        text.trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(html: &str) -> String {
        markdown(html, &mut |_| None)
    }

    #[test]
    fn common_markup() {
        assert_eq!(md("<div>Привет, <b>мир </b>&amp; <i>все</i>&nbsp;😀</div><div>x</div>"), "Привет, **мир** \\& *все* 😀\nx");
        assert_eq!(md("<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul><ol><li>1</li><li>2</li></ol>"), "- a\n   - b\n- c\n\n1. 1\n2. 2");
        assert_eq!(md("<a href=\"https://a.example/x_(1)\">see</a> <a href='javascript:x'>no</a>"), "[see](https://a.example/x_%281%29) no");
        assert_eq!(md("<h2>T</h2><pre>a &lt; b\n  *c*</pre>end"), "### T\n\n```\na < b\n  *c*\n```\n\nend");
        assert_eq!(plain("<p>a*b</p><p>1 &lt; 2 &#1078; &#x1F600; &bogus;</p>"), "a*b\n\n1 < 2 ж 😀 &bogus;");
    }

    #[test]
    fn pictures_are_offered_with_their_address() {
        let mut seen = vec![];
        let shown = markdown("x<img alt=\"a > b\" src=\"https://a.example/i?a=1&amp;b=2\">y", &mut |source| {
            seen.push(source.to_owned());
            Some("data:image/png;base64,AA==".into())
        });
        assert_eq!((shown.as_str(), seen), ("x\n\n![picture](data:image/png;base64,AA==)\n\ny", vec!["https://a.example/i?a=1&b=2".to_owned()]));
    }

    #[test]
    fn broken_markup_does_no_harm() {
        for raw in ["", "<", "a < b", "<b>x", "</b></a></ul></li></pre>", "<img src=\"x", "<!-- open", "<pre>open", "<script>bad()</script>", "&#xD800;&;&", "<a href=\"é\">", "<й>"] {
            let _ = (md(raw), plain(raw));
        }
        assert_eq!((md("a < b"), md("<script>bad()</script>ok"), md("<b></b>")), ("a \\< b".into(), "ok".into(), String::new()));
        assert_eq!(from_text(" <a>\r\n& \"я\" "), "&lt;a&gt;<br>&amp; &quot;я&quot;");
    }
}
