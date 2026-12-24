//! RSS and Atom feeds.
use crate::{markup::{self, Doc, ROOT}, shared};
use chrono::{DateTime, NaiveDateTime};
use tezbar_port_kit::web;

#[derive(Debug, Default)]
pub struct Entry {
    pub title: String,
    /// A checked web address, or empty.
    pub link: String,
    pub author: String,
    /// Milliseconds since 1970, or 0 when the feed gives no usable date.
    pub published: i64,
    /// The short text as HTML.
    pub summary: String,
    /// The long text as HTML, when the feed has one.
    pub content: String,
    pub tags: Vec<String>,
    /// The feed's own id of the entry, often a second address.
    pub guid: String,
    /// The address of a small and of a large picture, or empty.
    pub icon: String,
    pub picture: String,
}

impl Entry {
    /// The feed's own summary, or its long text when there is no summary.
    pub fn html(&self) -> &str {
        if self.summary.is_empty() { &self.content } else { &self.summary }
    }
}

/// Plain http works too, for feeds the user has set up.
pub async fn load(url: &str, limit: usize) -> Result<Vec<Entry>, String> {
    let mut request = web::Request::get(url)
        .header("Accept", "application/rss+xml, application/atom+xml, application/xml, text/xml, */*")
        .limit(limit)
        .timeout(20)
        .follow();
    request.allow_http = url.starts_with("http://");
    let reply = shared::public(request.send().await?)?;
    tokio::task::spawn_blocking(move || parse(&reply.body)).await.map_err(|_| "Reading the feed was interrupted")?
}

pub fn parse(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let doc = Doc::xml(&text(bytes));
    let known = |id: &usize| matches!(doc.name(*id), "rss" | "feed" | "rdf:RDF");
    let root = doc.children(ROOT).iter().copied().find(known).ok_or("The address did not return a news feed")?;
    let entries = doc.below_until(root, |id| matches!(doc.name(id), "item" | "entry"));
    Ok(entries.into_iter().filter(|id| matches!(doc.name(*id), "item" | "entry")).map(|id| entry(&doc, id)).collect())
}

