//! MacStories: the latest articles from the site's own JSON feed.
use crate::kit::{self, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const FEED: &str = "https://www.macstories.net/feed/json";
/// The feed holds the full text of 30 articles.
const LARGEST: usize = 8 * 1024 * 1024;
const MOST_ARTICLES: usize = 200;

/// Keeps of every article what the list shows.
fn articles(feed: &Value) -> Option<Vec<Value>> {
    let article = |item: &Value| {
        let link = web::safe_link(kit::text(item, "url"))?;
        let authors: Vec<String> = kit::array(&item["authors"]).iter().take(10).map(|author| kit::show(&author["name"])).filter(|name| !name.is_empty()).collect();
        let avatar = item["authors"][0]["avatar"].as_str().and_then(web::safe_link).filter(|url| url.starts_with("https://"));
        Some(json!({
            "link": link, "title": crate::markup::headline(kit::text(item, "title")), "authors": authors.join(", "),
            "avatar": avatar, "at": kit::moment(&item["date_published"]),
        }))
    };
    Some(feed["items"].as_array()?.iter().take(MOST_ARTICLES).filter_map(article).collect())
}

struct MacStories;

impl App for MacStories {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let reply = web::Request::get(FEED).limit(LARGEST).follow().send().await?;
        let found = articles(&kit::judge(&reply, "MacStories")?);
        screen["articles"] = Value::Array(found.ok_or_else(|| kit::unreadable("MacStories"))?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (index, article) in kit::array(&screen["articles"]).iter().enumerate() {
            let link = kit::text(article, "link");
            let icon = if article["avatar"].is_string() { article["avatar"].clone() } else { kit::icon("person", "secondary") };
            let at = article["at"].as_i64().map(|at| kit::local(at, "%b %-d, %Y")).unwrap_or_default();
            let actions = vec![kit::open(view, "Open in Browser", link), kit::refresh(view)];
            let id = format!("{index}-{link}");
            rows.push(Row { id: &id, title: kit::text(article, "title"), subtitle: kit::text(article, "authors"), icon, extras: vec![at], actions }.build());
        }
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            rows.push(kit::nothing(screen, "No Articles", "MacStories lists no articles at the moment.", &[refresh]));
        }
        ("MacStories".into(), kit::collection(screen, rows, json!({"searchBarPlaceholder": "Search articles"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&MacStories, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn articles_are_read_and_bounded() {
        let item = json!({
            "url": "https://e.org/1", "title": "Обзор &amp; 🎉", "date_published": "2026-12-24T10:00:00-05:00",
            "authors": [{"name": "A", "avatar": "https://e.org/a.png"}, {"name": "B"}, {}],
        });
        let feed = json!({"items": [item, {"url": "javascript:x", "title": "bad"}, null, {"url": "https://e.org/2", "authors": "x"}]});
        let found = articles(&feed).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!((&found[0]["title"], &found[0]["authors"]), (&json!("Обзор & 🎉"), &json!("A, B")));
        assert_eq!(found[0]["at"], 1_798_124_400_000i64);
        assert!(found[1]["avatar"].is_null());
        assert!(articles(&json!({"items": {}})).is_none());
        assert_eq!(articles(&json!({"items": vec![item_of(); 500]})).map(|a| a.len()), Some(MOST_ARTICLES));
    }

    fn item_of() -> Value {
        json!({"url": "https://e.org/1"})
    }
}
