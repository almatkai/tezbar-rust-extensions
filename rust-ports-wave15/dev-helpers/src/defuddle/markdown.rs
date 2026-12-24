//! Writes a part of a web page as Markdown.
use super::page::{clutter, text_of, Sizes};
use crate::shared;
use scraper::{ElementRef, Node, Selector};
use tezbar_port_kit::web;
use url::Url;

/// Deeper than this only the text is kept.
const DEEPEST: usize = 400;

pub struct Writer<'a> {
    base: Url,
    sizes: &'a Sizes,
    whole: usize,
    /// The first heading is left out when it only repeats the title.
    title: String,
    depth: usize,
    pub images: Vec<(String, String)>,
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address" | "article" | "aside" | "blockquote" | "body" | "center" | "dd" | "details" | "div" | "dl" | "dt" | "fieldset"
            | "figcaption" | "figure" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hgroup" | "hr" | "html" | "iframe"
            | "li" | "main" | "ol" | "p" | "pre" | "section" | "summary" | "table" | "tbody" | "td" | "tfoot" | "th" | "thead"
            | "tr" | "ul" | "video"
    )
}

/// Text of the page with the characters escaped that Markdown would read as markup.
fn escaped(text: &str, line_start: bool) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut before = ' ';
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        let next = rest.peek().copied().unwrap_or(' ');
        let escape = match c {
            '\\' | '`' | '*' | '[' | ']' => true,
            // snake_case stays readable.
            '_' => !(before.is_alphanumeric() && next.is_alphanumeric()),
            '~' => next == '~' || before == '~',
            '<' => next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'),
            '&' => next == '#' || next.is_ascii_alphabetic(),
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
        before = c;
    }
    if line_start {
        let digits = out.bytes().take_while(u8::is_ascii_digit).count();
        let after = &out[digits..];
        if digits > 0 && (after.starts_with(". ") || after.starts_with(") ")) {
            out.insert(digits, '\\');
        } else if out.starts_with('>') || ["# ", "## ", "### ", "- ", "+ ", "---", "==="].iter().any(|m| out.starts_with(m)) {
            out.insert(0, '\\');
        }
    }
    out
}

/// Wraps text in marks, with the spaces left outside: `* a *` would not be read as emphasis.
fn marked(text: &str, open: &str, close: &str) -> String {
    let inner = text.trim();
    if inner.is_empty() {
        return text.to_owned();
    }
    let lead = if text.starts_with(char::is_whitespace) { " " } else { "" };
    let trail = if text.ends_with(char::is_whitespace) { " " } else { "" };
    format!("{lead}{open}{inner}{close}{trail}")
}

fn code_span(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return text;
    }
    let mut fence = "`".to_owned();
    while text.contains(&fence) {
        fence.push('`');
    }
    let space = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    format!("{fence}{space}{text}{space}{fence}")
}

/// Adds text and keeps one space between words.
fn append(line: &mut String, text: &str) {
    let ends_open = line.is_empty() || line.ends_with([' ', '\n']);
    line.push_str(if ends_open { text.trim_start_matches(' ') } else { text });
}

fn indented(text: &str, by: &str) -> String {
    let lines = text.lines().enumerate();
    lines.map(|(i, line)| if i == 0 || line.is_empty() { line.to_owned() } else { format!("{by}{line}") }).collect::<Vec<_>>().join("\n")
}

fn quoted(text: &str) -> String {
    text.lines().map(|line| if line.is_empty() { ">".to_owned() } else { format!("> {line}") }).collect::<Vec<_>>().join("\n")
}

fn first<'b>(element: ElementRef<'b>, selector: &str) -> Option<ElementRef<'b>> {
    element.select(&Selector::parse(selector).ok()?).next()
}

fn elements<'b>(element: ElementRef<'b>) -> impl Iterator<Item = ElementRef<'b>> {
    element.children().filter_map(ElementRef::wrap)
}

/// The LaTeX source a formula carries along, or the text of the formula.
fn formula(math: ElementRef) -> String {
    let source = first(math, "annotation[encoding*='tex']").map(text_of);
    let source = source.or_else(|| math.attr("alttext").map(str::to_owned)).unwrap_or_else(|| text_of(math));
    let source = source.split_whitespace().collect::<Vec<_>>().join(" ");
    if source.is_empty() {
        return source;
    }
    if math.attr("display") == Some("block") { format!("$${source}$$") } else { format!("${source}$") }
}

