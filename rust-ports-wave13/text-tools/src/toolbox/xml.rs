//! XML and HTML formatter and minifier. Whitespace is only added or removed where it carries
//! no meaning; an element with text in it stays exactly as written.
use super::json::pad;
use std::{collections::HashSet, ops::Range};

const DEPTH: usize = 200;
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];
/// Elements whose content must not change by a single space.
const RAW: &[&str] = &["pre", "textarea", "script", "style"];
/// Elements that HTML closes by itself.
const LOOSE: &[&str] = &[
    "html", "head", "body", "p", "li", "dt", "dd", "tr", "td", "th", "thead", "tbody", "tfoot", "option", "optgroup",
    "colgroup", "rt", "rp",
];
/// HTML elements that ignore the whitespace around them.
const BLOCK: &[&str] = &[
    "html", "head", "body", "title", "meta", "link", "base", "script", "style", "address", "article", "aside",
    "blockquote", "br", "col", "colgroup", "dd", "details", "dialog", "div", "dl", "dt", "fieldset", "figcaption",
    "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "legend", "li", "main", "nav",
    "ol", "optgroup", "option", "p", "pre", "section", "summary", "table", "tbody", "td", "template", "tfoot", "th",
    "thead", "tr", "ul",
];
/// Any of these tags, without an XML declaration, means the text is HTML.
const SIGNS: &[&str] = &[
    "html", "head", "body", "div", "span", "p", "ul", "ol", "li", "table", "form", "script", "style", "br", "img",
    "input", "h1", "h2", "h3", "section", "button",
];

struct Element {
    name: String,
    open: Range<usize>,
    close: Range<usize>,
    children: Vec<Node>,
    keep: bool,
}

enum Node {
    Element(Element),
    Text(Range<usize>),
    Comment(Range<usize>),
    /// A declaration, processing instruction or CDATA section.
    Other(Range<usize>),
}

struct Document<'a> {
    input: &'a str,
    html: bool,
    children: Vec<Node>,
}

fn fail<T>(input: &str, at: usize, message: &str) -> Result<T, String> {
    let line = 1 + input[..at].matches('\n').count();
    Err(format!("Invalid XML/HTML, line {line}: {message}"))
}

fn known(list: &[&str], name: &str) -> bool {
    list.contains(&name.to_ascii_lowercase().as_str())
}

/// Length of the tag at the start of `rest`, with quoted attribute values skipped.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    let mut value = false;
    for (i, c) in rest.char_indices() {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            // A quote only opens right after `=`; elsewhere it is part of a bare value.
            None if matches!(c, '"' | '\'') && value => quote = Some(c),
            None if c == '>' => return Some(i + 1),
            None => {}
        }
        value = c == '=' || (value && c.is_whitespace());
    }
    None
}

/// Length of `<!DOCTYPE ...>`, which may hold rules in square brackets.
fn declaration_end(rest: &str) -> Option<usize> {
    let (mut quote, mut brackets, mut at) = (None, 0usize, 0);
    while let Some(c) = rest[at..].chars().next() {
        if quote.is_none() && rest[at..].starts_with("<!--") {
            at += rest[at..].find("-->")? + 3;
            continue;
        }
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' => brackets += 1,
                ']' => brackets = brackets.saturating_sub(1),
                '>' if brackets == 0 => return Some(at + 1),
                _ => {}
            },
        }
        at += c.len_utf8();
    }
    None
}

fn name_of(tag: &str) -> &str {
    let tag = tag.trim_start_matches(['<', '/']);
    &tag[..tag.find(|c: char| c.is_whitespace() || matches!(c, '>' | '/')).unwrap_or(tag.len())]
}

/// HTML allows one of these to follow another without a closing tag.
fn replaces(open: &str, name: &str) -> bool {
    let (open, name) = (open.to_ascii_lowercase(), name.to_ascii_lowercase());
    open == name || matches!((open.as_str(), name.as_str()), ("dt", "dd") | ("dd", "dt") | ("td", "th") | ("th", "td"))
}

