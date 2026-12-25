//! Writes Markdown, Org and the markup of Slack.
use super::tree::{plain, Item, Node};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq)]
pub enum Syntax {
    Markdown,
    Org,
    Slack,
}
use Syntax::*;

/// A fence or a pair of code marks that the text cannot close.
fn ticks(text: &str, least: usize) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(if longest < least { least } else { longest + 1 })
}

/// Marks what would be Markdown by accident.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = ' ';
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        let next = rest.peek().copied().unwrap_or(' ');
        let special = match c {
            '\\' => next.is_ascii_punctuation(),
            '*' | '`' | '[' | ']' => true,
            // Inside a word it is only an underscore.
            '_' => !(before.is_alphanumeric() && next.is_alphanumeric()),
            '<' => next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'),
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(c);
        before = c;
    }
    out
}

/// Marks a line that would start a heading, a list or a quote. Our own marks never look like that.
fn plain_start(line: &str) -> String {
    static START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*)(?:(#{1,6}(?:\s|$)|[-+](?:\s|$)|>|={3,}\s*$|-{3,}\s*$|~{3})|(\d{1,9})([.)](?:\s|$)))").expect("a valid pattern"));
    match START.captures(line) {
        Some(found) if found.get(3).is_some() => format!("{}{}\\{}", &found[1], &found[3], &line[found[1].len() + found[3].len()..]),
        Some(found) => format!("{}\\{}", &found[1], &line[found[1].len()..]),
        None => line.to_owned(),
    }
}

fn indented(text: &str, by: &str) -> String {
    let lines = text.lines().enumerate().map(|(index, line)| if index == 0 || line.is_empty() { line.to_owned() } else { format!("{by}{line}") });
    lines.collect::<Vec<_>>().join("\n")
}

/// Something between two marks, or nothing if there is nothing to mark.
fn between(mark: &str, inner: String) -> String {
    if inner.trim().is_empty() { inner } else { format!("{mark}{inner}{mark}") }
}

impl Syntax {
    pub fn write(self, nodes: &[Node]) -> String {
        self.blocks(nodes).trim().to_owned()
    }

    fn blocks(self, nodes: &[Node]) -> String {
        let mut out = String::new();
        let mut after_heading = false;
        for node in nodes {
            let block = self.block(node);
            if block.trim().is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str(if self == Org && after_heading { "\n" } else { "\n\n" });
            }
            out.push_str(&block);
            after_heading = matches!(node, Node::Heading(..));
        }
        out
    }

    fn block(self, node: &Node) -> String {
        match node {
            Node::Heading(level, inner) => self.heading(*level, inner),
            Node::Paragraph(inner) => match (self, inner.as_slice()) {
                (Org, [Node::Image { url, alt }]) if !alt.is_empty() => format!("#+CAPTION: {alt}\n[[{url}]]"),
                (Markdown, _) => self.inline(inner).lines().map(plain_start).collect::<Vec<_>>().join("\n"),
                _ => self.inline(inner),
            },
            Node::Quote(inner) => {
                let text = self.blocks(inner);
                let quoted = |mark: &str| text.trim().lines().map(|line| format!("{mark}{line}").trim_end().to_owned()).collect::<Vec<_>>().join("\n");
                match self {
                    Markdown => quoted("> "),
                    Org => format!("#+BEGIN_QUOTE\n{}\n#+END_QUOTE", text.trim()),
                    Slack => quoted(">"),
                }
            }
            Node::Block { language, text } => match self {
                Markdown => {
                    let fence = ticks(text, 3);
                    format!("{fence}{language}\n{text}\n{fence}")
                }
                Org => format!("{}\n{text}\n#+END_SRC", format!("#+BEGIN_SRC {language}").trim_end()),
                Slack => format!("```\n{text}\n```"),
            },
            Node::Rule => if self == Org { "-----" } else { "---" }.to_owned(),
            Node::List { start, tight, items } => self.list(*start, *tight, items),
            Node::Table { head, rows, .. } => self.table(head.as_deref(), rows),
            Node::Html(html) => match self {
                Markdown => html.clone(),
                Org => format!("#+BEGIN_EXPORT html\n{html}\n#+END_EXPORT"),
                Slack => self.text(without_tags(html).trim()),
            },
            Node::Note(name, inner) => {
                let text = indented(&self.blocks(inner), "    ");
                match self {
                    Markdown => format!("[^{name}]: {text}"),
                    Org => format!("[fn:{name}] {text}"),
                    Slack => format!("[{name}] {text}"),
                }
            }
            Node::Time(time) => if self == Org { time.clone() } else { format!("_{}_", self.text(time)) },
            other => self.inline(std::slice::from_ref(other)),
        }
    }

    fn heading(self, level: usize, inner: &[Node]) -> String {
        if self != Slack {
            let mark = if self == Org { "*" } else { "#" };
            return format!("{} {}", mark.repeat(level), self.inline(inner).replace('\n', " "));
        }
        // All of it is bold, so nothing in it can be.
        let flat: Vec<Node> = inner.iter().flat_map(|node| if let Node::Strong(inner) = node { inner.clone() } else { vec![node.clone()] }).collect();
        between("*", self.inline(&flat))
    }

    fn list(self, start: Option<u64>, tight: bool, items: &[Item]) -> String {
        let unit = if self == Org { "  " } else { "    " };
        let gap = if tight || self != Markdown { "\n" } else { "\n\n" };
        let mut lines = vec![];
        for (index, item) in items.iter().enumerate() {
            let bullet = match (start, self) {
                (Some(first), _) => format!("{}.", first.saturating_add(index as u64)),
                (None, Markdown) => "*".into(),
                (None, Org) => "-".into(),
                (None, Slack) => "•".into(),
            };
            let checkbox = match (item.checked, self) {
                (None, _) => "",
                (Some(false), _) => "[ ] ",
                (Some(true), Org) => "[X] ",
                (Some(true), _) => "[x] ",
            };
            let mut text = String::new();
            for block in &item.blocks {
                let written = self.block(block);
                if !text.is_empty() {
                    let own_line = self == Markdown && !matches!(block, Node::List { .. });
                    text.push_str(if own_line { "\n\n" } else { "\n" });
                }
                text.push_str(&written);
            }
            lines.push(format!("{bullet} {checkbox}{}", indented(text.trim(), unit)).trim_end().to_owned());
        }
        lines.join(gap)
    }

    fn table(self, head: Option<&[Vec<Node>]>, rows: &[Vec<Vec<Node>>]) -> String {
        let cell = |cell: &Vec<Node>| {
            let text = self.inline(cell).split_whitespace().collect::<Vec<_>>().join(" ");
            // A pipe would start another cell.
            if self == Slack { text } else { text.replace('|', if self == Org { "\\vert{}" } else { "\\|" }) }
        };
        let width = head.into_iter().chain(rows.iter().map(Vec::as_slice)).map(<[_]>::len).max().unwrap_or(0);
        let line = |cells: &[Vec<Node>]| {
            let mut cells: Vec<String> = cells.iter().map(cell).collect();
            cells.resize(width, String::new());
            cells
        };
        let mut lines: Vec<Vec<String>> = vec![];
        // A Markdown table cannot do without a head.
        let headed = head.is_some() || self == Markdown;
        if headed {
            lines.push(line(head.unwrap_or_default()));
        }
        lines.extend(rows.iter().map(|row| line(row)));
        if self != Slack {
            let mut written: Vec<String> = lines.iter().map(|cells| format!("| {} |", cells.join(" | "))).collect();
            if headed {
                let separator = if self == Org { format!("|{}|", vec!["---"; width].join("+")) } else { format!("| {} |", vec!["---"; width].join(" | ")) };
                written.insert(1, separator);
            }
            return written.join("\n");
        }
        let widths: Vec<usize> = (0..width).map(|column| lines.iter().map(|cells| cells[column].chars().count()).max().unwrap_or(0)).collect();
        if headed {
            lines.insert(1, widths.iter().map(|width| "-".repeat(*width)).collect());
        }
        let padded = |cells: &Vec<String>| {
            let cells: Vec<String> = cells.iter().zip(&widths).map(|(cell, width)| format!("{cell}{}", " ".repeat(width - cell.chars().count()))).collect();
            format!("| {} |", cells.join(" | "))
        };
        format!("```\n{}\n```", lines.iter().map(padded).collect::<Vec<_>>().join("\n"))
    }

    fn text(self, text: &str) -> String {
        match self {
            Markdown => escaped(text),
            Org => text.to_owned(),
            Slack => text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"),
        }
    }

    fn inline(self, nodes: &[Node]) -> String {
        nodes.iter().map(|node| self.piece(node)).collect()
    }

    fn piece(self, node: &Node) -> String {
        match node {
            Node::Text(text) => self.text(text),
            Node::Strong(inner) => between(if self == Markdown { "**" } else { "*" }, self.inline(inner)),
            Node::Emphasis(inner) => between(["*", "/", "_"][self as usize], self.inline(inner)),
            Node::Underlined(inner) => between(if self == Org { "_" } else { "" }, self.inline(inner)),
            Node::Deleted(inner) => between(["~~", "+", "~"][self as usize], self.inline(inner)),
            Node::Code(text) => match self {
                Org => format!("~{text}~"),
                Slack => format!("`{text}`"),
                Markdown => {
                    let mark = ticks(text, 1);
                    let space = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
                    format!("{mark}{space}{text}{space}{mark}")
                }
            },
            Node::Link(url, inner) => self.link(url, inner),
            Node::Image { url, alt } => match self {
                Markdown => format!("![{}]({})", escaped(alt), target(url)),
                Org => format!("[[{url}]]"),
                Slack if alt.is_empty() => url.clone(),
                Slack => format!("{} ({url})", self.text(alt)),
            },
            Node::Break => if self == Org { "\\\\\n" } else { "\n" }.to_owned(),
            Node::InlineHtml(html) => match self {
                Markdown => html.clone(),
                Org => format!("@@html:{html}@@"),
                Slack => self.text(&without_tags(html)),
            },
            Node::Reference(name) => ["[^", "[fn:", "["][self as usize].to_owned() + name + "]",
            Node::Badge(tag) => format!(":{tag}:"),
            _ => String::new(),
        }
    }

    fn link(self, url: &str, inner: &[Node]) -> String {
        let text = self.inline(inner);
        let words = plain(inner);
        match self {
            // A link around nothing cannot be seen or followed.
            _ if text.trim().is_empty() => String::new(),
            Markdown => format!("[{}]({})", text.replace('\n', " "), target(url)),
            Org if words == url => format!("[[{url}]]"),
            Org => format!("[[{url}][{}]]", text.replace('\n', " ")),
            // Slack makes a link of the address itself, so words from it would only repeat it.
            Slack if url.contains(words.trim()) => url.to_owned(),
            Slack => format!("{text} ({url})"),
        }
    }
}

