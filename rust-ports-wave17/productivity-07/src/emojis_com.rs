//! emojis.com: a grid of generated emojis, copied as pictures.
use crate::{kit::{self, array, text, After, App, Fault, Page, Setup, View}, pictures};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const API: &str = "https://api.emojis.com/api/graphql";
const PAGE: usize = 50;
/// Enough to look through; after that a better search helps more than scrolling.
const MOST: usize = 1000;

/// The service dropped the filter for the kind of picture that the original still sends.
const QUERY: &str = "query Search($query: String, $first: Int, $after: String, $order: SearchEmojiOrder) {
  searchEmojis(query: $query, first: $first, after: $after, order: $order) {
    pageInfo { endCursor hasNextPage }
    nodes { id slug prompt blob { url } }
  }
}";

/// A small copy of the picture, made by the service's own picture server.
fn thumbnail(url: &str) -> String {
    format!("https://imgproxy.attic.sh/insecure/f:png/w:240/h:240/q:75/plain/{}", encode_component(url))
}

/// Adds the emojis of an answer that are not there yet. The search repeats some.
fn append(screen: &mut Value, answer: &Value) -> Result<(), Fault> {
    let result = &answer["data"]["searchEmojis"];
    let Some(nodes) = result["nodes"].as_array() else {
        let reason = ui::clean_line(text(&answer["errors"][0], "message"), 200);
        return Err(Fault::titled("Search Not Possible", if reason.is_empty() { "emojis.com sent an unexpected answer. Try again later.".into() } else { format!("emojis.com refused the search: {reason}") }));
    };
    let mut all = array(&screen["emojis"]).to_vec();
    let mut known: HashSet<String> = all.iter().map(|emoji| text(emoji, "slug").to_owned()).collect();
    for node in nodes {
        let (slug, url) = (text(node, "slug"), text(&node["blob"], "url"));
        let safe = url.starts_with("https://") && web::safe_link(url).is_some();
        if safe && !slug.is_empty() && known.insert(slug.to_owned()) {
            all.push(json!({"slug": slug, "prompt": ui::clean_line(text(node, "prompt"), 300), "url": url}));
        }
    }
    let info = &result["pageInfo"];
    let next = info["endCursor"].as_str().filter(|_| info["hasNextPage"] == true && all.len() < MOST);
    screen["next"] = json!(next);
    screen["emojis"] = json!(all);
    Ok(())
}

struct Emojis(Setup);

impl Emojis {
    async fn page(&self, screen: &mut Value) -> Result<(), Fault> {
        let mut variables = json!({"query": text(screen, "query"), "first": PAGE, "order": "recent"});
        if let Some(after) = screen["next"].as_str() {
            variables["after"] = json!(after);
        }
        let body = json!({"query": QUERY, "variables": variables});
        let reply = kit::read(|| Request::post(API, body.clone())).await?;
        append(screen, &kit::judge(reply, "emojis.com")?)
    }

    async fn copy(&self, ctx: &ExtensionContext, emoji: &Value) -> Result<After, Fault> {
        let (bytes, _) = pictures::fetch(text(emoji, "url"), "The picture server").await?;
        pictures::copy(ctx, bytes).await?;
        kit::effect(ctx, "host.window.visibility", json!({"visible": false}), "Tezbar could not close its window").await?;
        kit::said("Copied image to clipboard", text(emoji, "prompt"))
    }
}

impl App for Emojis {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "grid": true, "query": text(payload, "searchText")})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["emojis"] = json!([]);
        screen["next"] = Value::Null;
        self.page(screen).await
    }

    async fn more(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["next"].is_string() { self.page(screen).await } else { Ok(()) }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let again = kit::refresh(view);
        let mut children: Vec<Value> = array(&screen["emojis"]).iter().map(|emoji| {
            let (slug, url, prompt) = (text(emoji, "slug"), text(emoji, "url"), text(emoji, "prompt"));
            let ids = vec![
                view.action("Copy Image", "copy-image", emoji.clone()),
                kit::copy(view, "Copy Image URL", url, "Copied to clipboard"),
                view.action("Open in Browser", "open", format!("https://emojis.com/emoji/{}", encode_component(slug))),
                again.clone(),
            ];
            ui::node("Grid.Item", json!({"id": slug, "title": prompt, "content": {"source": thumbnail(url)}, "actionIds": ids}), vec![])
        }).collect();
        if children.is_empty() {
            children.push(ui::empty("Grid.EmptyView", "No Emojis Found", "Try other words.", &[again]));
        }
        let columns: u32 = self.0.text("gridColumns").parse().ok().filter(|n| (1..=12).contains(n)).unwrap_or(8);
        let props = json!({"columns": columns, "searchBarPlaceholder": "Search emojis.com", "__hasMore": screen["next"].is_string()});
        Page::new("Search Emojis", ui::node("Grid", kit::searchable(screen, props), children))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        self.copy(ctx, &data).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Emojis(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_joined_without_repeats() {
        let node = |slug: &str, url: &str| json!({"slug": slug, "prompt": "Кот", "blob": {"url": url}});
        let answer = |nodes: Value, more: bool| json!({"data": {"searchEmojis": {"nodes": nodes, "pageInfo": {"endCursor": "c", "hasNextPage": more}}}});
        let mut screen = json!({"emojis": []});
        append(&mut screen, &answer(json!([node("a", "https://a.example/1"), node("b", "http://a.example/2"), node("c", ""), {"slug": "d", "blob": null}, 7]), true)).unwrap();
        assert_eq!((array(&screen["emojis"]).len(), &screen["next"]), (1, &json!("c")));
        append(&mut screen, &answer(json!([node("a", "https://a.example/1"), node("e", "https://a.example/3")]), false)).unwrap();
        assert_eq!((array(&screen["emojis"]).len(), &screen["next"]), (2, &Value::Null));
        assert!(append(&mut screen, &json!({"errors": [{"message": "No\nfield"}]})).unwrap_err().message.ends_with("No field"));
        assert!(append(&mut screen, &json!([])).is_err());
    }

    #[test]
    fn small_pictures_come_from_the_picture_server() {
        assert_eq!(thumbnail("https://attic.sh/a b"), "https://imgproxy.attic.sh/insecure/f:png/w:240/h:240/q:75/plain/https%3A%2F%2Fattic.sh%2Fa%20b");
    }
}
