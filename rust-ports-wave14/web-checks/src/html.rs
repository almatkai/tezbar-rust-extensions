//! A small, forgiving HTML reader: opening tags with their attributes, and the text of a fragment.

pub struct Tag {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    /// Byte range of the tag itself.
    pub start: usize,
    pub end: usize,
    /// Where the text of a `title`, `script`, `style` or `textarea` ends.
    pub text_end: usize,
}

impl Tag {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// All opening tags outside comments and scripts.
pub fn tags(html: &str) -> Vec<Tag> {
    // ASCII lowercasing keeps every byte offset.
    let lower = html.to_ascii_lowercase();
    let mut out = vec![];
    let mut at = 0;
    while let Some(start) = html[at..].find('<').map(|n| n + at) {
        let rest = &html[start + 1..];
        if rest.starts_with("!--") {
            at = rest.find("-->").map_or(html.len(), |n| start + 1 + n + 3);
            continue;
        }
        let length = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b':')).count();
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            at = start + 1;
            continue;
        }
        let name = lower[start + 1..start + 1 + length].to_owned();
        let (attributes, end) = attributes(html, start + 1 + length);
        let mut text_end = end;
        if matches!(name.as_str(), "script" | "style" | "title" | "textarea") {
            text_end = lower[end..].find(&format!("</{name}")).map_or(html.len(), |n| end + n);
        }
        at = text_end;
        out.push(Tag { name, attributes, start, end, text_end });
    }
    out
}

fn attributes(html: &str, mut at: usize) -> (Vec<(String, String)>, usize) {
    let bytes = html.as_bytes();
    let blank = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_whitespace);
    let mut out = vec![];
    loop {
        while blank(at) || bytes.get(at) == Some(&b'/') {
            at += 1;
        }
        match bytes.get(at) {
            None => return (out, html.len()),
            Some(b'>') => return (out, at + 1),
            _ => {}
        }
        let from = at;
        while !blank(at) && !matches!(bytes.get(at), None | Some(b'=' | b'>' | b'/')) {
            at += 1;
        }
        if at == from {
            at += 1;
            continue;
        }
        let name = html[from..at].to_ascii_lowercase();
        let mut look = at;
        while blank(look) {
            look += 1;
        }
        let mut value = "";
        if bytes.get(look) == Some(&b'=') {
            look += 1;
            while blank(look) {
                look += 1;
            }
            if let Some(quote @ (b'"' | b'\'')) = bytes.get(look) {
                let rest = &html[look + 1..];
                let length = rest.find(char::from(*quote)).unwrap_or(rest.len());
                value = &rest[..length];
                at = (look + 1 + length + 1).min(html.len());
            } else {
                at = look;
                while !blank(at) && !matches!(bytes.get(at), None | Some(b'>')) {
                    at += 1;
                }
                value = &html[look..at];
            }
        }
        out.push((name, unescape(value)));
    }
}

/// Replaces character references. Unknown ones stay as they are.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|end| Some((reference(&rest[1..end])?, end))) {
            Some((found, end)) => {
                out.push(found);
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
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "middot" => '·',
        "bull" => '•',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code).filter(|c| *c != '\0')?
        }
    })
}

/// The text of a fragment without its tags. Line-breaking tags become line breaks.
pub fn text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        let tag = &rest[open + 1..];
        // A lone "<" is text, not markup.
        let is_tag = tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let Some(close) = tag.find('>').filter(|_| is_tag) else {
            out.push_str(&rest[..=open]);
            rest = tag;
            continue;
        };
        out.push_str(&rest[..open]);
        let name: String =
            tag[..close].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '/').collect::<String>();
        let name = name.to_ascii_lowercase();
        if matches!(name.trim_end_matches('/'), "br" | "/p" | "/div" | "/li" | "/tr" | "/h1" | "/h2" | "/h3") {
            out.push('\n');
        }
        rest = &tag[close + 1..];
    }
    out.push_str(rest);
    unescape(&out)
}

/// Markdown for short HTML or Markdown prose: code stays code, everything else is plain text.
pub fn prose(raw: &str) -> String {
    let marked = raw.replace("<code>", "`").replace("</code>", "`");
    let marked = text(&marked);
    let tidy: Vec<&str> = marked.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let tidy = tidy.join("\n\n");
    let parts: Vec<&str> = tidy.split('`').collect();
    // An odd number of marks cannot be paired.
    if parts.len().is_multiple_of(2) {
        return tezbar_port_kit::ui::escape_markdown(&tidy);
    }
    let mut out = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index % 2 == 0 {
            out.push_str(&tezbar_port_kit::ui::escape_markdown(part));
        } else if !part.trim().is_empty() {
            out.push_str(&format!("`{}`", part.replace('\n', " ")));
        }
    }
    out
}

