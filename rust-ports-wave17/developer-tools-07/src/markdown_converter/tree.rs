//! A document between its formats. Every reader makes this tree and every writer walks it.
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag};
use regex::Regex;
use std::sync::LazyLock;

/// Deeper structures lose their markup, not their text, so that no walk runs out of stack.
const DEEPEST: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Heading(usize, Vec<Node>),
    Paragraph(Vec<Node>),
    Quote(Vec<Node>),
    Block { language: String, text: String },
    Rule,
    /// `start` is the first number; a list without one has bullets.
    List { start: Option<u64>, tight: bool, items: Vec<Item> },
    Table { align: Vec<Alignment>, head: Option<Vec<Vec<Node>>>, rows: Vec<Vec<Vec<Node>>> },
    Html(String),
    Note(String, Vec<Node>),
    /// A date on a line of its own, as Org has it.
    Time(String),

    Text(String),
    Strong(Vec<Node>),
    Emphasis(Vec<Node>),
    Underlined(Vec<Node>),
    Deleted(Vec<Node>),
    Code(String),
    Link(String, Vec<Node>),
    Image { url: String, alt: String },
    Break,
    InlineHtml(String),
    Reference(String),
    /// A tag of an Org heading.
    Badge(String),

    // Parts of lists and tables, only while Markdown is read.
    Entry(Item),
    Checkbox(bool),
    Row(Vec<Node>),
    Cell(Vec<Node>),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Item {
    pub checked: Option<bool>,
    /// Its text came with a paragraph of its own.
    pub loose: bool,
    pub blocks: Vec<Node>,
}

use Node::*;

impl Node {
    pub fn text(text: &str) -> Self {
        Text(text.to_owned())
    }

    fn is_inline(&self) -> bool {
        matches!(self, Text(_) | Strong(_) | Emphasis(_) | Underlined(_) | Deleted(_) | Code(_) | Link(..) | Image { .. } | Break | InlineHtml(_) | Reference(_) | Badge(_) | Checkbox(_))
    }
}

/// The words without any markup.
pub fn plain(nodes: &[Node]) -> String {
    nodes
        .iter()
        .map(|node| match node {
            Text(text) | Code(text) => text.clone(),
            Strong(inner) | Emphasis(inner) | Underlined(inner) | Deleted(inner) | Link(_, inner) => plain(inner),
            Image { alt, .. } => alt.clone(),
            Break => " ".into(),
            _ => String::new(),
        })
        .collect()
}

fn push(nodes: &mut Vec<Node>, node: Node) {
    match (nodes.last_mut(), node) {
        (Some(Text(before)), Text(more)) => before.push_str(&more),
        (_, node) => nodes.push(node),
    }
}

/// Addresses in running text become links, as GitHub's Markdown does it.
pub fn linked(nodes: Vec<Node>) -> Vec<Node> {
    static ADDRESS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:https?://|www\.)[^\s<>]+|\b[a-z0-9][a-z0-9._+-]*@[a-z0-9-]+(?:\.[a-z0-9-]+)+\b").expect("a valid pattern"));
    let mut out = vec![];
    for node in nodes {
        let Text(text) = node else {
            out.push(node);
            continue;
        };
        let mut done = 0;
        for found in ADDRESS.find_iter(&text) {
            let mut address = found.as_str();
            // The end of a sentence and an unopened bracket are not part of the address.
            while let Some(last) = address.chars().last().filter(|c| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '"' | '\'' | '*' | '_' | '~' | ')' | ']')) {
                if last == ')' && address.matches('(').count() >= address.matches(')').count() {
                    break;
                }
                address = &address[..address.len() - 1];
            }
            let lower = address.to_ascii_lowercase();
            let url = if lower.starts_with("http") && lower.contains("://") {
                address.to_owned()
            } else if lower.starts_with("www.") {
                format!("http://{address}")
            } else {
                format!("mailto:{address}")
            };
            if address.len() < 5 {
                continue;
            }
            if found.start() > done {
                out.push(Node::text(&text[done..found.start()]));
            }
            out.push(Link(url, vec![Node::text(address)]));
            done = found.start() + address.len();
        }
        if done < text.len() {
            out.push(Node::text(&text[done..]));
        }
    }
    out
}

/// Puts loose inline content into paragraphs.
fn paragraphs(nodes: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = vec![];
    let mut open = false;
    for node in nodes {
        if !node.is_inline() {
            open = false;
            out.push(node);
        } else if let Some(Paragraph(inner)) = out.last_mut().filter(|_| open) {
            inner.push(node);
        } else {
            open = true;
            out.push(Paragraph(vec![node]));
        }
    }
    out
}