fn is_html(lower: &str) -> bool {
    let start = lower.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let used = |name: &&str| {
        let tag = format!("<{name}");
        lower.match_indices(&tag).any(|(at, tag)| {
            lower[at + tag.len()..].starts_with(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
        })
    };
    !start.starts_with("<?xml") && (start.starts_with("<!doctype html") || SIGNS.iter().any(used))
}

fn read(input: &str) -> Result<Document<'_>, String> {
    let lower = input.to_ascii_lowercase();
    let html = is_html(&lower);
    let closers: HashSet<&str> = lower.match_indices("</").map(|(at, _)| name_of(&lower[at..])).collect();
    let mut stack = vec![Element { name: String::new(), open: 0..0, close: 0..0, children: vec![], keep: false }];
    let mut at = input.len() - input.trim_start_matches('\u{feff}').len();
    let mut elements = 0usize;
    while at < input.len() {
        let rest = &input[at..];
        let special = [("<!--", "-->", "comment"), ("<![CDATA[", "]]>", "CDATA section"), ("<?", "?>", "'<?' instruction")]
            .into_iter()
            .find(|(start, ..)| rest.starts_with(start));
        if let Some((start, end, what)) = special {
            let Some(length) = rest[start.len()..].find(end) else {
                return fail(input, at, &format!("this {what} is not closed with {end}"));
            };
            let range = at..at + start.len() + length + end.len();
            at = range.end;
            push(&mut stack, if start == "<!--" { Node::Comment(range) } else { Node::Other(range) });
            continue;
        }
        if rest.starts_with("<!") {
            let Some(length) = declaration_end(rest) else {
                return fail(input, at, "this declaration is not closed");
            };
            push(&mut stack, Node::Other(at..at + length));
            at += length;
            continue;
        }
        let bracket = rest.starts_with('<');
        let tag = bracket
            && rest[1..].trim_start_matches('/').starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | ':'));
        if !tag {
            if bracket && !html {
                return fail(input, at, "'<' must be written as &lt; in text");
            }
            let skip = usize::from(bracket);
            let length = rest[skip..].find('<').map_or(rest.len(), |i| i + skip);
            push(&mut stack, Node::Text(at..at + length));
            at += length;
            continue;
        }
        let Some(length) = tag_end(rest) else {
            return fail(input, at, "this tag is not closed with '>'");
        };
        let range = at..at + length;
        let source = &rest[..length];
        let name = name_of(source);
        at += length;
        if source.starts_with("</") {
            let equal = |open: &str| if html { open.eq_ignore_ascii_case(name) } else { open == name };
            let found = stack.iter().rposition(|e| !e.name.is_empty() && equal(&e.name));
            let target = found.filter(|i| stack[i + 1..].iter().all(|e| html && known(LOOSE, &e.name)));
            let Some(target) = target else {
                let open = stack.last().map(|e| e.name.as_str()).unwrap_or_default();
                let message = if open.is_empty() {
                    format!("</{name}> closes nothing")
                } else {
                    format!("</{name}> does not close <{open}>")
                };
                return fail(input, range.start, &message);
            };
            while stack.len() > target + 1 {
                close(&mut stack, range.start..range.start);
            }
            close(&mut stack, range);
            continue;
        }
        elements += 1;
        if html && known(LOOSE, name) && stack.last().is_some_and(|e| replaces(&e.name, name)) {
            close(&mut stack, range.start..range.start);
        }
        let keep = source.contains("xml:space=\"preserve\"")
            || source.contains("xml:space='preserve'")
            || (html && known(RAW, name));
        let element =
            Element { name: name.to_owned(), open: range.clone(), close: range.end..range.end, children: vec![], keep };
        let void = html && known(VOID, name) && !closers.contains(name.to_ascii_lowercase().as_str());
        if source.ends_with("/>") || void {
            push(&mut stack, Node::Element(element));
            continue;
        }
        stack.push(element);
        if stack.len() > DEPTH {
            return fail(input, range.start, "it is nested too deeply");
        }
        if html && known(&["script", "style", "textarea"], name) {
            // Their content is not markup.
            let wanted = format!("</{}", name.to_ascii_lowercase());
            let Some(length) = lower[at..].find(&wanted) else {
                return fail(input, range.start, &format!("<{name}> is not closed"));
            };
            if length > 0 {
                push(&mut stack, Node::Text(at..at + length));
            }
            at += length;
        }
    }
    while stack.len() > 1 {
        let top = &stack[stack.len() - 1];
        if !(html && known(LOOSE, &top.name)) {
            return fail(input, top.open.start, &format!("<{}> is not closed", top.name));
        }
        close(&mut stack, input.len()..input.len());
    }
    let children = stack.pop().map(|root| root.children).unwrap_or_default();
    if elements == 0 {
        return Err("There are no XML or HTML tags to read".into());
    }
    if !html {
        for child in &children {
            if let Node::Text(range) = child {
                if !input[range.clone()].trim().is_empty() {
                    return fail(input, range.start, "text must be inside an element");
                }
            }
        }
    }
    Ok(Document { input, html, children })
}

fn push(stack: &mut [Element], node: Node) {
    if let Some(top) = stack.last_mut() {
        top.children.push(node);
    }
}

