//! A curated collection of design links, shown as a grid that can be searched and filtered.
use crate::kit::{self, array, show, text, After, App, Fault, View};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{safe_link, Request}};

const SOURCE: &str = "https://re-mind.danilocampos.cc/api/remindapi";
/// A view may not grow without limit; the collection has a few hundred links.
const MOST: usize = 600;

struct Links;

/// The links worth showing, sorted by title.
fn links(answer: &Value) -> Vec<Value> {
    let mut links: Vec<Value> = array(&answer["bookmarks"])
        .iter()
        .filter_map(|link| {
            let url = safe_link(text(link, "url"))?;
            let title = show(&link["title"]);
            let title = if title.is_empty() { url.clone() } else { title };
            Some(json!({"id": show(&link["id"]), "title": title, "category": show(&link["category"]), "url": url, "image": kit::picture(&link["imageurl"])}))
        })
        .collect();
    links.sort_by_cached_key(|link| text(link, "title").to_lowercase());
    links
}

impl App for Links {
    fn home(&self) -> Value {
        json!({"category": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let reply = kit::read(|| Request::get(SOURCE)).await?;
        if reply.status == 401 {
            // There is no key that could be corrected.
            return Err(kit::refused(403, "Re-mind"));
        }
        let answer = kit::judge(reply, "Re-mind")?;
        if !answer["bookmarks"].is_array() {
            return Err(Fault::titled("Unexpected Answer", "Re-mind sent an answer that could not be read."));
        }
        kit::shelve(screen, links(&answer));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let links = kit::shelved(screen);
        let category = text(screen, "category");
        let names: BTreeSet<&str> = links.iter().map(|link| text(link, "category")).filter(|c| !c.is_empty()).collect();
        let menu = view.dropdown("Category", category, "category", std::iter::once(("", "All")).chain(names.into_iter().map(|c| (c, c))));
        let again = kit::refresh(view);
        let shown = links.iter().filter(|link| category.is_empty() || text(link, "category") == category);
        let mut tiles: Vec<Value> = shown
            .take(MOST)
            .enumerate()
            .map(|(index, link)| {
                let url = text(link, "url");
                let open = view.action("Open in Browser", "open", url);
                let copy = kit::copy(view, "Copy URL", url, "Copied the URL");
                let subtitle = if category.is_empty() { text(link, "category") } else { "" };
                let mut tile = kit::tile(&format!("{index}-{}", text(link, "id")), text(link, "title"), subtitle, text(link, "image"), "raycast-link", vec![open, copy, again.clone()]);
                tile["props"]["keywords"] = json!([url]);
                tile
            })
            .collect();
        if tiles.is_empty() {
            tiles.push(ui::empty("Grid.EmptyView", "No Links", "Re-mind has no links here at the moment.", &[again]));
        }
        let props = json!({"columns": 4, "searchBarPlaceholder": "Search by title or address", "searchBarAccessory": menu});
        ("Re-mind".into(), ui::node("Grid", props, tiles))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "category" {
            screen["category"] = json!(text(&payload["formValues"], "value"));
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Links, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_sorted_and_broken_ones_left_out() {
        let answer = json!({"bookmarks": [
            {"id": 2, "title": " яблоко", "category": "Fonts", "url": "https://b.example"},
            {"id": 1, "title": "Apple", "url": "https://a.example", "imageurl": "https://a.example/a.png"},
            {"title": "bad", "url": "javascript:alert(1)"},
            {"url": "https://c.example/"}, 5,
        ]});
        let titles: Vec<String> = links(&answer).iter().map(|link| text(link, "title").to_owned()).collect();
        assert_eq!(titles, ["Apple", "https://c.example/", "яблоко"]);
        assert!(links(&json!({"bookmarks": "x"})).is_empty());
    }
}
