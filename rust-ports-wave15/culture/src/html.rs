//! A small tree for the web pages and feeds this lane reads. It accepts any input: unknown or
//! broken markup gives an odd tree, never an error. Every walk uses its own stack, not recursion.
use tezbar_port_kit::{ui, web};

/// Deeper elements are kept as children of the last allowed one.
const DEPTH: usize = 400;

#[derive(Default)]
pub struct Node {
    /// Lower case; empty for a text.
    pub tag: String,
    attributes: Vec<(String, String)>,
    children: Vec<usize>,
    text: String,
}

impl Node {
    pub fn attribute(&self, name: &str) -> &str {
        self.attributes.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str()).unwrap_or_default()
    }

    pub fn has_class(&self, name: &str) -> bool {
        self.attribute("class").split_ascii_whitespace().any(|c| c == name)
    }

    /// `is("span", "ipa")`; an empty tag or class matches anything.
    pub fn is(&self, tag: &str, class: &str) -> bool {
        !self.tag.is_empty() && (tag.is_empty() || self.tag == tag) && (class.is_empty() || self.has_class(class))
    }
}

pub struct Tree(Vec<Node>);

enum Step {
    Enter(usize),
    Leave(usize),
}

impl Tree {
    pub const ROOT: usize = 0;

    pub fn parse(html: &str) -> Self {
        Self::read(html, false)
    }

    /// For feeds and records: no element ends by itself, and CDATA is text.
    pub fn xml(text: &str) -> Self {
        Self::read(text, true)
    }

    fn read(html: &str, xml: bool) -> Self {
        let mut tree = Self(vec![Node { tag: "#root".into(), ..Node::default() }]);
        let mut open = vec![Self::ROOT];
        let mut rest = html;
        while let Some(at) = rest.find('<') {
            tree.push_text(&open, &rest[..at]);
            rest = &rest[at..];
            if let Some(comment) = rest.strip_prefix("<!--") {
                rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
                continue;
            }
            if let Some(data) = rest.strip_prefix("<![CDATA[").filter(|_| xml) {
                let end = data.find("]]>").unwrap_or(data.len());
                tree.push_node(&open, Node { text: data[..end].to_owned(), ..Node::default() });
                rest = data.get(end + 3..).unwrap_or_default();
                continue;
            }
            let tag = &rest[1..];
            let end = tag
                .starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'))
                .then(|| tag_end(tag))
                .flatten();
            let Some(end) = end else {
                tree.push_text(&open, "<");
                rest = tag;
                continue;
            };
            let inside = &tag[..end];
            rest = &tag[end + 1..];
            if inside.starts_with(['!', '?']) {
                continue;
            }
            if let Some(name) = inside.strip_prefix('/') {
                let name = name.trim().to_ascii_lowercase();
                if let Some(depth) = open.iter().rposition(|id| tree.0[*id].tag == name).filter(|d| *d > 0) {
                    open.truncate(depth);
                }
                continue;
            }
            let length = inside.find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | ':')).unwrap_or(inside.len());
            let name = inside[..length].to_ascii_lowercase();
            // An open <p> or <li> ends where the next one starts.
            let closes = !xml && matches!(name.as_str(), "p" | "li" | "option" | "dt" | "dd");
            if closes && open.last().is_some_and(|top| tree.0[*top].tag == name) {
                open.pop();
            }
            // A <p> also ends one that has other elements open, unless a table is between them.
            if !xml && name == "p" {
                let last = open.iter().rposition(|id| matches!(tree.0[*id].tag.as_str(), "p" | "table" | "td" | "th"));
                if let Some(at) = last.filter(|at| tree.0[open[*at]].tag == "p") {
                    open.truncate(at);
                }
            }
            let id = tree.0.len();
            tree.0.push(Node { attributes: attributes(&inside[length..]), tag: name.clone(), ..Node::default() });
            if let Some(parent) = open.last() {
                tree.0[*parent].children.push(id);
            }
            if !xml && matches!(name.as_str(), "script" | "style" | "textarea" | "title") {
                rest = after_raw_text(rest, &name);
                continue;
            }
            let void = !xml && matches!(
                name.as_str(),
                "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "source" | "track" | "wbr"
            );
            if !void && !inside.ends_with('/') && open.len() < DEPTH {
                open.push(id);
            }
        }
        tree.push_text(&open, rest);
        tree
    }

    fn push_text(&mut self, open: &[usize], raw: &str) {
        if !raw.is_empty() {
            self.push_node(open, Node { text: unescape(raw), ..Node::default() });
        }
    }

    fn push_node(&mut self, open: &[usize], node: Node) {
        let Some(parent) = open.last() else { return };
        let id = self.0.len();
        self.0[*parent].children.push(id);
        self.0.push(node);
    }

    pub fn node(&self, id: usize) -> &Node {
        &self.0[id]
    }

    /// Elements below `from` in document order. Does not look inside a match.
    pub fn all(&self, from: usize, wanted: impl Fn(&Node) -> bool) -> Vec<usize> {
        let mut found = vec![];
        let mut stack: Vec<usize> = self.0[from].children.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            if wanted(&self.0[id]) {
                found.push(id);
            } else {
                stack.extend(self.0[id].children.iter().rev());
            }
        }
        found
    }

    pub fn first(&self, from: usize, wanted: impl Fn(&Node) -> bool) -> Option<usize> {
        let mut stack: Vec<usize> = self.0[from].children.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            if wanted(&self.0[id]) {
                return Some(id);
            }
            stack.extend(self.0[id].children.iter().rev());
        }
        None
    }

    fn walk(&self, from: usize, skip: impl Fn(&Node) -> bool, mut visit: impl FnMut(&Node, bool)) {
        let mut stack = vec![Step::Enter(from)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Leave(id) => visit(&self.0[id], false),
                Step::Enter(id) if skip(&self.0[id]) => {}
                Step::Enter(id) => {
                    visit(&self.0[id], true);
                    // A text has no end of its own.
                    if !self.0[id].tag.is_empty() {
                        stack.push(Step::Leave(id));
                    }
                    stack.extend(self.0[id].children.iter().rev().map(|child| Step::Enter(*child)));
                }
            }
        }
    }

    /// Readable text: one line per block, single spaces, no soft hyphens.
    pub fn text(&self, from: usize, skip: impl Fn(&Node) -> bool) -> String {
        let mut out = String::new();
        self.walk(from, skip, |node, enter| {
            if enter {
                push_words(&mut out, &node.text);
            }
            if breaks_line(&node.tag) {
                out.push('\n');
            }
        });
        tidy(&out)
    }

    /// The text of an element on one line.
    pub fn line(&self, from: usize) -> String {
        self.text(from, |_| false).replace('\n', " ")
    }
}

