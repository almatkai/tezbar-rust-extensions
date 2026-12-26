//! Taking an address apart and putting it together again.
//!
//! The original rebuilds the whole address from decoded parts. That loses repeated and empty
//! parameters, user names and escapes. Here every part keeps its own text, and only a part that was
//! edited is written anew, by the rules of the original (`encodeURI` and `encodeURIComponent`).
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, fmt::Write};
use url::Url;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts {
    pub scheme: String,
    /// Whether "//" follows the scheme.
    slashes: bool,
    /// "name:password@", or empty.
    user: String,
    pub host: String,
    pub port: Option<String>,
    pub path: String,
    query: Option<String>,
    pub hash: Option<String>,
}

/// An edited value by the key of its field.
pub type Edits = BTreeMap<String, String>;

pub struct Field {
    pub key: String,
    pub title: String,
    pub value: String,
}

pub fn valid(text: &str) -> bool {
    Url::parse(text.trim()).is_ok()
}

/// The parts of an address as they are written, or `None` when it is none.
pub fn split(text: &str) -> Option<Parts> {
    let text = text.trim();
    let url = Url::parse(text).ok()?;
    let (scheme, rest) = text.split_once(':')?;
    let special = matches!(url.scheme(), "http" | "https" | "ws" | "wss" | "ftp" | "file");
    let front = rest.split(['?', '#']).next().unwrap_or_default();
    let odd_slashes = !front.starts_with("//") || front.contains('\\') || (front.starts_with("///") && url.scheme() != "file");
    if (special && odd_slashes) || text.contains(['\t', '\n', '\r']) || !scheme.eq_ignore_ascii_case(url.scheme()) {
        // Browsers repair such an address, and so does the original.
        return (url.as_str() != text).then(|| split(url.as_str()))?;
    }
    let (rest, hash) = match rest.split_once('#') {
        Some((rest, hash)) => (rest, Some(hash.to_owned())),
        None => (rest, None),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((rest, query)) => (rest, Some(query.to_owned())),
        None => (rest, None),
    };
    let mut parts = Parts { scheme: scheme.into(), query, hash, ..Parts::default() };
    let Some(rest) = rest.strip_prefix("//") else {
        parts.path = rest.into();
        return Some(parts);
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (user, place) = authority.split_at(authority.rfind('@').map_or(0, |at| at + 1));
    // The colons of an IPv6 address are inside brackets.
    let after = place.rfind(']').unwrap_or(0);
    let colon = place[after..].find(':').map(|at| at + after);
    let (host, port) = place.split_at(colon.unwrap_or(place.len()));
    parts.slashes = true;
    parts.user = user.into();
    parts.host = host.into();
    parts.port = port.strip_prefix(':').map(str::to_owned);
    parts.path = path.into();
    Some(parts)
}

// ---- Escapes ----

fn escaped(byte: u8, out: &mut String) {
    let _ = write!(out, "%{byte:02X}");
}

fn escape(text: &str, free: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || free.contains(c) {
            out.push(c);
        } else {
            c.encode_utf8(&mut [0; 4]).bytes().for_each(|byte| escaped(byte, &mut out));
        }
    }
    out
}

/// JavaScript's `encodeURIComponent`.
pub fn component(text: &str) -> String {
    escape(text, "-_.!~*'()")
}

/// JavaScript's `encodeURI`, except that "?" and "#" cannot start another part.
fn path_text(text: &str, keep_escapes: bool) -> String {
    const FREE: &str = "-_.!~*'();/:@&=+$,";
    if !keep_escapes {
        return escape(text, FREE);
    }
    let (mut out, mut rest) = (String::new(), text);
    while let Some(at) = rest.find('%') {
        out += &escape(&rest[..at], FREE);
        let known = rest.as_bytes().get(at + 1..at + 3).is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit));
        let end = if known { at + 3 } else { at + 1 };
        out += if known { &rest[at..end] } else { "%25" };
        rest = &rest[end..];
    }
    out + &escape(rest, FREE)
}

/// The bytes behind the escapes, and whether every "%" was one.
fn unescaped(text: &str) -> (Vec<u8>, bool) {
    let (bytes, mut out, mut at, mut good) = (text.as_bytes(), vec![], 0, true);
    while let Some(&byte) = bytes.get(at) {
        let pair = bytes.get(at + 1..at + 3).and_then(|pair| std::str::from_utf8(pair).ok()).filter(|pair| pair.bytes().all(|b| b.is_ascii_hexdigit()));
        match pair.filter(|_| byte == b'%').and_then(|pair| u8::from_str_radix(pair, 16).ok()) {
            Some(value) => {
                out.push(value);
                at += 3;
            }
            None => {
                good &= byte != b'%';
                out.push(byte);
                at += 1;
            }
        }
    }
    (out, good)
}

