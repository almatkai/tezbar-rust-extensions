//! Reads the HTML that Word, Google Docs, mail programs and browsers put on the clipboard.
use super::tree::{nested, Item, Loose, Node};
use ego_tree::NodeRef;
use regex::Regex;
use std::sync::LazyLock;

/// Elements further down are read as plain text, so that no walk runs out of stack.
const DEEPEST: usize = 150;
const BLOCKS: [&str; 43] = [
    "address", "article", "aside", "blockquote", "body", "caption", "center", "dd", "details", "dialog", "div", "dl", "dt", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6",
    "header", "hr", "li", "main", "nav", "ol", "p", "pre", "section", "summary", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "ul", "html",
];
const UNSEEN: [&str; 14] = ["script", "style", "head", "title", "template", "noscript", "meta", "link", "svg", "iframe", "object", "select", "textarea", "xml"];
const MONOSPACE: [&str; 12] = ["courier", "courier new", "consolas", "lucida console", "menlo", "monaco", "source code pro", "fira code", "inconsolata", "sf mono", "sfmono-regular", "cascadia code"];

macro_rules! pattern {
    ($text:literal) => {{
        static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a valid pattern"));
        &*PATTERN
    }};
}

#[derive(Clone)]
enum Dom {
    Text(String),
    Element(Element),
}

#[derive(Clone)]
struct Element {
    tag: String,
    attributes: Vec<(String, String)>,
    children: Vec<Dom>,
}

fn dom(node: NodeRef<scraper::Node>, depth: usize) -> Option<Dom> {
    match node.value() {
        scraper::Node::Text(text) => Some(Dom::Text(text.to_string())),
        scraper::Node::Element(element) => {
            let tag = element.name().to_owned();
            if UNSEEN.contains(&tag.as_str()) {
                return None;
            }
            if depth > DEEPEST {
                return Some(Dom::Text(node.descendants().filter_map(|node| node.value().as_text().map(|text| text.to_string())).collect()));
            }
            let attributes = element.attrs().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
            Some(Dom::Element(Element { tag, attributes, children: node.children().filter_map(|child| dom(child, depth + 1)).collect() }))
        }
        _ => None,
    }
}