/// Markdown of an element: bold, italic, links, headings, lists and line breaks. The rest is plain text.
pub fn markdown(tree: &Tree, from: usize, skip: impl Fn(&Node) -> bool) -> String {
    let mut out = String::new();
    tree.walk(from, skip, |node, enter| {
        let mark = match node.tag.as_str() {
            "" => {
                let mut words = String::new();
                push_words(&mut words, &node.text);
                out.push_str(&ui::escape_markdown(&words));
                return;
            }
            "b" | "strong" => "**",
            "i" | "em" => "*",
            "a" => {
                if let Some(link) = web::safe_link(node.attribute("href")) {
                    match enter {
                        true => out.push('['),
                        false => out.push_str(&format!("]({})", link.replace('(', "%28").replace(')', "%29"))),
                    }
                }
                return;
            }
            "h1" | "h2" | "h3" | "h4" if enter => "\n### ",
            "li" if enter => "\n- ",
            tag if breaks_line(tag) => "\n",
            _ => return,
        };
        out.push_str(mark);
    });
    tidy(&out).replace('\n', "\n\n")
}

fn breaks_line(tag: &str) -> bool {
    matches!(tag, "br" | "p" | "div" | "li" | "ul" | "ol" | "dl" | "dt" | "dd" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "section")
}

fn push_words(out: &mut String, text: &str) {
    for c in text.chars() {
        if !c.is_whitespace() {
            out.push(c);
        } else if !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
    }
}

fn tidy(text: &str) -> String {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines.collect::<Vec<_>>().join("\n").replace('\u{ad}', "")
}

/// Where a tag ends. A ">" inside a quoted attribute does not count.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in tag.bytes().enumerate().take(64 * 1024) {
        match (quote, byte) {
            (None, b'>') => return Some(at),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    // An unbalanced quote: take the first ">" there is.
    tag.bytes().take(64 * 1024).position(|b| b == b'>')
}

fn attributes(mut rest: &str) -> Vec<(String, String)> {
    let mut found = vec![];
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/' || c == '=');
        if rest.is_empty() {
            return found;
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(rest.len());
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            let start = usize::from(quote.is_some());
            let close = after[start..].find(|c: char| quote.map_or(c.is_whitespace(), |q| c == q));
            let length = close.unwrap_or(after.len() - start);
            value = &after[start..start + length];
            rest = after[start + length..].trim_start_matches(|c| Some(c) == quote);
        }
        found.push((name, unescape(value)));
    }
}

/// Skips the contents of a script or a similar element, which are not markup.
fn after_raw_text<'a>(rest: &'a str, name: &str) -> &'a str {
    let mut at = 0;
    while let Some(found) = rest[at..].find("</") {
        let close = at + found + 2;
        if rest.get(close..close + name.len()).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return rest[close..].find('>').map_or("", |end| &rest[close + end + 1..]);
        }
        at = close;
    }
    ""
}

