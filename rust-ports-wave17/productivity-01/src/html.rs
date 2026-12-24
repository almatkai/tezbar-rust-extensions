//! A small, forgiving HTML reader and a converter to Markdown. Scripts and styles are dropped,
//! and every piece of text is escaped, so a page cannot add markup of its own. Copied from the accepted
//! `docs-data` lane of wave 14, with two changes: the Markdown is copied or sent to a model, not shown,
//! so only marks that would change its meaning are escaped; and forms stay, because some sites put
//! the whole page into one.
use crate::kit::{code_block, code_span};
use tezbar_port_kit::{ui, web};
use url::Url;

const MAX_INPUT: usize = 6 * 1024 * 1024;
/// Deeper elements join their parent, which keeps every recursive walk below bounded.
const MAX_DEPTH: usize = 120;

#[derive(Debug)]
pub enum Node {
    Text(String),
    Element(Element),
}

#[derive(Debug, Default)]
pub struct Element {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn attribute(&self, name: &str) -> &str {
        self.attributes.iter().find(|(key, _)| key == name).map_or("", |(_, value)| value)
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.attribute("class").split_whitespace().any(|c| c == class)
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|child| match child {
            Node::Element(element) => Some(element),
            Node::Text(_) => None,
        })
    }

    /// The first descendant that fits, in document order.
    pub fn find(&self, fits: &dyn Fn(&Element) -> bool) -> Option<&Element> {
        self.elements().find_map(|child| if fits(child) { Some(child) } else { child.find(fits) })
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut String) {
        for child in &self.children {
            match child {
                Node::Text(text) => out.push_str(text),
                Node::Element(element) if element.name == "br" => out.push('\n'),
                Node::Element(element) => element.collect(out),
            }
        }
    }

    /// The text on one line, with runs of white space as one space.
    pub fn line(&self) -> String {
        self.text().split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

// ---------------------------------------------------------------- Reading

fn is_void(name: &str) -> bool {
    matches!(name, "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "source" | "track" | "wbr")
}

fn closes_paragraph(name: &str) -> bool {
    matches!(
        name,
        "address" | "article" | "aside" | "blockquote" | "details" | "div" | "dl" | "fieldset" | "figure" | "footer"
            | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hr" | "main" | "nav" | "ol" | "p" | "pre"
            | "section" | "table" | "ul"
    )
}

/// Elements that end when `name` starts, and the elements that stop the search for them.
fn ended_by(name: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match name {
        "li" => (&["li"], &["ul", "ol"]),
        "dt" | "dd" => (&["dt", "dd"], &["dl"]),
        "tr" => (&["tr"], &["table"]),
        "td" | "th" => (&["td", "th"], &["tr", "table"]),
        "thead" | "tbody" | "tfoot" => (&["thead", "tbody", "tfoot"], &["table"]),
        _ if closes_paragraph(name) => (&["p"], &["table", "td", "th", "button", "object"]),
        _ => (&[], &[]),
    }
}

struct Builder {
    open: Vec<Element>,
}

impl Builder {
    fn add(&mut self, node: Node) {
        if let Some(parent) = self.open.last_mut() {
            parent.children.push(node);
        }
    }

    fn close_to(&mut self, index: usize) {
        while self.open.len() > index.max(1) {
            if let Some(done) = self.open.pop() {
                self.add(Node::Element(done));
            }
        }
    }

    fn start(&mut self, element: Element, empty: bool) {
        let (ended, stops) = ended_by(&element.name);
        let found = self
            .open
            .iter()
            .enumerate()
            .skip(1)
            .rev()
            .take_while(|(_, open)| !stops.contains(&open.name.as_str()))
            .filter(|(_, open)| ended.contains(&open.name.as_str()))
            .last();
        if let Some((index, _)) = found {
            self.close_to(index);
        }
        if empty || self.open.len() >= MAX_DEPTH {
            self.add(Node::Element(element));
        } else {
            self.open.push(element);
        }
    }

    fn end(&mut self, name: &str) {
        if let Some(index) = self.open.iter().skip(1).rposition(|open| open.name == name) {
            self.close_to(index + 1);
        }
    }
}

pub fn parse(html: &str) -> Element {
    let mut limit = html.len().min(MAX_INPUT);
    while !html.is_char_boundary(limit) {
        limit -= 1;
    }
    let html = &html[..limit];
    let lower = html.to_ascii_lowercase();
    let mut tree = Builder { open: vec![Element::default()] };
    let (mut at, mut quotes_work) = (0, true);
    while at < html.len() {
        let next = html[at..].find('<').map_or(html.len(), |n| at + n);
        if next > at {
            tree.add(Node::Text(decode(&html[at..next])));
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
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-'))
            .collect();
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) && !rest.starts_with(['!', '?', '/']) {
            tree.add(Node::Text("<".into()));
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
        if closing {
            tree.end(&name);
            continue;
        }
        if matches!(name.as_str(), "script" | "style" | "template" | "noscript" | "svg" | "textarea" | "title") {
            let Some(close) = lower[at..].find(&format!("</{name}")) else { break };
            at += close;
            continue;
        }
        let empty = is_void(&name) || (tag.ends_with('/') && name == "path");
        tree.start(Element { attributes: attributes(tag), name, children: vec![] }, empty);
    }
    tree.close_to(1);
    tree.open.pop().unwrap_or_default()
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

fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut found = vec![];
    let mut rest = tag.trim_start_matches(|c: char| !c.is_whitespace() && c != '/');
    while found.len() < 60 {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '/' | '='));
        if rest.is_empty() {
            break;
        }
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '=' | '/')).unwrap_or(rest.len());
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            match after.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                Some(quote) => {
                    let body = &after[1..];
                    let stop = body.find(quote).unwrap_or(body.len());
                    value = &body[..stop];
                    rest = body[stop..].strip_prefix(quote).unwrap_or_default();
                }
                None => {
                    let stop = after.find(char::is_whitespace).unwrap_or(after.len());
                    value = &after[..stop];
                    rest = &after[stop..];
                }
            }
        }
        found.push((name, decode(value)));
    }
    found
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
        "rarr" => '\u{2192}',
        "larr" => '\u{2190}',
        "deg" => '\u{b0}',
        "times" => '\u{d7}',
        "euro" => '\u{20ac}',
        "pound" => '\u{a3}',
        _ => return None,
    })
}