impl Element {
    fn attribute(&self, name: &str) -> &str {
        self.attributes.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value)
    }

    /// A property from the style of the element itself, in lower case.
    fn css(&self, name: &str) -> Option<String> {
        let value = self.attribute("style").split(';').filter_map(|rule| rule.split_once(':')).rfind(|(known, _)| known.trim().eq_ignore_ascii_case(name))?.1;
        let value = value.to_lowercase().replace("!important", "").trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|child| if let Dom::Element(element) = child { Some(element) } else { None })
    }

    /// Whether an element inside fits.
    fn holds(&self, fits: &dyn Fn(&Element) -> bool) -> bool {
        self.elements().any(|child| fits(child) || child.holds(fits))
    }

    fn holds_tag(&self, tags: &[&str]) -> bool {
        self.holds(&|element| tags.contains(&element.tag.as_str()))
    }

    fn is_block(&self) -> bool {
        // A link around blocks stays a link. Every other inline element around blocks only wraps them.
        BLOCKS.contains(&self.tag.as_str()) || (self.tag != "a" && self.holds_tag(&BLOCKS))
    }

    fn text(&self) -> String {
        let part = |child: &Dom| match child {
            Dom::Text(text) => text.clone(),
            Dom::Element(element) => element.text(),
        };
        self.children.iter().map(part).collect()
    }

    fn is_blank(&self) -> bool {
        self.children.iter().all(|child| match child {
            Dom::Text(text) => text.trim().is_empty(),
            Dom::Element(element) => element.is_blank(),
        })
    }

    /// Whether the font of the element is one for code, if it names a font.
    fn monospace(&self) -> Option<bool> {
        let fonts = self.css("font-family").or_else(|| Some(self.attribute("face").to_lowercase()).filter(|face| self.tag == "font" && !face.is_empty()))?;
        let is_one = |font: &str| {
            let font = font.trim().trim_matches(['"', '\'']).trim();
            MONOSPACE.contains(&font) || font.ends_with("monospace") || font.ends_with(" mono")
        };
        Some(fonts.split(',').any(is_one))
    }

    /// Whether every word in it is set in a font for code.
    fn all_code(&self, inherited: bool) -> bool {
        let here = self.monospace().unwrap_or(inherited);
        self.children.iter().all(|child| match child {
            Dom::Text(text) => here || text.trim().is_empty(),
            Dom::Element(element) => !["pre", "code", "img", "table", "ul", "ol"].contains(&element.tag.as_str()) && element.all_code(here),
        })
    }

    /// The lines of a code block. In a `pre` the text has its own line breaks.
    fn code(&self, own_breaks: bool, out: &mut String) {
        for child in &self.children {
            match child {
                Dom::Text(text) => {
                    let text = text.replace('\u{a0}', " ").replace("\r\n", "\n");
                    if own_breaks {
                        out.push_str(&text);
                    } else {
                        let text = if out.is_empty() || out.ends_with('\n') { text.trim_start_matches(['\n', '\r']) } else { &text };
                        out.push_str(&pattern!(r"[\r\n]+").replace_all(text, " "));
                    }
                }
                Dom::Element(element) if element.tag == "br" => out.push('\n'),
                Dom::Element(element) => {
                    element.code(own_breaks, out);
                    if BLOCKS.contains(&element.tag.as_str()) && !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
        }
    }

    fn code_text(&self) -> String {
        let mut out = String::new();
        self.code(self.tag == "pre", &mut out);
        out
    }

    /// The rows that belong to this table and not to one inside it, and whether they are in its head.
    fn rows(&self) -> Vec<(bool, &Element)> {
        let mut rows = vec![];
        for part in self.elements() {
            match part.tag.as_str() {
                "tr" => rows.push((false, part)),
                "thead" | "tbody" | "tfoot" => rows.extend(part.elements().filter(|row| row.tag == "tr").map(|row| (part.tag == "thead", row))),
                _ => {}
            }
        }
        rows
    }

    fn cells(&self) -> Vec<&Element> {
        self.elements().filter(|cell| matches!(cell.tag.as_str(), "td" | "th")).collect()
    }

    /// Mails and web pages use tables to place things. Those are no data.
    fn only_places(&self) -> bool {
        const INNER: [&str; 9] = ["table", "div", "p", "h1", "h2", "h3", "h4", "h5", "h6"];
        let rows = self.rows();
        let role = |element: &Element| element.attribute("role") == "presentation";
        let zero = |name: &str| self.attribute(name) == "0";
        let single = rows.len() == 1;
        role(self)
            || rows.iter().any(|(_, row)| role(row))
            || (zero("border") && self.holds_tag(&["table"]))
            || self.holds(&|element| element.tag == "th" && element.holds_tag(&INNER[..2]))
            || (single && rows[0].1.cells().len() == 1 && rows[0].1.cells()[0].holds_tag(&INNER))
            || (single && zero("border") && zero("cellpadding") && zero("cellspacing") && !self.holds_tag(&["th", "thead"]))
    }

    /// The level of a paragraph that is a heading for Word, or looks like one.
    fn heading_level(&self) -> Option<usize> {
        let level = |text: &str| pattern!(r"(?i)heading\s*([1-6])|outline[\s-]*level\s*:?\s*([1-6])").captures(text).and_then(|found| found.get(1).or(found.get(2))?.as_str().parse().ok());
        if self.attribute("role").eq_ignore_ascii_case("heading") {
            if let Ok(level) = self.attribute("aria-level").trim().parse::<usize>() {
                return Some(level.clamp(1, 6));
            }
        }
        let named = self.attributes.iter().filter(|(name, _)| name.starts_with("data-") || name == "class" || name == "style").find_map(|(_, value)| level(value));
        if named.is_some() {
            return named;
        }
        let size = self.css("font-size").and_then(|size| {
            let number: f64 = size.trim_end_matches(char::is_alphabetic).trim().parse().ok()?;
            Some(if size.ends_with("pt") { number * 96.0 / 72.0 } else if size.ends_with("em") { number * 16.0 } else { number })
        })?;
        if !self.css("font-weight").is_some_and(|weight| is_bold(&weight)) || self.text().split_whitespace().count() > 12 {
            return None;
        }
        [34.0, 28.0, 24.0, 20.0, 18.0, 16.0].iter().position(|least| size >= *least).map(|index| index + 1)
    }
}

fn is_bold(weight: &str) -> bool {
    weight.starts_with("bold") || weight.parse::<u32>().is_ok_and(|weight| weight >= 600)
}

/// A piece of a line and how it looks.
#[derive(Clone, PartialEq)]
struct Run {
    look: Look,
    what: What,
}

#[derive(Clone, PartialEq, Default)]
struct Look {
    link: Option<String>,
    strong: bool,
    emphasis: bool,
    deleted: bool,
}

#[derive(Clone, PartialEq)]
enum What {
    Text(String),
    Code(String),
    Image(String, String),
    Break,
}

/// Collects the pieces of one line of text.
fn collect(children: &[Dom], look: &Look, runs: &mut Vec<Run>) {
    for child in children {
        let element = match child {
            Dom::Text(text) => {
                runs.push(Run { look: look.clone(), what: What::Text(text.clone()) });
                continue;
            }
            Dom::Element(element) => element,
        };
        let mut push = |what| runs.push(Run { look: look.clone(), what });
        let tag = element.tag.as_str();
        match tag {
            "br" => push(What::Break),
            "img" => {
                let words = |name: &str| element.attribute(name).split_whitespace().collect::<Vec<_>>().join(" ");
                let source = element.attribute("src").trim().to_owned();
                if !source.is_empty() {
                    push(What::Image(source, words("alt")));
                }
            }
            _ => {
                let marked = matches!(tag, "code" | "tt" | "kbd" | "samp") || (matches!(tag, "span" | "font") && element.monospace() == Some(true));
                if marked && !element.is_blank() && !element.holds(&|inner| matches!(inner.tag.as_str(), "a" | "img" | "br") || BLOCKS.contains(&inner.tag.as_str())) {
                    push(What::Code(element.text()));
                    continue;
                }
                let block = BLOCKS.contains(&tag);
                if block {
                    push(What::Text(" ".into()));
                }
                collect(&element.children, &look_of(element, look), runs);
                if block {
                    runs.push(Run { look: look.clone(), what: What::Text(" ".into()) });
                }
            }
        }
    }
}

fn look_of(element: &Element, outer: &Look) -> Look {
    let tag = element.tag.as_str();
    let mut look = outer.clone();
    look.strong = element.css("font-weight").map_or(matches!(tag, "b" | "strong") || outer.strong, |weight| is_bold(&weight));
    look.emphasis = element.css("font-style").map_or(matches!(tag, "i" | "em" | "cite" | "var") || outer.emphasis, |style| style.starts_with("italic") || style.starts_with("oblique"));
    let line = element.css("text-decoration").or_else(|| element.css("text-decoration-line"));
    look.deleted |= matches!(tag, "del" | "s" | "strike") || line.is_some_and(|line| line.contains("line-through"));
    let target = element.attribute("href").trim();
    if tag == "a" && !target.is_empty() && !target.to_ascii_lowercase().starts_with("javascript:") {
        look.link = Some(target.to_owned());
    }
    look
}

/// Shows white space the way a browser does, and takes it out of the marks.
fn tidy(runs: Vec<Run>) -> Vec<Run> {
    let mut out: Vec<Run> = vec![];
    let mut space = false;
    let mut start = true;
    for Run { look, what } in runs {
        let text = match &what {
            What::Text(text) | What::Code(text) => text,
            What::Break => {
                space = false;
                start = true;
                out.push(Run { look: Look::default(), what });
                continue;
            }
            What::Image(..) => "x",
        };
        let words: Vec<&str> = text.split_whitespace().collect();
        if words.is_empty() {
            space |= !text.is_empty();
            continue;
        }
        if (space || text.starts_with(char::is_whitespace)) && !start {
            // A space looks like what is on both of its sides.
            let before = out.last().map(|run| run.look.clone()).unwrap_or_default();
            let shared = Look {
                link: before.link.filter(|link| look.link.as_ref() == Some(link)),
                strong: before.strong && look.strong,
                emphasis: before.emphasis && look.emphasis,
                deleted: before.deleted && look.deleted,
            };
            out.push(Run { look: shared, what: What::Text(" ".into()) });
        }
        space = text.ends_with(char::is_whitespace);
        start = false;
        let what = match what {
            What::Text(_) => What::Text(words.join(" ")),
            What::Code(_) => What::Code(words.join(" ")),
            what => what,
        };
        out.push(Run { look, what });
    }
    while matches!(out.last(), Some(Run { what: What::Break, .. })) {
        out.pop();
    }
    let first = out.iter().position(|run| run.what != What::Break).unwrap_or(out.len());
    out.split_off(first)
}

/// Makes marks around neighbours that look the same.
fn build(runs: &[Run], level: usize) -> Vec<Node> {
    let mut nodes: Vec<Node> = vec![];
    if level == 4 {
        for run in runs {
            match (nodes.last_mut(), &run.what) {
                (Some(Node::Text(before)), What::Text(text)) => before.push_str(text),
                (Some(Node::Code(before)), What::Code(text)) => before.push_str(text),
                (_, What::Text(text)) => nodes.push(Node::text(text)),
                (_, What::Code(text)) => nodes.push(Node::Code(text.clone())),
                (_, What::Image(url, alt)) => nodes.push(Node::Image { url: url.clone(), alt: alt.clone() }),
                (_, What::Break) => nodes.push(Node::Break),
            }
        }
        return nodes;
    }
    let same = |a: &Run, b: &Run| match level {
        0 => a.look.link == b.look.link,
        1 => a.look.strong == b.look.strong,
        2 => a.look.emphasis == b.look.emphasis,
        _ => a.look.deleted == b.look.deleted,
    };
    for group in runs.chunk_by(same) {
        let (look, inner) = (&group[0].look, build(group, level + 1));
        match (level, &look.link) {
            (0, Some(link)) => nodes.push(Node::Link(link.clone(), inner)),
            (1, _) if look.strong => nodes.push(Node::Strong(inner)),
            (2, _) if look.emphasis => nodes.push(Node::Emphasis(inner)),
            (3, _) if look.deleted => nodes.push(Node::Deleted(inner)),
            _ => nodes.extend(inner),
        }
    }
    nodes
}

/// A line that stands out as a whole, such as a heading: bold everywhere says nothing.
fn unbold(runs: &mut [Run]) -> bool {
    let all = runs.iter().all(|run| run.look.strong || run.what == What::Break);
    if all {
        runs.iter_mut().for_each(|run| run.look.strong = false);
    }
    all
}

fn line(children: &[Dom]) -> Vec<Run> {
    let mut runs = vec![];
    collect(children, &Look::default(), &mut runs);
    tidy(runs)
}

/// Collects blocks. What belongs together can be spread over neighbours: pieces of a line, items of
/// a list, lines of code.
#[derive(Default)]
struct Reader {
    docs: bool,
    out: Vec<Node>,
    runs: Vec<Run>,
    items: Vec<Loose>,
    code: Vec<String>,
}

impl Reader {
    fn read(children: &[Dom], docs: bool) -> Vec<Node> {
        let mut reader = Self { docs, ..Self::default() };
        for child in children {
            match child {
                Dom::Text(text) if text.trim().is_empty() && reader.runs.is_empty() => {}
                // Google Docs writes an empty line of code like this.
                Dom::Element(element) if element.tag == "br" && !reader.code.is_empty() => reader.code.push(String::new()),
                Dom::Element(element) if element.is_block() => {
                    reader.end_line();
                    reader.block(element);
                }
                inline => {
                    reader.end_items();
                    reader.end_code();
                    collect(std::slice::from_ref(inline), &Look::default(), &mut reader.runs);
                }
            }
        }
        reader.end_line();
        reader.end_items();
        reader.end_code();
        reader.out
    }

    fn end_line(&mut self) {
        let runs = tidy(std::mem::take(&mut self.runs));
        if !runs.is_empty() {
            self.out.push(Node::Paragraph(build(&runs, 0)));
        }
    }

    fn end_items(&mut self) {
        self.out.extend(nested(std::mem::take(&mut self.items)));
    }

    fn end_code(&mut self) {
        let lines = std::mem::take(&mut self.code);
        let text = lines.join("\n").trim_matches('\n').trim_end().to_owned();
        if text.is_empty() {
            return;
        }
        // One line of code in a Google document is most likely a word in passing.
        let node = if self.docs && !text.contains('\n') { Node::Paragraph(vec![Node::Code(text.trim().to_owned())]) } else { Node::Block { language: String::new(), text } };
        self.out.push(node);
    }

    fn block(&mut self, element: &Element) {
        let tag = element.tag.as_str();
        if tag == "p" || tag == "div" {
            if let Some(item) = word_item(element, self.docs) {
                self.end_code();
                self.items.push(item);
                return;
            }
            if element.attribute("class").split_whitespace().any(|class| class == "ListContainerWrapper") {
                self.end_code();
                self.items.extend(online_items(element, self.docs));
                return;
            }
            let blank = element.is_blank() && !element.holds_tag(&["img", "hr"]);
            if (blank && !self.code.is_empty()) || (!blank && element.all_code(false)) {
                self.end_items();
                self.code.push(element.code_text().trim_end_matches('\n').to_owned());
                return;
            }
        }
        self.end_items();
        self.end_code();
        let level = match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => tag[1..].parse().ok(),
            "p" => element.heading_level(),
            _ => None,
        };
        if let Some(level) = level {
            let mut runs = line(&element.children);
            unbold(&mut runs);
            if !runs.is_empty() {
                self.out.push(Node::Heading(level, build(&runs, 0)));
            }
            return;
        }
        match tag {
            "hr" => self.out.push(Node::Rule),
            "pre" => {
                let class = |element: &Element| element.attribute("class").split_whitespace().find_map(|class| class.strip_prefix("language-").or(class.strip_prefix("lang-")).map(str::to_owned));
                let language = class(element).or_else(|| element.elements().find_map(class)).unwrap_or_default();
                let text = element.code_text();
                let text = text.strip_prefix('\n').unwrap_or(&text).trim_end().to_owned();
                if !text.is_empty() {
                    self.out.push(Node::Block { language, text });
                }
            }
            "blockquote" => {
                let inner = Self::read(&element.children, self.docs);
                if !inner.is_empty() {
                    self.out.push(Node::Quote(inner));
                }
            }
            "ul" | "ol" => self.out.extend(list(element, self.docs)),
            "table" if !element.only_places() => self.out.extend(table(element, self.docs)),
            _ => self.out.extend(Self::read(&element.children, self.docs)),
        }
    }
}

