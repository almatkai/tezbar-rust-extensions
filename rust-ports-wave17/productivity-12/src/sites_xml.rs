//! The XML file of Daily Sites: `<sites><site><name/><url/><category/></site></sites>`.
use tezbar_port_kit::{ui, web};
use url::Url;

pub const NONE: &str = "uncategorized";
pub const LIMIT: u64 = 5 * 1024 * 1024;
const MOST: usize = 10_000;
/// Elements and texts in a file; a file of ours has ten per site.
const NODES: u32 = 200_000;
const DEEPEST: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    pub name: String,
    pub url: String,
    pub category: String,
}

/// A web address with a real host, as it was entered.
pub fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    if raw.contains(char::is_whitespace) || !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return None;
    }
    let url = Url::parse(&web::safe_link(raw)?).ok()?;
    let host = url.host_str()?.trim_matches('.');
    (host.contains('.') || host == "localhost").then(|| raw.to_owned())
}

pub fn site(name: &str, url: &str, category: &str) -> Option<Site> {
    let url = address(url)?;
    let name = ui::clean_line(name, 300);
    let category = ui::clean_line(category, 100);
    Some(Site {
        name: if name.is_empty() { named_after(&url) } else { name },
        url,
        category: if category.is_empty() || category.eq_ignore_ascii_case(NONE) { NONE.into() } else { category },
    })
}

/// A name made of the host and the first part of the path.
pub fn named_after(raw: &str) -> String {
    let Ok(url) = Url::parse(raw) else { return raw.to_owned() };
    let host = url.host_str().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(host);
    let first = host.split('.').next().unwrap_or_default();
    let mut letters = first.chars();
    let mut name: String = letters.next().map_or_else(String::new, |c| c.to_uppercase().chain(letters).collect());
    if let Some(part) = url.path_segments().and_then(|mut parts| parts.next()).filter(|part| !part.is_empty()) {
        let plain = url::form_urlencoded::parse(part.replace('+', "%2B").as_bytes()).next().map(|(part, _)| part.into_owned());
        name = format!("{name} – {}", plain.unwrap_or_default());
    }
    ui::clean_line(&name, 300)
}

/// Writes text for an XML element. Characters that XML does not know are left out.
fn escaped(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}')).collect::<String>().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn write(sites: &[Site]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sites>\n");
    for site in sites {
        out += &format!("  <site>\n    <name>{}</name>\n    <url>{}</url>\n", escaped(&site.name), escaped(&site.url));
        if site.category != NONE {
            out += &format!("    <category>{}</category>\n", escaped(&site.category));
        }
        out += "  </site>\n";
    }
    out + "</sites>\n"
}

/// How deep the elements of a text go, counted before the parser sees it. Comments, raw text and
/// quoted values are passed over, so they cannot hide a level.
fn depth(xml: &str) -> usize {
    let (mut now, mut deepest) = (0usize, 0usize);
    let mut rest = xml;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let skipped = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")].iter().find(|(start, _)| rest.starts_with(start));
        if let Some((start, end)) = skipped {
            rest = rest[start.len()..].split_once(end).map_or("", |(_, tail)| tail);
            continue;
        }
        let mut quote = None;
        let end = rest.char_indices().find(|(_, c)| match (quote, *c) {
            (None, '"' | '\'') => {
                quote = Some(*c);
                false
            }
            (Some(open), c) if open == c => {
                quote = None;
                false
            }
            (None, '>') => true,
            _ => false,
        });
        let Some((end, _)) = end else { break };
        let tag = &rest[..end];
        if tag.starts_with("</") {
            now = now.saturating_sub(1);
        } else {
            deepest = deepest.max(now + 1);
            now += usize::from(!tag.ends_with('/'));
        }
        rest = &rest[end..];
    }
    deepest
}