/// Feeds are UTF-8 today. The old single-byte encodings are close enough to Latin-1.
fn text(bytes: &[u8]) -> String {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).to_ascii_lowercase();
    if head.contains("encoding=\"iso-8859-1") || head.contains("encoding=\"windows-1252") {
        return bytes.iter().map(|byte| char::from(*byte)).collect();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn entry(doc: &Doc, id: usize) -> Entry {
    let mut entry = Entry::default();
    let (mut title, mut author, mut updated) = (String::new(), String::new(), 0);
    for child in doc.children(id).iter().copied() {
        let value = || doc.raw(child);
        match doc.name(child) {
            "title" => title = value(),
            "link" => {
                let rel = doc.attr(child, "rel");
                let target = if doc.attr(child, "href").is_empty() { value() } else { doc.attr(child, "href").to_owned() };
                if entry.link.is_empty() && matches!(rel, "" | "alternate") {
                    entry.link = web::safe_link(&target).unwrap_or_default();
                }
            }
            "guid" | "id" => entry.guid = value(),
            "category" => {
                let name = if doc.attr(child, "term").is_empty() { value() } else { doc.attr(child, "term").to_owned() };
                if !name.is_empty() && entry.tags.len() < 20 {
                    entry.tags.push(markup::title(&name));
                }
            }
            "coverImages" => entry.icon = picture(&value()),
            "media:content" if entry.picture.is_empty() => entry.picture = picture(doc.attr(child, "url")),
            "dc:creator" => entry.author = value(),
            "author" => author = doc.child(child, "name").map_or_else(value, |name| doc.raw(name)),
            "pubDate" | "published" | "dc:date" if entry.published == 0 => entry.published = moment(&value()),
            "updated" => updated = moment(&value()),
            "description" | "summary" => entry.summary = value(),
            "content:encoded" | "content" => entry.content = value(),
            _ => {}
        }
    }
    entry.title = markup::title(&title);
    entry.author = markup::plain(if entry.author.is_empty() { &author } else { &entry.author });
    if entry.link.is_empty() {
        entry.link = web::safe_link(&entry.guid).unwrap_or_default();
    }
    if entry.published == 0 {
        entry.published = updated;
    }
    entry
}

/// Pictures are only loaded over a secure connection.
fn picture(raw: &str) -> String {
    let secure = raw.trim().replacen("http://", "https://", 1);
    web::safe_link(&secure).filter(|link| link.starts_with("https://")).unwrap_or_default()
}

/// The dates of RSS (`Wed, 23 Dec 26 12:00:00 +0000`) and Atom (`2026-12-23T12:00:00Z`).
pub fn moment(raw: &str) -> i64 {
    let raw = raw.trim();
    // A wrong day name is a common mistake and not worth losing the date for.
    let bare = raw.split_once(',').map_or(raw, |(_, rest)| rest.trim());
    DateTime::parse_from_rfc3339(raw)
        .or_else(|_| DateTime::parse_from_rfc2822(raw))
        .or_else(|_| DateTime::parse_from_rfc2822(bare))
        .or_else(|_| DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%z"))
        .map(|at| at.timestamp_millis())
        .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S").map(|at| at.and_utc().timestamp_millis()))
        .unwrap_or_default()
        .max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rss_items() {
        let xml = "<?xml version=\"1.0\"?><rss><channel><title>T</title><link>https://e.org</link>\
            <item><title><![CDATA[Привет &amp; <b>мир</b> 🎉]]></title><link> https://e.org/1 </link><guid>x</guid>\
            <pubDate>  Wed, 23 Dec 26 12:00:00 +0000</pubDate><dc:creator>Ann</dc:creator><author>z</author>\
            <description>&lt;p&gt;Short&lt;/p&gt;</description><content:encoded><![CDATA[<p>Long</p>]]></content:encoded>\
            <category>AI</category><category><![CDATA[Да &amp; нет]]></category><coverImages>https://e.org/s.jpg</coverImages>\
            <media:content url=\"http://e.org/l.jpg\"/><atom:link href=\"https://e.org/no\"/></item>\
            <item><guid>https://e.org/2</guid><link>javascript:x</link></item></channel></rss>";
        let entries = parse(xml.as_bytes()).unwrap();
        assert_eq!(entries.len(), 2);
        let first = &entries[0];
        assert_eq!((first.title.as_str(), first.link.as_str()), ("Привет & мир 🎉", "https://e.org/1"));
        assert_eq!((first.author.as_str(), first.published), ("Ann", 1_798_027_200_000));
        assert_eq!((first.summary.as_str(), first.html(), first.content.as_str()), ("<p>Short</p>", "<p>Short</p>", "<p>Long</p>"));
        assert_eq!((first.tags.join("|"), first.guid.as_str()), ("AI|Да & нет".to_owned(), "x"));
        assert_eq!((first.icon.as_str(), first.picture.as_str()), ("https://e.org/s.jpg", "https://e.org/l.jpg"));
        assert_eq!((entries[1].title.as_str(), entries[1].link.as_str()), ("Untitled", "https://e.org/2"));
        assert_eq!(entries[1].published, 0);
    }

    #[test]
    fn atom_entries() {
        let xml = "<feed xmlns='a'><entry><title type='html'>A</title><link rel='replies' href='https://e.org/r'/>\
            <link rel='alternate' href='https://e.org/a'/><id>tag:1</id><author><name>Bo</name><uri>u</uri></author>\
            <updated>2026-12-23T12:00:00Z</updated><content type='html'>&lt;p&gt;x</content></entry></feed>";
        let entries = parse(xml.as_bytes()).unwrap();
        assert_eq!((entries[0].link.as_str(), entries[0].author.as_str()), ("https://e.org/a", "Bo"));
        assert_eq!((entries[0].published, entries[0].html()), (1_798_027_200_000, "<p>x"));
    }

    #[test]
    fn other_documents_are_refused() {
        for bad in ["", "<html><body>Not found</body></html>", "{\"a\":1}", "🎉"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(parse(b"<rss><channel></channel></rss>").unwrap().is_empty());
        assert_eq!(parse(b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><rss><item><title>\xfc</title></item></rss>").unwrap()[0].title, "ü");
    }

    #[test]
    fn dates() {
        assert_eq!(moment("Thu, 23 Dec 2026 12:00:00 GMT"), 1_798_027_200_000);
        assert_eq!(moment("Wed, 23 Dec 2026 13:00:00 +0100"), 1_798_027_200_000);
        assert_eq!(moment("2026-12-23T12:00:00+0000"), 1_798_027_200_000);
        for bad in ["", "soon", "🎉, x", "32 Dec 2026"] {
            assert_eq!(moment(bad), 0);
        }
    }
}
