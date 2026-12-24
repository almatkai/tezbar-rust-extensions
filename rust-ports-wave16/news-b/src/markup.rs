//! A small forgiving reader for web pages and XML feeds.
//!
//! It keeps going on broken input, limits the size and depth of the tree, and never loads anything
//! the document refers to.
use tezbar_port_kit::{ui, web};

const MAX_NODES: usize = 250_000;
const MAX_DEPTH: usize = 100;
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];
const INLINE: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "big", "cite", "code", "del", "em", "font", "i", "ins", "kbd", "mark", "q", "s",
    "small", "span", "strike", "strong", "sub", "sup", "time", "tt", "u", "var", "wbr",
];
const HIDDEN: &[&str] = &[
    "button", "form", "head", "iframe", "noscript", "object", "script", "select", "style", "svg", "template", "textarea",
];

#[derive(Default)]
struct Node {
    /// Empty for text.
    name: String,
    text: String,
    attrs: Vec<(String, String)>,
    children: Vec<usize>,
}

pub struct Doc(Vec<Node>);

/// The element every document starts with.
pub const ROOT: usize = 0;

impl Doc {
    pub fn html(source: &str) -> Self {
        Reader::new(false).read(source)
    }

    pub fn xml(source: &str) -> Self {
        Reader::new(true).read(source)
    }

    pub fn name(&self, id: usize) -> &str {
        &self.0[id].name
    }

    pub fn attr(&self, id: usize, name: &str) -> &str {
        let found = self.0[id].attrs.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str()).unwrap_or_default()
    }

    pub fn has_class(&self, id: usize, class: &str) -> bool {
        self.attr(id, "class").split_whitespace().any(|name| name == class)
    }

    pub fn children(&self, id: usize) -> &[usize] {
        &self.0[id].children
    }

    pub fn child(&self, id: usize, name: &str) -> Option<usize> {
        self.children(id).iter().copied().find(|child| self.name(*child) == name)
    }

    /// Everything below `id` in document order.
    pub fn below(&self, id: usize) -> Vec<usize> {
        self.below_until(id, |_| false)
    }

    /// Like `below`, without the contents of the elements `stop` picks.
    pub fn below_until(&self, id: usize, stop: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut found = vec![];
        let mut next: Vec<usize> = self.children(id).iter().rev().copied().collect();
        while let Some(id) = next.pop() {
            found.push(id);
            if !stop(id) {
                next.extend(self.children(id).iter().rev());
            }
        }
        found
    }

    pub fn first(&self, id: usize, matches: impl Fn(usize) -> bool) -> Option<usize> {
        self.below(id).into_iter().find(|id| matches(*id))
    }

    /// The characters below `id` as they are. For feeds, whose fields contain a whole HTML text.
    pub fn raw(&self, id: usize) -> String {
        self.below(id).into_iter().map(|id| self.0[id].text.as_str()).collect::<String>().trim().to_owned()
    }

    /// The readable words below `id` on one line.
    pub fn text(&self, id: usize) -> String {
        let mut out = String::new();
        self.words(id, &mut out);
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn words(&self, id: usize, out: &mut String) {
        let node = &self.0[id];
        if HIDDEN.contains(&node.name.as_str()) {
            return;
        }
        let apart = !node.name.is_empty() && !INLINE.contains(&node.name.as_str());
        if apart {
            out.push(' ');
        }
        out.push_str(&node.text);
        for child in &node.children {
            self.words(*child, out);
        }
        if apart {
            out.push(' ');
        }
    }

    pub fn markdown(&self, id: usize, images: bool) -> String {
        let mut writer = Writer { doc: self, images, nested: false, out: String::new() };
        writer.children(id, 0);
        writer.out.trim().to_owned()
    }
}

/// The words of an HTML fragment on one line.
pub fn plain(html: &str) -> String {
    Doc::html(html).text(ROOT)
}

/// An HTML fragment as Markdown. Text is escaped and unsafe links become plain text.
pub fn markdown(html: &str) -> String {
    Doc::html(html).markdown(ROOT, false)
}