fn language(pre: ElementRef) -> String {
    let inner = first(pre, "code");
    let parent = pre.parent().and_then(ElementRef::wrap);
    for element in [Some(pre), inner, parent].into_iter().flatten() {
        let named = element.attr("data-lang").or_else(|| element.attr("data-language")).map(str::to_owned);
        let classed = element.value().classes().find_map(|class| {
            let prefixes = ["language-", "lang-", "highlight-source-", "brush:"];
            prefixes.iter().find_map(|p| class.strip_prefix(p)).map(str::to_owned)
        });
        if let Some(name) = named.or(classed) {
            let plain = !name.is_empty() && name.len() < 30 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-#._".contains(&b));
            if plain && !matches!(name.as_str(), "none" | "plaintext" | "text") {
                return name;
            }
        }
    }
    String::new()
}

/// Code with its line breaks. Columns of line numbers are left out.
fn code_text(element: ElementRef, out: &mut String, depth: usize) {
    for child in element.children() {
        match child.value() {
            Node::Text(text) => out.push_str(text),
            Node::Element(inner) => {
                let Some(child) = ElementRef::wrap(child) else { continue };
                let numbers = child.value().classes().any(|c| matches!(c, "gutter" | "lineno" | "linenos" | "line-numbers" | "line-numbers-rows" | "ln"));
                let name = inner.name();
                if name == "br" {
                    out.push('\n');
                } else if !numbers && depth < DEEPEST && !matches!(name, "button" | "style" | "script") {
                    code_text(child, out, depth + 1);
                    // Highlighters that draw every line as a block.
                    if matches!(name, "div" | "tr" | "li" | "p") && !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            _ => {}
        }
    }
}

impl<'a> Writer<'a> {
    pub fn new(base: Url, sizes: &'a Sizes, whole: usize, title: &str) -> Self {
        Self { base, sizes, whole, title: title.to_lowercase(), depth: 0, images: vec![] }
    }

    pub fn write(&mut self, root: ElementRef) -> String {
        self.blocks(root)
    }

    fn address(&self, raw: &str) -> Option<String> {
        web::safe_link(self.base.join(raw.trim()).ok()?.as_str())
    }

    fn skipped(&self, element: &ElementRef) -> bool {
        clutter(element, self.sizes, self.whole)
    }

    /// The children of an element as paragraphs, headings, lists and so on.
    fn blocks(&mut self, element: ElementRef) -> String {
        if self.depth >= DEEPEST {
            let text = text_of(element).split_whitespace().collect::<Vec<_>>().join(" ");
            return escaped(&text, true);
        }
        self.depth += 1;
        let mut blocks: Vec<String> = vec![];
        let mut line = String::new();
        for child in element.children() {
            let wrapped = ElementRef::wrap(child);
            let block = wrapped.filter(|e| is_block(e.value().name()) || self.holds_blocks(e));
            match block {
                Some(block) => {
                    blocks.push(std::mem::take(&mut line));
                    if !self.skipped(&block) {
                        let text = self.block(block);
                        blocks.push(text);
                    }
                }
                None => {
                    if let Node::Text(text) = child.value() {
                        self.text(text, &mut line);
                    } else if let Some(inline) = wrapped {
                        self.inline(inline, &mut line);
                    }
                }
            }
        }
        blocks.push(line);
        self.depth -= 1;
        blocks.iter().map(|b| b.trim_matches(['\n', ' '])).filter(|b| !b.is_empty()).collect::<Vec<_>>().join("\n\n")
    }

    /// `<a><div>…</div></a>` and custom elements around blocks.
    fn holds_blocks(&self, element: &ElementRef) -> bool {
        let name = element.value().name();
        (matches!(name, "a" | "span" | "font" | "ins" | "picture" | "label") || name.contains('-'))
            && elements(*element).any(|child| is_block(child.value().name()))
    }

    fn block(&mut self, element: ElementRef) -> String {
        let name = element.value().name();
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let text = self.line(element);
                if text.is_empty() || (name == "h1" && text_of(element).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase() == self.title) {
                    return String::new();
                }
                let level = name[1..].parse().unwrap_or(1);
                format!("{} {}", "#".repeat(level), text.replace('\n', " "))
            }
            "hr" => "---".into(),
            "blockquote" => quoted(&self.blocks(element)),
            "pre" => {
                let mut code = String::new();
                code_text(element, &mut code, 0);
                let code = code.trim_matches('\n').trim_end();
                if code.is_empty() { String::new() } else { shared::fenced(&language(element), code) }
            }
            "ul" | "ol" => self.list(element, name == "ol"),
            "table" => self.table(element),
            "dt" => marked(&self.line(element), "**", "**"),
            "summary" => marked(&self.line(element), "**", "**"),
            "figcaption" => marked(&self.line(element), "*", "*"),
            "iframe" | "video" => self.media(element),
            _ => self.blocks(element),
        }
    }

    fn media(&mut self, element: ElementRef) -> String {
        let source = element.attr("src").or_else(|| first(element, "source[src]")?.attr("src"));
        let Some(address) = source.and_then(|s| self.address(s)) else { return String::new() };
        let video = element.value().name() == "video" || ["youtube", "youtu.be", "vimeo"].iter().any(|s| address.contains(s));
        if !video {
            return String::new();
        }
        let label = element.attr("title").map(|t| escaped(t.trim(), false)).filter(|t| !t.is_empty());
        format!("[{}]({})", label.unwrap_or_else(|| "Video".into()), target(&address))
    }

    fn list(&mut self, list: ElementRef, ordered: bool) -> String {
        let mut number: i64 = list.attr("start").and_then(|s| s.trim().parse().ok()).filter(|n| (0..1_000_000).contains(n)).unwrap_or(1);
        let mut lines = vec![];
        for item in elements(list) {
            if self.skipped(&item) {
                continue;
            }
            let tick = first(item, "input[type='checkbox']").map(|b| if b.attr("checked").is_some() { "[x] " } else { "[ ] " });
            let text = if matches!(item.value().name(), "ul" | "ol") { self.block(item) } else { self.blocks(item) };
            if text.is_empty() {
                continue;
            }
            let mark = if ordered { format!("{number}. ") } else { "- ".to_owned() };
            number += 1;
            // Short items stay close together: a nested list needs no empty line before it.
            let text = if text.contains("\n\n") && item_is_tight(item) { text.replacen("\n\n", "\n", 1) } else { text };
            lines.push(format!("{mark}{}{}", tick.unwrap_or_default(), indented(&text, &" ".repeat(mark.len()))));
        }
        lines.join("\n")
    }

    fn table(&mut self, table: ElementRef) -> String {
        let mut rows: Vec<ElementRef> = vec![];
        for part in elements(table) {
            match part.value().name() {
                "tr" => rows.push(part),
                "thead" | "tbody" | "tfoot" => rows.extend(elements(part).filter(|e| e.value().name() == "tr")),
                _ => {}
            }
        }
        let cells: Vec<Vec<ElementRef>> =
            rows.iter().map(|row| elements(*row).filter(|e| matches!(e.value().name(), "td" | "th")).collect()).collect();
        let width = cells.iter().map(Vec::len).max().unwrap_or(0);
        if width < 2 || first(table, "table, pre, ul, ol, h2, h3").is_some() {
            // A table used for layout: its cells follow each other.
            let parts: Vec<String> = cells.into_iter().flatten().map(|cell| self.blocks(cell)).filter(|t| !t.is_empty()).collect();
            return parts.join("\n\n");
        }
        let mut lines = vec![];
        for row in cells {
            let mut texts: Vec<String> = vec![];
            for cell in row {
                texts.push(self.line(cell).replace('\n', " ").replace('|', "\\|"));
                let span = cell.attr("colspan").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
                texts.extend((1..span.min(width)).map(|_| String::new()));
            }
            if texts.iter().all(String::is_empty) {
                continue;
            }
            texts.resize(width.max(texts.len().min(width)), String::new());
            lines.push(format!("| {} |", texts.join(" | ")));
            if lines.len() == 1 {
                lines.push(format!("|{}", " --- |".repeat(width)));
            }
        }
        lines.join("\n")
    }

    /// All text of an element on one line, for headings and table cells.
    fn line(&mut self, element: ElementRef) -> String {
        let mut line = String::new();
        self.inside(element, &mut line);
        line.trim().to_owned()
    }

    fn inside(&mut self, element: ElementRef, line: &mut String) {
        if self.depth >= DEEPEST {
            return self.text(&text_of(element), line);
        }
        self.depth += 1;
        for child in element.children() {
            if let Node::Text(text) = child.value() {
                self.text(text, line);
            } else if let Some(child) = ElementRef::wrap(child) {
                if is_block(child.value().name()) {
                    append(line, " ");
                }
                self.inline(child, line);
                if is_block(child.value().name()) {
                    append(line, " ");
                }
            }
        }
        self.depth -= 1;
    }

    fn text(&mut self, text: &str, line: &mut String) {
        let mut spaced = String::with_capacity(text.len());
        for c in text.chars().filter(|c| !matches!(c, '\u{200b}' | '\u{ad}')) {
            let c = if c.is_whitespace() { ' ' } else { c };
            if c != ' ' || !spaced.ends_with(' ') {
                spaced.push(c);
            }
        }
        let start = line.is_empty() || line.ends_with('\n');
        let shown = if start { spaced.trim_start() } else { spaced.as_str() };
        append(line, &escaped(shown, start));
    }

    fn inner(&mut self, element: ElementRef) -> String {
        let mut text = String::new();
        // A leading space matters here, because it belongs outside of the marks.
        let led = matches!(element.text().next(), Some(t) if t.starts_with(char::is_whitespace));
        self.inside(element, &mut text);
        if led { format!(" {text}") } else { text }
    }

    fn inline(&mut self, element: ElementRef, line: &mut String) {
        let name = element.value().name();
        if name == "script" && element.attr("type").is_some_and(|t| t.starts_with("math/tex")) {
            let display = element.attr("type").is_some_and(|t| t.contains("display"));
            let mark = if display { "$$" } else { "$" };
            return append(line, &format!("{mark}{}{mark}", text_of(element).trim()));
        }
        if name == "math" {
            return append(line, &formula(element));
        }
        if self.skipped(&element) {
            return;
        }
        let piece = match name {
            "br" => {
                let kept = line.trim_end().len();
                line.truncate(kept);
                if !line.is_empty() {
                    line.push_str("  \n");
                }
                return;
            }
            "img" => self.image(element),
            "a" => self.link(element),
            "strong" | "b" => marked(&self.inner(element), "**", "**"),
            "em" | "i" => marked(&self.inner(element), "*", "*"),
            "del" | "s" | "strike" => marked(&self.inner(element), "~~", "~~"),
            "mark" => marked(&self.inner(element), "==", "=="),
            "sup" => marked(&self.inner(element), "<sup>", "</sup>"),
            "sub" => marked(&self.inner(element), "<sub>", "</sub>"),
            "q" => marked(&self.inner(element), "\u{201c}", "\u{201d}"),
            "code" | "kbd" | "samp" | "tt" => code_span(&text_of(element)),
            _ => return self.inside(element, line),
        };
        append(line, &piece);
    }

    fn link(&mut self, element: ElementRef) -> String {
        let known = self.images.len();
        let text = self.inner(element);
        let bare = text.trim();
        let raw = element.attr("href").unwrap_or_default().trim();
        // The marks next to headings that link to the heading itself.
        if raw.starts_with('#') && matches!(bare, "" | "#" | "\\#" | "\u{b6}" | "\u{a7}" | "\u{1f517}") {
            return String::new();
        }
        if bare.is_empty() || raw.is_empty() || raw.starts_with('#') {
            return text;
        }
        let Some(address) = self.address(raw) else { return text };
        let linked = marked(&text.replace('\n', " "), "[", &format!("]({})", target(&address)));
        // A picture that is a link disappears together with its link.
        if let [(_, only)] = &mut self.images[known..] {
            if only == bare {
                *only = linked.trim().to_owned();
            }
        }
        linked
    }

    fn image(&mut self, element: ElementRef) -> String {
        let tiny = |key: &str| element.attr(key).and_then(|v| v.trim_end_matches("px").parse::<u32>().ok()).is_some_and(|n| n < 24);
        if tiny("width") || tiny("height") {
            return String::new();
        }
        let set = || element.attr("srcset").or_else(|| element.attr("data-srcset"))?.split_whitespace().next();
        let sources = ["data-src", "data-original", "data-lazy-src", "src"].iter().filter_map(|key| element.attr(key)).chain(set());
        let address = sources.filter(|s| !s.trim().is_empty() && !s.trim_start().starts_with("data:")).find_map(|s| self.address(s));
        let Some(address) = address else { return String::new() };
        let alt = escaped(&element.attr("alt").unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" "), false);
        let shown = format!("![{alt}]({})", target(&address));
        self.images.push((address, shown.clone()));
        shown
    }
}

