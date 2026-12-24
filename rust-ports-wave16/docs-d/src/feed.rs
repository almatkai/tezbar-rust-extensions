//! News feeds (RSS and Atom): a list of entries and a page for each one.
use crate::{
    docs::{self, Listing, Step},
    html::{self, Token},
};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const FEED_LIMIT: usize = 12 * 1024 * 1024;
const MAX_ENTRIES: usize = 2000;

pub struct Feed {
    /// Name of the saved copy.
    pub store: &'static str,
    pub title: &'static str,
    pub placeholder: &'static str,
    pub address: &'static str,
    pub website: &'static str,
    /// Adds what the row of an entry shows: `icon`, `subtitle` and `keywords`.
    pub describe: fn(&mut Value),
}

/// The first `<name ...>` element of `block`: its opening tag, its content and where it lies.
fn element<'a>(block: &'a str, name: &str) -> Option<(html::Tag<'a>, String, std::ops::Range<usize>)> {
    let mut from = 0;
    loop {
        let start = from + block[from..].find(&format!("<{name}"))?;
        from = start + 1 + name.len();
        if !block[from..].starts_with([' ', '>', '/', '\n', '\t', '\r']) {
            continue;
        }
        let mut stream = html::tokens(&block[start..]);
        let Some(Token::Open(tag)) = stream.next() else { continue };
        // The tag alone; `title` would otherwise swallow its content.
        let open = start + block[start..].find('>')? + 1;
        if block[..open].ends_with("/>") {
            return Some((tag, String::new(), start..open));
        }
        let body = &block[open..];
        let close = format!("</{name}>");
        let (content, length) = match body.trim_start().strip_prefix("<![CDATA[") {
            Some(raw) => {
                let skipped = body.len() - raw.len();
                let end = raw.find("]]>")?;
                (raw[..end].to_owned(), skipped + end + 3)
            }
            None => {
                let end = body.find(&close)?;
                (html::decode(&body[..end]), end)
            }
        };
        let end = open + length + body[length..].find(&close)? + close.len();
        return Some((tag, content, start..end));
    }
}

fn day(raw: &str) -> String {
    let raw = raw.trim();
    DateTime::parse_from_rfc3339(raw)
        .or_else(|_| DateTime::parse_from_rfc2822(raw))
        .map(|date| date.format("%b %-d, %Y").to_string())
        .unwrap_or_default()
}

fn entry(block: &str) -> Option<Value> {
    // The text comes out first, because it can hold tags with the names searched for below.
    let (body, rest) = match element(block, "description").or_else(|| element(block, "content")) {
        Some((_, body, place)) => (body, format!("{}{}", &block[..place.start], &block[place.end..])),
        None => (String::new(), block.to_owned()),
    };
    let text = |name: &str| element(&rest, name).map(|(_, text, _)| text).unwrap_or_default();
    let url = match element(&rest, "link") {
        Some((tag, text, _)) => tag.attr("href").unwrap_or(text),
        None => String::new(),
    };
    let date = ["pubDate", "updated", "published"].iter().map(|name| day(&text(name))).find(|d| !d.is_empty());
    let mut categories = vec![];
    let mut left = rest.as_str();
    while let Some((_, name, place)) = element(left, "category") {
        categories.push(ui::clean_line(&name, 100));
        left = &left[place.end..];
    }
    Some(json!({
        "title": ui::clean_line(&html::text(&text("title")), 400),
        "url": web::safe_link(url.trim())?,
        "date": date.unwrap_or_default(),
        "categories": categories,
        "html": body.trim(),
    }))
}

fn parse(feed: &str) -> Result<Vec<Value>, String> {
    let name = if feed.contains("<rss") { "item" } else { "entry" };
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let blocks = feed.split(&open).skip(1).filter_map(|block| Some(&block[..block.find(&close)?]));
    let entries = docs::unique(blocks.filter_map(entry).take(MAX_ENTRIES).collect());
    if entries.is_empty() {
        return Err("The feed has no entries. The website may have changed.".into());
    }
    Ok(entries)
}

