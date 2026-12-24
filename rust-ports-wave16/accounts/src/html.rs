//! HTML mail as Markdown. Nothing from the web is loaded: images are left out, because they tell
//! the sender that the mail was read.
use tezbar_port_kit::{ui, web};

const HIDDEN: [&str; 5] = ["script", "style", "head", "title", "svg"];

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" | "ldquo" | "rdquo" => '"',
        "apos" | "lsquo" | "rsquo" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "copy" => '©',
        "euro" => '€',
        _ => {
            let code = name.strip_prefix('#')?;
            let number = match code.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => code.parse().ok()?,
            };
            char::from_u32(number)?
        }
    })
}

pub fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut parts = text.split('&');
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        match part.split_once(';').and_then(|(name, rest)| Some((entity(name)?, rest))) {
            Some((char, rest)) => {
                out.push(char);
                out.push_str(rest);
            }
            None => {
                out.push('&');
                out.push_str(part);
            }
        }
    }
    out
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    // ASCII lower case keeps every byte position.
    let place = tag.to_ascii_lowercase().find(&format!(" {name}="))? + name.len() + 2;
    let value = tag.get(place..)?;
    let raw = match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?,
        _ => value.split_whitespace().next()?,
    };
    Some(decode(raw))
}

/// Text between tags: white space counts as one space.
fn words(out: &mut String, raw: &str) {
    let text = decode(raw);
    let starts = text.starts_with(char::is_whitespace);
    let ends = text.ends_with(char::is_whitespace);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if (starts || text.is_empty() && ends) && !out.ends_with(['\n', ' ']) && !out.is_empty() {
        out.push(' ');
    }
    out.push_str(&ui::escape_markdown(&text));
    if ends && !text.is_empty() {
        out.push(' ');
    }
}

pub fn markdown(html: &str) -> String {
    let mut out = String::new();
    let mut links: Vec<Option<String>> = vec![];
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        words(&mut out, &rest[..open]);
        rest = &rest[open..];
        if rest.starts_with("<!--") {
            rest = rest.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        let Some((tag, after)) = rest[1..].split_once('>') else {
            // A lone "<" in the text.
            out.push_str(&ui::escape_markdown(&decode(rest)));
            rest = "";
            break;
        };
        rest = after;
        let closing = tag.starts_with('/');
        let name: String = tag.trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        if !closing && HIDDEN.contains(&name.as_str()) && !tag.ends_with('/') {
            let end = format!("</{name}");
            let from = rest.to_ascii_lowercase().find(&end).unwrap_or(rest.len());
            rest = rest[from..].split_once('>').map_or("", |(_, after)| after);
            continue;
        }
        match (name.as_str(), closing) {
            ("p" | "div" | "tr" | "table" | "ul" | "ol" | "blockquote" | "pre" | "hr", _) => out.push_str("\n\n"),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => out.push_str("\n\n### "),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => out.push_str("\n\n"),
            ("br", _) => out.push_str("  \n"),
            ("li", false) => out.push_str("\n- "),
            ("td" | "th", true) => out.push(' '),
            ("a", false) => {
                let link = attribute(tag, "href").and_then(|href| web::safe_link(&href)).filter(|link| !link.contains(['(', ')', '<', '>']));
                if link.is_some() {
                    out.push('[');
                }
                links.push(link);
            }
            ("a", true) => {
                if let Some(Some(link)) = links.pop() {
                    out.push_str(&format!("]({link})"));
                }
            }
            _ => {}
        }
    }
    words(&mut out, rest);
    tidy(&out)
}

/// The text without the escapes, for the clipboard.
pub fn plain(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut chars = markdown.chars();
    while let Some(c) = chars.next() {
        out.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    out.replace("  \n", "\n")
}

fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = true;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim() == "###" {
            blank = true;
            continue;
        }
        if blank && !out.is_empty() {
            out.push('\n');
        }
        blank = false;
        out.push_str(line.trim_start());
        out.push('\n');
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mail_becomes_text() {
        let html = "<html><head><title>x</title><style>p{color:red}</style></head><body><h1>Привет 😀</h1>\n<p>Your code is <b>123&nbsp;456</b>.</p><script>steal('</p>')</script><ul><li>a*b</li><li>c</li></ul><a href=\"https://a.example/?x=1&amp;y=2\">Confirm</a> <a href='javascript:x'>no</a><img src=\"https://track.example/1.gif\"></body></html>";
        let text = markdown(html);
        assert!(text.starts_with("### Привет 😀\n\nYour code is 123 456\\."), "{text}");
        assert!(text.contains("- a\\*b\n- c") && text.contains("[Confirm](https://a.example/?x=1&y=2) no"), "{text}");
        for gone in ["steal", "color", "track", "javascript"] {
            assert!(!text.contains(gone), "{gone} in {text}");
        }
    }

    #[test]
    fn broken_html_is_no_problem() {
        assert_eq!(markdown(""), "");
        assert_eq!(markdown("1 < 2 & 3 &bad; &#99999999;"), "1 \\< 2 \\& 3 \\&bad; \\&\\#99999999;");
        assert_eq!(markdown("</a></a><script>x"), "");
        assert_eq!(markdown("<!-- a -- b"), "");
        assert_eq!(markdown("<a href=>x</a><a href=\"https://a.example/(1)\">y</a>"), "xy");
        markdown(&"<div><a href='https://ж.example/ы'>".repeat(20_000));
        markdown(&"&".repeat(20_000));
        assert_eq!(plain("a\\*b\\\\c  \nд\\"), "a*b\\c\nд");
        assert_eq!(decode("&#8217;&#x1F600;&amp"), "’😀&amp");
    }
}
