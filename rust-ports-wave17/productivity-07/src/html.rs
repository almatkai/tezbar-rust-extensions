//! Web pages: reading them with their own encoding and turning parts of them into Markdown. Every
//! piece of text is escaped, so a page cannot add markup of its own.
use ego_tree::NodeRef;
use scraper::{node::{Element, Node}, ElementRef, Html, Selector};
use tezbar_port_kit::{ui, web};
use url::Url;

pub const LARGEST: usize = 8_000_000;
/// Deeper parts of a page are read as plain text, which bounds every recursive walk below.
const DEEPEST: usize = 100;

/// Older pages are not in UTF-8 and say so in the header or at their start.
pub fn decoded(body: &[u8], kind: &str) -> String {
    let start = String::from_utf8_lossy(body.get(..2048).unwrap_or(body)).to_ascii_lowercase();
    let label = [kind.to_ascii_lowercase(), start].into_iter().find_map(|text| {
        let rest = text.split_once("charset=")?.1.trim_start_matches(['"', '\'', ' ']);
        rest.split(['"', '\'', ';', ' ', '>', '/']).next().filter(|label| !label.is_empty()).map(str::to_owned)
    });
    let encoding = label.and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes())).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}

/// A selector written in this crate, or by the user: then it may be wrong.
pub fn selector(css: &str) -> Option<Selector> {
    Selector::parse(css).ok()
}

pub fn all<'a>(root: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    selector(css).map(|css| root.select(&css).collect()).unwrap_or_default()
}

pub fn first<'a>(root: ElementRef<'a>, css: &str) -> Option<ElementRef<'a>> {
    root.select(&selector(css)?).next()
}

pub fn page(html: &str) -> Html {
    let mut end = html.len().min(LARGEST);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    Html::parse_document(html.get(..end).unwrap_or_default())
}

/// All text inside, on one line.
pub fn line(node: NodeRef<Node>) -> String {
    let mut words = vec![];
    for part in node.descendants() {
        if let Node::Text(text) = part.value() {
            words.push(text.to_string());
        }
    }
    words.concat().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Finds the address of a picture element.
pub type Pictures<'a> = &'a (dyn Fn(ElementRef) -> Option<String> + Send + Sync);

pub struct Converter<'a> {
    pub base: Option<&'a Url>,
    pub pictures: Pictures<'a>,
}

type Part<'a> = NodeRef<'a, Node>;

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address" | "article" | "aside" | "blockquote" | "body" | "center" | "dd" | "details" | "div" | "dl" | "dt" | "fieldset" | "figcaption" | "figure" | "footer" | "form"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hr" | "html" | "li" | "main" | "nav" | "ol" | "p" | "pre" | "section" | "summary" | "table" | "ul"
    )
}

/// Blocks and pictures get a paragraph of their own.
fn stands_alone(part: Part) -> bool {
    part.value().as_element().is_some_and(|element| is_block(element.name()) || element.name() == "img")
}

fn is_dropped(element: &Element) -> bool {
    matches!(
        element.name(),
        "head" | "script" | "style" | "template" | "noscript" | "svg" | "math" | "select" | "button" | "textarea" | "input" | "audio" | "video" | "canvas" | "iframe" | "object" | "embed"
    )
}

