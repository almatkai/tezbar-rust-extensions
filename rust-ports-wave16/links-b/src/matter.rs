//! Matter: the reading queue and favorites of an account, and saving the copied link.
use crate::kit::{self, array, copy, note, refresh, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://web.getmatter.com/api";
const ENTRY: &str = "https://web.getmatter.com/entry";
const NO_TOKEN: &str = "Add your Matter token in the extension settings. It is the access token that web.getmatter.com uses while you are signed in.";
const FEEDS: [(&str, &str); 2] = [("Queue", "Queue"), ("Favorites", "Favorites")];
/// More rows would make the list slow.
const MAX_ROWS: usize = 1000;

struct Matter {
    token: Result<String, Fault>,
}

/// The fields of an article that the list uses.
fn slim(item: &Value) -> Option<Value> {
    let content = &item["content"];
    let (id, url) = (kit::id(&content["id"]), web::safe_link(text(content, "url")));
    if id.is_empty() && url.is_none() {
        return None;
    }
    let picture = [text(content, "photo_thumbnail_url"), text(&content["publisher"], "domain_photo")].into_iter().find_map(web::safe_link);
    let article = &content["article"];
    Some(json!({
        "id": id, "url": url, "title": ui::clean_line(text(content, "title"), 300), "picture": picture,
        "favorite": content["library"]["is_favorited"] == true, "readable": article.is_object(),
        "words": article["word_count"].as_u64(), "minutes": article["reading_time_minutes"].as_f64().map(f64::round),
    }))
}

impl Matter {
    /// Matter reads JSON that is labelled as plain text, as its own web client sends it.
    fn send(&self, method: Method, path: &str, body: Value) -> Result<(web::Request, String), Fault> {
        let token = self.token.clone()?;
        let body = web::Body::Bytes(body.to_string().into_bytes(), "text/plain;charset=UTF-8".into());
        Ok((web::Request::new(method, format!("{API}/{path}")).bearer(&token).body(body).timeout(20), token))
    }
}

impl App for Matter {
    fn home(&self, _command: &str) -> Value {
        json!({"feed": "Queue"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let feed = if screen["feed"] == "Favorites" { "favorites_feed" } else { "queue_feed" };
        let token = self.token.clone()?;
        let request = web::Request::get(format!("{API}/library_items/{feed}?page={page}")).bearer(&token).timeout(20);
        let answer = kit::read(request, &token).await?;
        let found = kit::rows(&answer["feed"])?;
        kit::collect(screen, found.iter().filter_map(slim).collect());
        screen["page"] = json!(page);
        screen["more"] = json!(!answer["next"].is_null() && !found.is_empty() && array(&screen["rows"]).len() < MAX_ROWS);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let mut rows = vec![];
        for (index, article) in array(&screen["rows"]).iter().enumerate() {
            let (id, url, favorite) = (text(article, "id"), text(article, "url"), article["favorite"] == true);
            let mut actions = vec![];
            if !id.is_empty() && article["readable"] == true {
                actions.push(view.action("Open in Matter", "open", format!("{ENTRY}/{}", sdk::encode_component(id))));
            }
            if !url.is_empty() {
                actions.extend([view.action("View Original", "open", url), copy(view, "Copy Link", url, "Link copied")]);
            }
            if !id.is_empty() {
                let title = if favorite { "Remove from Favorites" } else { "Add to Favorites" };
                actions.push(view.action(title, "favorite", json!({"id": id, "to": !favorite})));
            }
            actions.push(again.clone());
            let count = |name: &str, unit: &str| article[name].as_f64().filter(|n| *n > 0.0).map(|n| format!("{n} {unit}")).unwrap_or_default();
            let accessories = vec![note(if favorite { "Favorite" } else { "" }), note(count("words", "words")), note(count("minutes", "min"))];
            let mut item = kit::row(&format!("a{index}"), text(article, "title"), "", accessories, actions);
            if let Some(picture) = article["picture"].as_str() {
                item["props"]["icon"] = json!({"source": picture, "mask": "circle"});
            }
            rows.push(item);
        }
        let feed = if screen["feed"] == "Favorites" { "Favorites" } else { "Queue" };
        if rows.is_empty() {
            let body = if feed == "Queue" { "Articles you save in Matter appear here." } else { "You have no favorite articles." };
            rows.push(ui::empty("List.EmptyView", "No Articles", body, &[again]));
        }
        let mut props = json!({"searchBarPlaceholder": "Search articles", "pagination": {"hasMore": screen["more"] == true}});
        props["searchBarAccessory"] = view.dropdown("Filter articles", feed, "feed", FEEDS.into_iter());
        ("Saved Articles".into(), kit::list(rows, props))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "feed" => {
                let feed = kit::typed(payload, "value").to_owned();
                Ok(After::Swap(json!({"feed": feed}), String::new()))
            }
            "favorite" => {
                let (id, to) = (text(&data, "id"), data["to"] == true);
                let (request, token) = self.send(Method::PUT, "library_entries", json!({"content_id": id, "is_favorited": to}))?;
                kit::write(request, &token).await?;
                let gone = !to && screen["feed"] == "Favorites";
                if let Some(rows) = screen["rows"].as_array_mut() {
                    if gone {
                        rows.retain(|row| text(row, "id") != id);
                    }
                    for row in rows.iter_mut().filter(|row| text(row, "id") == id) {
                        row["favorite"] = json!(to);
                    }
                }
                Ok(After::Said(if to { "Added to favorites" } else { "Removed from favorites" }.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

async fn bookmark(ctx: &ExtensionContext, matter: &Matter) -> CoreResult {
    matter.token.clone()?;
    let copied = kit::read_text(ctx, false).await?;
    let link = kit::web_url(&copied).ok_or("The clipboard has no web address. Copy one first.")?;
    let (request, token) = matter.send(Method::POST, "save", json!({"url": link}))?;
    kit::write(request, &token).await?;
    Ok(sdk::no_view(&format!("Saved to Matter: {}", ui::bounded(&link, 200))))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let token = kit::key(payload, "matterToken", NO_TOKEN);
    let matter = Matter { token };
    match (command, op) {
        ("bookmark-url", "extension:run-command") => bookmark(ctx, &matter).await,
        _ => kit::serve(&matter, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn articles_with_missing_parts_are_kept() {
        let full = slim(&json!({"content": {"id": 5, "url": "https://example.com/a", "title": "Привет\n🙂", "article": {"word_count": 900, "reading_time_minutes": 4.4},
            "library": {"is_favorited": true}, "photo_thumbnail_url": "nope", "publisher": {"domain_photo": "https://example.com/p.png"}}}))
        .unwrap();
        assert_eq!(full["title"], "Привет 🙂");
        assert_eq!((&full["id"], &full["minutes"], &full["picture"]), (&json!("5"), &json!(4.0), &json!("https://example.com/p.png")));
        let bare = slim(&json!({"content": {"id": "7", "library": null}})).unwrap();
        assert_eq!((&bare["favorite"], &bare["url"], &bare["readable"]), (&json!(false), &Value::Null, &json!(false)));
        assert_eq!(slim(&json!({"content": {"url": "file:///x"}})), None);
        assert_eq!(slim(&json!(null)), None);
    }
}