fn close(stack: &mut Vec<Element>, range: Range<usize>) {
    if let Some(mut element) = stack.pop() {
        element.close = range;
        push(stack, Node::Element(element));
    }
}

impl Document<'_> {
    fn text(&self, range: &Range<usize>) -> &str {
        &self.input[range.clone()]
    }

    fn blank(&self, node: &Node) -> bool {
        matches!(node, Node::Text(range) if self.text(range).trim().is_empty())
    }

    fn cdata(&self, node: &Node) -> bool {
        matches!(node, Node::Other(range) if self.text(range).starts_with("<![CDATA["))
    }

    fn source(&self, node: &Node) -> &str {
        match node {
            Node::Element(e) => &self.input[e.open.start..e.close.end],
            Node::Text(range) | Node::Comment(range) | Node::Other(range) => self.text(range),
        }
    }

    /// True if whitespace next to this node cannot be seen.
    fn block(&self, node: &Node) -> bool {
        match node {
            Node::Element(e) => !self.html || known(BLOCK, &e.name),
            Node::Text(_) => false,
            Node::Comment(_) => true,
            Node::Other(_) => !self.cdata(node),
        }
    }

    /// True if each child may go on its own line without changing the content.
    fn loose(&self, parent: Option<&Element>, children: &[Node]) -> bool {
        if parent.is_some_and(|e| e.keep || (self.html && !known(BLOCK, &e.name))) {
            return false;
        }
        let (mut before, mut gap, mut any): (Option<&Node>, bool, bool) = (None, false, false);
        for child in children {
            if self.blank(child) {
                gap = true;
                continue;
            }
            any = true;
            match child {
                Node::Comment(_) => continue,
                Node::Text(_) => return false,
                child if self.cdata(child) => return false,
                child => {
                    if before.is_some_and(|before| !gap && !self.block(before) && !self.block(child)) {
                        return false;
                    }
                    (before, gap) = (Some(child), false);
                }
            }
        }
        any
    }

    fn pretty(&self, parent: Option<&Element>, children: &[Node], indent: usize, out: &mut String) {
        if !self.loose(parent, children) {
            let raw: String = children.iter().map(|child| self.source(child)).collect();
            out.push_str(if parent.is_none() { raw.trim() } else { &raw });
            return;
        }
        for (i, child) in children.iter().filter(|child| !self.blank(child)).enumerate() {
            if i > 0 || parent.is_some() {
                out.push('\n');
            }
            pad(out, indent);
            match child {
                Node::Element(e) if self.loose(Some(e), &e.children) => {
                    out.push_str(self.text(&e.open));
                    self.pretty(Some(e), &e.children, indent + 4, out);
                    if !e.close.is_empty() {
                        out.push('\n');
                        pad(out, indent);
                        out.push_str(self.text(&e.close));
                    }
                }
                child => out.push_str(self.source(child).trim_end()),
            }
        }
    }

    fn small(&self, parent: Option<&Element>, children: &[Node], out: &mut String) {
        if parent.is_some_and(|e| e.keep) {
            out.extend(children.iter().map(|child| self.source(child)));
            return;
        }
        let spread = self.loose(parent, children);
        let shown: Vec<&Node> =
            children.iter().filter(|c| !matches!(c, Node::Comment(range) if gone(self.text(range)))).collect();
        for (i, child) in shown.iter().enumerate() {
            match child {
                Node::Element(e) => {
                    out.push_str(&tag(self.text(&e.open)));
                    self.small(Some(e), &e.children, out);
                    out.push_str(self.text(&e.close));
                }
                child if self.blank(child) => {
                    let beside = |j: Option<usize>| j.and_then(|j| shown.get(j)).is_none_or(|n| self.block(n));
                    let hidden = spread && (!self.html || beside(i.checked_sub(1)) || beside(Some(i + 1)));
                    if hidden {
                    } else if !self.html {
                        out.push_str(self.source(child));
                    } else if !out.ends_with(' ') {
                        out.push(' ');
                    }
                }
                child => out.push_str(self.source(child)),
            }
        }
    }
}

/// Comments with a job, such as conditional ones and server includes, are kept.
fn gone(text: &str) -> bool {
    !text.starts_with("<!--[") && !text.starts_with("<!--<!") && !text.starts_with("<!--#")
}