fn list(element: &Element, docs: bool) -> Option<Node> {
    let mut items: Vec<Item> = vec![];
    for child in &element.children {
        if let Dom::Element(child) = child {
            if child.tag == "li" {
                items.push(item(child, docs));
                continue;
            }
        }
        // Some programs put an inner list beside its item, not into it.
        let inner = Reader::read(std::slice::from_ref(child), docs);
        match items.last_mut() {
            Some(last) => last.blocks.extend(inner),
            None if inner.is_empty() => {}
            None => items.push(Item { blocks: inner, ..Item::default() }),
        }
    }
    let start = (element.tag == "ol").then(|| element.attribute("start").trim().parse().unwrap_or(1));
    (!items.is_empty()).then_some(Node::List { start, tight: true, items })
}

fn item(element: &Element, docs: bool) -> Item {
    let checkbox = |inner: &Element| inner.tag == "input" && inner.attribute("type").eq_ignore_ascii_case("checkbox");
    let is_checked = |inner: &Element| checkbox(inner) && inner.attributes.iter().any(|(name, _)| name == "checked");
    let own = |fits: &dyn Fn(&Element) -> bool| element.elements().any(|child| fits(child) || (!matches!(child.tag.as_str(), "ul" | "ol") && child.holds(fits)));
    Item { checked: own(&checkbox).then(|| own(&is_checked)), loose: false, blocks: Reader::read(&element.children, docs) }
}