/// An address that Markdown cannot misread.
fn target(url: &str) -> String {
    let odd = url.contains(char::is_whitespace) || url.matches('(').count() != url.matches(')').count();
    if odd { format!("<{}>", url.replace(['\n', '\r'], "").replace('<', "%3C").replace('>', "%3E")) } else { url.to_owned() }
}

fn without_tags(html: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("a valid pattern"));
    TAG.replace_all(html, "").into_owned()
}

#[cfg(test)]
mod tests {
    use super::super::tree::markdown;
    use super::*;

    const SOURCE: &str = "# A **b**\n\none *two* ~~three~~ `x`\nnext\n\n> said\n> more\n\n- a\n  1. b\n- [x] c\n\n| h | i\\|j |\n|---|---|\n| 1 | **2** |\n\n```rust\nfn a() {}\n```\n\n[go](https://a.example) https://b.example ![p](i.png)\n\n---";

    #[test]
    fn org_is_written() {
        let expected = "* A *b*\none /two/ +three+ ~x~\nnext\n\n#+BEGIN_QUOTE\nsaid\nmore\n#+END_QUOTE\n\n- a\n  1. b\n- [X] c\n\n| h | i\\vert{}j |\n|---+---|\n| 1 | *2* |\n\n\
                        #+BEGIN_SRC rust\nfn a() {}\n#+END_SRC\n\n[[https://a.example][go]] [[https://b.example]] [[i.png]]\n\n-----";
        assert_eq!(Org.write(&markdown(SOURCE)), expected);
        assert_eq!(Org.write(&markdown("![Кот](a.png)")), "#+CAPTION: Кот\n[[a.png]]");
    }