impl Converter<'_> {
    pub fn page(&self, root: Part) -> String {
        let mut out = vec![];
        // A quote or a list keeps its own form when it is the root.
        if stands_alone(root) {
            self.block(root, 0, &mut out);
        } else {
            out = self.blocks(root, 0);
        }
        out.join("\n\n")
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

    pub fn blocks(&self, parent: Part, depth: usize) -> Vec<String> {
        let mut out = vec![];
        if depth > DEEPEST {
            push(&mut out, escape(&line(parent), true));
            return out;
        }
        let mut run = String::new();
        for child in parent.children() {
            match child.value() {
                Node::Text(text) => add_text(&mut run, text),
                Node::Element(element) if is_dropped(element) => {}
                Node::Element(_) if stands_alone(child) => {
                    push(&mut out, std::mem::take(&mut run));
                    self.block(child, depth + 1, &mut out);
                }
                // An inline element around blocks, such as a link around a picture.
                Node::Element(_) if child.descendants().any(stands_alone) => {
                    push(&mut out, std::mem::take(&mut run));
                    out.extend(self.blocks(child, depth + 1));
                }
                Node::Element(_) => self.inline_part(child, depth + 1, &mut run),
                _ => {}
            }
        }
        push(&mut out, run);
        out
    }

    fn block(&self, part: Part, depth: usize, out: &mut Vec<String>) {
        let Some(element) = part.value().as_element() else { return };
        match element.name() {
            name @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
                let level = name.trim_start_matches('h').parse().unwrap_or(3);
                let title = self.inline(part);
                if title.is_empty() {
                    out.extend(self.pictures_in(part));
                } else {
                    out.push(format!("{} {}", "#".repeat(level), title.replace("  \n", " ")));
                }
            }
            "pre" => {
                let code = code(part);
                if !code.trim().is_empty() {
                    out.push(fenced(&language(part), code.trim_matches('\n')));
                }
            }
            "ul" | "ol" => {
                let first = element.attr("start").and_then(|start| start.parse::<u32>().ok()).unwrap_or(1).min(100_000);
                let mut items = vec![];
                let children = part.children().filter(|child| child.value().as_element().is_some_and(|child| !is_dropped(child)));
                for (number, item) in (first..).zip(children) {
                    let marker = if element.name() == "ol" { format!("{number}. ") } else { "- ".into() };
                    let text = self.blocks(item, depth + 1).join("\n\n");
                    if !text.is_empty() {
                        items.push(format!("{marker}{}", indent(&text, marker.len())));
                    }
                }
                push(out, items.join("\n"));
            }
            "blockquote" => {
                let text = self.blocks(part, depth + 1).join("\n\n");
                if !text.is_empty() {
                    out.push(text.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n"));
                }
            }
            "hr" => out.push("---".into()),
            "table" => self.table(part, depth, out),
            "img" => push(out, self.picture(part)),
            "dt" => {
                let term = self.inline(part);
                if !term.is_empty() {
                    out.push(format!("**{term}**"));
                }
            }
            _ => out.extend(self.blocks(part, depth + 1)),
        }
    }

    fn pictures_in(&self, part: Part) -> Vec<String> {
        let found = part.descendants().filter(|part| part.value().as_element().is_some_and(|element| element.name() == "img"));
        found.map(|part| self.picture(part)).filter(|picture| !picture.is_empty()).collect()
    }

    fn picture(&self, part: Part) -> String {
        let Some(element) = ElementRef::wrap(part) else { return String::new() };
        let source = (self.pictures)(element).and_then(|source| self.resolve(&source));
        let alt = escape(&ui::clean_line(element.attr("alt").unwrap_or_default(), 200), false);
        source.map_or(String::new(), |source| format!("![{alt}]({source})"))
    }

    fn table(&self, part: Part, depth: usize, out: &mut Vec<String>) {
        let named = |part: &Part, names: &[&str]| part.value().as_element().is_some_and(|element| names.contains(&element.name()));
        if part.descendants().skip(1).any(|part| named(&part, &["table"])) {
            // Tables inside tables are for layout: their content is what counts.
            let cells = part.descendants().filter(|part| named(part, &["td", "th"]) && !part.ancestors().skip(1).take_while(|up| !named(up, &["table"])).any(|up| named(&up, &["td", "th"])));
            let outer = cells.filter(|cell| cell.ancestors().find(|up| named(up, &["table"])).is_some_and(|table| table.id() == part.id()));
            for cell in outer {
                out.extend(self.blocks(cell, depth + 1));
            }
            return;
        }
        let mut rows: Vec<Vec<String>> = vec![];
        for row in part.descendants().filter(|part| named(part, &["tr"])) {
            rows.push(row.children().filter(|cell| named(cell, &["td", "th"])).map(|cell| self.cell(cell)).collect());
        }
        rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
        let width = rows.iter().map(Vec::len).max().unwrap_or(0).min(12);
        out.extend(self.pictures_in(part));
        if width <= 1 {
            out.extend(rows.into_iter().flatten().map(|cell| cell.replace("\\|", "|")));
            return;
        }
        let line = |row: &[String]| {
            let cells: Vec<&str> = (0..width).map(|i| row.get(i).map_or("", String::as_str)).collect();
            format!("| {} |", cells.join(" | "))
        };
        let head = if part.descendants().any(|part| named(&part, &["th"])) { rows.remove(0) } else { vec![] };
        let mut lines = vec![line(&head), format!("|{}", " --- |".repeat(width))];
        lines.extend(rows.iter().map(|row| line(row)));
        out.push(lines.join("\n"));
    }

    /// Cells hold one line; a bar in it would otherwise split the cell.
    fn cell(&self, part: Part) -> String {
        let line = self.inline(part).split_whitespace().collect::<Vec<_>>().join(" ");
        line.replace("\\|", "|").replace('|', "\\|")
    }

    /// The text of an element with its emphasis and links, without paragraphs and pictures.
    pub fn inline(&self, part: Part) -> String {
        let mut out = String::new();
        self.inline_children(part, 0, &mut out);
        out.trim().to_owned()
    }

    fn inline_children(&self, part: Part, depth: usize, out: &mut String) {
        for child in part.children() {
            match child.value() {
                Node::Text(text) => add_text(out, text),
                Node::Element(_) => self.inline_part(child, depth + 1, out),
                _ => {}
            }
        }
    }

    fn inline_part(&self, part: Part, depth: usize, out: &mut String) {
        let Some(element) = part.value().as_element().filter(|element| !is_dropped(element)) else { return };
        if depth > DEEPEST {
            return add_text(out, &line(part));
        }
        match element.name() {
            "br" => out.push_str("  \n"),
            "code" | "kbd" | "samp" | "tt" => out.push_str(&code_span(&line(part))),
            "strong" | "b" => self.wrapped(part, "**", depth, out),
            "em" | "i" => self.wrapped(part, "*", depth, out),
            "del" | "s" => self.wrapped(part, "~~", depth, out),
            "a" => {
                let label = self.inline(part).replace("  \n", " ");
                match element.attr("href").filter(|href| !href.starts_with('#')).and_then(|href| self.resolve(href)).filter(|_| !label.is_empty()) {
                    Some(url) => {
                        spaced(part, out);
                        out.push_str(&format!("[{label}]({url})"));
                    }
                    None => self.inline_children(part, depth, out),
                }
            }
            "img" => {}
            name if is_block(name) => {
                add_text(out, " ");
                self.inline_children(part, depth, out);
                add_text(out, " ");
            }
            _ => self.inline_children(part, depth, out),
        }
    }

    fn wrapped(&self, part: Part, mark: &str, depth: usize, out: &mut String) {
        let mut inner = String::new();
        self.inline_children(part, depth, &mut inner);
        let text = inner.trim();
        if text.is_empty() || text.contains(mark) || text.contains('\n') {
            out.push_str(&inner);
            return;
        }
        spaced(part, out);
        out.push_str(&format!("{mark}{text}{mark}"));
        if inner.ends_with(char::is_whitespace) {
            out.push(' ');
        }
    }
}