/// The list in a wrapper of Word for the web, which makes a list of its own for every item.
fn online_items(element: &Element, docs: bool) -> Vec<Loose> {
    let mut found = vec![];
    for child in element.elements() {
        if !matches!(child.tag.as_str(), "ul" | "ol") {
            found.extend(online_items(child, docs));
            continue;
        }
        for entry in child.elements().filter(|entry| entry.tag == "li") {
            let level = [entry.attribute("data-aria-level"), entry.attribute("aria-level")].iter().find_map(|level| level.trim().parse().ok()).unwrap_or(1);
            found.push(Loose { level, ordered: child.tag == "ol", key: entry.attribute("data-listid").to_owned(), item: item(entry, docs) });
        }
    }
    found
}

/// Takes the marker of a list item out of a paragraph and returns its text.
fn take_marker(children: &mut Vec<Dom>) -> Option<String> {
    let is_marker = |element: &Element| element.css("mso-list").is_some_and(|value| value.contains("ignore"));
    if let Some(index) = children.iter().position(|child| matches!(child, Dom::Element(element) if is_marker(element))) {
        let Dom::Element(marker) = children.remove(index) else { return None };
        return Some(marker.text());
    }
    children.iter_mut().find_map(|child| if let Dom::Element(element) = child { take_marker(&mut element.children) } else { None })
}

