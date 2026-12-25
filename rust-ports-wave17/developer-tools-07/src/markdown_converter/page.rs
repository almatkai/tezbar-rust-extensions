//! Writes HTML. Word and Google Docs take over styles only when they are in each element.
use super::tree::{Item, Node};
use pulldown_cmark::Alignment;

#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    Html,
    Docs,
    Word,
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The looks of the default template of each program.
fn style(target: Target, tag: &str) -> String {
    let docs = |rest: &str| rest.to_owned();
    let word_heading = |level: u8, size: u8, color: &str, more: &str| format!("mso-style-name:'Heading {level}';font-family:'Calibri Light',sans-serif;font-size:{size}pt;color:{color};{more}");
    let body = "font-family:'Calibri',sans-serif;font-size:11pt;";
    match (target, tag) {
        (Target::Html, _) => String::new(),
        (Target::Docs, tag) => match tag {
            "h1" => docs("font-size:20pt;font-weight:400;color:#000000;"),
            "h2" => docs("font-size:16pt;font-weight:400;color:#000000;"),
            "h3" => docs("font-size:14pt;font-weight:400;color:#434343;"),
            "h4" => docs("font-size:12pt;font-weight:400;color:#666666;"),
            "h5" => docs("font-size:11pt;font-weight:400;color:#666666;"),
            "h6" => docs("font-size:11pt;font-weight:400;font-style:italic;color:#666666;"),
            "p" => docs("font-size:11pt;line-height:1.15;color:#000000;"),
            "li" => docs("font-size:11pt;line-height:1.15;"),
            "code" => docs("font-family:'Courier New',monospace;font-size:10pt;background-color:#f8f9fa;padding:1px 4px;"),
            "pre" => docs("font-family:'Courier New',monospace;font-size:10pt;background-color:#f8f9fa;padding:8px;white-space:pre-wrap;"),
            "a" => docs("color:#1155cc;text-decoration:underline;"),
            "ul" | "ol" => docs("margin-left:0;padding-left:24pt;"),
            "table" => docs("border-collapse:collapse;"),
            "th" | "td" => docs("border:1px solid #000000;padding:5pt;"),
            "blockquote" => docs("border-left:4px solid #d0d0d0;margin-left:0;padding-left:16px;color:#666666;font-style:italic;"),
            "time" => docs("font-size:10pt;font-style:italic;color:#666666;"),
            "badge" => docs("background-color:#e8e8e8;color:#555555;font-size:9pt;font-weight:normal;"),
            _ => String::new(),
        },
        (Target::Word, tag) => match tag {
            "h1" => word_heading(1, 24, "#2F5496", "font-weight:bold;"),
            "h2" => word_heading(2, 18, "#2F5496", "font-weight:bold;"),
            "h3" => word_heading(3, 14, "#1F3763", "font-weight:bold;"),
            "h4" => word_heading(4, 12, "#2F5496", "font-weight:bold;font-style:italic;"),
            "h5" => word_heading(5, 11, "#2F5496", ""),
            "h6" => word_heading(6, 11, "#1F3763", "font-style:italic;"),
            "p" => format!("mso-style-name:'Normal';{body}"),
            "li" => body.to_owned(),
            "code" => docs("font-family:'Consolas','Courier New',monospace;font-size:11pt;"),
            "pre" => docs("mso-style-name:'HTML Preformatted';font-family:'Consolas','Courier New',monospace;font-size:11pt;white-space:pre-wrap;margin-top:12pt;margin-bottom:12pt;"),
            "a" => docs("color:#0563C1;text-decoration:underline;"),
            "table" => docs("border-collapse:collapse;mso-table-layout-alt:fixed;"),
            "th" => docs("border:1pt solid #000000;padding:5pt;font-weight:bold;background-color:#D9E2F3;"),
            "td" => docs("border:1pt solid #000000;padding:5pt;"),
            "blockquote" => docs("border-left:4pt solid #5B9BD5;margin-left:0;padding-left:12pt;color:#595959;font-style:italic;"),
            "time" => docs("font-size:10pt;font-style:italic;color:#666666;mso-bidi-font-style:italic;"),
            "badge" => docs("background-color:#e8e8e8;mso-highlight:#e8e8e8;color:#555555;font-size:9pt;"),
            _ => String::new(),
        },
    }
}

/// An address that runs a program when it is followed stays out of other people's documents.
fn harmless(url: &str) -> bool {
    let start: String = url.chars().filter(|c| !c.is_whitespace() && !c.is_control()).take(12).collect::<String>().to_ascii_lowercase();
    !["javascript:", "vbscript:", "data:text"].iter().any(|scheme| start.starts_with(scheme))
}