/// A parameter as `URLSearchParams` reads it.
fn parameter(text: &str) -> String {
    String::from_utf8_lossy(&unescaped(&text.replace('+', " ")).0).into_owned()
}

/// The path to show: readable when it can be written back from that, otherwise as it is.
fn readable(path: &str) -> String {
    const RESERVED: &[u8] = b";/?:@&=+$,#";
    let hidden = path.match_indices('%').any(|(at, _)| path.get(at..at + 3).is_some_and(|escape| matches!(unescaped(escape).0[..], [byte] if RESERVED.contains(&byte))));
    match unescaped(path) {
        (bytes, true) if !hidden => String::from_utf8(bytes).unwrap_or_else(|_| path.into()),
        _ => path.into(),
    }
}

/// Escapes only what would break an address.
fn loose(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        if c.is_whitespace() || c.is_control() {
            c.encode_utf8(&mut [0; 4]).bytes().for_each(|byte| escaped(byte, &mut out));
        } else {
            out.push(c);
        }
        out
    })
}

impl Parts {
    /// The pieces between "&", with their readable names. A piece may be empty.
    fn pieces(&self) -> impl Iterator<Item = (&str, String, String)> {
        self.query.iter().flat_map(|query| query.split('&')).map(|piece| {
            let (name, value) = piece.split_once('=').unwrap_or((piece, ""));
            (piece, parameter(name), parameter(value))
        })
    }

    /// Name and value of every parameter, in their order.
    pub fn parameters(&self) -> Vec<(String, String)> {
        self.pieces().filter(|(piece, ..)| !piece.is_empty()).map(|(_, name, value)| (name, value)).collect()
    }

    /// The key of the last parameter with this name.
    pub fn find(&self, name: &str) -> Option<String> {
        self.pieces().enumerate().filter(|(_, (piece, known, _))| !piece.is_empty() && known == name).last().map(|(at, _)| format!("q{at}"))
    }

    pub fn fields(&self) -> Vec<Field> {
        let field = |key: &str, title: &str, value: &str| Field { key: key.into(), title: title.into(), value: value.into() };
        let mut fields = vec![field("protocol", "Protocol", &self.scheme), field("host", "Host", &self.host), field("path", "Path", &readable(&self.path))];
        fields.extend(self.hash.iter().filter(|hash| !hash.is_empty()).map(|hash| field("hash", "Hash", hash)));
        fields.extend(self.port.iter().filter(|port| !port.is_empty()).map(|port| field("port", "Port", port)));
        let mut seen = BTreeMap::<String, usize>::new();
        for (at, (piece, name, value)) in self.pieces().enumerate() {
            if piece.is_empty() {
                continue;
            }
            let number = seen.entry(name.clone()).or_default();
            *number += 1;
            let title = if *number == 1 { format!("Query: {name}") } else { format!("Query: {name} ({number})") };
            fields.push(Field { key: format!("q{at}"), title, value });
        }
        fields
    }

    /// The address with the edited values. A field that has its first value again counts as untouched.
    pub fn build(&self, edits: &Edits, added: &[(String, String)]) -> String {
        let first: BTreeMap<String, String> = self.fields().into_iter().map(|field| (field.key, field.value)).collect();
        let edit = |key: &str| edits.get(key).filter(|typed| first.get(key) != Some(typed));
        let scheme = edit("protocol").map_or(self.scheme.as_str(), |typed| typed.trim().trim_end_matches('/').trim_end_matches(':'));
        let host = edit("host").map_or(self.host.clone(), |typed| loose(typed.trim()));
        let slashes = self.slashes || !host.is_empty();
        let mut out = String::new();
        if !scheme.is_empty() {
            out += scheme;
            out += if slashes { "://" } else { ":" };
        }
        out += &self.user;
        out += &host;
        match edit("port").map(|typed| typed.trim()) {
            Some("") => {}
            Some(typed) => out += &format!(":{}", loose(typed)),
            None => out.extend(self.port.iter().map(|port| format!(":{port}"))),
        }
        match edit("path") {
            Some(typed) => {
                if slashes && !typed.starts_with('/') {
                    out.push('/');
                }
                out += &path_text(typed, self.path.contains('%') && readable(&self.path) == self.path);
            }
            None => out += &self.path,
        }
        let mut pieces = vec![];
        for (at, (piece, ..)) in self.pieces().enumerate() {
            match edit(&format!("q{at}")) {
                // As in the original, a parameter goes away when its value is cleared.
                Some(typed) if typed.is_empty() => {}
                Some(typed) => pieces.push(format!("{}={}", piece.split('=').next().unwrap_or_default(), component(typed))),
                None => pieces.push(piece.to_owned()),
            }
        }
        let new = added.iter().filter(|(name, value)| !name.is_empty() && !value.is_empty());
        let before = pieces.len();
        pieces.extend(new.map(|(name, value)| format!("{}={}", component(name), component(value))));
        // "https://a.b/?" has a query, although it is empty.
        let bare = self.query.as_deref() == Some("") && pieces.len() == before;
        if bare {
            out.push('?');
        } else if self.query.as_deref() == Some("") {
            out += &format!("?{}", pieces[before..].join("&"));
        } else if !pieces.is_empty() {
            out += &format!("?{}", pieces.join("&"));
        }
        match edit("hash") {
            Some(typed) => {
                let typed = loose(typed.trim().trim_start_matches('#'));
                if !typed.is_empty() {
                    out += &format!("#{typed}");
                }
            }
            None => out.extend(self.hash.iter().map(|hash| format!("#{hash}"))),
        }
        out
    }