/// Takes a marker that is only text off the start.
fn take_typed_marker(children: &mut [Dom]) -> Option<String> {
    for child in children {
        match child {
            Dom::Text(text) if text.trim().is_empty() => {}
            Dom::Text(text) => {
                let found = pattern!(r"^\s*(\d{1,4}[.)]|[•·▪◦*-])(?:\s+|$)").captures(text)?;
                let (marker, rest) = (found[1].to_owned(), text[found[0].len()..].to_owned());
                *text = rest;
                return Some(marker);
            }
            Dom::Element(element) if element.is_blank() => {}
            Dom::Element(element) => return take_typed_marker(&mut element.children),
        }
    }
    None
}

/// A paragraph that Word shows as a list item.
fn word_item(element: &Element, docs: bool) -> Option<Loose> {
    let style = element.css("mso-list");
    if element.tag != "p" || !(style.is_some() || element.attribute("class").contains("MsoListParagraph")) {
        return None;
    }
    let mut children = element.children.clone();
    let marker = take_marker(&mut children).or_else(|| take_typed_marker(&mut children))?;
    let level = style.as_deref().and_then(|style| pattern!(r"level(\d{1,2})").captures(style)?[1].parse().ok()).unwrap_or(1);
    let ordered = pattern!(r"(?i)^\s*\(?(?:\d+|[a-z]{1,5})[.)]").is_match(&marker);
    Some(Loose { level, ordered, key: String::new(), item: Item { blocks: Reader::read(&children, docs), ..Item::default() } })
}