/// Replaces character references. Unknown ones stay as they are.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let decoded = end.and_then(|end| Some((reference(&rest[1..end])?, end)));
        match decoded {
            Some((c, end)) => {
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

fn reference(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "shy" => '\u{ad}',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "bdquo" => '„',
        "laquo" => '«',
        "raquo" => '»',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "auml" => 'ä',
        "ouml" => 'ö',
        "uuml" => 'ü',
        "Auml" => 'Ä',
        "Ouml" => 'Ö',
        "Uuml" => 'Ü',
        "szlig" => 'ß',
        "sect" => '§',
        "deg" => '°',
        "ordm" => 'º',
        "ordf" => 'ª',
        "middot" => '·',
        "bull" => '•',
        "frac12" => '½',
        "frac14" => '¼',
        "frac34" => '¾',
        "aacute" => 'á',
        "agrave" => 'à',
        "acirc" => 'â',
        "atilde" => 'ã',
        "ccedil" => 'ç',
        "eacute" => 'é',
        "egrave" => 'è',
        "ecirc" => 'ê',
        "iacute" => 'í',
        "ntilde" => 'ñ',
        "oacute" => 'ó',
        "ocirc" => 'ô',
        "otilde" => 'õ',
        "uacute" => 'ú',
        "Aacute" => 'Á',
        "Agrave" => 'À',
        "Acirc" => 'Â',
        "Atilde" => 'Ã',
        "Ccedil" => 'Ç',
        "Eacute" => 'É',
        "Ecirc" => 'Ê',
        "Iacute" => 'Í',
        "Ntilde" => 'Ñ',
        "Oacute" => 'Ó',
        "Ocirc" => 'Ô',
        "Otilde" => 'Õ',
        "Uacute" => 'Ú',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(html: &str) -> String {
        Tree::parse(html).text(Tree::ROOT, |_| false)
    }

    fn xml_text(xml: &str) -> String {
        Tree::xml(xml).text(Tree::ROOT, |_| false)
    }

    #[test]
    fn feeds_keep_links_titles_and_cdata() {
        let feed = "<?xml version='1.0'?><rss><item><title>A &amp; <![CDATA[<b> & ]]>B</title><link>https://x.org/a</link><dc:date>1</dc:date></item><item><title>Ж</title></item></rss>";
        let tree = Tree::xml(feed);
        let found: Vec<_> = tree.all(Tree::ROOT, |n| n.is("item", "")).into_iter().map(|i| tree.line(i)).collect();
        assert_eq!(found, ["A & <b> & Bhttps://x.org/a1", "Ж"]);
        let date = tree.first(Tree::ROOT, |n| n.is("dc:date", "")).map(|d| tree.line(d));
        assert_eq!(date.as_deref(), Some("1"));
    }

    #[test]
    fn elements_are_found_by_tag_and_class() {
        let tree = Tree::parse("<div class='a b'><p>one<p>two <span class=\"ipa\" title='x > y'>[ˈa]</span></div><div class=c>three</div>");
        let box_ = tree.first(Tree::ROOT, |n| n.is("div", "b")).unwrap();
        let lines: Vec<_> = tree.all(box_, |n| n.is("p", "")).into_iter().map(|p| tree.line(p)).collect();
        assert_eq!(lines, ["one", "two [ˈa]"]);
        let ipa = tree.first(Tree::ROOT, |n| n.is("span", "ipa")).unwrap();
        assert_eq!(tree.node(ipa).attribute("title"), "x > y");
        assert!(tree.first(Tree::ROOT, |n| n.is("", "ip")).is_none());
        assert_eq!(tree.line(tree.first(Tree::ROOT, |n| n.is("div", "c")).unwrap()), "three");
    }

    #[test]
    fn text_has_lines_and_no_code() {
        assert_eq!(text("<p>L&ouml;f&shy;fel&nbsp;\n  2 &lt; 3</p><script>a < b </p></script><li>да 😀<br>x"), "Löffel 2 < 3\nда 😀\nx");
        assert_eq!(text("<!-- <p>no</p> -->yes<!doctype html>"), "yes");
        assert_eq!(text("a &amp;lt; &#39;b&#x27; &wat; & é &"), "a &lt; 'b' &wat; & é &");
        assert_eq!(text("&#99999999;&#xD800;&ünïcödé;"), "&#99999999;&#xD800;&ünïcödé;");
    }

    #[test]
    fn broken_markup_is_survived() {
        for bad in ["", "<![CDATA[", "<?", "<", "<a", "<a href=", "<a href='", "</", "</p>", "< b", "<ж>", "<!--", "<script>", "<script></scri", "<a =\"\">x", "<p 'ж>я", "<style></😀"] {
            text(bad);
            xml_text(bad);
            markdown(&Tree::parse(bad), Tree::ROOT, |_| false);
        }
        let deep = "<div>".repeat(50_000) + "дно" + &"</b>".repeat(50_000);
        assert_eq!(text(&deep), "дно");
    }

    #[test]
    fn fragments_become_safe_markdown() {
        let html = "In <strong>2013</strong>, a_b <a href=\"https://example.com/a_(b)\" target=\"_blank\">see *this*</a> and <a href='javascript:x()'>that</a>.<br>End";
        let expected = "In **2013**, a\\_b [see \\*this\\*](https://example.com/a_%28b%29) and that\\.\n\nEnd";
        let tree = Tree::parse(html);
        assert_eq!(markdown(&tree, Tree::ROOT, |_| false), expected);
        let tree = Tree::parse("<h2>One</h2><ul><li>a<li>b</ul><p class=x>no</p>");
        assert_eq!(markdown(&tree, Tree::ROOT, |n| n.has_class("x")), "### One\n\n- a\n\n- b");
    }
}