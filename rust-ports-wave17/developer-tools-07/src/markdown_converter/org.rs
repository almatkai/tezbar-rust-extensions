//! Reads Org.
use super::tree::{linked, nested, Item, Loose, Node};
use regex::Regex;
use std::sync::LazyLock;

/// Marks inside marks, such as bold in italic.
const DEEPEST: usize = 8;

macro_rules! pattern {
    ($text:literal) => {{
        static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a valid pattern"));
        &*PATTERN
    }};
}

/// Whether a mark can open after `before` or close in front of `after`.
fn at_edge(neighbour: Option<char>) -> bool {
    neighbour.is_none_or(|c| c.is_whitespace() || (c.is_ascii_punctuation() && !matches!(c, '*' | '/' | '_' | '+' | '=' | '~' | '\\' | '#' | '@')) || matches!(c, '«' | '»' | '“' | '”' | '„' | '—' | '–' | '…'))
}

/// Finds the end of the text that `mark` opens at the start of `rest`.
fn marked(rest: &str, mark: char) -> Option<&str> {
    let inner = &rest[mark.len_utf8()..];
    if inner.starts_with(|c: char| c.is_whitespace() || c == mark) {
        return None;
    }
    inner.match_indices(mark).map(|(end, _)| end).find(|end| !inner[..*end].ends_with(char::is_whitespace) && at_edge(inner[end + mark.len_utf8()..].chars().next())).map(|end| &inner[..end])
}

fn inline(text: &str, depth: usize) -> Vec<Node> {
    let (mut out, mut open, mut at) = (vec![], String::new(), 0);
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let found = if let Some(link) = pattern!(r"^\[\[([^\[\]]+)\](?:\[([^\[\]]+)\])?\]").captures(rest) {
            let label = link.get(2).map_or(&link[1], |label| label.as_str());
            Some((link[0].len(), Node::Link(link[1].to_owned(), vec![Node::text(label)])))
        } else if matches!(c, '*' | '/' | '_' | '+' | '=' | '~') && depth < DEEPEST && at_edge(text[..at].chars().next_back()) {
            marked(rest, c).map(|inner| {
                let nodes = || inline(inner, depth + 1);
                let node = match c {
                    '*' => Node::Strong(nodes()),
                    '/' => Node::Emphasis(nodes()),
                    '_' => Node::Underlined(nodes()),
                    '+' => Node::Deleted(nodes()),
                    _ => Node::Code(inner.to_owned()),
                };
                (inner.len() + 2, node)
            })
        } else {
            None
        };
        match found {
            Some((length, node)) => {
                if !open.is_empty() {
                    out.push(Node::Text(std::mem::take(&mut open)));
                }
                out.push(node);
                at += length;
            }
            None => {
                open.push(c);
                at += c.len_utf8();
            }
        }
    }
    if !open.is_empty() {
        out.push(Node::Text(open));
    }
    linked(out)
}

/// What is still being collected while the lines go by.
#[derive(Default)]
struct Reader {
    out: Vec<Node>,
    paragraph: Vec<String>,
    list: Vec<Loose>,
    rows: Vec<Vec<Vec<Node>>>,
    /// The first row of the table is its head, because a line follows it.
    head: bool,
}

impl Reader {
    fn flush(&mut self) {
        if !self.paragraph.is_empty() {
            self.out.push(Node::Paragraph(inline(&std::mem::take(&mut self.paragraph).join(" "), 0)));
        }
        self.out.extend(nested(std::mem::take(&mut self.list)));
        let mut rows = std::mem::take(&mut self.rows);
        let head = (std::mem::take(&mut self.head) && !rows.is_empty()).then(|| rows.remove(0));
        if head.is_some() || !rows.is_empty() {
            self.out.push(Node::Table { align: vec![], head, rows });
        }
    }

    fn add(&mut self, node: Node) {
        self.flush();
        self.out.push(node);
    }

    fn row(&mut self, line: &str) {
        if self.rows.is_empty() {
            self.flush();
        }
        if line.starts_with("|-") {
            self.head |= self.rows.len() == 1;
            return;
        }
        let cells = line.trim_matches('|').split('|');
        self.rows.push(cells.map(|cell| inline(cell.trim(), 0)).collect());
    }

    fn item(&mut self, level: usize, ordered: bool, text: &str) {
        if self.list.is_empty() {
            self.flush();
        }
        let checkbox = [("[X] ", true), ("[x] ", true), ("[ ] ", false), ("[-] ", false)].into_iter().find_map(|(mark, on)| Some((text.strip_prefix(mark)?, on)));
        let (text, checked) = checkbox.map_or((text, None), |(text, on)| (text, Some(on)));
        self.list.push(Loose { level, ordered, key: String::new(), item: Item { checked, loose: false, blocks: vec![Node::Paragraph(inline(text, 0))] } });
    }
}

fn heading(stars: &str, title: &str) -> Node {
    let tags = pattern!(r"\s+:([\w@#%]+(?::[\w@#%]+)*):\s*$").captures(title);
    let end = tags.as_ref().and_then(|tags| tags.get(0)).map_or(title.len(), |tags| tags.start());
    let mut nodes = inline(title[..end].trim(), 0);
    for tag in tags.iter().flat_map(|tags| tags.get(1)).flat_map(|tags| tags.as_str().split(':')) {
        nodes.push(Node::text(" "));
        nodes.push(Node::Badge(tag.to_owned()));
    }
    Node::Heading(stars.len().min(6), nodes)
}

pub fn read(source: &str) -> Vec<Node> {
    let lines: Vec<&str> = source.lines().map(str::trim_end).collect();
    read_lines(&lines, true)
}