fn item(children: Vec<Node>) -> Item {
    let loose = matches!(children.first(), Some(Paragraph(_)));
    let mut blocks = paragraphs(children);
    let mut checked = None;
    if let Some(Paragraph(inner)) = blocks.first_mut() {
        if let Some(Checkbox(on)) = inner.first() {
            checked = Some(*on);
            inner.remove(0);
        }
    }
    Item { checked, loose, blocks }
}

/// What is inside a part of a list or table that is not kept.
fn contents(node: Node) -> Vec<Node> {
    match node {
        Entry(item) => item.blocks,
        Row(parts) => parts.into_iter().flat_map(contents).collect(),
        Cell(inner) => inner,
        node => vec![node],
    }
}

fn row(node: Node)-> Option<Vec<Vec<Node>>> {
    let Row(cells) = node else { return None };
    Some(cells.into_iter().filter_map(|cell| if let Cell(inner) = cell { Some(inner) } else { None }).collect())
}

/// Finishes an element that Markdown closed.
fn close(tag: Tag, children: Vec<Node>, in_link: bool) -> Vec<Node> {
    let inline = |children: Vec<Node>| if in_link { children } else { linked(children) };
    vec![match tag {
        Tag::Paragraph => Paragraph(inline(children)),
        Tag::Heading { level, .. } => Heading(level as usize, inline(children)),
        Tag::BlockQuote(_) => Quote(children),
        Tag::CodeBlock(kind) => {
            let language = match &kind {
                CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or_default().to_owned(),
                CodeBlockKind::Indented => String::new(),
            };
            let text = plain(&children);
            Block { language, text: text.strip_suffix('\n').unwrap_or(&text).to_owned() }
        }
        Tag::HtmlBlock => Html(plain(&children).trim_end().to_owned()),
        Tag::List(start) => {
            let items: Vec<Item> = children.into_iter().filter_map(|node| if let Entry(item) = node { Some(item) } else { None }).collect();
            List { start, tight: !items.iter().any(|item| item.loose), items }
        }
        Tag::Item => Entry(item(inline(children))),
        Tag::FootnoteDefinition(name) => Note(name.to_string(), children),
        Tag::Table(align) => {
            let mut rows: Vec<Vec<Vec<Node>>> = children.into_iter().filter_map(row).collect();
            let head = (!rows.is_empty()).then(|| rows.remove(0));
            Table { align, head, rows }
        }
        Tag::TableHead | Tag::TableRow => Row(children),
        Tag::TableCell => Cell(inline(children)),
        Tag::Emphasis => Emphasis(inline(children)),
        Tag::Strong => Strong(inline(children)),
        Tag::Strikethrough => Deleted(inline(children)),
        Tag::Link { dest_url, .. } => Link(dest_url.to_string(), children),
        Tag::Image { dest_url, .. } => Image { url: dest_url.to_string(), alt: plain(&children) },
        _ => return children,
    }]
}

pub fn markdown(source: &str) -> Vec<Node> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES;
    let mut stack: Vec<(Option<Tag>, Vec<Node>)> = vec![(None, vec![])];
    for event in Parser::new_ext(source, options) {
        let node = match event {
            Event::Start(tag) => {
                stack.push((Some(tag), vec![]));
                continue;
            }
            Event::End(_) => {
                let Some((Some(tag), children)) = stack.pop() else { continue };
                let part = matches!(tag, Tag::Item | Tag::TableHead | Tag::TableRow | Tag::TableCell);
                let in_link = stack.iter().any(|(tag, _)| matches!(tag, Some(Tag::Link { .. })));
                let made = if stack.len() > DEEPEST && !part { children.into_iter().flat_map(contents).collect() } else { close(tag, children, in_link) };
                if let Some((_, parent)) = stack.last_mut() {
                    made.into_iter().for_each(|node| push(parent, node));
                }
                continue;
            }
            Event::Text(text) | Event::Html(text) => Text(text.to_string()),
            Event::Code(text) => Code(text.to_string()),
            Event::InlineHtml(text) => InlineHtml(text.to_string()),
            Event::SoftBreak => Node::text("\n"),
            Event::HardBreak => Break,
            Event::Rule => Rule,
            Event::TaskListMarker(on) => Checkbox(on),
            Event::FootnoteReference(name) => Reference(name.to_string()),
            _ => continue,
        };
        if let Some((_, parent)) = stack.last_mut() {
            push(parent, node);
        }
    }
    stack.into_iter().next().map(|(_, nodes)| nodes).unwrap_or_default()
}