fn table(element: &Element, docs: bool) -> Vec<Node> {
    let mut out: Vec<Node> = vec![];
    for caption in element.elements().filter(|part| part.tag == "caption") {
        out.extend(Reader::read(&caption.children, docs));
    }
    let (mut head, mut rows) = (None, vec![]);
    for (index, (in_head, row)) in element.rows().into_iter().enumerate() {
        let cells = row.cells();
        let mut lines: Vec<Vec<Run>> = cells.iter().map(|cell| line(&cell.children)).collect();
        // Word and Google Docs only make the first row bold.
        let bold = |cell: &&Element| cell.css("font-weight").is_some_and(|weight| is_bold(&weight));
        let stands_out = lines.iter().zip(&cells).all(|(line, cell)| line.is_empty() || bold(cell) || line.iter().all(|run| run.look.strong)) && lines.iter().any(|line| !line.is_empty());
        let is_head = index == 0 && !cells.is_empty() && (in_head || cells.iter().all(|cell| cell.tag == "th") || stands_out);
        if is_head {
            lines.iter_mut().for_each(|line| {
                unbold(line);
            });
        }
        let mut row: Vec<Vec<Node>> = vec![];
        for (cell, line) in cells.iter().zip(&lines) {
            row.push(build(line, 0));
            let width = cell.attribute("colspan").trim().parse::<usize>().unwrap_or(1).clamp(1, 50);
            row.extend((1..width).map(|_| vec![]));
        }
        if is_head {
            head = Some(row);
        } else if row.iter().any(|cell| !cell.is_empty()) {
            rows.push(row);
        }
    }
    if head.is_some() || !rows.is_empty() {
        out.push(Node::Table { align: vec![], head, rows });
    }
    out
}