fn read_lines(lines: &[&str], quotes: bool) -> Vec<Node> {
    let mut reader = Reader::default();
    let mut lines = lines.iter().copied();
    while let Some(line) = lines.next() {
        let text = line.trim_start();
        let word = text.split_whitespace().next().unwrap_or_default().to_ascii_uppercase();
        let mut until = |end: &str| lines.by_ref().take_while(|line| !line.trim_start().to_ascii_uppercase().starts_with(end)).collect::<Vec<&str>>();
        match word.as_str() {
            "" => reader.flush(),
            ":PROPERTIES:" => {
                until(":END:");
            }
            "#+BEGIN_SRC" | "#+BEGIN_EXAMPLE" => {
                let language = if word.ends_with("SRC") { text.split_whitespace().nth(1).unwrap_or_default().to_owned() } else { String::new() };
                let code = until(&word.replace("BEGIN", "END")).join("\n");
                reader.add(Node::Block { language, text: code });
            }
            "#+BEGIN_QUOTE" if quotes => {
                let inner = until("#+END_QUOTE");
                reader.add(Node::Quote(read_lines(&inner, false)));
            }
            "#+BEGIN_QUOTE" | "#+END_QUOTE" => reader.flush(),
            _ if text.starts_with('|') => reader.row(text),
            _ => {
                if !reader.rows.is_empty() {
                    reader.flush();
                }
                other_line(&mut reader, line, text);
            }
        }
    }
    reader.flush();
    reader.out
}

fn other_line(reader: &mut Reader, line: &str, text: &str) {
    let indent = line.len() - text.len();
    if let Some(found) = pattern!(r"^(\*+)\s+(.+)$").captures(line) {
        reader.add(heading(&found[1], &found[2]));
    } else if pattern!(r"^[\[<]\d{4}-\d{2}-\d{2}(?: \p{L}{2,3}\.?)?(?: \d{1,2}:\d{2})?[\]>]$").is_match(text) {
        reader.add(Node::Time(text.to_owned()));
    } else if text.len() >= 5 && text.bytes().all(|b| b == b'-') {
        reader.add(Node::Rule);
    } else if let Some(found) = pattern!(r"^(?:([-+])|\d+[.)])\s+(.+)$").captures(text) {
        reader.item(indent, found.get(1).is_none(), &found[2]);
    } else if let Some(Node::Paragraph(inner)) = reader.list.last_mut().filter(|_| indent > 0).and_then(|last| last.item.blocks.last_mut()) {
        inner.push(Node::text(" "));
        inner.extend(inline(text, 0));
    } else {
        if !reader.list.is_empty() {
            reader.flush();
        }
        reader.paragraph.push(text.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tree::plain;
    use super::*;

    #[test]
    fn marks_need_edges() {
        let strong = |text: &str| Node::Strong(vec![Node::text(text)]);
        assert_eq!(inline("*жир* и (/a/), =x*y=.", 0), [strong("жир"), Node::text(" и ("), Node::Emphasis(vec![Node::text("a")]), Node::text("), "), Node::Code("x*y".into()), Node::text(".")]);
        for text in ["usr/local/bin", "2 * 3 * 4", "a_b_c", "**", "*", "a+b+c", "* a*"] {
            assert_eq!(inline(text, 0), [Node::text(text)], "{text}");
        }
        assert_eq!(inline("*a /b/*", 0), [Node::Strong(vec![Node::text("a "), Node::Emphasis(vec![Node::text("b")])])]);
        assert_eq!(inline("[[https://a.example/_x_][Имя]]", 0), [Node::Link("https://a.example/_x_".into(), vec![Node::text("Имя")])]);
    }

    #[test]
    fn blocks_are_read() {
        let source = "* TODO План :work:дом:\n:PROPERTIES:\n:ID: 1\n:END:\n[2026-01-14 Wed 11:49]\none\ntwo\n\n#+begin_src rust\n* a\n#+end_src\n#+BEGIN_QUOTE\nsaid\n#+END_QUOTE\n-----\n";
        let nodes = read(source);
        assert_eq!(nodes[0], Node::Heading(1, vec![Node::text("TODO План"), Node::text(" "), Node::Badge("work".into()), Node::text(" "), Node::Badge("дом".into())]));
        assert_eq!(nodes[1], Node::Time("[2026-01-14 Wed 11:49]".into()));
        assert_eq!(nodes[2], Node::Paragraph(vec![Node::text("one two")]));
        assert_eq!(nodes[3], Node::Block { language: "rust".into(), text: "* a".into() });
        assert_eq!(nodes[4], Node::Quote(vec![Node::Paragraph(vec![Node::text("said")])]));
        assert_eq!(nodes[5..], [Node::Rule]);
    }

    #[test]
    fn lists_and_tables_are_read() {
        let nodes = read("- a\n  more\n  1. b\n- [X] c\n| h | i |\n|---+---|\n| 1 | *2* |\n");
        let Node::List { start: None, items, .. } = &nodes[0] else { panic!("{nodes:?}") };
        assert_eq!((items.len(), items[0].blocks.len(), items[1].checked), (2, 2, Some(true)));
        let Node::Paragraph(first) = &items[0].blocks[0] else { panic!() };
        assert_eq!(plain(first), "a more");
        let Node::Table { head: Some(head), rows, .. } = &nodes[1] else { panic!("{nodes:?}") };
        assert_eq!((plain(&head[1]), rows.len(), plain(&rows[0][1])), ("i".into(), 1, "2".into()));
    }

    #[test]
    fn unfinished_blocks_keep_their_text() {
        assert_eq!(read("#+BEGIN_SRC\ncode"), [Node::Block { language: String::new(), text: "code".into() }]);
        assert_eq!(read(&"#+BEGIN_QUOTE\n".repeat(5000)).len(), 1);
        assert!(read("").is_empty());
    }
}