pub fn write(nodes: &[Node], target: Target) -> String {
    let body = target.blocks(nodes, 0);
    match target {
        Target::Html => body,
        Target::Docs => format!("<meta charset=\"utf-8\">{body}"),
        Target::Word => format!(
            "<html xmlns:o=\"urn:schemas-microsoft-com:office:office\" xmlns:w=\"urn:schemas-microsoft-com:office:word\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n{body}\n</body>\n</html>"
        ),
    }
}

impl Target {
    fn element(self, tag: &str, more: &str, inner: &str) -> String {
        self.styled(tag, more, &style(self, tag), inner)
    }

    fn styled(self, tag: &str, more: &str, style: &str, inner: &str) -> String {
        let style = if style.is_empty() { String::new() } else { format!(" style=\"{style}\"") };
        format!("<{tag}{more}{style}>{inner}</{tag}>")
    }

    fn blocks(self, nodes: &[Node], depth: usize) -> String {
        let written: Vec<String> = nodes.iter().map(|node| self.block(node, depth)).filter(|block| !block.is_empty()).collect();
        written.join("\n")
    }

    fn block(self, node: &Node, depth: usize) -> String {
        match node {
            Node::Heading(level, inner) => self.element(&format!("h{level}"), "", &self.inline(inner)),
            Node::Paragraph(inner) => {
                let text = self.inline(inner);
                if text.trim().is_empty() { String::new() } else { self.element("p", "", &text) }
            }
            Node::Quote(inner) => self.element("blockquote", "", &format!("\n{}\n", self.blocks(inner, depth))),
            Node::Block { language, text } => {
                let class = if language.is_empty() { String::new() } else { format!(" class=\"language-{}\"", escaped(language)) };
                self.element("pre", "", &self.element("code", &class, &escaped(text)))
            }
            Node::Rule => "<hr>".into(),
            Node::List { start, tight, items } => self.list(*start, *tight, items, depth + 1),
            Node::Table { align, head, rows } => {
                let row = |tag: &str, cells: &Vec<Vec<Node>>| {
                    let cells: String = cells.iter().enumerate().map(|(column, cell)| self.cell(tag, align.get(column), cell)).collect();
                    format!("<tr>{cells}</tr>")
                };
                let mut inner = head.as_ref().map(|head| format!("\n<thead>{}</thead>", row("th", head))).unwrap_or_default();
                if !rows.is_empty() {
                    inner.push_str(&format!("\n<tbody>\n{}\n</tbody>", rows.iter().map(|cells| row("td", cells)).collect::<Vec<_>>().join("\n")));
                }
                self.element("table", "", &format!("{inner}\n"))
            }
            // Raw HTML could do anything where it is pasted.
            Node::Html(_) => String::new(),
            Node::Note(name, inner) => format!("{}\n{}", self.element("p", "", &format!("<sup>{}</sup>", escaped(name))), self.blocks(inner, depth)),
            Node::Time(time) => self.styled("p", "", &style(self, "time"), &escaped(time)),
            other => self.inline(std::slice::from_ref(other)),
        }
    }

    fn list(self, start: Option<u64>, tight: bool, items: &[Item], depth: usize) -> String {
        let tag = if start.is_some() { "ol" } else { "ul" };
        let first = start.filter(|first| *first != 1).map(|first| format!(" start=\"{first}\"")).unwrap_or_default();
        // Word finds the level of an item in a style of its own.
        let level = if start.is_some() { format!("mso-list:l1 level{depth} lfo2;") } else { format!("mso-list:l0 level{depth} lfo1;") };
        let (list_style, item_style) = match self {
            Target::Word => (format!("{level}margin-left:{}pt;", 36 * depth), format!("{}{level}", style(self, "li"))),
            _ => (style(self, tag), style(self, "li")),
        };
        let item = |item: &Item| {
            let mut inner = match item.checked {
                Some(true) => "<input type=\"checkbox\" checked disabled> ".to_owned(),
                Some(false) => "<input type=\"checkbox\" disabled> ".to_owned(),
                None => String::new(),
            };
            for (index, block) in item.blocks.iter().enumerate() {
                if index > 0 {
                    inner.push('\n');
                }
                match block {
                    Node::Paragraph(text) if tight => inner.push_str(&self.inline(text)),
                    block => inner.push_str(&self.block(block, depth)),
                }
            }
            self.styled("li", "", &item_style, &inner)
        };
        let items: Vec<String> = items.iter().map(item).collect();
        self.styled(tag, &first, &list_style, &format!("\n{}\n", items.join("\n")))
    }