// ---------------------------------------------------------------- Markdown

/// Turns elements into Markdown blocks. Relative links are resolved against `base`.
pub struct Converter<'a> {
    pub base: Option<&'a Url>,
    pub images: bool,
}

fn is_block(name: &str) -> bool {
    closes_paragraph(name) || matches!(name, "li" | "dt" | "dd" | "summary" | "figcaption" | "iframe" | "center" | "body" | "html")
}

fn is_dropped(element: &Element) -> bool {
    matches!(element.name.as_str(), "head" | "select" | "button" | "nav" | "audio" | "video" | "canvas" | "math")
        || element.has_class("headerlink")
        || element.has_class("viewcode-link")
        || element.has_class("screen-reader-text")
}

impl Converter<'_> {
    pub fn page(&self, element: &Element) -> String {
        self.blocks(element).join("\n\n")
    }

    pub fn resolve(&self, address: &str) -> Option<String> {
        let address = address.trim();
        if address.is_empty() {
            return None;
        }
        let full = match self.base {
            Some(base) => base.join(address).ok()?.to_string(),
            None => address.to_owned(),
        };
        Some(web::safe_link(&full)?.replace('(', "%28").replace(')', "%29").replace('\\', "%5C"))
    }

    pub fn blocks(&self, parent: &Element) -> Vec<String> {
        let mut out = vec![];
        let mut run = String::new();
        for child in &parent.children {
            match child {
                Node::Element(element) if is_dropped(element) => {}
                Node::Element(element) if is_block(&element.name) || (element.name == "img" && self.images) => {
                    push(&mut out, std::mem::take(&mut run));
                    self.block(element, &mut out);
                }
                // An inline element around blocks, such as a link around a picture.
                Node::Element(element) if element.find(&|e| is_block(&e.name) || (e.name == "img" && self.images)).is_some() => {
                    push(&mut out, std::mem::take(&mut run));
                    out.extend(self.blocks(element));
                }
                Node::Element(element) => self.inline_element(element, &mut run),
                Node::Text(text) => add_text(&mut run, text),
            }
        }
        push(&mut out, run);
        out
    }

    fn block(&self, element: &Element, out: &mut Vec<String>) {
        match element.name.as_str() {
            name @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
                let level = name[1..].parse().unwrap_or(3);
                let title = self.inline(element);
                if !title.is_empty() {
                    out.push(format!("{} {}", "#".repeat(level), title.replace("  \n", " ")));
                }
            }
            "pre" => {
                let code = element.text();
                if !code.trim().is_empty() {
                    out.push(code_block(&language(element), code.trim_matches('\n')));
                }
            }
            "ul" | "ol" => {
                let first = element.attribute("start").parse::<u32>().unwrap_or(1).min(100_000);
                let mut items = vec![];
                for (number, item) in (first..).zip(element.elements().filter(|e| !is_dropped(e))) {
                    let marker = if element.name == "ol" { format!("{number}. ") } else { "- ".into() };
                    let text = self.blocks(item).join("\n\n");
                    if !text.is_empty() {
                        items.push(format!("{marker}{}", indent(&text, marker.len())));
                    }
                }
                push(out, items.join("\n"));
                // Text directly in a list is a mistake that browsers still show.
                let mut stray = String::new();
                for child in &element.children {
                    if let Node::Text(text) = child {
                        add_text(&mut stray, text);
                    }
                }
                push(out, stray);
            }
            "blockquote" => {
                let text = self.page(element);
                if !text.is_empty() {
                    out.push(text.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n"));
                }
            }
            "hr" => out.push("---".into()),
            "table" => push(out, self.table(element)),
            "img" => push(out, self.image(element)),
            "iframe" => {
                if let Some(url) = self.resolve(element.attribute("src")) {
                    let title = ui::clean_line(element.attribute("title"), 200);
                    let title = if title.is_empty() { "Embedded content" } else { &title };
                    out.push(format!("[{}]({url})", escape(title, false)));
                }
            }
            "dt" => {
                let term = self.inline(element);
                if !term.is_empty() {
                    out.push(format!("**{term}**"));
                }
            }
            "p" if element.has_class("rubric") => {
                let title = self.inline(element);
                if !title.is_empty() {
                    out.push(format!("### {title}"));
                }
            }
            _ => out.extend(self.blocks(element)),
        }
    }

    fn image(&self, element: &Element) -> String {
        // Pages that load pictures late keep the address in another attribute.
        let source = ["data-src", "data-lazy-src", "src"].iter().find_map(|name| self.resolve(element.attribute(name)));
        let alt = escape(&ui::clean_line(element.attribute("alt"), 200), false);
        source.map_or(String::new(), |source| format!("![{alt}]({source})"))
    }

    fn table(&self, element: &Element) -> String {
        let mut rows: Vec<Vec<String>> = vec![];
        collect_rows(element, &mut |row| {
            let cells = row.elements().filter(|e| matches!(e.name.as_str(), "td" | "th"));
            rows.push(cells.map(|cell| self.cell(cell)).collect());
        });
        rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
        let width = rows.iter().map(Vec::len).max().unwrap_or(0).min(12);
        if width == 0 {
            return String::new();
        }
        let line = |row: &[String]| {
            let cells: Vec<&str> = (0..width).map(|i| row.get(i).map_or("", String::as_str)).collect();
            format!("| {} |", cells.join(" | "))
        };
        let has_head = element.find(&|e| e.name == "th").is_some();
        let (head, body) = if has_head { (rows[0].clone(), &rows[1..]) } else { (vec![], &rows[..]) };
        let mut lines = vec![line(&head), format!("|{}", " --- |".repeat(width))];
        lines.extend(body.iter().map(|row| line(row)));
        lines.join("\n")
    }

    /// Cells hold one line; code with a bar in it would otherwise split the cell.
    fn cell(&self, element: &Element) -> String {
        let mut out = String::new();
        for child in &element.children {
            match child {
                Node::Text(text) => add_text(&mut out, text),
                Node::Element(child) => {
                    if is_block(&child.name) {
                        add_text(&mut out, " ");
                    }
                    self.inline_element(child, &mut out);
                }
            }
        }
        let line = out.replace('\n', " ").split_whitespace().collect::<Vec<_>>().join(" ");
        line.replace("\\|", "|").replace('|', "\\|")
    }

    pub fn inline(&self, element: &Element) -> String {
        let mut out = String::new();
        self.inline_children(element, &mut out);
        out.trim().to_owned()
    }

    fn inline_children(&self, element: &Element, out: &mut String) {
        for child in &element.children {
            match child {
                Node::Text(text) => add_text(out, text),
                Node::Element(child) => self.inline_element(child, out),
            }
        }
    }

    fn inline_element(&self, element: &Element, out: &mut String) {
        if is_dropped(element) {
            return;
        }
        match element.name.as_str() {
            "br" => out.push_str("  \n"),
            "code" | "kbd" | "samp" | "tt" => out.push_str(&code_span(&element.line())),
            "strong" | "b" => self.wrapped(element, "**", out),
            "em" | "i" => self.wrapped(element, "*", out),
            "del" | "s" => self.wrapped(element, "~~", out),
            "a" => {
                let label = self.inline(element);
                match self.resolve(element.attribute("href")).filter(|_| !label.is_empty()) {
                    Some(url) => {
                        spaced(element, out);
                        out.push_str(&format!("[{label}]({url})"));
                    }
                    None => self.inline_children(element, out),
                }
            }
            "img" if self.images => out.push_str(&self.image(element)),
            "img" => add_text(out, element.attribute("alt")),
            _ => self.inline_children(element, out),
        }
    }

    fn wrapped(&self, element: &Element, mark: &str, out: &mut String) {
        let mut inner = String::new();
        self.inline_children(element, &mut inner);
        let text = inner.trim();
        if text.is_empty() || text.contains(mark) {
            out.push_str(&inner);
            return;
        }
        spaced(element, out);
        out.push_str(&format!("{mark}{text}{mark}"));
        if inner.ends_with(char::is_whitespace) {
            out.push(' ');
        }
    }
}