    /// "?a=1", or nothing.
    pub fn query_text(&self) -> String {
        self.query.as_deref().filter(|query| !query.is_empty()).map(|query| format!("?{query}")).unwrap_or_default()
    }

    pub fn hash_text(&self) -> String {
        self.hash.as_deref().filter(|hash| !hash.is_empty()).map(|hash| format!("#{hash}")).unwrap_or_default()
    }

    /// The parts for reading, as the original lists them. A repeated parameter has a list of values.
    pub fn overview(&self, href: &str, alias: &str) -> Value {
        let mut query = Map::new();
        for (name, value) in self.parameters() {
            match query.get_mut(&name) {
                Some(Value::Array(values)) => values.push(json!(value)),
                Some(known) => *known = json!([known.take(), value]),
                None => {
                    query.insert(name, json!(value));
                }
            }
        }
        let mut out = json!({"href": href, "protocol": self.scheme, "hostname": self.host, "port": self.port.as_deref().unwrap_or_default(),
            "hash": self.hash.as_deref().unwrap_or_default(), "path": readable(&self.path), "query": query});
        if !alias.is_empty() {
            out["alias"] = json!(alias);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edited(url: &str, edits: &[(&str, &str)]) -> String {
        let edits = edits.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect();
        split(url).unwrap().build(&edits, &[])
    }

    #[test]
    fn nothing_changes_without_an_edit() {
        for url in [
            "https://example.com",
            "https://example.com/",
            "HTTPS://Example.COM/A?b",
            "https://user:p%40ss@example.com:443/a//b/./c/../d",
            "https://example.com/?a=1&a=2&b=&c&&=x&a=1",
            "https://example.com/?",
            "https://example.com/#",
            "https://example.com/?#",
            "https://example.com/a%2Fb/%zz/%D0%B9?q=%d0%b9+x%20y&r=a%2Bb#%D0%B9?x=1#2",
            "https://пример.рф/путь/страница?имя=Иван&ключ=знач ение#раздел",
            "http://[2001:db8::1]:8080/x?y#z",
            "myapp://open/item?id=5&next=https%3A%2F%2Fa.b%2F%3Fc%3Dd",
            "myapp:open?x=1",
            "mailto:ann@example.com?subject=Hello%20World",
            "tel:+77010000000",
            "data:text/plain,a b?c#d",
            "file:///C:/Docs/%D0%B9.txt",
            "localhost:3000/path",
            "https://example.com/👋?👋=👋#👋",
        ] {
            assert_eq!(edited(url, &[]), url);
            // The values that are shown, sent back as they are, change nothing either.
            let parts = split(url).unwrap();
            let same: Edits = parts.fields().into_iter().map(|field| (field.key, field.value)).collect();
            assert_eq!(parts.build(&same, &[]), url);
        }
    }

    /// What `parseUrl`, one change and `buildUrl` of the original give (Node.js), where it loses nothing.
    #[test]
    fn edits_give_what_the_original_gives() {
        for (url, key, value, expected) in [
            ("https://example.com/a?x=1&y=2#top", "protocol", "http", "http://example.com/a?x=1&y=2#top"),
            ("https://example.com/a?x=1&y=2#top", "protocol", "http:", "http://example.com/a?x=1&y=2#top"),
            ("https://example.com/a?x=1", "host", "test.org", "https://test.org/a?x=1"),
            ("https://example.com/a?x=1", "path", "/b c/й", "https://example.com/b%20c/%D0%B9?x=1"),
            ("https://example.com/a?x=1", "path", "/100%", "https://example.com/100%25?x=1"),
            ("https://example.com/a", "path", "/x;y,z:@&=+$-_.!~*'()", "https://example.com/x;y,z:@&=+$-_.!~*'()"),
            ("https://example.com/a?x=1&y=2", "q0", "a b&c=d/й+!*'()", "https://example.com/a?x=a%20b%26c%3Dd%2F%D0%B9%2B!*'()&y=2"),
            ("https://example.com/a?x=1&y=2", "q0", "", "https://example.com/a?y=2"),
            ("https://example.com/a?x=1", "q0", "", "https://example.com/a"),
            ("https://example.com/a#top", "hash", "#end", "https://example.com/a#end"),
            ("https://example.com/a#top", "hash", "", "https://example.com/a"),
            ("http://localhost:3000/a", "port", "4000", "http://localhost:4000/a"),
            ("http://localhost:3000/a", "port", "", "http://localhost/a"),
            ("https://example.com/a", "path", "", "https://example.com/"),
        ] {
            assert_eq!(edited(url, &[(key, value)]), expected, "{url} {key}");
        }
    }

    #[test]
    fn an_edit_leaves_the_neighbours_alone() {
        let url = "https://u:p@example.com:443/a%2Fb?t=a+b&t=%D0%B9&e=&f&&t=3#x";
        assert_eq!(edited(url, &[("q1", "новый")]), "https://u:p@example.com:443/a%2Fb?t=a+b&t=%D0%BD%D0%BE%D0%B2%D1%8B%D0%B9&e=&f&&t=3#x");
        assert_eq!(edited(url, &[("q3", "1")]), "https://u:p@example.com:443/a%2Fb?t=a+b&t=%D0%B9&e=&f=1&&t=3#x");
        assert_eq!(edited(url, &[("path", "/a%2Fb/c d%")]), "https://u:p@example.com:443/a%2Fb/c%20d%25?t=a+b&t=%D0%B9&e=&f&&t=3#x");
        assert_eq!(edited("https://a.b/x", &[("path", "/what?#")]), "https://a.b/what%3F%23");
        assert_eq!(edited("mailto:a@b.c?subject=x", &[("q0", "Привет")]), "mailto:a@b.c?subject=%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82");
        assert_eq!(edited("myapp:open", &[("host", "h"), ("path", "p")]), "myapp://h/p");
    }

    #[test]
    fn fields_are_readable_and_numbered() {
        let parts = split("https://a.b/%D0%B9%20x?n=a+b&n=%zz&%D0%B9=1&&m").unwrap();
        let shown: Vec<(String, String)> = parts.fields().into_iter().map(|field| (field.title, field.value)).collect();
        let expected = [("Protocol", "https"), ("Host", "a.b"), ("Path", "/й x"), ("Query: n", "a b"), ("Query: n (2)", "%zz"), ("Query: й", "1"), ("Query: m", "")];
        assert_eq!(shown, expected.map(|(a, b)| (a.to_owned(), b.to_owned())));
        assert_eq!((parts.find("n").as_deref(), parts.find("m").as_deref(), parts.find("x")), (Some("q1"), Some("q4"), None));
        assert_eq!(readable("/a%2Fb%20c"), "/a%2Fb%20c");
        assert_eq!(readable("/%FF"), "/%FF");
        assert_eq!(parts.overview("h", "")["query"], json!({"n": ["a b", "%zz"], "й": "1", "m": ""}));
    }

    #[test]
    fn parameters_are_added_at_the_end() {
        let add = |url: &str, name: &str, value: &str| split(url).unwrap().build(&Edits::new(), &[(name.into(), value.into())]);
        assert_eq!(add("https://a.b/", "к", "a b"), "https://a.b/?%D0%BA=a%20b");
        assert_eq!(add("https://a.b/?", "k", "1"), "https://a.b/?k=1");
        assert_eq!(add("https://a.b/?x&#h", "k", "1"), "https://a.b/?x&&k=1#h");
        assert_eq!(add("https://a.b/", "k", ""), "https://a.b/");
    }

    #[test]
    fn addresses_are_repaired_as_browsers_do_it() {
        assert_eq!(edited("https:example.com\\a", &[]), "https://example.com/a");
        assert_eq!(edited("http:////example.com", &[]), "http://example.com/");
        assert_eq!(edited("ht\ntps://a.b/c", &[]), "https://a.b/c");
        for bad in ["", "example.com", "https://", "//a.b", "привет", "https://a b.c", "http://a:99999/"] {
            assert!(split(bad).is_none() && !valid(bad), "{bad}");
        }
    }
}