async fn load(feed: &Feed) -> Result<Vec<Value>, String> {
    let mut entries = parse(&docs::get(feed.address, FEED_LIMIT).await?)?;
    entries.iter_mut().for_each(feed.describe);
    Ok(entries)
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value, feed: &Feed) -> CoreResult {
    let step = docs::step(ctx, op, payload, state).await?;
    let copy = match step {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, url) => match verb.as_str() {
            "details" => {
                docs::push(state, json!({"page": true, "url": url}));
                None
            }
            "text" | "markdown" => Some(verb),
            _ => return Ok(sdk::unchanged()),
        },
        Step::Show(true) => Some(String::new()),
        Step::Show(false) => None,
    };
    let force = copy.as_deref() == Some("");
    let mut view = ui::View::default();
    let mut listing = Listing { title: feed.title, placeholder: feed.placeholder, nothing: "No entries", ..Listing::default() };
    let loaded = match docs::cached(ctx, feed.store, 1, force, load(feed)).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(docs::show_failure(view, state, listing, &reason, feed.website)),
    };
    if state["screen"]["page"] != true {
        listing.warning = loaded.warning;
        return Ok(docs::show_list(view, state, listing, docs::list(&loaded.data), |view, entry| {
            let url = ui::text(entry, "url");
            let mut actions = vec![view.action("Show Details", "details", url)];
            actions.extend(view.link_actions("Open in Browser", "Copy Link", url));
            let mut row = ui::list_item(url, ui::text(entry, "title"), ui::text(entry, "subtitle"), Some(ui::text(entry, "date")), actions);
            row["props"]["icon"] = entry["icon"].clone();
            row
        }));
    }
    let url = ui::text(&state["screen"], "url").to_owned();
    let Some(entry) = docs::list(&loaded.data).iter().find(|entry| ui::text(entry, "url") == url) else {
        let actions = vec![view.action("Open in Browser", "open", url)];
        let text = docs::failure_text("This entry is not in the feed any more", "It may still be on the website.");
        return Ok(docs::show_page(view, state, feed.title, &text, actions));
    };
    let title = ui::text(entry, "title");
    let body = html::markdown(ui::text(entry, "html"), feed.website, "");
    let page = format!("# {}\n\n{}\n\n{body}", ui::escape_markdown(title), ui::escape_markdown(ui::text(entry, "date")));
    match copy.as_deref() {
        Some("markdown") => return ui::copy_text(ctx, &page, "Copied").await,
        Some("text") => {
            let text = html::text(ui::text(entry, "html"));
            return ui::copy_text(ctx, &format!("{title}\n\n{}", text.trim()), "Copied").await;
        }
        _ => {}
    }
    let mut actions = view.link_actions("Open in Browser", "Copy Link", &url);
    actions.push(view.action("Copy Text", "text", Value::Null));
    actions.push(view.action("Copy Markdown", "markdown", Value::Null));
    Ok(docs::show_page(view, state, title, &page, actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rss_entries_are_read() {
        let feed = "<rss><channel><title>Site</title><link>https://s.example</link>\n<item>\n<title>A &amp; <b>\u{44f}</b></title>\
            <description><![CDATA[ <p>Use <title>x</title> <link href=\"https://bad.example\"></p> ]]></description>\
            <pubDate>Tue, 22 Dec 2026 17:00:00 +0000</pubDate><atom:updated>2020-01-01T00:00:00Z</atom:updated>\
            <category>API</category><category><![CDATA[New]]></category><link>https://s.example/a</link></item>\
            <item><title>No link</title></item><item><title>Script</title><link>javascript:x</link></item></channel></rss>";
        assert_eq!(
            parse(feed).unwrap(),
            [json!({"title": "A & \u{44f}", "url": "https://s.example/a", "date": "Dec 22, 2026", "categories": ["API", "New"],
                "html": "<p>Use <title>x</title> <link href=\"https://bad.example\"></p>"})]
        );
    }

    #[test]
    fn atom_entries_are_read() {
        let feed = "<feed><title>T</title><link href=\"https://f.example\"/><entry><title type=\"html\"><![CDATA[Slides &amp; \u{1f642}]]></title>\
            <link href=\"https://f.example/?title=a&amp;b=1\"/><updated>2026-12-17T00:00:00.000Z</updated>\
            <content type=\"html\">&lt;p&gt;Hi&lt;/p&gt;</content></entry></feed>";
        let found = parse(feed).unwrap();
        assert_eq!(found[0]["title"], "Slides & \u{1f642}");
        assert_eq!(found[0]["url"], "https://f.example/?title=a&b=1");
        assert_eq!((&found[0]["date"], &found[0]["html"]), (&json!("Dec 17, 2026"), &json!("<p>Hi</p>")));
    }

    #[test]
    fn broken_feeds_are_refused() {
        for bad in ["", "<html>", "<item>", "<item></item>", "<item><title", "<item><title><![CDATA[x</item>", "<entry><link/></entry>",
            "<item><link>https://a.example</link></item>", "<item><description><![CDATA[\u{44f}]]></item>"] {
            assert!(parse(bad).is_err() && parse(&format!("<rss>{bad}")).is_err(), "{bad}");
        }
        assert_eq!(day("yesterday"), "");
    }
}
