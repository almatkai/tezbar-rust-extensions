//! A small reader for the XML that ownCloud and FreshRSS answer with. It knows no document
//! types, so no answer can make it fetch or expand anything.

/// Nested deeper than this is not an answer of these servers.
const DEEPEST: usize = 60;

#[derive(Debug, Default, PartialEq)]
pub struct Node {
    /// Without the namespace prefix.
    pub name: String,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    /// The text of the first child with this name.
    pub fn value(&self, name: &str) -> &str {
        self.child(name).map(|c| c.text.trim()).unwrap_or_default()
    }

    /// Every node with this name, also deeper ones.
    pub fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        for child in &self.children {
            if child.name == name {
                out.push(child);
            }
            child.all(name, out);
        }
    }
}

/// `&amp;`, `&#1078;` and the few names that feeds use.
pub fn entities(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let known = rest.find(';').filter(|end| *end <= 12).and_then(|end| Some((entity(&rest[1..end])?, end)));
        match known {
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
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        "hellip" => '\u{2026}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "bull" => '\u{2022}',
        "copy" => '\u{a9}',
        "euro" => '\u{20ac}',
        "times" => '\u{d7}',
        _ => return None,
    })
}

/// The end of a tag that starts at the beginning of `raw`; `>` inside quotes does not count.
pub fn tag_end(raw: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in raw.char_indices() {
        match (quote, c) {
            (None, '>') => return Some(at),
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), c) if open == c => quote = None,
            _ => {}
        }
    }
    None
}

/// The whole document under one nameless root, or `None` if it is not well formed.
pub fn parse(raw: &str) -> Option<Node> {
    let mut open = vec![Node::default()];
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        open.last_mut()?.text.push_str(&entities(&rest[..start]));
        rest = &rest[start..];
        let skip = [("<!--", "-->"), ("<?", "?>"), ("<![CDATA[", "]]>")].iter().find(|(from, _)| rest.starts_with(from));
        if let Some((from, to)) = skip {
            let end = rest.find(to)?;
            if *from == "<![CDATA[" {
                open.last_mut()?.text.push_str(rest.get(from.len()..end)?);
            }
            rest = &rest[end + to.len()..];
            continue;
        }
        let end = tag_end(rest)?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if tag.starts_with('!') {
            continue;
        }
        let name = |tag: &str| {
            let full = tag.trim().split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default().to_owned();
            full.rsplit(':').next().unwrap_or_default().to_owned()
        };
        if let Some(closing) = tag.strip_prefix('/') {
            let done = open.pop()?;
            if done.name != name(closing) || open.is_empty() {
                return None;
            }
            open.last_mut()?.children.push(done);
        } else {
            let node = Node { name: name(tag), ..Node::default() };
            if node.name.is_empty() || open.len() > DEEPEST {
                return None;
            }
            if tag.ends_with('/') {
                open.last_mut()?.children.push(node);
            } else {
                open.push(node);
            }
        }
    }
    let root = open.pop()?;
    (open.is_empty() && !root.children.is_empty()).then_some(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_text_and_data_are_read() {
        let root = parse("<?xml version=\"1.0\"?><!-- a > b --><d:a x=\"1>2\"><d:b>x &amp; \u{436}</d:b><c/><b><![CDATA[<i>&amp;]]></b></d:a>").unwrap();
        let a = root.child("a").unwrap();
        assert_eq!((a.value("b"), a.children.len()), ("x & \u{436}", 3));
        assert_eq!(a.children[2].text, "<i>&amp;");
        let mut found = vec![];
        root.all("b", &mut found);
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn broken_documents_are_refused() {
        for bad in ["", "text", "<a>", "<a></b>", "</a>", "<a", "<", "<a><b></a></b>", "<!--", "<>", "<html><br></html>"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
        assert!(parse(&"<a>".repeat(100_000)).is_none());
    }

    #[test]
    fn unknown_entities_stay() {
        assert_eq!(entities("a &amp;&lt; &#1078;&#x1F600; &nope; & &#0; &"), "a &< \u{436}\u{1F600} &nope; & &#0; &");
        assert_eq!(entities("&\u{436}\u{436}\u{436}\u{436}\u{436}\u{436}\u{436};"), "&\u{436}\u{436}\u{436}\u{436}\u{436}\u{436}\u{436};");
    }
}
