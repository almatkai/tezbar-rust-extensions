//! RSS feeds of news sites.
use crate::{
    kit::{self, Fault, Row, View},
    markup::{self, Piece},
};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};

const LARGEST: usize = 6 * 1024 * 1024;
const MOST_STORIES: usize = 200;
/// A field of a story; longer ones are cut.
const LONGEST_FIELD: usize = 5000;

/// Stories as JSON objects with `id`, `title`, `link`, `author` and `at`.
pub async fn load(service: &str, url: &str) -> Result<Vec<Value>, Fault> {
    let request = web::Request::get(url).header("Accept", "application/rss+xml, application/xml;q=0.9, text/xml;q=0.9").limit(LARGEST).follow();
    let reply = request.send().await?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, service));
    }
    let text = reply.text();
    let read = tokio::task::spawn_blocking(move || parse(&text)).await.map_err(|_| "Reading the feed was interrupted")?;
    read.ok_or_else(|| kit::unreadable(service))
}

/// `None` when this is not a feed.
pub fn parse(source: &str) -> Option<Vec<Value>> {
    #[derive(Default)]
    struct Story {
        title: String,
        link: String,
        guid: String,
        date: String,
        author: String,
    }
    let (mut stories, mut current, mut is_feed) = (vec![], None::<Story>, false);
    // The field being read, and how deep the reader is inside of it.
    let (mut field, mut depth) = ("", 0usize);
    for piece in markup::pieces(source) {
        let story = match (&piece, &mut current) {
            (Piece::Open("rss", _), None) => {
                is_feed = true;
                continue;
            }
            (Piece::Open("item", _), None) if is_feed => {
                current = Some(Story::default());
                continue;
            }
            (_, Some(story)) => story,
            _ => continue,
        };
        let target = match field {
            "title" => Some(&mut story.title),
            "link" => Some(&mut story.link),
            "guid" => Some(&mut story.guid),
            "pubDate" => Some(&mut story.date),
            "dc:creator" => Some(&mut story.author),
            _ => None,
        };
        match piece {
            Piece::Close("item") => {
                let link = [&story.link, &story.guid].into_iter().find_map(|raw| web::safe_link(raw));
                let id = if story.guid.trim().is_empty() { link.clone().unwrap_or_default() } else { ui::clean_line(&story.guid, 300) };
                stories.push(json!({
                    "id": id, "title": markup::headline(&story.title), "link": link,
                    "author": markup::headline(&story.author), "at": moment(&story.date),
                }));
                (current, field, depth) = (None, "", 0);
                if stories.len() == MOST_STORIES {
                    break;
                }
            }
            Piece::Open(name, _) if field.is_empty() => (field, depth) = (name, 1),
            Piece::Open(name, _) if name == field => depth += 1,
            Piece::Close(name) if name == field => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    field = "";
                }
            }
            Piece::Text(text) => add(target, &markup::decode(text)),
            Piece::Data(text) => add(target, text),
            _ => {}
        }
    }
    is_feed.then_some(stories)
}

fn add(target: Option<&mut String>, text: &str) {
    if let Some(target) = target {
        target.push_str(&ui::bounded(text, LONGEST_FIELD.saturating_sub(target.len())));
    }
}

fn moment(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    // A wrong day name is a common mistake and not worth losing the date for.
    let bare = raw.split_once(',').map_or(raw, |(_, rest)| rest.trim());
    let at = DateTime::parse_from_rfc2822(raw).or_else(|_| DateTime::parse_from_rfc2822(bare)).or_else(|_| DateTime::parse_from_rfc3339(raw));
    at.ok().map(|at| at.timestamp_millis())
}

/// The actions of a story: open it and copy its address.
pub fn actions(view: &mut View, story: &Value) -> Vec<String> {
    let mut ids = vec![];
    if let Some(link) = story["link"].as_str() {
        ids.push(kit::open(view, "Open in Browser", link));
        ids.push(kit::copy(view, "Copy Link", link, "Link copied"));
    }
    ids.push(kit::refresh(view));
    ids
}

/// One row for a story. The number keeps ids apart when a feed repeats itself.
pub fn row(view: &mut View, number: usize, story: &Value, icon: Value, extras: Vec<String>) -> Value {
    let actions = actions(view, story);
    let id = format!("{number}-{}", kit::text(story, "id"));
    Row { id: &id, title: kit::text(story, "title"), subtitle: kit::text(story, "author"), icon, extras, actions }.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stories_are_read() {
        let source = "<?xml version=\"1.0\"?><rss><channel><title>Feed</title><link>https://e.org</link>\
            <item><title><![CDATA[Привет &amp; 🎉]]></title><description>&lt;title&gt;x</description><content:encoded><![CDATA[<title>no</title>]]></content:encoded>\
            <dc:creator>\n <![CDATA[A. Writer]]>\n</dc:creator><link><![CDATA[https://e.org/1]]></link><pubDate>Wed, 25 Dec 2026 01:00:00 EST</pubDate><guid isPermaLink=\"false\">g1</guid></item>\
            <item><title>Wild &#039;x&#039;</title><link>javascript:alert(1)</link><guid>https://e.org/2</guid></item>\
            <item></item></channel></rss>";
        let stories = parse(source).unwrap();
        assert_eq!(stories.len(), 3);
        assert_eq!(stories[0], json!({"id": "g1", "title": "Привет & 🎉", "link": "https://e.org/1", "author": "A. Writer", "at": 1_798_178_400_000i64}));
        assert_eq!((&stories[1]["title"], &stories[1]["link"], &stories[1]["at"]), (&json!("Wild 'x'"), &json!("https://e.org/2"), &Value::Null));
        assert!(stories[2]["link"].is_null());
    }

    #[test]
    fn hostile_feeds_are_bounded() {
        assert_eq!(parse("<html><item></item></html>"), None);
        assert_eq!(parse(""), None);
        let many = format!("<rss>{}</rss>", "<item><title>x</title></item>".repeat(5000));
        assert_eq!(parse(&many).map(|s| s.len()), Some(MOST_STORIES));
        let deep = format!("<rss><item><title>{}{}", "<b>".repeat(100_000), "я".repeat(1_000_000));
        assert_eq!(parse(&deep).map(|s| s.len()), Some(0));
        let long = format!("<rss><item><title>{}</title></item></rss>", "я<b>".repeat(100_000));
        assert!(kit::text(&parse(&long).unwrap()[0], "title").len() <= LONGEST_FIELD);
        let split = "<rss><item><title><title>a</title>b</title><link>https://e.org</link></item></rss>";
        assert_eq!(parse(split).unwrap()[0]["title"], "ab");
    }
}