    #[test]
    fn slack_is_written() {
        let expected = "*A b*\n\none _two_ ~three~ `x`\nnext\n\n>said\n>more\n\n• a\n    1. b\n• [x] c\n\n```\n| h | i|j |\n| - | --- |\n| 1 | *2* |\n```\n\n```\nfn a() {}\n```\n\n\
                        go (https://a.example) https://b.example p (i.png)\n\n---";
        assert_eq!(Slack.write(&markdown(SOURCE)), expected);
        assert_eq!(Slack.write(&markdown("a < b & c <b>d</b>")), "a &lt; b &amp; c d");
    }

    #[test]
    fn markdown_reads_back_the_same() {
        let nodes = markdown(SOURCE);
        assert_eq!(markdown(&Markdown.write(&nodes)), nodes);
        for text in ["# no heading", "1. no list", "- no", "+ no", "> no", "a*b*c [x](y) `z`", "snake_case and _x_", "<b>no</b>", "back\\slash \\*", "---", "2 * 3", "Жук & 🚀"] {
            let nodes = [Node::Paragraph(vec![Node::text(text)])];
            assert_eq!(markdown(&Markdown.write(&nodes)), nodes, "{text}: {}", Markdown.write(&nodes));
        }
        assert_eq!(Markdown.write(&[Node::Paragraph(vec![Node::text("snake_case")])]), "snake_case");
        for code in ["a`b", "`", "``` x"] {
            let nodes = [Node::Paragraph(vec![Node::Code(code.into())]), Node::Block { language: "x".into(), text: code.into() }];
            assert_eq!(markdown(&Markdown.write(&nodes)), nodes, "{code}");
        }
    }

    #[test]
    fn a_table_without_a_head_gets_an_empty_one() {
        let table = Node::Table { align: vec![], head: None, rows: vec![vec![vec![Node::text("a")], vec![]], vec![vec![Node::text("b")]]] };
        assert_eq!(Markdown.write(std::slice::from_ref(&table)), "|  |  |\n| --- | --- |\n| a |  |\n| b |  |");
        assert_eq!(Org.write(std::slice::from_ref(&table)), "| a |  |\n| b |  |");
        assert_eq!(Slack.write(&[table]), "```\n| a |  |\n| b |  |\n```");
    }
}