pub fn read(html: &str) -> Vec<Node> {
    let page = scraper::Html::parse_document(html);
    let body = page.tree.root().descendants().find(|node| node.value().as_element().is_some_and(|element| element.name() == "body"));
    let docs = html.contains("docs-internal-guid-");
    match body.and_then(|body| dom(body, 0)) {
        Some(Dom::Element(body)) => Reader::read(&body.children, docs),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::super::text::Syntax;
    use super::*;

    fn markdown(html: &str) -> String {
        Syntax::Markdown.write(&read(html))
    }

    #[test]
    fn simple_html_is_read() {
        let html = "<h2>Т <em>x</em></h2><p>a <b>bold </b>and <i>it</i><br>next <code>x_y</code> <a href='https://a.example' title='t'>li<b>n</b>k</a></p>\n<ul><li>one<ol><li>two</li></ol></li><li><p>three</p></li></ul>\
                    <pre><code class='language-js'>a\n  b\n</code></pre><blockquote><p>q</p></blockquote><hr><p><img src='i.png' alt='A\nB'></p><script>x</script>";
        assert_eq!(
            markdown(html),
            "## Т *x*\n\na **bold** and *it*\nnext `x_y` [li**n**k](https://a.example)\n\n* one\n    1. two\n* three\n\n```js\na\n  b\n```\n\n> q\n\n---\n\n![A B](i.png)"
        );
    }

    #[test]
    fn google_documents_are_read() {
        let html = "<meta charset='utf-8'><b style=\"font-weight:normal;\" id=\"docs-internal-guid-1\"><h1><span style=\"font-weight:700\">T</span></h1>\
                    <p><span style=\"font-weight:700\">a</span><span style=\"font-weight:700;font-style:italic\"> b</span><span style=\"font-weight:400\">&nbsp;c</span></p><br>\
                    <ul><li aria-level=1><p><span>x</span></p></li><ul><li aria-level=2><p><span>y</span></p></li></ul></ul>\
                    <p><span style=\"font-family:'Courier New',monospace\">one</span></p><p><span>t</span></p>\
                    <p><span style=\"font-family:'Roboto Mono',monospace\">l1</span></p><p><span style=\"font-family:'Roboto Mono',monospace\">&nbsp;&nbsp;l2</span></p>\
                    <div><table><tbody><tr><td><p><span style=\"font-weight:700\">H</span></p></td><td><p><span style=\"font-weight:700\">I</span></p></td></tr><tr><td><p><span>1</span></p></td><td><p><span>2|3</span></p></td></tr></tbody></table></div></b>";
        assert_eq!(markdown(html), "# T\n\n**a *b*** c\n\n* x\n    * y\n\n`one`\n\nt\n\n```\nl1\n  l2\n```\n\n| H | I |\n| --- | --- |\n| 1 | 2\\|3 |");
    }

    #[test]
    fn word_documents_are_read() {
        let item = |level: usize, marker: &str, text: &str| {
            format!("<p class=MsoListParagraphCxSpMiddle style='text-indent:-.25in;mso-list:l0 level{level} lfo1'><![if !supportLists]><span style='font-family:Symbol'><span style='mso-list:Ignore'>{marker}<span>&nbsp;&nbsp; </span></span></span><![endif]>{text}<o:p></o:p></p>")
        };
        let html = format!(
            "<p class=MsoHeading2>Head</p><p style='mso-outline-level:3'>Third</p><p style='font-size:28px;font-weight:bold'>Big</p><p class=MsoNormal>Text<o:p>&nbsp;</o:p></p>{}{}{}{}<p class=MsoNormal style='font-family:Consolas'>code()</p>",
            item(1, "·", "a"),
            item(2, "o", "b"),
            item(1, "·", "c"),
            item(1, "1.", "d")
        );
        assert_eq!(markdown(&html), "## Head\n\n### Third\n\n## Big\n\nText\n\n* a\n    * b\n* c\n\n1. d\n\n```\ncode()\n```");
        let typed = "<p class='MsoListParagraph'>1. a</p><p class='MsoListParagraph'><span>2)&nbsp;b</span></p><p class='MsoListParagraph'>only text</p>";
        assert_eq!(markdown(typed), "1. a\n2. b\n\nonly text");
        let online = |list: &str, level: u8, text: &str| format!("<div class='ListContainerWrapper SCXW1'><ul><li data-listid='{list}' data-aria-level='{level}'><p><span>{text}</span></p></li></ul></div>");
        assert_eq!(markdown(&[online("1", 1, "a"), online("1", 2, "b"), online("1", 1, "c")].concat()), "* a\n    * b\n* c");
    }

    #[test]
    fn tables_for_layout_are_opened() {
        let mail = "<table role='presentation'><tr><td><p>Hello</p></td><td><table border=0 cellpadding=0 cellspacing=0><tr><td><a href='https://a.example'><div>Go</div></a></td><td>x</td></tr></table></td></tr></table>";
        assert_eq!(markdown(mail), "Hello\n\n[Go](https://a.example)\n\nx");
        assert_eq!(markdown("<table><caption>C</caption><tr><td colspan=2>1</td></tr><tr><td>2</td><td><ul><li>a</li><li>b</li></ul></td></tr></table>"), "C\n\n|  |  |\n| --- | --- |\n| 1 |  |\n| 2 | a b |");
    }

    #[test]
    fn spaces_stay_outside_of_marks() {
        assert_eq!(markdown("<p><b> a</b><b> </b><b>b </b>c<i> </i>d <s>e</s></p>"), "**a b** c d ~~e~~");
        assert_eq!(markdown("<p>a<span style='font-weight:600'>b</span>  \n c</p>"), "a**b** c");
        assert_eq!(markdown("a<br><br>b<div>c</div>d"), "a\n\nb\n\nc\n\nd");
        assert_eq!(markdown("<li><input type=checkbox checked> done</li>"), "done");
        assert_eq!(markdown("<ul><li><input type=checkbox checked> done</li><li><label><input type=checkbox> no</label></li></ul>"), "* [x] done\n* [ ] no");
    }

    #[test]
    fn odd_input_does_no_harm() {
        for html in ["", "<", "<p>", "&nbsp;", "<table></table>", "<ul></ul>", "<pre></pre>", "<h1></h1>", "<a href='x'></a>"] {
            assert_eq!(markdown(html), if html == "<" { "<" } else { "" }, "{html}");
        }
        for tag in ["div", "b", "blockquote", "span"] {
            assert!(markdown(&(format!("<{tag}>").repeat(3000) + "end")).contains("end"));
        }
        assert!(markdown(&("<ul><li>".repeat(5000) + "end")).contains("end"));
    }
}
