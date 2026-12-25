//! A small forgiving reader that turns web text into markdown.
//!
//! It keeps going on broken input, limits the size and depth of the tree, and never loads anything
//! the document refers to.
use tezbar_port_kit::{ui, web};

const MAX_NODES: usize = 100_000;
const MAX_DEPTH: usize = 100;
const ROOT: usize = 0;
const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
const INLINE: &[&str] = &[
    "a", "abbr", "b", "big", "cite", "code", "del", "em", "font", "i", "ins", "kbd", "mark", "q", "s", "small", "span", "strike", "strong", "sub",
    "sup", "time", "tt", "u", "var", "wbr",
];
const HIDDEN: &[&str] = &["button", "head", "iframe", "noscript", "object", "script", "select", "style", "svg", "template", "textarea"];

#[derive(Default)]
struct Node {
    /// Empty for text.
    name: String,
    text: String,
    attrs: Vec<(String, String)>,
    children: Vec<usize>,
}

pub struct Doc(Vec<Node>);

impl Doc {
    pub fn html(source: &str) -> Self {
        Reader { nodes: vec![Node { name: "#document".into(), ..Node::default() }], open: vec![ROOT] }.read(source)
    }

    fn attr(&self, id: usize, name: &str) -> &str {
        let found = self.0[id].attrs.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str()).unwrap_or_default()
    }

    /// The addresses of all pictures.
    pub fn images(&self) -> Vec<&str> {
        let pictures = (0..self.0.len()).filter(|id| self.0[*id].name == "img");
        pictures.map(|id| self.attr(id, "src")).filter(|src| !src.is_empty()).collect()
    }

    /// The characters below `id` as they are. Powers and indices keep a mark, so 10<sup>4</sup>
    /// does not become 104.
    fn raw(&self, id: usize) -> String {
        let node = &self.0[id];
        let mut out = node.text.clone();
        for child in &node.children {
            let inner = self.raw(*child);
            match self.0[*child].name.as_str() {
                "sup" => out += &script('^', &inner),
                "sub" => out += &script('_', &inner),
                "br" => out.push('\n'),
                _ => out += &inner,
            }
        }
        out
    }

    fn line(&self, id: usize) -> String {
        self.raw(id).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// `picture` turns the address of an image into one the app can show, or leaves it out.
    pub fn markdown(&self, picture: &dyn Fn(&str) -> Option<String>) -> String {
        let mut writer = Writer { doc: self, picture, nested: false, out: String::new() };
        writer.children(ROOT, 0);
        writer.out.trim().to_owned()
    }
}

/// Text has no raised or lowered letters: `^4`, `^(n - 1)`, `_i`. Ordinals (2nd) need no mark.
fn script(mark: char, words: &str) -> String {
    let words = words.trim();
    let single = words.strip_prefix('-').unwrap_or(words).chars().all(|c| c.is_alphanumeric() || c == '_');
    match words {
        "" | "st" | "nd" | "rd" | "th" => words.into(),
        _ if single => format!("{mark}{words}"),
        _ => format!("{mark}({words})"),
    }
}

/// Pictures that anyone may load.
pub fn public(src: &str) -> Option<String> {
    web::safe_link(src).filter(|url| url.starts_with("https://"))
}

fn bracket(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29").replace(' ', "%20").replace('<', "%3C").replace('>', "%3E")
}

/// `[label](target)`, or only the label when the target is not a web link.
fn link(label: &str, target: &str) -> String {
    let label = ui::escape_markdown(&ui::clean_line(label, 2000));
    match web::safe_link(target) {
        Some(url) if !label.is_empty() => format!("[{label}]({})", bracket(&url)),
        _ => label,
    }
}

struct Writer<'a> {
    doc: &'a Doc,
    picture: &'a dyn Fn(&str) -> Option<String>,
    /// The output is placed inside a line, so a leading space counts.
    nested: bool,
    out: String,
}

