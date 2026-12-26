//! News of independent makers: three public RSS feeds, newest first.
use crate::kit::{self, text, App, Fault, Row, View};
use chrono::DateTime;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "The news feed";
const FEEDS: [&str; 3] = ["0SYH5PPNPD", "PY09VDLVRF", "OL5GPXO2BT"];
const PAGE: usize = 100;

struct News;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&News, ctx, command, op, payload, state).await
}

async fn feed(id: &'static str) -> Result<Vec<Value>, Fault> {
    let address = format!("https://feed.informer.com/digests/{id}/feeder.rss");
    let reply = kit::read(|| web::Request::get(&address)).await?;
    let xml = kit::body(&reply, SERVICE)?;
    kit::blocking(move || stories(&xml)).await?.ok_or_else(|| kit::unreadable(SERVICE))
}

/// The items of an RSS document that link to a page.
fn stories(xml: &str) -> Option<Vec<Value>> {
    // Without a DTD there are no own entities, so the text cannot grow while it is read.
    let options = ParsingOptions { allow_dtd: false, nodes_limit: 200_000, ..ParsingOptions::default() };
    let document = Document::parse_with_options(xml.trim_start(), options).ok()?;
    let channel = document.root_element().children().find(|n| n.has_tag_name("channel"))?;
    Some(channel.children().filter(|n| n.has_tag_name("item")).take(500).filter_map(story).collect())
}

fn story(item: Node) -> Option<Value> {
    let part = |name: &str| item.children().find(|n| n.has_tag_name(name)).and_then(|n| n.text()).unwrap_or_default().trim();
    let link = web::safe_link(part("link"))?;
    let host = url::Url::parse(&link).ok()?.host_str()?.to_owned();
    let at = DateTime::parse_from_rfc2822(part("pubDate")).ok();
    let words = |raw: &str, limit| ui::clean_line(&plain(&ui::bounded(raw, 20_000)), limit);
    Some(json!({
        "title": words(part("title"), 600), "about": words(part("description"), 2000), "link": link, "host": host,
        "at": at.map(|at| at.to_rfc3339()), "order": at.map_or(i64::MIN, |at| at.timestamp()),
    }))
}

/// The text of a piece of HTML.
fn plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        if tail.starts_with('<') {
            let Some(end) = tail.find('>') else { return out };
            out.push(' ');
            rest = tail.get(end + 1..).unwrap_or_default();
        } else {
            let entity = tail.get(1..).unwrap_or_default().split_once(';').filter(|(name, _)| name.len() <= 8);
            let Some((c, after)) = entity.and_then(|(name, after)| Some((character(name)?, after))) else {
                out.push('&');
                rest = tail.get(1..).unwrap_or_default();
                continue;
            };
            out.push(c);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn character(entity: &str) -> Option<char> {
    Some(match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        _ => {
            let number = entity.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

/// The original looks for the whole text in the title, the description and the address.
fn fits(story: &Value, query: &str) -> bool {
    let query = query.to_lowercase();
    ["title", "about", "link"].iter().any(|part| text(story, part).to_lowercase().contains(&query))
}

impl App for News {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let answers: [Result<Vec<Value>, Fault>; 3] = tokio::join!(feed(FEEDS[0]), feed(FEEDS[1]), feed(FEEDS[2])).into();
        let failed = answers.iter().filter(|answer| answer.is_err()).count();
        let mut all = vec![];
        let mut fault = None;
        for answer in answers {
            match answer {
                Ok(stories) => all.extend(stories),
                Err(problem) => fault = Some(problem),
            }
        }
        if let Some(fault) = fault.filter(|_| failed == FEEDS.len()) {
            return Err(fault);
        }
        all.sort_by_key(|story| std::cmp::Reverse(story["order"].as_i64()));
        screen["stories"] = all.into();
        screen["failed"] = json!(failed);
        Ok(())
    }

    fn draw(&self, screen: &Value, _payload: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let found: Vec<&Value> = kit::array(&screen["stories"]).iter().filter(|story| fits(story, query)).collect();
        let limit = kit::shown(screen, PAGE);
        let refresh = kit::refresh(view);
        let row = |(index, story): (usize, &&Value), view: &mut View| {
            let link = text(story, "link");
            let actions = vec![view.action("Open in Browser", "open", link), kit::copy(view, "Copy Link", link, "Copied the link"), refresh.clone()];
            kit::shortcut(view, &["cmd"], ".");
            let title = if text(story, "title").is_empty() { text(story, "about") } else { text(story, "title") };
            let title = if title.is_empty() { link } else { title };
            let host = text(story, "host");
            Row {
                id: &index.to_string(),
                title: &kit::cut(title, 60),
                subtitle: &kit::cut(host.strip_prefix("www.").unwrap_or(host), 60),
                icon: kit::favicon(host),
                date: story["at"].as_str(),
                actions,
                ..Row::default()
            }
            .build()
        };
        let mut children: Vec<Value> = found.iter().enumerate().take(limit).map(|entry| row(entry, view)).collect();
        match screen["failed"].as_u64() {
            Some(failed @ 1..) => children = vec![ui::section(&format!("{failed} of {} feeds did not answer", FEEDS.len()), children)],
            _ if children.is_empty() => children = vec![kit::nothing(screen, "No Stories", "No story matches this search.", &[refresh])],
            _ => (),
        }
        ("early.tools News".into(), kit::collection(screen, children, kit::props(screen, "Search early.tools news", found.len() > limit)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_text() {
        assert_eq!(plain("<p>a &amp; b&#8217;s &#x1F44B;</p> 1 < 2"), " a & b’s 👋  1 ");
        assert_eq!(plain("AT&T; &nope; &#xD800; & Я&"), "AT&T; &nope; &#xD800; & Я&");
        assert_eq!(plain(&"<".repeat(50_000)), "");
    }

    #[test]
    fn feeds_are_read_with_care() {
        let item = |inner: &str| format!("<rss><channel><item>{inner}</item></channel></rss>");
        let good = stories(&item("<title>Привет</title><link>https://www.a.example/x</link><pubDate>Thu, 24 Dec 2026 11:03:00 +0100</pubDate>")).unwrap();
        assert_eq!((text(&good[0], "title"), text(&good[0], "host"), good[0]["at"].as_str()), ("Привет", "www.a.example", Some("2026-12-24T11:03:00+01:00")));
        assert!(stories(&item("<link>javascript:alert(1)</link>")).unwrap().is_empty());
        assert_eq!(stories(&item("<link>https://a.example</link><pubDate>soon</pubDate>")).unwrap()[0]["at"], Value::Null);
        assert!(stories("<!DOCTYPE a [<!ENTITY b \"c\">]><rss><channel/></rss>").is_none());
        assert!(stories("").is_none() && stories("<html/>").is_none());
        assert!(stories(&format!("<rss><channel>{}</channel></rss>", "<item/>".repeat(210_000))).is_none(), "too many parts");
    }
}