/// Keeps a space that was written inside the element, before its marker.
fn spaced(element: &Element, out: &mut String) {
    if element.text().starts_with(char::is_whitespace) {
        add_text(out, " ");
    }
}

fn push(out: &mut Vec<String>, text: String) {
    let text = text.trim();
    if !text.is_empty() {
        out.push(text.to_owned());
    }
}

/// Adds text the way a browser shows it: runs of white space become one space.
fn add_text(out: &mut String, text: &str) {
    let clean: String = text.chars().filter(|c| !matches!(c, '\u{200b}' | '\u{ad}' | '\u{feff}')).collect();
    let after_space = out.is_empty() || out.ends_with(char::is_whitespace);
    if clean.starts_with(char::is_whitespace) && !after_space {
        out.push(' ');
    }
    let words = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        return;
    }
    let first = out.is_empty() || out.ends_with('\n');
    out.push_str(&escape(&words, first));
    if clean.ends_with(char::is_whitespace) {
        out.push(' ');
    }
}

/// `first` is for text at the start of a line, where more marks have a meaning.
fn escape(text: &str, first: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = ' ';
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        let inside_word = before.is_alphanumeric() && rest.peek().is_some_and(|next| next.is_alphanumeric());
        let mark = match c {
            '\\' | '`' | '*' | '[' | ']' | '<' | '~' | '|' => true,
            '_' => !inside_word,
            '#' | '>' | '+' | '-' | '=' => first && out.is_empty(),
            _ => false,
        };
        if mark {
            out.push('\\');
        }
        out.push(c);
        before = c;
    }
    out
}