/// The usable sites of a file, and how many of its entries have no usable web address.
/// Declarations of document types, and with them all entities, are refused.
pub fn read(bytes: &[u8]) -> Result<(Vec<Site>, usize), String> {
    let xml = std::str::from_utf8(bytes).map_err(|_| "The file is not saved as UTF-8 text")?;
    let xml = xml.trim_start_matches('\u{feff}');
    if depth(xml) > DEEPEST {
        return Err("The file is nested too deeply for a list of sites".into());
    }
    let options = roxmltree::ParsingOptions { allow_dtd: false, nodes_limit: NODES, ..Default::default() };
    let document = roxmltree::Document::parse_with_options(xml, options).map_err(|error| match error {
        roxmltree::Error::DtdDetected => "The file has a document type declaration, which a list of sites does not need".to_owned(),
        roxmltree::Error::NodesLimitReached => "The file is too large for a list of sites".to_owned(),
        other => format!("The file is not valid XML (line {})", other.pos().row),
    })?;
    let root = document.root_element();
    if root.tag_name().name() != "sites" {
        return Err("The file has no list of sites. Choose a file that Export Sites made".into());
    }
    let (mut sites, mut unusable) = (vec![], 0);
    for node in root.children().filter(|node| node.tag_name().name() == "site") {
        let part = |name: &str| node.children().find(|child| child.tag_name().name() == name).and_then(|child| child.text()).unwrap_or_default();
        match site(part("name"), part("url"), part("category")) {
            Some(site) => sites.push(site),
            None => unusable += 1,
        }
        if sites.len() > MOST {
            return Err("The file has more than 10,000 sites".into());
        }
    }
    Ok((sites, unusable))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_comes_back_as_it_was_written() {
        let sites = vec![
            site("Мост & <b> 😀", "https://a.example/?x=1&y=2", "Новости").unwrap(),
            site("B", "http://b.example", "").unwrap(),
        ];
        let xml = write(&sites);
        assert_eq!(xml.matches("<category>").count(), 1);
        assert_eq!(read(xml.as_bytes()).unwrap(), (sites, 0));
        assert_eq!(read(write(&[]).as_bytes()).unwrap(), (vec![], 0));
    }

    #[test]
    fn hostile_files_are_refused() {
        let entity = "<!DOCTYPE sites [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><sites><site><name>&x;</name><url>https://a.example</url></site></sites>";
        assert!(read(entity.as_bytes()).unwrap_err().contains("document type"));
        assert!(read(format!("<sites>{}</sites>", "<a>".repeat(200_000)).as_bytes()).unwrap_err().contains("nested"));
        assert!(read(format!("<sites>{}</sites>", "<a/>".repeat(250_000)).as_bytes()).unwrap_err().contains("too large"));
        for (bad, why) in [(&b"\xff\xfe<"[..], "UTF-8"), (b"", "not valid"), (b"<sites>", "not valid"), (b"<html/>", "no list")] {
            assert!(read(bad).unwrap_err().contains(why), "{why}");
        }
        let mixed = "\u{feff}<sites><site><name>x</name><url>javascript:alert(1)</url></site><site><url> https://ok.example/a%20b </url></site><other/></sites>";
        let (sites, unusable) = read(mixed.as_bytes()).unwrap();
        assert_eq!((sites.len(), sites[0].name.as_str(), sites[0].url.as_str(), unusable), (1, "Ok – a b", "https://ok.example/a%20b", 1));
    }

    #[test]
    fn levels_cannot_be_hidden() {
        assert_eq!(depth("<?xml a=\"<b>\"?><a><b/><b c='/>'><!-- </a></b> --><![CDATA[</a></b>]]><c>/></c></b></a>"), 3);
        assert_eq!((depth(""), depth("<a"), depth("a > b")), (0, 0, 0));
        assert!(depth(&"<a>/>".repeat(50)) == 50 && depth(&"<a b='/>'>".repeat(50)) == 50);
    }

    #[test]
    fn only_web_addresses_with_a_host_count() {
        for good in ["https://a.example", " HTTP://www.a.example/x?y#z ", "https://мост.рф/", "http://192.168.0.1:8080/"] {
            assert!(address(good).is_some(), "{good}");
        }
        for bad in ["", "https://", "https://nohost", "ftp://a.example", "a.example", "file:///c:/x", "https://me:pw@a.example", "https://a.example/a b", "https:a.example"] {
            assert_eq!(address(bad), None, "{bad}");
        }
        assert_eq!(named_after("https://www.github.com/rust-lang/rust"), "Github – rust-lang");
        assert_eq!(named_after("https://a.example/"), "A");
    }
}