/// An address inside `(…)`.
fn target(address: &str) -> String {
    address.replace('(', "%28").replace(')', "%29")
}

/// Whether a list item holds plain text followed by at most a nested list.
fn item_is_tight(item: ElementRef) -> bool {
    !elements(item).any(|e| is_block(e.value().name()) && !matches!(e.value().name(), "ul" | "ol"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scraper::Html;

    fn convert(html: &str) -> String {
        let page = Html::parse_document(&format!("<body>{html}</body>"));
        let sizes = Sizes::new();
        let mut writer = Writer::new(Url::parse("https://example.com/a/b").unwrap(), &sizes, 0, "Title");
        writer.write(first(page.root_element(), "body").unwrap())
    }

    #[test]
    fn text_and_marks() {
        for (html, wanted) in [
            ("<p>One <b>two </b><i>three</i>,<code>a`b</code></p><p>4</p>", "One **two** *three*,``a`b``\n\n4"),
            ("<h1>Title</h1><h2>Part <a href='#x'>#</a></h2>text", "## Part\n\ntext"),
            ("a<br>b", "a  \nb"),
            ("<p>snake_case _x_ 2 * 3 &lt;b&gt; [y] &amp;amp;</p>", "snake_case \\_x\\_ 2 \\* 3 \\<b> \\[y\\] \\&amp;"),
            ("<p># no heading</p><p>1. no list</p><p>- no</p>", "\\# no heading\n\n1\\. no list\n\n\\- no"),
            ("<a href='/c d'>Привет 🙂</a> <a href='javascript:x()'>safe</a>", "[Привет 🙂](https://example.com/c%20d) safe"),
            ("<img src='i.png' alt='A [b]'><img src='data:x'><img src='p.gif' width=1>", "![A \\[b\\]](https://example.com/a/i.png)"),
            ("<blockquote><p>a</p><p>b</p></blockquote><hr>", "> a\n>\n> b\n\n---"),
            ("<math display=block><semantics><mi>x</mi><annotation encoding='application/x-tex'>x^2</annotation></semantics></math>", "$$x^2$$"),
        ] {
            assert_eq!(convert(html), wanted, "{html}");
        }
    }

    #[test]
    fn lists_and_tables() {
        assert_eq!(
            convert("<ol start=3><li>a<ul><li>b</li></ul></li><li><p>c</p><p>d</p></li></ol>"),
            "3. a\n   - b\n4. c\n\n   d"
        );
        assert_eq!(convert("<ul><li><input type=checkbox checked> done</li></ul>"), "- [x] done");
        assert_eq!(
            convert("<table><tr><th>A</th><th>B</th></tr><tr><td>x|y</td></tr></table>"),
            "| A | B |\n| --- | --- |\n| x\\|y |  |"
        );
        assert_eq!(convert("<table><tr><td><p>only</p></td></tr></table>"), "only");
    }

    #[test]
    fn code_keeps_its_lines() {
        assert_eq!(
            convert("<pre><code class='language-rust'>fn a() {\n  <span>1</span>\n}\n</code></pre>"),
            "```rust\nfn a() {\n  1\n}\n```"
        );
        assert_eq!(convert("<pre>```</pre>"), "````\n```\n````");
    }

    #[test]
    fn a_linked_picture_goes_with_its_link() {
        let page = Html::parse_document("<body><a href='/x'><img src='/i.png' alt=''></a>");
        let sizes = Sizes::new();
        let mut writer = Writer::new(Url::parse("https://example.com/").unwrap(), &sizes, 0, "");
        let text = writer.write(first(page.root_element(), "body").unwrap());
        assert_eq!(writer.images, [("https://example.com/i.png".to_owned(), text)]);
    }
}
