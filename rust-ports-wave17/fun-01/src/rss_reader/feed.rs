//! RSS and Atom feeds: loading and reading.
use crate::markup::{self, Doc, ROOT};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tezbar_port_kit::{ui, web};
use url::Url;

const LARGEST: usize = 16 * 1024 * 1024;
const MOST_ENTRIES: usize = 2000;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Entry {
    /// Stays the same between two loads, so that read marks can be found again.
    pub id: String,
    pub title: String,
    /// A checked web address, or empty.
    pub link: String,
    /// The date as the feed writes it. Its zone may be missing, so it is read later.
    pub date: String,
    pub html: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Feed {
    pub title: String,
    pub link: String,
    pub image: String,
    pub entries: Vec<Entry>,
}

pub enum Page {
    Feed(Feed),
    /// Not a feed, but a web page that names one.
    Hint(String),
}

/// `login` is "user:password". It is never sent to another host after a redirect.
pub async fn load(url: &str, login: Option<&str>) -> Result<Page, String> {
    let mut request = web::Request::get(url)
        .header("Accept", "application/rss+xml, application/atom+xml, application/xml;q=0.9, text/xml;q=0.9, */*;q=0.5")
        .limit(LARGEST)
        .timeout(20)
        .follow();
    request.allow_http = url.starts_with("http://");
    if let Some(login) = login {
        request = request.header("Authorization", format!("Basic {}", STANDARD.encode(login)));
    }
    let reply = request.send().await?;
    let reply = match reply.status {
        401 | 403 if login.is_some() => return Err("The feed does not accept the user name and password".into()),
        401 => return Err("The feed needs a user name and password. Add it as https://user:password@address.".into()),
        403 => return Err("The feed refused the request (HTTP 403)".into()),
        404 | 410 => return Err("There is no feed at this address any more".into()),
        _ => reply.success()?,
    };
    let kind = reply.header("content-type").unwrap_or_default().to_owned();
    let address = url.to_owned();
    tokio::task::spawn_blocking(move || {
        let text = decode(&reply.body, &kind);
        parse(&text, &address).map(Page::Feed).or_else(|reason| hint(&text, &address).map(Page::Hint).ok_or(reason))
    })
    .await
    .map_err(|_| "Reading the feed was interrupted")?
}

/// The encoding comes from the first two bytes, the server or the XML declaration, in this order.
fn decode(bytes: &[u8], content_type: &str) -> String {
    let after = |text: &str, key: &str| {
        let rest = text.to_ascii_lowercase().split_once(key)?.1.trim_start().strip_prefix('=')?.trim_start().to_owned();
        let name: String = rest.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_alphanumeric() || "-_:.".contains(*c)).collect();
        encoding_rs::Encoding::for_label(name.as_bytes())
    };
    let head = String::from_utf8_lossy(bytes.get(..200).unwrap_or(bytes)).into_owned();
    let declared = || head.trim_start().starts_with("<?xml").then(|| after(&head, "encoding")).flatten();
    let encoding = after(content_type, "charset").or_else(declared).unwrap_or(encoding_rs::UTF_8);
    // This also looks at the mark that a UTF-16 text starts with.
    encoding.decode(bytes).0.into_owned()
}