/// A start tag with single spaces between its attributes.
fn tag(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let (mut quote, mut space) = (None, false);
    for c in source.chars() {
        if quote.is_none() && c.is_whitespace() {
            space = true;
            continue;
        }
        if space && c != '>' && c != '=' && !out.ends_with('=') {
            out.push(' ');
        }
        space = false;
        match quote {
            Some(q) if q == c => quote = None,
            None if matches!(c, '"' | '\'') && out.ends_with('=') => quote = Some(c),
            _ => {}
        }
        out.push(c);
    }
    out
}

pub fn format(input: &str) -> Result<String, String> {
    let document = read(input)?;
    let mut out = String::new();
    document.pretty(None, &document.children, 0, &mut out);
    Ok(out)
}

pub fn minify(input: &str) -> Result<String, String> {
    let document = read(input)?;
    let mut out = String::new();
    document.small(None, &document.children, &mut out);
    Ok(out.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_xml_keeps_text_cdata_comments_and_attributes() {
        let input = "<?xml version=\"1.0\"?><!DOCTYPE a [<!ENTITY x \">\"><!-- ]> -->]><a t=\"1 > 0\"><!-- <b> --><b>bbb  x</b>\n<c><![CDATA[</c> ]]></c><d>Hi <i>я</i> 👋</d><e/><f>\n</f><g> </g><h><i><j/></i></h></a>";
        let out = format(input).unwrap();
        assert_eq!(
            out,
            "<?xml version=\"1.0\"?>\n<!DOCTYPE a [<!ENTITY x \">\"><!-- ]> -->]>\n<a t=\"1 > 0\">\n    <!-- <b> -->\n    <b>bbb  x</b>\n    <c><![CDATA[</c> ]]></c>\n    <d>Hi <i>я</i> 👋</d>\n    <e/>\n    <f>\n</f>\n    <g> </g>\n    <h>\n        <i>\n            <j/>\n        </i>\n    </h>\n</a>"
        );
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn format_html_does_not_add_visible_spaces() {
        let input = "<!DOCTYPE html><html><head><meta charset=utf-8><title>a</title><script>if (a<b) { x = \"</p>\" }</script></head><body><ul><li>one<li><a href=x>1</a><!-- c --><a>2</a></ul><div><b>x</b> <b>y</b></div><pre>\n a <b>\n</b></pre><p>привет < 2<br>b</p></body></html>";
        let out = format(input).unwrap();
        assert_eq!(
            out,
            "<!DOCTYPE html>\n<html>\n    <head>\n        <meta charset=utf-8>\n        <title>a</title>\n        <script>if (a<b) { x = \"</p>\" }</script>\n    </head>\n    <body>\n        <ul>\n            <li>one\n            <li><a href=x>1</a><!-- c --><a>2</a>\n        </ul>\n        <div>\n            <b>x</b>\n            <b>y</b>\n        </div>\n        <pre>\n a <b>\n</b></pre>\n        <p>привет < 2<br>b</p>\n    </body>\n</html>"
        );
        assert_eq!(format(&out).unwrap(), out);
    }

    #[test]
    fn minify_xml_removes_only_what_is_safe() {
        assert_eq!(
            minify("<?xml version=\"1.0\"?>\n<a  x = \"1  2\"\n y='>'>\n  <!-- gone -->\n  <b> keep  me </b>\n  <c>a <i>b</i> <i>c</i></c>\n  <d xml:space=\"preserve\"> <e> <f/></e> </d>\n</a>\n").unwrap(),
            "<?xml version=\"1.0\"?><a x=\"1  2\" y='>'><b> keep  me </b><c>a <i>b</i> <i>c</i></c><d xml:space=\"preserve\"> <e> <f/></e> </d></a>"
        );
        assert_eq!(
            minify("<div>\n  <a>1</a>\n  <a>2</a>\n  <p>x</p>\n  <!--[if IE]> <b> <![endif]-->\n  <pre>  a\n b </pre></div>").unwrap(),
            "<div><a>1</a> <a>2</a><p>x</p><!--[if IE]> <b> <![endif]--><pre>  a\n b </pre></div>"
        );
    }

    #[test]
    fn broken_markup_is_reported() {
        for bad in ["", "hello", "<a>", "<a></b>", "<a><b></a></b>", "</a>", "<a", "<a x=\"1></a>", "<!-- x", "<a><![CDATA[x</a>", "<?xml version=\"1.0\"><a/>", "<a>1 < 2</a>", "text <a/>", "<div><b></div>", "<script>x"] {
            assert!(format(bad).is_err() && minify(bad).is_err(), "{bad:?}");
        }
        assert!(format(&"<a>".repeat(100_000)).is_err());
        assert_eq!(format("<a>\n<b></a>").unwrap_err(), "Invalid XML/HTML, line 2: </a> does not close <b>");
    }
}