/// Text of a page in the character set it names. UTF-8, Windows-1251 and Western sets are known.
pub fn decode(body: &[u8], content_type: &str) -> String {
    if let Ok(text) = std::str::from_utf8(body) {
        return text.trim_start_matches('\u{feff}').to_owned();
    }
    let head = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_ascii_lowercase();
    let named = |text: &str| -> Option<String> {
        let rest = text.split("charset=").nth(1)?;
        let rest = rest.trim_start_matches(['"', '\'', ' ']);
        Some(rest.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect())
    };
    let charset = named(&content_type.to_ascii_lowercase()).or_else(|| named(&head)).unwrap_or_default();
    let table = match charset.as_str() {
        "windows-1251" | "cp1251" => CYRILLIC,
        "iso-8859-1" | "latin1" | "windows-1252" => WESTERN,
        _ => return String::from_utf8_lossy(body).into_owned(),
    };
    let upper: Vec<char> = table.chars().collect();
    body.iter()
        .map(|b| match b {
            0..=0x7f => char::from(*b),
            _ if table == CYRILLIC && *b >= 0xc0 => {
                char::from_u32(0x410 + u32::from(*b - 0xc0)).unwrap_or('\u{fffd}')
            }
            0x80..=0xbf => upper.get(usize::from(*b - 0x80)).copied().unwrap_or(char::from(*b)),
            _ => char::from(*b),
        })
        .collect()
}

/// Bytes 0x80 to 0xBF of Windows-1251.
const CYRILLIC: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u{fffd}™љ›њќћџ\u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї°±Ііґµ¶·ё№є»јЅѕї";
/// Bytes 0x80 to 0x9F of Windows-1252; the rest is Latin-1.
const WESTERN: &str = "€\u{fffd}‚ƒ„…†‡ˆ‰Š‹Œ\u{fffd}Ž\u{fffd}\u{fffd}‘’“”•–—˜™š›œ\u{fffd}žŸ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_and_attributes_are_read() {
        let html = "<!-- <meta a=1> --><TITLE>a <b> c</TITLE><script>'<meta x=1>'</script>\
                    <meta property=og:title content='Да > &quot;x&quot;' hidden/><a href=/b>";
        let found = tags(html);
        let names: Vec<_> = found.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["title", "script", "meta", "a"]);
        assert_eq!(&html[found[0].end..found[0].text_end], "a <b> c");
        assert_eq!(found[2].get("property"), Some("og:title"));
        assert_eq!(found[2].get("content"), Some("Да > \"x\""));
        assert_eq!(found[2].get("hidden"), Some(""));
        assert_eq!(found[3].get("href"), Some("/b"));
    }

    #[test]
    fn broken_markup_ends_quietly() {
        for html in ["", "<", "<a", "<a href", "<a href=", "<a href='ж", "<!--", "<a = >", "<😀>", "<title>😀", "</p", "<a ж=ж"] {
            tags(html);
            text(html);
            prose(html);
        }
        assert_eq!(tags("<a href='ж").len(), 1);
    }

    #[test]
    fn references_are_decoded_and_broken_ones_kept() {
        assert_eq!(unescape("a &amp;lt; &#39;b&#x27; &Uuml; & é &"), "a &lt; 'b' &Uuml; & é &");
        assert_eq!(unescape("&#99999999; &#0; &ünïcödé;"), "&#99999999; &#0; &ünïcödé;");
    }

    #[test]
    fn prose_keeps_code_and_escapes_the_rest() {
        assert_eq!(prose("<p>Use <code>a|b</code> *now*</p>"), "Use `a|b` \\*now\\*");
        assert_eq!(prose("one ` mark"), "one \\` mark");
        assert_eq!(prose("a `null` b"), "a `null` b");
    }

    #[test]
    fn older_character_sets_are_read() {
        assert_eq!(decode("Да".as_bytes(), ""), "Да");
        assert_eq!(decode(&[0xc4, 0xe0, 0xb8, 0xa8], "text/html; charset=windows-1251"), "ДаёЁ");
        let mut page = b"<meta charset='windows-1251'>".to_vec();
        page.extend([0xcf, 0xf0]);
        assert!(decode(&page, "text/html").ends_with("Пр"));
        assert_eq!(decode(&[b'a', 0xe9, b' ', 0x80, 0xa0], "text/html; charset=ISO-8859-1"), "aé €\u{a0}");
        assert_eq!(decode(&[0xff], ""), "\u{fffd}");
        assert_eq!(CYRILLIC.chars().count(), 64);
        assert_eq!(WESTERN.chars().count(), 32);
    }
}
