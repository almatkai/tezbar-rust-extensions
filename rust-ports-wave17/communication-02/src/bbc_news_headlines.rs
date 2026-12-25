//! BBC News Headlines: the entries of the public RSS feed.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const FEED: &str = "https://feeds.bbci.co.uk/news/rss.xml";

struct Bbc;

/// Title, web address and time (seconds since 1970) of every story.
fn stories(feed: &str) -> Result<Vec<Value>, Fault> {
    let unreadable = || Fault::titled("Unreadable Feed", "The BBC sent something that is not a news feed. Try again later.");
    let options = roxmltree::ParsingOptions { nodes_limit: 100_000, ..Default::default() };
    let document = roxmltree::Document::parse_with_options(feed.trim_start_matches('\u{feff}'), options).map_err(|_| unreadable())?;
    let channel = document.root_element().children().find(|node| node.has_tag_name("channel")).ok_or_else(unreadable)?;
    let stories = channel.children().filter(|node| node.has_tag_name("item")).filter_map(|item| {
        let of = |name: &str| {
            let node = item.children().find(|node| node.tag_name().name() == name);
            node.map(|node| node.descendants().filter(|part| part.is_text()).filter_map(|part| part.text()).collect::<String>()).unwrap_or_default()
        };
        let title = ui::clean_line(&of("title"), 500);
        let link = web::safe_link(&of("link"))?;
        let at = chrono::DateTime::parse_from_rfc2822(of("pubDate").trim()).ok().map(|at| at.timestamp());
        (!title.is_empty()).then(|| json!({"title": title, "link": link, "at": at}))
    });
    Ok(stories.take(kit::ROWS).collect())
}

fn local(at: &Value) -> String {
    let at = at.as_i64().and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0));
    at.map(|at| at.with_timezone(&chrono::Local).format(kit::MINUTE).to_string()).unwrap_or_default()
}

impl App for Bbc {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let reply = kit::read(|| Request::get(FEED).header("Accept", "application/rss+xml, text/xml").follow()).await?;
        if !reply.ok() {
            kit::judge(reply, "The BBC")?;
            return Ok(());
        }
        screen["stories"] = stories(&reply.text())?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows = vec![];
        for (index, story) in kit::array(&screen["stories"]).iter().enumerate() {
            let link = text(story, "link");
            let actions = vec![view.action("Open in Browser", "open", link), kit::copy(view, "Copy Link", link, "Link copied"), kit::refresh(view)];
            rows.push(Row { id: &format!("story-{index}"), title: text(story, "title"), accessories: vec![kit::note(local(&story["at"]))], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let again = kit::refresh(view);
            rows.push(ui::empty("List.EmptyView", "No Headlines", "The feed is empty at the moment. Try again later.", &[again]));
        }
        Page::new("BBC News", kit::list(rows, json!({"searchBarPlaceholder": "Search headlines..."})))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Bbc, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feed_is_read_and_a_bad_one_refused() {
        let feed = "<?xml version='1.0'?><rss><channel><title>News</title>\
            <item><title><![CDATA[A &  B]]></title><link>https://www.bbc.co.uk/news/1?a=1&amp;b=2</link><pubDate>Wed, 10 Jun 2026 12:00:00 GMT</pubDate></item>\
            <item><title>No date</title><link>https://www.bbc.co.uk/news/2</link></item>\
            <item><title>Bad link</title><link>javascript:alert(1)</link></item><item><title/></item></channel></rss>";
        let found = stories(feed).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], json!({"title": "A & B", "link": "https://www.bbc.co.uk/news/1?a=1&b=2", "at": 1781092800}));
        assert_eq!((local(&found[1]["at"]), local(&json!(i64::MAX))), (String::new(), String::new()));
        for bad in ["", "<html><body>x</body></html>", "<rss>", "{}"] {
            assert!(stories(bad).is_err(), "{bad}");
        }
        assert!(stories("<rss><channel/></rss>").unwrap().is_empty());
    }
}