/// A headline that may contain simple formatting or doubly encoded characters. Something like
/// `Vec<T>` is not formatting and stays.
pub fn title(raw: &str) -> String {
    const FORMAT: &[&str] = &["a", "b", "br", "code", "em", "i", "span", "strong", "sub", "sup", "u"];
    let mut out = String::new();
    let mut rest = raw;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let inner = rest[1..].strip_prefix('/').unwrap_or(&rest[1..]);
        let name: String = inner.chars().take_while(char::is_ascii_alphanumeric).collect();
        match rest.find('>') {
            Some(end) if FORMAT.contains(&name.to_ascii_lowercase().as_str()) => rest = &rest[end + 1..],
            _ => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    match ui::clean_line(&decode(&out), 1200) {
        line if line.is_empty() => "Untitled".into(),
        line => line,
    }
}

/// `[label](target)`, or only the label when the target is not a web link.
pub fn link(label: &str, target: &str) -> String {
    let label = ui::escape_markdown(&ui::clean_line(label, 2000));
    match web::safe_link(target) {
        Some(url) if !label.is_empty() => format!("[{label}]({})", bracket(&url)),
        _ => label,
    }
}

fn bracket(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29").replace(' ', "%20").replace('<', "%3C").replace('>', "%3E")
}

pub fn image(label: &str, target: &str) -> Option<String> {
    let url = web::safe_link(target).filter(|url| url.starts_with("https://"))?;
    Some(format!("![{}]({})", ui::escape_markdown(&ui::clean_line(label, 300)), bracket(&url)))
}

struct Writer<'a> {
    doc: &'a Doc,
    images: bool,
    /// The output is placed inside a line, so a leading space counts.
    nested: bool,
    out: String,
}

impl Writer<'_> {
    fn children(&mut self, id: usize, depth: usize) {
        let doc = self.doc;
        for child in doc.children(id) {
            self.node(*child, depth);
        }
    }

    fn inner(&self, id: usize, depth: usize) -> String {
        let mut writer = Writer { doc: self.doc, images: self.images, nested: true, out: String::new() };
        writer.children(id, depth);
        writer.out
    }

    fn block(&mut self) {
        let kept = self.out.trim_end_matches([' ', '\n']).len();
        self.out.truncate(kept);
        if kept > 0 {
            self.out.push_str("\n\n");
        }
    }

    fn line(&mut self) {
        let kept = self.out.trim_end_matches([' ', '\n']).len();
        self.out.truncate(kept);
        if kept > 0 {
            self.out.push('\n');
        }
    }

    fn words(&mut self, text: &str) {
        for part in text.split_inclusive(char::is_whitespace) {
            let word = part.trim_end();
            self.out.push_str(&ui::escape_markdown(word));
            let gap = word.len() < part.len();
            let fresh = if self.out.is_empty() { self.nested } else { !self.out.ends_with([' ', '\n']) };
            if gap && fresh {
                self.out.push(' ');
            }
        }
    }

    /// Formatting marks have to touch the words they belong to.
    fn wrap(&mut self, id: usize, depth: usize, mark: &str) {
        let inner = self.inner(id, depth);
        let words = inner.trim();
        if words.is_empty() || words.contains('\n') {
            self.out.push_str(&inner);
            return;
        }
        let lead = if inner.starts_with(' ') && !self.out.ends_with([' ', '\n']) { " " } else { "" };
        let tail = if inner.ends_with(' ') { " " } else { "" };
        self.out.push_str(&format!("{lead}{mark}{words}{mark}{tail}"));
    }

    fn node(&mut self, id: usize, depth: usize) {
        let doc = self.doc;
        let name = doc.name(id);
        match name {
            "" => self.words(&doc.0[id].text),
            hidden if HIDDEN.contains(&hidden) => {}
            "br" => self.out.push_str("  \n"),
            "hr" => {
                self.block();
                self.out.push_str("---\n\n");
            }
            "strong" | "b" => self.wrap(id, depth, "**"),
            "em" | "i" => self.wrap(id, depth, "*"),
            "a" => {
                let label = doc.text(id);
                if label.is_empty() {
                    self.children(id, depth);
                } else {
                    self.out.push_str(&link(&label, doc.attr(id, "href")));
                }
            }
            "img" => {
                if let Some(image) = image(doc.attr(id, "alt"), doc.attr(id, "src")).filter(|_| self.images) {
                    self.block();
                    self.out.push_str(&image);
                    self.block();
                }
            }
            "code" => {
                let code = doc.raw(id).replace('`', "'");
                if !code.is_empty() {
                    self.out.push_str(&format!("`{}`", ui::clean_line(&code, 4000)));
                }
            }
            "pre" => {
                self.block();
                self.out.push_str(&format!("```\n{}\n```\n\n", doc.raw(id).replace("```", "'''")));
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name[1..].parse::<usize>().unwrap_or(3).clamp(2, 5);
                let words = doc.text(id);
                self.block();
                if !words.is_empty() {
                    self.out.push_str(&format!("{} {}\n\n", "#".repeat(level), ui::escape_markdown(&words)));
                }
            }
            "blockquote" => {
                let inner = self.inner(id, depth);
                self.block();
                for line in inner.trim().lines() {
                    self.out.push_str(&format!("> {line}\n"));
                }
                self.block();
            }
            "ul" | "ol" => self.list(id, depth, name == "ol"),
            "td" | "th" => {
                self.children(id, depth);
                self.out.push(' ');
            }
            "tr" => {
                self.children(id, depth);
                self.line();
                self.out.push('\n');
            }
            inline if INLINE.contains(&inline) => self.children(id, depth),
            _ => {
                self.block();
                self.children(id, depth);
                self.block();
            }
        }
    }

    fn list(&mut self, id: usize, depth: usize, ordered: bool) {
        if depth == 0 { self.block() } else { self.line() }
        let doc = self.doc;
        let mut number = 0;
        for item in doc.children(id).iter().copied() {
            // Words that stand in a list without an item still count.
            let inner = match doc.name(item) {
                "" => ui::escape_markdown(doc.0[item].text.trim()),
                _ => self.inner(item, depth + 1),
            };
            let words = inner.trim();
            if words.is_empty() {
                continue;
            }
            number += 1;
            let mark = if ordered { format!("{number}.") } else { "-".into() };
            // A list inside an item is indented so that it stays part of the item.
            let mut lines = words.lines().filter(|line| !line.trim().is_empty());
            self.out.push_str(&format!("{mark} {}\n", lines.next().unwrap_or_default().trim_end()));
            for line in lines {
                self.out.push_str(&format!("   {}\n", line.trim_end()));
            }
        }
        if depth == 0 {
            self.block();
        }
    }
}