fn indent(text: &str, by: usize) -> String {
    let pad = " ".repeat(by);
    let mut lines = text.lines();
    let mut out = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(&pad);
            out.push_str(line);
        }
    }
    out
}

fn collect_rows(element: &Element, add: &mut dyn FnMut(&Element)) {
    for child in element.elements() {
        match child.name.as_str() {
            "tr" => add(child),
            "table" => {}
            _ => collect_rows(child, add),
        }
    }
}

/// The language a page marks its code with: `rel="CSS"` or `class="language-css"`.
fn language(pre: &Element) -> String {
    let code = pre.find(&|e| e.name == "code");
    let named = [Some(pre), code].into_iter().flatten().find_map(|element| {
        let class = element.attribute("class").split_whitespace().find_map(|c| c.strip_prefix("language-"));
        class.or(Some(element.attribute("rel"))).filter(|name| !name.is_empty())
    });
    let named = named.unwrap_or_default().to_ascii_lowercase();
    if named.len() <= 20 && named.chars().all(|c| c.is_ascii_alphanumeric()) {
        named
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn markdown(html: &str) -> String {
        let base = Url::parse("https://a.example/docs/page.html").unwrap();
        Converter { base: Some(&base), images: true }.page(&parse(html))
    }

    #[test]
    fn blocks_become_markdown() {
        assert_eq!(
            markdown("<h2>Title <a class=headerlink href='#x'>#</a></h2><p>One <b>two</b>\n three<p>Next<ul><li>a<li>b<ol><li>c</ol></ul>"),
            "## Title\n\nOne **two** three\n\nNext\n\n- a\n- b\n\n  1. c"
        );
        assert_eq!(markdown("<pre rel=\"CSS\"><code>a {\n  b: c;\n}</code></pre>"), "```css\na {\n  b: c;\n}\n```");
        assert_eq!(markdown("<blockquote><p>a</p><p>b</p></blockquote>"), "> a\n> \n> b");
        assert_eq!(
            markdown("<table><tr><th>K</th><th>V</th></tr><tr><td><p>a</p></td><td><code>x|y</code></td></tr></table>"),
            "| K | V |\n| --- | --- |\n| a | `x\\|y` |"
        );
    }

    #[test]
    fn links_and_pictures_are_resolved_and_checked() {
        assert_eq!(markdown("<a href='../x_(1)'>go</a>"), "[go](https://a.example/x_%281%29)");
        assert_eq!(markdown("<a href='javascript:alert(1)'>go</a>"), "go");
        assert_eq!(markdown("<p>a <a href='/b'><img src='/i.png' alt='Pic'></a></p>"), "a\n\n![Pic](https://a.example/i.png)");
        assert_eq!(markdown("<iframe src='https://v.example/1' title='Clip'></iframe>"), "[Clip](https://v.example/1)");
    }

    #[test]
    fn markup_inside_text_is_escaped_and_scripts_are_dropped() {
        let text = markdown("<script>if (1<2) alert('x')</script><style>p{}</style>![x](https://t.example/p) &lt;b&gt; *no*");
        assert!(text.starts_with("!\\[x\\](") && text.contains("\\<b>") && text.contains("\\*no\\*"), "{text}");
        assert!(!text.contains("alert"));
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        assert_eq!(markdown("<p>1.5 (or so) - a_b, _c_. Ок!</p><p># no title</p>"), "1.5 (or so) - a_b, \\_c\\_. Ок!\n\n\\# no title");
        assert_eq!(markdown("<form><p>Whole page</p></form>"), "Whole page");
    }

    #[test]
    fn broken_and_deep_input_is_survived() {
        for raw in ["", "<", "a < b", "<a href=\"x", "<p title=\"never>closed</p>text", "&#xffffffff; &bogus; &", "<!-- open", "<script>", "</>", "<a", "\u{e9}<\u{e9}>", "<a href=>x", "<p =x>y", "<td></table></p>"] {
            markdown(raw);
        }
        assert_eq!(markdown("a < b"), "a \\< b");
        assert!(markdown(&"<div>".repeat(50_000)).is_empty());
        assert!(markdown(&format!("{}Привет 🙂", "<ul><li>".repeat(5_000))).contains("Привет 🙂"));
        assert!(markdown(&"<b title=\"".repeat(50_000)).is_empty());
    }

    #[test]
    fn definition_lists_close_their_parts() {
        let root = parse("<dl><dt>a<dd>x<dl><dt>inner<dd>y</dl><dt>b<dd>z</dl>");
        let list = root.find(&|e| e.name == "dl").unwrap();
        assert_eq!(list.elements().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["dt", "dd", "dt", "dd"]);
        assert_eq!(list.elements().nth(3).unwrap().line(), "z");
    }
}