impl Writer<'_> {
    fn children(&mut self, id: usize, depth: usize) {
        let doc = self.doc;
        for child in &doc.0[id].children {
            self.node(*child, depth);
        }
    }

    fn inner(&self, id: usize, depth: usize) -> String {
        let mut writer = Writer { doc: self.doc, picture: self.picture, nested: true, out: String::new() };
        writer.children(id, depth);
        writer.out
    }

    fn end(&mut self, mark: &str) {
        let kept = self.out.trim_end_matches([' ', '\n']).len();
        self.out.truncate(kept);
        if kept > 0 {
            self.out.push_str(mark);
        }
    }

    fn block(&mut self) {
        self.end("\n\n");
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
        let name = doc.0[id].name.as_str();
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
            "del" | "s" | "strike" => self.wrap(id, depth, "~~"),
            "sup" | "sub" => {
                let mark = if name == "sup" { '^' } else { '_' };
                self.out.push_str(&ui::escape_markdown(&script(mark, &doc.line(id))));
            }
            "a" => {
                let label = doc.line(id);
                if label.is_empty() {
                    self.children(id, depth);
                } else {
                    self.out.push_str(&link(&label, doc.attr(id, "href")));
                }
            }
            "img" => {
                if let Some(url) = (self.picture)(doc.attr(id, "src")) {
                    let label = ui::escape_markdown(&ui::clean_line(doc.attr(id, "alt"), 300));
                    self.block();
                    self.out.push_str(&format!("![{label}]({})\n\n", bracket(&url)));
                }
            }
            "code" => {
                let code = ui::clean_line(&doc.raw(id).replace('`', "'"), 4000);
                if !code.is_empty() {
                    self.out.push_str(&format!("`{code}`"));
                }
            }
            "pre" => {
                self.block();
                let code = doc.raw(id).replace("```", "'''");
                self.out.push_str(&format!("```\n{}\n```\n\n", code.trim_matches('\n').trim_end()));
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name[1..].parse::<usize>().unwrap_or(3).clamp(1, 5);
                let words = doc.line(id);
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
            "table" => self.table(id),
            inline if INLINE.contains(&inline) => self.children(id, depth),
            _ => {
                self.block();
                self.children(id, depth);
                self.block();
            }
        }
    }

    fn list(&mut self, id: usize, depth: usize, ordered: bool) {
        self.end(if depth == 0 { "\n\n" } else { "\n" });
        let doc = self.doc;
        let mut number = 0;
        for item in &doc.0[id].children {
            // Words that stand in a list without an item still count.
            let inner = match doc.0[*item].name.as_str() {
                "" => ui::escape_markdown(doc.0[*item].text.trim()),
                _ => self.inner(*item, depth + 1),
            };
            let words = inner.trim();
            if words.is_empty() {
                continue;
            }
            number += 1;
            let mark = if ordered { format!("{number}.") } else { "-".into() };
            // What follows inside an item is indented so that it stays part of the item.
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

    fn below(&self, id: usize, names: &[&str]) -> Vec<usize> {
        let mut found = vec![];
        for child in &self.doc.0[id].children {
            if names.contains(&self.doc.0[*child].name.as_str()) {
                found.push(*child);
            } else {
                found.extend(self.below(*child, names));
            }
        }
        found
    }

    fn table(&mut self, id: usize) {
        self.block();
        for (index, row) in self.below(id, &["tr"]).into_iter().enumerate() {
            let cells: Vec<String> = self.below(row, &["td", "th"]).into_iter().map(|cell| ui::escape_markdown(&self.doc.line(cell))).collect();
            if cells.is_empty() {
                continue;
            }
            self.out.push_str(&format!("| {} |\n", cells.join(" | ")));
            if index == 0 {
                self.out.push_str(&format!("|{}\n", " --- |".repeat(cells.len())));
            }
        }
        self.block();
    }
}

struct Reader {
    nodes: Vec<Node>,
    open: Vec<usize>,
}

struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
    /// Bytes from `<` to the end of the tag.
    length: usize,
}