struct Reader {
    xml: bool,
    nodes: Vec<Node>,
    open: Vec<usize>,
}

struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
    empty: bool,
    /// Bytes from `<` to the end of the tag.
    length: usize,
}

impl Reader {
    fn new(xml: bool) -> Self {
        Self { xml, nodes: vec![Node { name: "#document".into(), ..Node::default() }], open: vec![ROOT] }
    }

    fn read(mut self, source: &str) -> Doc {
        let mut rest = source;
        while !rest.is_empty() && self.nodes.len() < MAX_NODES {
            let start = rest.find('<').unwrap_or(rest.len());
            self.text(&rest[..start], true);
            rest = self.markup(&rest[start..]);
        }
        Doc(self.nodes)
    }

    /// Reads one piece of markup at the start of `rest` and returns what follows.
    fn markup<'a>(&mut self, rest: &'a str) -> &'a str {
        let after = |mark: &str, from: usize| rest[from..].find(mark).map_or("", |at| &rest[from + at + mark.len()..]);
        if rest.is_empty() {
            return rest;
        }
        if rest.starts_with("<!--") {
            return after("-->", 4);
        }
        if let Some(inner) = rest.strip_prefix("<![CDATA[").filter(|_| self.xml) {
            let end = inner.find("]]>").unwrap_or(inner.len());
            self.text(&inner[..end], false);
            return after("]]>", 9);
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            return after(">", 2);
        }
        if let Some(inner) = rest.strip_prefix("</") {
            let end = inner.find('>').unwrap_or(inner.len());
            let name = inner[..end].trim();
            if self.xml { self.close(name) } else { self.close(&name.to_ascii_lowercase()) }
            return after(">", 2);
        }
        let starts = |c: char| c.is_alphabetic() || (self.xml && c == '_');
        if !rest[1..].starts_with(starts) {
            self.text("<", false);
            return &rest[1..];
        }
        let tag = self.tag(rest);
        let rest = &rest[tag.length..];
        self.element(tag, rest)
    }

    fn tag(&self, rest: &str) -> Tag {
        let bytes = rest.as_bytes();
        let ends = |byte: u8| byte.is_ascii_whitespace() || byte == b'>' || byte == b'/';
        let skip = |mut at: usize, stop: &dyn Fn(u8) -> bool| {
            while at < bytes.len() && !stop(bytes[at]) {
                at += 1;
            }
            at
        };
        let case = |name: &str| if self.xml { name.to_owned() } else { name.to_ascii_lowercase() };
        let mut at = skip(1, &ends);
        let mut tag = Tag { name: case(&rest[1..at]), attrs: vec![], empty: false, length: 0 };
        while at < bytes.len() && bytes[at] != b'>' {
            tag.empty = bytes[at] == b'/';
            if ends(bytes[at]) {
                at += 1;
                continue;
            }
            let start = at;
            at = skip(at + 1, &|byte| ends(byte) || byte == b'=');
            let name = case(&rest[start..at]);
            let equals = skip(at, &|byte| !byte.is_ascii_whitespace());
            let mut value = String::new();
            if bytes.get(equals) == Some(&b'=') {
                let from = skip(equals + 1, &|byte| !byte.is_ascii_whitespace());
                let quote = bytes.get(from).copied().filter(|byte| matches!(byte, b'"' | b'\''));
                let (from, to) = match quote {
                    Some(quote) => (from + 1, skip(from + 1, &|byte| byte == quote)),
                    None => (from, skip(from, &|byte| byte.is_ascii_whitespace() || byte == b'>')),
                };
                value = decode(&rest[from..to]);
                at = (to + usize::from(quote.is_some())).min(bytes.len());
            }
            if tag.attrs.len() < 64 {
                tag.attrs.push((name, value));
            }
        }
        tag.length = (at + 1).min(bytes.len());
        tag
    }

    fn element<'a>(&mut self, tag: Tag, rest: &'a str) -> &'a str {
        let name = tag.name;
        if !self.xml {
            self.imply(&name);
        }
        let id = self.add(Node { name: name.clone(), attrs: tag.attrs, ..Node::default() });
        if !self.xml && matches!(name.as_str(), "script" | "style" | "textarea" | "title") {
            let end = rest
                .match_indices("</")
                .find(|(at, _)| rest[at + 2..].get(..name.len()).is_some_and(|word| word.eq_ignore_ascii_case(&name)))
                .map_or(rest.len(), |(at, _)| at);
            let text = if name == "title" { decode(&rest[..end]) } else { rest[..end].to_owned() };
            self.nodes.push(Node { text, ..Node::default() });
            let child = self.nodes.len() - 1;
            self.nodes[id].children.push(child);
            return rest[end..].find('>').map_or("", |at| &rest[end + at + 1..]);
        }
        let empty = if self.xml { tag.empty } else { VOID.contains(&name.as_str()) };
        if !empty && self.open.len() < MAX_DEPTH {
            self.open.push(id);
        }
        rest
    }

    fn add(&mut self, node: Node) -> usize {
        let id = self.nodes.len();
        let parent = self.open.last().copied().unwrap_or(ROOT);
        self.nodes.push(node);
        self.nodes[parent].children.push(id);
        id
    }

    fn text(&mut self, text: &str, encoded: bool) {
        if !text.is_empty() {
            let text = if encoded { decode(text) } else { text.to_owned() };
            self.add(Node { text, ..Node::default() });
        }
    }

    /// HTML lets authors leave out some closing tags.
    fn imply(&mut self, name: &str) {
        let (ends, within): (&[&str], &[&str]) = match name {
            "li" => (&["li"], &["ul", "ol"]),
            "td" | "th" => (&["td", "th"], &["tr", "table"]),
            "tr" => (&["tr"], &["table"]),
            "dt" | "dd" => (&["dt", "dd"], &["dl"]),
            "p" | "div" | "ul" | "ol" | "table" | "blockquote" | "pre" | "section" | "article" | "h1" | "h2" | "h3"
            | "h4" | "h5" | "h6" | "hr" => (&["p"], &["div", "td", "th", "li", "blockquote", "section", "article"]),
            _ => return,
        };
        let found = self.open.iter().rposition(|id| {
            let open = self.nodes[*id].name.as_str();
            ends.contains(&open) || within.contains(&open)
        });
        if let Some(at) = found.filter(|at| ends.contains(&self.nodes[self.open[*at]].name.as_str())) {
            self.open.truncate(at);
        }
    }

    fn close(&mut self, name: &str) {
        let found = self.open.iter().rposition(|id| {
            let open = self.nodes[*id].name.as_str();
            open == name || (!self.xml && open == "table")
        });
        if let Some(at) = found.filter(|at| *at > 0 && self.nodes[self.open[*at]].name == name) {
            self.open.truncate(at);
        }
    }
}