    fn cell(self, tag: &str, align: Option<&Alignment>, cell: &[Node]) -> String {
        let align = match align {
            Some(Alignment::Left) => " align=\"left\"",
            Some(Alignment::Center) => " align=\"center\"",
            Some(Alignment::Right) => " align=\"right\"",
            _ => "",
        };
        let mut inner = self.inline(cell);
        if self == Target::Docs {
            // Without its own weight a cell takes over that of the text around the table.
            inner = self.styled("span", "", if tag == "th" { "font-weight:bold;" } else { "font-weight:normal;" }, &inner);
        }
        self.element(tag, align, &inner)
    }

    fn inline(self, nodes: &[Node]) -> String {
        nodes.iter().map(|node| self.piece(node)).collect()
    }

    fn piece(self, node: &Node) -> String {
        match node {
            Node::Text(text) => escaped(text),
            Node::Strong(inner) => self.element("strong", "", &self.inline(inner)),
            Node::Emphasis(inner) => self.element("em", "", &self.inline(inner)),
            Node::Underlined(inner) => self.element("u", "", &self.inline(inner)),
            Node::Deleted(inner) => self.element("del", "", &self.inline(inner)),
            Node::Code(text) => self.element("code", "", &escaped(text)),
            Node::Link(url, inner) if harmless(url) => self.element("a", &format!(" href=\"{}\"", escaped(url)), &self.inline(inner)),
            Node::Link(_, inner) => self.inline(inner),
            Node::Image { url, alt } if harmless(url) => format!("<img src=\"{}\" alt=\"{}\">", escaped(url), escaped(alt)),
            Node::Image { alt, .. } => escaped(alt),
            Node::Break => "<br>\n".into(),
            Node::Reference(name) => format!("<sup>{}</sup>", escaped(name)),
            Node::Badge(tag) => self.styled("span", "", &style(self, "badge"), &escaped(tag)),
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{org, tree::markdown};
    use super::*;

    #[test]
    fn plain_html_has_no_styles() {
        let source = "# A & B\n\none **two** <i>x</i>  \nthree [l](https://a.example/?a=1&b=2)\n\n3. a\n   - b\n4. c\n\n| a | b |\n|:-:|---|\n| 1 | ~~2~~ |\n\n```js\na < b\n```\n\n<script>bad()</script>\n\n---";
        let expected = "<h1>A &amp; B</h1>\n<p>one <strong>two</strong> x<br>\nthree <a href=\"https://a.example/?a=1&amp;b=2\">l</a></p>\n\
                        <ol start=\"3\">\n<li>a\n<ul>\n<li>b</li>\n</ul></li>\n<li>c</li>\n</ol>\n\
                        <table>\n<thead><tr><th align=\"center\">a</th><th>b</th></tr></thead>\n<tbody>\n<tr><td align=\"center\">1</td><td><del>2</del></td></tr>\n</tbody>\n</table>\n\
                        <pre><code class=\"language-js\">a &lt; b</code></pre>\n<hr>";
        assert_eq!(write(&markdown(source), Target::Html), expected);
    }

    #[test]
    fn word_and_docs_get_their_styles() {
        let word = write(&markdown("- a\n  1. b"), Target::Word);
        assert!(word.contains("<ul style=\"mso-list:l0 level1 lfo1;margin-left:36pt;\">") && word.contains("<ol style=\"mso-list:l1 level2 lfo2;margin-left:72pt;\">"), "{word}");
        assert!(word.starts_with("<html xmlns:o=") && word.contains("<body>\n"));
        let docs = write(&markdown("## t\n\n| a |\n|---|\n| 1 |"), Target::Docs);
        assert!(docs.starts_with("<meta charset=\"utf-8\"><h2 style=\"font-size:16pt;"), "{docs}");
        assert!(docs.contains("<span style=\"font-weight:bold;\">a</span></th>") && docs.contains("<span style=\"font-weight:normal;\">1</span></td>"), "{docs}");
    }

    #[test]
    fn dangerous_addresses_are_dropped() {
        assert_eq!(write(&[Node::Link("java\tscript:alert(1)".into(), vec![Node::text("x")])], Target::Html), "x");
        assert_eq!(write(&markdown("[x](https://a.example/\"onclick=)"), Target::Html), "<p><a href=\"https://a.example/&quot;onclick=\">x</a></p>");
    }

    #[test]
    fn org_becomes_html() {
        let html = write(&org::read("* План :work:\n<2026-01-14 Wed>\n_a_ and =b=\n"), Target::Html);
        assert_eq!(html, "<h1>План <span>work</span></h1>\n<p>&lt;2026-01-14 Wed&gt;</p>\n<p><u>a</u> and <code>b</code></p>");
    }
}
