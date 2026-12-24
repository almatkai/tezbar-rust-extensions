//! Reads the tags of a web page. It never fails: broken markup gives fewer tags.

#[derive(Debug, Default)]
pub struct Tag {
    /// In lower case.
    pub name: String,
    /// `</p>` and not `<p>`.
    pub closes: bool,
    attributes: Vec<(String, String)>,
    /// What stands between this tag and the next one.
    pub text: String,
}

impl Tag {
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

fn ends_word(c: char) -> bool {
    c.is_ascii_whitespace() || matches!(c, '/' | '>')
}

/// The tag after a `<`, and what follows its `>`.
fn read(raw: &str) -> (Tag, &str) {
    let inner = raw.strip_prefix('/').unwrap_or(raw);
    let (name, mut rest) = inner.split_at(inner.find(ends_word).unwrap_or(inner.len()));
    let mut attributes = vec![];
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            break;
        }
        if let Some(after) = rest.strip_prefix('>') {
            rest = after;
            break;
        }
        // At least one character, so that a stray `=` cannot stop the loop.
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let end = rest.find(|c| ends_word(c) || c == '=').unwrap_or(rest.len()).max(first);
        let (key, after) = rest.split_at(end);
        rest = after.trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            (value, rest) = match after.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                Some(quote) => after[1..].split_once(quote).unwrap_or((&after[1..], "")),
                None => after.split_at(after.find(|c: char| c.is_ascii_whitespace() || c == '>').unwrap_or(after.len())),
            };
        }
        attributes.push((key.to_ascii_lowercase(), decode(value)));
    }
    (Tag { name: name.to_ascii_lowercase(), closes: raw.starts_with('/'), attributes, text: String::new() }, rest)
}

fn closing(html: &str, name: &str) -> Option<usize> {
    html.match_indices("</").map(|(at, _)| at).find(|at| html.as_bytes().get(at + 2..at + 2 + name.len()).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes())))
}

pub fn scan(html: &str) -> Vec<Tag> {
    let mut tags: Vec<Tag> = vec![];
    let mut rest = html;
    while !rest.is_empty() {
        let (before, from) = rest.split_at(rest.find('<').unwrap_or(rest.len()));
        if let Some(tag) = tags.last_mut() {
            tag.text.push_str(&decode(before));
        }
        let Some(inner) = from.strip_prefix('<') else { break };
        if let Some(comment) = inner.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, after)| after);
        } else if inner.starts_with(['!', '?']) {
            rest = inner.split_once('>').map_or("", |(_, after)| after);
        } else if inner.strip_prefix('/').unwrap_or(inner).starts_with(|c: char| c.is_ascii_alphabetic()) {
            let (mut tag, after) = read(inner);
            rest = after;
            // Inside these a `<` starts no tag.
            if !tag.closes && matches!(tag.name.as_str(), "script" | "style" | "title" | "textarea") {
                let (body, after) = rest.split_at(closing(rest, &tag.name).unwrap_or(rest.len()));
                if tag.name == "title" {
                    tag.text = decode(body);
                }
                rest = after;
            }
            tags.push(tag);
        } else {
            if let Some(tag) = tags.last_mut() {
                tag.text.push('<');
            }
            rest = inner;
        }
    }
    tags
}

/// Replaces entities such as `&amp;`. Unknown ones stay as they are.
pub fn decode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let entity = after.char_indices().take(12).find(|(_, c)| *c == ';').map(|(at, _)| &after[..at]);
        let shown = entity.and_then(|name| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "hellip" => Some('…'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "laquo" => Some('«'),
            "raquo" => Some('»'),
            "copy" => Some('©'),
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (shown, entity) {
            (Some(c), Some(name)) => {
                out.push(c);
                rest = &after[name.len() + 1..];
            }
            _ => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_attributes_and_text_are_read() {
        let page = "<!DOCTYPE html><HTML lang=ru><!-- <p>no</p> --><title>Привет &amp; <b>мир</title>\
                    <script>if (a<b) x('<p>')</SCRIPT ><img src='a>b.png' alt=\"\"/><a href=/x?a=1&amp;b=2>1 < 2 🚀</a><br/>";
        let tags = scan(page);
        let names: Vec<(&str, bool)> = tags.iter().map(|t| (t.name.as_str(), t.closes)).collect();
        assert_eq!(names, [("html", false), ("title", false), ("title", true), ("script", false), ("script", true),
                           ("img", false), ("a", false), ("a", true), ("br", false)]);
        assert_eq!((tags[0].attribute("lang"), tags[1].text.as_str()), (Some("ru"), "Привет & <b>мир"));
        assert_eq!((tags[5].attribute("src"), tags[5].attribute("alt"), tags[5].attribute("id")), (Some("a>b.png"), Some(""), None));
        assert_eq!((tags[6].attribute("href"), tags[6].text.as_str()), (Some("/x?a=1&b=2"), "1 < 2 🚀"));
    }

    #[test]
    fn broken_markup_ends() {
        for page in ["", "<", "<a", "<a b='", "<a =x>", "</", "<!--", "<!", "<title>x", "<a ж🚀=1 é>", "a<<b>", "<p>&#x110000;&;&"] {
            scan(page);
        }
        assert_eq!(scan("<a b='c").len(), 1);
        assert_eq!(scan(&"<x ".repeat(20_000)).len(), 1);
    }

    #[test]
    fn entities_are_decoded_once() {
        assert_eq!(decode("&#1055;&#x43E;&amp;lt; &nope; &юникод&"), "По&lt; &nope; &юникод&");
    }
}