/// Replaces character references once.
pub fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|byte| byte == b';');
        match end.and_then(|end| Some((entity(&rest[1..end])?, end))) {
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

fn entity(name: &str) -> Option<char> {
    /// The names of U+00A0 to U+00FF.
    const LATIN: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg plusmn \
        sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest Agrave Aacute Acirc \
        Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute \
        Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml \
        aring aelig ccedil egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde \
        ouml divide oslash ugrave uacute ucirc uuml yacute thorn yuml";
    /// What pages mean when they refer to the unused codes 145 to 151.
    const OLD: [char; 7] = ['‘', '’', '“', '”', '•', '–', '—'];
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return match code {
            145..=151 => Some(OLD[(code - 145) as usize]),
            133 => Some('…'),
            _ => char::from_u32(code).filter(|c| *c != '\0'),
        };
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "lsquo" => '‘',
        "rsquo" => '’',
        "sbquo" => '‚',
        "ldquo" => '“',
        "rdquo" => '”',
        "bdquo" => '„',
        "lsaquo" => '‹',
        "rsaquo" => '›',
        "bull" => '•',
        "euro" => '€',
        "trade" => '™',
        "ensp" | "emsp" | "thinsp" => ' ',
        "zwj" => '\u{200d}',
        "zwnj" => '\u{200c}',
        "rarr" => '→',
        "larr" => '←',
        "minus" => '−',
        "oelig" => 'œ',
        "OElig" => 'Œ',
        "scaron" => 'š',
        "Scaron" => 'Š',
        name => {
            let at = LATIN.split_whitespace().position(|known| known == name)?;
            char::from_u32(0xA0 + u32::try_from(at).ok()?)?
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_replaced_once() {
        assert_eq!(decode("a &amp;amp; b &#8217; &#x1F389; &uuml;&yuml;&nbsp;&#150;"), "a &amp; b ’ 🎉 üÿ\u{a0}–");
        assert_eq!(decode("AT&T &unknown; &#xD800; &#0; & &; 🎉&"), "AT&T &unknown; &#xD800; &#0; & &; 🎉&");
    }

    #[test]
    fn broken_pages_are_still_read() {
        let doc = Doc::html("<UL><LI Class='a b'>one<li>two <b>bold</UL><p>x<p>y</div></table>< 5 <3 <td foo=\"1>");
        let items: Vec<_> = doc.below(ROOT).into_iter().filter(|id| doc.name(*id) == "li").collect();
        assert_eq!(items.len(), 2);
        assert!(doc.has_class(items[0], "b"));
        assert_eq!(doc.text(ROOT), "one two bold x y< 5 <3");
        for odd in ["", "<", "<a", "<a b", "<a b=", "<a b='", "</", "<!--", "<![CDATA[", "<title>", "&", "<é>🎉<ü a=é/>"] {
            Doc::html(odd).markdown(ROOT, true);
            Doc::xml(odd).text(ROOT);
        }
        let deep = "<div>".repeat(50_000) + "x" + &"</div>".repeat(50_000);
        assert_eq!(plain(&deep), "x");
        assert_eq!(markdown(&("<ul><li>".repeat(3000) + "x")).trim_start_matches(['-', ' ']), "x");
    }

    #[test]
    fn scripts_are_not_text() {
        let doc = Doc::html("<title>A &amp; B</title><script>if (a<b) '</div>'</SCRIPT><p>Да</p><style>p{}</style>");
        assert_eq!(doc.text(ROOT), "A & B Да");
    }

    #[test]
    fn xml_keeps_its_names_and_sections() {
        let doc = Doc::xml("<?xml version='1.0'?><a xmlns:x='u'><x:B c=\"1 &lt; 2\"/><![CDATA[<p>&amp;</p>]]> &lt;i&gt;</a>");
        let a = doc.child(ROOT, "a").unwrap();
        assert_eq!(doc.attr(doc.child(a, "x:B").unwrap(), "c"), "1 < 2");
        assert_eq!(doc.raw(a), "<p>&amp;</p> <i>");
    }

    #[test]
    fn html_becomes_safe_markdown() {
        let html = "<h1>Big *news*</h1><p>Hello <strong> bold </strong>and <a href='https://e.org/a(b)'>a [link]</a>, \
            <a href='javascript:x'>bad</a><img src='https://t.org/p.gif'></p><ul><li>one<ul><li>two</li></ul></li></ul>\
            <blockquote><p>said</p></blockquote><ol><li>x</li><li>y</li></ol><pre>a\n  b</pre>";
        let expected = "## Big \\*news\\*\n\nHello **bold** and [a \\[link\\]](https://e.org/a%28b%29), bad\n\n\
            - one\n   - two\n\n> said\n\n1. x\n2. y\n\n```\na\n  b\n```";
        assert_eq!(markdown(html), expected);
        let picture = Doc::html("<img alt='A cat' src='https://e.org/c.png'><img src='http://e.org/d.png'>");
        assert_eq!(picture.markdown(ROOT, true), "![A cat](https://e.org/c.png)");
    }

    #[test]
    fn headlines_keep_what_is_not_formatting() {
        assert_eq!(title(" Why <b>Vec<T></b> &amp;amp;\n <3 "), "Why Vec<T> &amp; <3");
        assert_eq!(title("<script>x</script> Ж"), "<script>x</script> Ж");
        assert_eq!(title(""), "Untitled");
        assert!(title(&"🎉".repeat(5000)).len() <= 1200);
    }
}