impl Reader {
    fn read(mut self, source: &str) -> Doc {
        let mut rest = source;
        while !rest.is_empty() && self.nodes.len() < MAX_NODES {
            let start = rest.find('<').unwrap_or(rest.len());
            self.text(&rest[..start]);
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
        if rest.starts_with("<!") || rest.starts_with("<?") {
            return after(">", 2);
        }
        if let Some(inner) = rest.strip_prefix("</") {
            let end = inner.find('>').unwrap_or(inner.len());
            self.close(&inner[..end].trim().to_ascii_lowercase());
            return after(">", 2);
        }
        if !rest[1..].starts_with(char::is_alphabetic) {
            self.text("<");
            return &rest[1..];
        }
        let tag = read_tag(rest);
        let rest = &rest[tag.length..];
        self.element(tag, rest)
    }

    fn element<'a>(&mut self, tag: Tag, rest: &'a str) -> &'a str {
        let name = tag.name;
        self.imply(&name);
        let id = self.add(Node { name: name.clone(), attrs: tag.attrs, ..Node::default() });
        if matches!(name.as_str(), "script" | "style" | "textarea" | "title") {
            let end = rest
                .match_indices("</")
                .find(|(at, _)| rest[at + 2..].get(..name.len()).is_some_and(|word| word.eq_ignore_ascii_case(&name)))
                .map_or(rest.len(), |(at, _)| at);
            return rest[end..].find('>').map_or("", |at| &rest[end + at + 1..]);
        }
        if !VOID.contains(&name.as_str()) && self.open.len() < MAX_DEPTH {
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

    fn text(&mut self, text: &str) {
        if !text.is_empty() {
            self.add(Node { text: decode(text), ..Node::default() });
        }
    }

    /// HTML lets authors leave out some closing tags.
    fn imply(&mut self, name: &str) {
        let (ends, within): (&[&str], &[&str]) = match name {
            "li" => (&["li"], &["ul", "ol"]),
            "td" | "th" => (&["td", "th"], &["tr", "table"]),
            "tr" => (&["tr"], &["table"]),
            "p" | "div" | "ul" | "ol" | "table" | "blockquote" | "pre" | "section" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" => {
                (&["p"], &["div", "td", "th", "li", "blockquote", "section"])
            }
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
        let found = self.open.iter().rposition(|id| self.nodes[*id].name == name || self.nodes[*id].name == "table");
        if let Some(at) = found.filter(|at| *at > 0 && self.nodes[self.open[*at]].name == name) {
            self.open.truncate(at);
        }
    }
}

fn read_tag(rest: &str) -> Tag {
    let bytes = rest.as_bytes();
    let ends = |byte: u8| byte.is_ascii_whitespace() || byte == b'>' || byte == b'/';
    let skip = |mut at: usize, stop: &dyn Fn(u8) -> bool| {
        while at < bytes.len() && !stop(bytes[at]) {
            at += 1;
        }
        at
    };
    let mut at = skip(1, &ends);
    let mut tag = Tag { name: rest[1..at].to_ascii_lowercase(), attrs: vec![], length: 0 };
    while at < bytes.len() && bytes[at] != b'>' {
        if ends(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        at = skip(at + 1, &|byte| ends(byte) || byte == b'=');
        let name = rest[start..at].to_ascii_lowercase();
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

/// Replaces character references once.
fn decode(text: &str) -> String {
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
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| *c != '\0');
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
        "ldquo" => '“',
        "rdquo" => '”',
        "bull" => '•',
        "euro" => '€',
        "trade" => '™',
        "le" | "leq" => '≤',
        "ge" | "geq" => '≥',
        "ne" => '≠',
        "minus" => '−',
        "infin" => '∞',
        "sum" => '∑',
        "radic" => '√',
        "isin" => '∈',
        "rarr" => '→',
        "larr" => '←',
        "lfloor" => '⌊',
        "rfloor" => '⌋',
        "lceil" => '⌈',
        "rceil" => '⌉',
        "ensp" | "emsp" | "thinsp" => ' ',
        name => {
            let at = LATIN.split_whitespace().position(|known| known == name)?;
            char::from_u32(0xA0 + u32::try_from(at).ok()?)?
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn markdown(html: &str) -> String {
        Doc::html(html).markdown(&public)
    }

    #[test]
    fn references_are_replaced_once() {
        assert_eq!(decode("a &amp;amp; b &#8217; &#x1F389; &uuml;&yuml;&nbsp;&le;"), "a &amp; b ’ 🎉 üÿ\u{a0}≤");
        assert_eq!(decode("AT&T &unknown; &#xD800; &#0; & &; 🎉&"), "AT&T &unknown; &#xD800; &#0; & &; 🎉&");
    }

    #[test]
    fn broken_pages_are_still_read() {
        assert_eq!(markdown("<UL><LI Class='a b'>one<li>two <b>bold</UL><p>x<p>y</div></table>"), "- one\n- two **bold**\n\nx\n\ny");
        for odd in ["", "<", "<a", "<a b", "<a b=", "<a b='", "</", "<!--", "<title>", "&", "<é>🎉<ü a=é/>", "< 5 <3"] {
            markdown(odd);
        }
        assert_eq!(markdown(&("<div>".repeat(50_000) + "x" + &"</div>".repeat(50_000))), "x");
        assert_eq!(markdown("<title>A</title><script>if (a<b) '</div>'</SCRIPT><p>Да</p><style>p{}</style>"), "Да");
    }

    #[test]
    fn html_becomes_safe_markdown() {
        let html = "<h1>Big *news*</h1><p>Hello <strong> bold </strong>and <a href='https://e.org/a(b)'>a [link]</a>, \
            <a href='javascript:x'>bad</a></p><ul><li>one<ul><li>two</li></ul></li></ul>\
            <blockquote><p>said</p></blockquote><ol><li>x</li><li>y</li></ol><pre>a\n  b</pre>";
        let expected = "# Big \\*news\\*\n\nHello **bold** and [a \\[link\\]](https://e.org/a%28b%29), bad\n\n\
            - one\n   - two\n\n> said\n\n1. x\n2. y\n\n```\na\n  b\n```";
        assert_eq!(markdown(html), expected);
        let doc = Doc::html("<img alt='A cat' src='https://e.org/c.png'><img src='/blob/a/b'><img>");
        assert_eq!(doc.images(), ["https://e.org/c.png", "/blob/a/b"]);
        assert_eq!(doc.markdown(&public), "![A cat](https://e.org/c.png)");
        let table = "<table><tbody><tr><th>A</th><th>Б</th></tr><tr><td><p>1</p></td><td>x|y</td></tr></tbody></table>";
        assert_eq!(markdown(table), "| A | Б |\n| --- | --- |\n| 1 | x\\|y |");
    }

    #[test]
    fn powers_and_indices_stay_readable() {
        assert_eq!(markdown("<li><code>1 &lt;= n &lt;= 10<sup>4</sup></code></li>"), "`1 <= n <= 10^4`");
        assert_eq!(markdown("<p>x<sup>2</sup> a<sub>i</sub></p>"), "x^2 a\\_i");
        assert_eq!(markdown("<p>2<sup>n - 1</sup> 2<sup>nd</sup></p><code>2<sup>n - 1</sup></code>"), "2^\\(n \\- 1\\) 2nd\n\n`2^(n - 1)`");
        assert_eq!(markdown("<pre><strong>Input:</strong> n = 2\n<strong>Output:</strong> 4\n</pre>"), "```\nInput: n = 2\nOutput: 4\n```");
    }
}