/// Keeps a space that was written inside the element, before its marker.
fn spaced(part: Part, out: &mut String) {
    let start = part.descendants().find_map(|part| part.value().as_text());
    if start.is_some_and(|text| text.starts_with(char::is_whitespace)) {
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
    let clean: String = text.chars().filter(|c| !matches!(c, '\u{200b}' | '\u{ad}' | '\u{feff}') && (!c.is_control() || c.is_whitespace())).collect();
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

/// Escapes only what would change the meaning. `first` is for text at the start of a line, where
/// more marks have one.
pub fn escape(text: &str, first: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = ' ';
    let mut rest = text.chars().peekable();
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let numbered = first && digits > 0 && text.get(digits..).is_some_and(|rest| rest.starts_with(['.', ')']) && !rest.get(1..2).is_some_and(|next| next != " "));
    let mut index = 0;
    while let Some(c) = rest.next() {
        let next = rest.peek().copied();
        let inside_word = before.is_alphanumeric() && next.is_some_and(char::is_alphanumeric);
        let mark = match c {
            '\\' | '`' | '*' | '[' | ']' | '<' | '~' | '|' => true,
            '_' => !inside_word,
            '&' => next.is_some_and(|next| next.is_ascii_alphabetic() || next == '#'),
            '#' | '>' | '+' | '-' | '=' => first && index == 0,
            '.' | ')' => numbered && index == digits,
            _ => false,
        };
        if mark {
            out.push('\\');
        }
        out.push(c);
        before = c;
        index += 1;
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

/// Text as it stands, for code.
fn code(part: Part) -> String {
    let mut out = String::new();
    for part in part.descendants() {
        match part.value() {
            Node::Text(text) => out.push_str(text),
            Node::Element(element) if element.name() == "br" => out.push('\n'),
            _ => {}
        }
    }
    out
}

/// The longest run of backticks inside, so the fence can be longer.
fn ticks(code: &str) -> usize {
    code.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

fn fenced(language: &str, code: &str) -> String {
    let fence = "`".repeat((ticks(code) + 1).max(3));
    format!("{fence}{language}\n{code}\n{fence}")
}

fn code_span(code: &str) -> String {
    if code.is_empty() {
        return String::new();
    }
    let fence = "`".repeat(ticks(code) + 1);
    let pad = if code.starts_with('`') || code.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{code}{pad}{fence}")
}

/// The language a page marks its code with: `class="language-css"`.
fn language(pre: Part) -> String {
    let classes = pre.descendants().filter_map(|part| part.value().as_element()?.attr("class"));
    let named = classes.flat_map(str::split_whitespace).find_map(|class| class.strip_prefix("language-").or_else(|| class.strip_prefix("lang-")));
    named.filter(|name| name.len() <= 20 && name.bytes().all(|b| b.is_ascii_alphanumeric())).unwrap_or_default().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn markdown(html: &str) -> String {
        let base = Url::parse("https://a.example/docs/page.html").unwrap();
        let pictures = |element: ElementRef| element.attr("src").map(str::to_owned);
        Converter { base: Some(&base), pictures: &pictures }.page(page(html).tree.root())
    }

    #[test]
    fn blocks_become_markdown() {
        assert_eq!(
            markdown("<h2>Title</h2><p>One <b>two</b>\n three<p>Next<ul><li>a<li>b<ol><li>c</ol></ul>"),
            "## Title\n\nOne **two** three\n\nNext\n\n- a\n- b\n\n  1. c"
        );
        assert_eq!(markdown("<pre><code class='language-CSS'>a {\n  b: `c`;\n}</code></pre>"), "```css\na {\n  b: `c`;\n}\n```");
        assert_eq!(markdown("<blockquote><p>a</p><p>b</p></blockquote>"), "> a\n> \n> b");
        assert_eq!(
            markdown("<table><tr><th>K</th><th>V</th></tr><tr><td><p>a</p></td><td>x|y</td></tr></table>"),
            "| K | V |\n| --- | --- |\n| a | x\\|y |"
        );
        assert_eq!(markdown("<table><tr><td><table><tr><td><p>In</p></td></tr></table></td><td>Out</td></tr></table>"), "In\n\nOut");
        assert_eq!(markdown("<p>Say <code>a`b</code> <em> now </em>go"), "Say ``a`b`` *now* go");
    }

    #[test]
    fn links_and_pictures_are_resolved_and_checked() {
        assert_eq!(markdown("<a href='../x_(1)'>go</a>"), "[go](https://a.example/x_%281%29)");
        assert_eq!(markdown("<a href='javascript:alert(1)'>go</a> <a href='#x'>up</a>"), "go up");
        assert_eq!(markdown("<p>a <a href='/b'><img src='/i.png' alt='Pic]'></a></p>"), "a\n\n![Pic\\]](https://a.example/i.png)");
        assert_eq!(markdown("<h1><img src='/i.png'></h1>"), "![](https://a.example/i.png)");
    }

    #[test]
    fn markup_inside_text_is_escaped_and_scripts_are_dropped() {
        let text = markdown("<script>if (1<2) alert('x')</script><style>p{}</style>![x](https://t.example/p) &lt;b&gt; *no* &amp;lt;");
        assert!(text.starts_with("!\\[x\\](") && text.contains("\\<b>") && text.contains("\\*no\\*") && text.ends_with("\\&lt;"), "{text}");
        assert!(!text.contains("alert"));
        assert_eq!(markdown("<p>1.5 (or so) - a_b, _c_. Ок!</p><p># no title</p><p>2. no list</p>"), "1.5 (or so) - a_b, \\_c\\_. Ок!\n\n\\# no title\n\n2\\. no list");
    }

    #[test]
    fn broken_and_deep_input_is_survived() {
        for raw in ["", "<", "a < b", "<a href=\"x", "&#xffffffff; &bogus; &", "<!-- open", "<script>", "</>", "\u{e9}<\u{e9}>", "<td></table></p>"] {
            markdown(raw);
        }
        assert!(markdown(&"<div>".repeat(3_000)).is_empty());
        assert!(markdown(&format!("{}Привет 🙂", "<ul><li>".repeat(1_000))).contains("Привет 🙂"));
        assert!(markdown(&format!("{}Привет", "<b><i>".repeat(1_000))).contains("Привет"));
    }

    #[test]
    fn older_encodings_are_read() {
        let cyrillic = [0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2];
        assert_eq!(decoded(&cyrillic, "text/html; charset=windows-1251"), "Привет");
        assert!(decoded(&[b"<meta charset=\"windows-1251\">".as_slice(), &cyrillic].concat(), "text/html").ends_with("Привет"));
        assert_eq!(decoded("Привет".as_bytes(), "text/html; charset=nonsense"), "Привет");
    }
}