/// The feed that an HTML page names in its head.
fn hint(text: &str, address: &str) -> Option<String> {
    let doc = Doc::html(text);
    let named = doc.first(ROOT, |id| {
        doc.name(id) == "link" && matches!(doc.attr(id, "type"), "application/rss+xml" | "application/atom+xml") && !doc.attr(id, "href").is_empty()
    })?;
    let target = Url::parse(address).ok()?.join(doc.attr(named, "href")).ok()?;
    web::safe_link(target.as_str()).filter(|target| target != address)
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

pub fn parse(text: &str, address: &str) -> Result<Feed, String> {
    let doc = Doc::xml(text);
    let known = |id: &usize| matches!(doc.name(*id), "rss" | "feed" | "rdf:RDF" | "atom:feed");
    let root = doc.children(ROOT).iter().copied().find(known).ok_or("The address did not return a feed")?;
    let is_entry = |id: usize| matches!(local_name(doc.name(id)), "item" | "entry");
    let head = doc.child(root, "channel").unwrap_or(root);
    let mut feed = Feed::default();
    for child in doc.children(head).iter().copied() {
        match doc.name(child) {
            "title" if feed.title.is_empty() => feed.title = markup::title(&doc.raw(child)),
            "link" if feed.link.is_empty() => feed.link = target(&doc, child).unwrap_or_default(),
            "image" => {
                if let Some(url) = doc.child(child, "url") {
                    feed.image = web::safe_link(&doc.raw(url)).unwrap_or_default();
                }
            }
            "icon" | "logo" if feed.image.is_empty() => feed.image = web::safe_link(&doc.raw(child)).unwrap_or_default(),
            _ => {}
        }
    }
    if !feed.image.starts_with("https://") {
        feed.image.clear();
    }
    let found = doc.below_until(root, is_entry).into_iter().filter(|id| is_entry(*id)).take(MOST_ENTRIES);
    feed.entries = found.map(|id| entry(&doc, id, address)).collect();
    Ok(feed)
}

/// The address of a `link` element that leads to the page itself.
fn target(doc: &Doc, link: usize) -> Option<String> {
    if !matches!(doc.attr(link, "rel"), "" | "alternate") {
        return None;
    }
    let href = doc.attr(link, "href");
    web::safe_link(&if href.is_empty() { doc.raw(link) } else { href.to_owned() })
}

fn entry(doc: &Doc, id: usize, address: &str) -> Entry {
    let mut entry = Entry::default();
    let (mut title, mut guid, mut summary, mut content) = (String::new(), String::new(), String::new(), String::new());
    for child in doc.children(id).iter().copied() {
        match doc.name(child) {
            "title" => title = doc.raw(child),
            "link" if entry.link.is_empty() => entry.link = target(doc, child).unwrap_or_default(),
            "guid" | "id" => guid = doc.raw(child),
            "description" | "summary" => summary = doc.raw(child),
            // XHTML content is a part of the document itself.
            "content" if doc.attr(child, "type") == "xhtml" => content = ui::escape_markdown(&doc.text(child)),
            "content:encoded" | "content" => content = doc.raw(child),
            _ => {}
        }
    }
    entry.title = if title.trim().is_empty() { "No title".into() } else { markup::title(&title) };
    if entry.link.is_empty() {
        entry.link = web::safe_link(&guid).unwrap_or_default();
    }
    entry.date = date(doc, id).unwrap_or_default();
    entry.html = ui::bounded(if content.is_empty() { &summary } else { &content }, 200_000);
    entry.id = [guid.as_str(), entry.link.as_str()].into_iter().find(|id| !id.is_empty()).map_or_else(
        || {
            let parts = [address, &title, &entry.date, &entry.html].join("\n");
            Sha256::digest(parts.as_bytes()).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
        },
        |id| ui::bounded(id, 1000),
    );
    entry
}

/// The date of an entry. Some feeds put it into an element of their own, so if the entry itself
/// has none, the nearest level below is searched. Dates of publication go before those of changes.
fn date(doc: &Doc, entry: usize) -> Option<String> {
    const NAMES: &[&str] = &["pubdate", "published", "issued", "created", "date", "updated", "modified"];
    let mut level = vec![entry];
    while !level.is_empty() {
        let next: Vec<usize> = level.iter().flat_map(|id| doc.children(*id)).copied().collect();
        let dated = next.iter().filter_map(|id| {
            let name = local_name(doc.name(*id)).to_ascii_lowercase();
            let rank = NAMES.iter().position(|known| *known == name)?;
            let raw = ui::clean_line(&doc.raw(*id), 100);
            moment(&raw, None).map(|_| (rank, raw))
        });
        if let Some((_, raw)) = dated.min_by_key(|(rank, _)| *rank) {
            return Some(raw);
        }
        level = next;
    }
    None
}

/// Milliseconds since 1970. A date without a zone is read in `zone`, or in the user's own.
pub fn moment(raw: &str, zone: Option<Tz>) -> Option<i64> {
    let raw = raw.trim();
    // A wrong day name is a common mistake and not worth losing the date for.
    let bare = raw.split_once(',').map_or(raw, |(_, rest)| rest.trim());
    let fixed = DateTime::parse_from_rfc3339(raw)
        .or_else(|_| DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S %z"))
        .or_else(|_| DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .or_else(|_| DateTime::parse_from_rfc2822(raw))
        .or_else(|_| DateTime::parse_from_rfc2822(bare));
    if let Ok(at) = fixed {
        return Some(at.timestamp_millis());
    }
    let wall = wall_clock(raw, bare)?;
    match zone {
        Some(zone) => instant(&zone, wall),
        None => instant(&Local, wall),
    }
}

fn wall_clock(raw: &str, bare: &str) -> Option<NaiveDateTime> {
    let whole = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M"];
    if let Some(at) = whole.iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok()) {
        return Some(at);
    }
    if let Ok(day) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some(day.and_time(NaiveTime::MIN));
    }
    let at = ["%d %b %Y %H:%M:%S", "%d %b %Y %H:%M"].iter().find_map(|format| NaiveDateTime::parse_from_str(bare, format).ok())?;
    match at.year() {
        year @ 0..70 => at.with_year(year + 2000),
        year @ 70..100 => at.with_year(year + 1900),
        _ => Some(at),
    }
}

/// An hour that the change to summer time skips is moved to the hour after it.
fn instant<Z: TimeZone>(zone: &Z, wall: NaiveDateTime) -> Option<i64> {
    let at = |wall: NaiveDateTime| zone.from_local_datetime(&wall).earliest().map(|at| at.timestamp_millis());
    at(wall).or_else(|| at(wall.checked_add_signed(TimeDelta::hours(1))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: i64 = 1_798_027_200_000;

    fn read(xml: &str) -> Feed {
        parse(xml, "https://e.org/feed").unwrap()
    }

    #[test]
    fn rss_items() {
        let feed = read(
            "<?xml version=\"1.0\"?><rss><channel><title>T &amp;amp; U</title><atom:link rel='self' href='https://e.org/self'/><link>https://e.org</link>\
            <image><url>https://e.org/i.png</url><title>no</title></image>\
            <item><title><![CDATA[Привет &amp; <b>мир</b> 🎉]]></title><link> https://e.org/1 </link><guid>x</guid>\
            <pubDate>  Wed, 23 Dec 26 12:00:00 +0000</pubDate>\
            <description>&lt;p&gt;Short&lt;/p&gt;</description><content:encoded><![CDATA[<p>Long</p>]]></content:encoded></item>\
            <item><guid>https://e.org/2</guid><link>javascript:x</link></item><item><description>only text</description></item></channel></rss>",
        );
        assert_eq!((feed.title.as_str(), feed.link.as_str(), feed.image.as_str()), ("T & U", "https://e.org/", "https://e.org/i.png"));
        let [first, second, third] = feed.entries.as_slice() else { panic!("{feed:?}") };
        assert_eq!((first.id.as_str(), first.title.as_str(), first.link.as_str()), ("x", "Привет & мир 🎉", "https://e.org/1"));
        assert_eq!((moment(&first.date, None), first.html.as_str()), (Some(AT), "<p>Long</p>"));
        assert_eq!((second.title.as_str(), second.link.as_str(), second.date.as_str()), ("No title", "https://e.org/2", ""));
        assert_eq!((third.id.len(), third.html.as_str()), (32, "only text"));
    }

    #[test]
    fn atom_entries_and_dates_in_odd_places() {
        let feed = read(
            "<feed xmlns='a'><title>F</title><link rel='self' href='https://e.org/self'/><link href='https://e.org/home'/><entry><title type='html'>A</title>\
            <link rel='replies' href='https://e.org/r'/><link rel='alternate' href='https://e.org/a'/><id>tag:1</id>\
            <updated>2026-12-24T12:00:00Z</updated><published>2026-12-23T12:00:00Z</published><content type='html'>&lt;p&gt;x</content></entry>\
            <entry><id>2</id><torrent><size>1</size><pubDate>2026-12-23T12:00:00Z</pubDate></torrent></entry></feed>",
        );
        assert_eq!(feed.link, "https://e.org/home");
        assert_eq!((feed.entries[0].id.as_str(), feed.entries[0].link.as_str()), ("tag:1", "https://e.org/a"));
        assert!(feed.entries.iter().all(|entry| moment(&entry.date, None) == Some(AT)), "{feed:?}");
    }

    #[test]
    fn other_documents_are_refused() {
        for bad in ["", "<html><body>Not found</body></html>", "{\"a\":1}", "🎉"] {
            assert!(parse(bad, "https://e.org").is_err(), "{bad}");
        }
        assert!(read("<rss><channel></channel></rss>").entries.is_empty());
    }

    #[test]
    fn a_page_can_name_its_feed() {
        let page = "<html><head><link rel='stylesheet' href='x.css'><link rel=alternate type='application/rss+xml' href='/feed.xml'></head></html>";
        assert_eq!(hint(page, "https://e.org/blog/").as_deref(), Some("https://e.org/feed.xml"));
        assert_eq!(hint("<p>no</p>", "https://e.org/"), None);
    }

    #[test]
    fn encodings() {
        let declared = b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><a>\xcf\xf0\xe8</a>";
        assert!(decode(declared, "text/xml").contains("При"));
        assert_eq!(decode(b"\xfc", "text/xml; charset=\"ISO-8859-1\""), "ü");
        assert_eq!(decode("🎉".as_bytes(), "text/xml; charset=nonsense"), "🎉");
        assert_eq!(decode(b"\xff\xfeA\x00", "text/xml"), "A");
    }

    #[test]
    fn dates_with_a_zone() {
        for text in ["Thu, 23 Dec 2026 12:00:00 GMT", "Wed, 23 Dec 2026 13:00:00 +0100", "2026-12-23 12:00:00 +0000", "2026-12-23T12:00:00.000+0000", "2026-12-23T07:00:00-05:00"] {
            assert_eq!(moment(text, Some(Tz::Asia__Tokyo)), Some(AT), "{text}");
        }
        for bad in ["", "soon", "🎉, x", "32 Dec 2026"] {
            assert_eq!(moment(bad, None), None);
        }
    }

    #[test]
    fn dates_without_a_zone_use_the_one_of_the_feed() {
        for text in ["2026-12-23T21:00:00", "2026-12-23T21:00", "2026-12-23 21:00:00", "Wed, 23 Dec 2026 21:00:00", "23 Dec 26 21:00"] {
            assert_eq!(moment(text, Some(Tz::Asia__Tokyo)), Some(AT), "{text}");
        }
        // 02:30 does not exist on this day in Berlin; 01:30 UTC is 03:30 there.
        let skipped = moment("2026-03-29T02:30:00", Some(Tz::Europe__Berlin));
        assert_eq!(skipped, moment("2026-03-29T01:30:00Z", None));
    }
}