/// A list item that only knows how far it is from the margin.
pub struct Loose {
    pub level: usize,
    pub ordered: bool,
    /// Items with different keys are in different lists.
    pub key: String,
    pub item: Item,
}

/// Makes lists inside lists out of items in a row.
pub fn nested(loose: Vec<Loose>) -> Vec<Node> {
    struct Open {
        level: usize,
        ordered: bool,
        key: String,
        items: Vec<Item>,
    }
    fn end(stack: &mut Vec<Open>, out: &mut Vec<Node>) {
        let Some(list) = stack.pop() else { return };
        let list = List { start: list.ordered.then_some(1), tight: true, items: list.items };
        match stack.last_mut().and_then(|parent| parent.items.last_mut()) {
            Some(item) => item.blocks.push(list),
            None => out.push(list),
        }
    }
    let (mut stack, mut out): (Vec<Open>, Vec<Node>) = (vec![], vec![]);
    for Loose { level, ordered, key, item } in loose {
        while stack.last().is_some_and(|open| open.level > level) {
            end(&mut stack, &mut out);
        }
        if stack.last().is_some_and(|open| open.level == level && (open.ordered, &open.key) != (ordered, &key)) {
            end(&mut stack, &mut out);
        }
        let full = stack.len() >= DEEPEST / 3;
        match stack.last_mut().filter(|open| open.level == level || full) {
            Some(open) => open.items.push(item),
            None => stack.push(Open { level, ordered, key, items: vec![item] }),
        }
    }
    while !stack.is_empty() {
        end(&mut stack, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_become_links() {
        let link = |url: &str, text: &str| Link(url.into(), vec![Node::text(text)]);
        assert_eq!(
            linked(vec![Node::text("См. https://a.example/x_(y)). Or www.b.example, or me@c.example!")]),
            [
                Node::text("См. "),
                link("https://a.example/x_(y)", "https://a.example/x_(y)"),
                Node::text("). Or "),
                link("http://www.b.example", "www.b.example"),
                Node::text(", or "),
                link("mailto:me@c.example", "me@c.example"),
                Node::text("!")
            ]
        );
        assert_eq!(markdown("[https://a.example](https://b.example)"), [Paragraph(vec![link("https://b.example", "https://a.example")])]);
    }

    #[test]
    fn lists_are_tight_or_loose() {
        let shape = |source: &str| match &markdown(source)[0] {
            List { start, tight, items } => (*start, *tight, items.iter().map(|item| (item.checked, item.blocks.len())).collect::<Vec<_>>()),
            other => panic!("{other:?}"),
        };
        assert_eq!(shape("- [x] a\n- [ ] b\n  - c"), (None, true, vec![(Some(true), 1), (Some(false), 2)]));
        assert_eq!(shape("3. a\n\n4. b\n\n   c"), (Some(3), false, vec![(None, 1), (None, 2)]));
    }

    #[test]
    fn tables_and_blocks_are_read() {
        let nodes = markdown("| a | b |\n|:-:|---|\n| 1 | `x|y` |\n\n```rust ignore\nfn a() {}\n```\n\n<div>\n<b>x</b>\n</div>\n");
        let Table { head: Some(head), rows, .. } = &nodes[0] else { panic!("{nodes:?}") };
        assert_eq!((head.len(), rows.len(), plain(&head[1])), (2, 1, "b".into()));
        assert_eq!(nodes[1], Block { language: "rust".into(), text: "fn a() {}".into() });
        assert_eq!(nodes[2], Html("<div>\n<b>x</b>\n</div>".into()));
    }

    #[test]
    fn deep_nesting_is_cut() {
        for source in ["> ".repeat(5000) + "end", "*a ".repeat(3000) + "end" + &"*".repeat(3000), "- ".repeat(3000) + "end"] {
            assert!(format!("{:?}", markdown(&source)).contains("end"));
        }
    }

    #[test]
    fn loose_items_nest_by_level() {
        let item = |level, ordered, text: &str| Loose { level, ordered, key: String::new(), item: Item { blocks: vec![Node::text(text)], ..Item::default() } };
        let lists = nested(vec![item(1, false, "a"), item(3, true, "b"), item(2, false, "c"), item(1, false, "d"), item(1, true, "e")]);
        assert_eq!(lists.len(), 2);
        let List { items, .. } = &lists[0] else { panic!() };
        assert_eq!((items.len(), items[0].blocks.len()), (2, 3));
        assert!(!nested((0..5000).map(|level| item(level, false, "x")).collect()).is_empty());
    }
}
