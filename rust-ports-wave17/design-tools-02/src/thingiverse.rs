//! Thingiverse: search for things to print, with the user's own app token.
use crate::kit::{self, text, App, Fact, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.thingiverse.com";
const SERVICE: &str = "Thingiverse";
const PAGE: usize = 50;
/// More tiles than this are of no use, and every one costs a picture.
const MOST: usize = 1000;

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message).link("Create an App Token", "https://www.thingiverse.com/apps/create")
}

async fn ask(payload: &Value, url: &str) -> Result<Value, Fault> {
    let token = kit::key(payload, "appToken").ok_or_else(|| setup("App Token Needed", "Create an app on Thingiverse and put its App Token into the settings of this extension."))?;
    let request = || web::Request::get(url).bearer(token).header("Accept", "application/json").limit(8 << 20).timeout(15);
    let reply = kit::read(request).await.map_err(|error| Fault::titled("No Connection", error))?;
    kit::judge(&reply, SERVICE).map_err(|fault| match fault.status {
        401 | 403 => setup("App Token Refused", "Thingiverse did not accept the App Token. Check it in the settings of this extension."),
        _ => fault,
    })
}

/// What a tile needs of a search result.
fn slim(thing: &Value) -> Option<Value> {
    let id = Some(kit::show(&thing["id"])).filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))?;
    Some(json!({"id": id, "name": kit::show(&thing["name"]), "picture": kit::picture(&thing["preview_image"])}))
}

/// The three tags that most things have.
fn top_tags(thing: &Value) -> Vec<(String, &'static str)> {
    let mut tags: Vec<&Value> = kit::array(&thing["tags"]).iter().collect();
    tags.sort_by_key(|tag| std::cmp::Reverse(tag["count"].as_u64().unwrap_or(0)));
    tags.iter().map(|tag| (kit::show(&tag["name"]), "raycast-blue")).filter(|(name, _)| !name.is_empty()).take(3).collect()
}

fn page(thing: &Value, view: &mut View) -> (String, Value) {
    let name = kit::show(&thing["name"]);
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(&name));
    for image in kit::array(&thing["zip_data"]["images"]).iter().take(40) {
        if let Some(url) = kit::picture(&image["url"]) {
            markdown.push_str(&format!("![{}]({})\n\n", ui::escape_markdown(&kit::show(&image["name"])), kit::bracket(&url)));
        }
    }
    let description = kit::tame(text(thing, "description"));
    if !description.is_empty() {
        markdown.push_str(&format!("## Description\n\n{description}"));
    }
    let number = |name: &str| thing[name].as_u64().map(kit::grouped).unwrap_or_default();
    let released: String = text(thing, "added").chars().take_while(|c| c.is_ascii_digit() || *c == '-').take(10).collect();
    let url = kit::picture(&thing["public_url"]).unwrap_or_default();
    let facts = vec![
        kit::label("Released", released),
        kit::label("Creator", kit::show(&thing["creator"]["name"])),
        kit::label("Likes", number("like_count")),
        kit::label("Downloads", number("download_count")),
        kit::label("Makes", number("make_count")),
        kit::label("# of files", kit::array(&thing["zip_data"]["files"]).len().to_string()),
        Fact::Tags("Tags".into(), top_tags(thing)),
        Fact::Link(SERVICE, url.clone()),
    ];
    let ids = if url.is_empty() { vec![] } else { vec![view.action("View on Thingiverse", "open", url)] };
    (name, kit::detail(&markdown, facts, ids))
}

struct Thingiverse;

impl App for Thingiverse {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"grid": true, "search": "remote", "query": ""})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if let Some(id) = screen["thing"].as_str() {
            let thing = ask(payload, &format!("{API}/things/{}", sdk::encode_component(id))).await?;
            if text(&thing, "name").is_empty() {
                return Err(kit::unreadable(SERVICE));
            }
            screen["page"] = thing;
            return Ok(());
        }
        let appending = screen["appending"] == true;
        let page = if appending { kit::count(&screen["page"]) + 1 } else { 1 };
        // An empty search is allowed: it lists what is popular.
        let base = format!("{API}/search/{}", sdk::encode_component(text(screen, "query")));
        let url = kit::address(&base, &[("type", "things"), ("page", &page.to_string()), ("per_page", &PAGE.to_string()), ("sort", "popular")]);
        let answer = ask(payload, &url).await?;
        let hits = answer["hits"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
        let mut things = if appending { kit::array(&screen["things"]).to_vec() } else { vec![] };
        for thing in hits.iter().filter_map(slim) {
            // The order changes while someone scrolls, so a thing can come twice.
            if !things.iter().any(|known| known["id"] == thing["id"]) {
                things.push(thing);
            }
        }
        screen["more"] = json!(hits.len() >= PAGE && things.len() < MOST);
        screen["page"] = json!(page);
        screen["things"] = Value::Array(things);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["thing"].is_string() {
            return page(&screen["page"], view);
        }
        let tiles = kit::array(&screen["things"]).iter().map(|thing| {
            let (id, name) = (text(thing, "id"), text(thing, "name"));
            let content = thing["picture"].as_str().map_or_else(|| kit::icon("document", "SecondaryText"), |url| json!(url));
            kit::tile(id, name, "", content, vec![view.action("View Details", "push", json!({"thing": id}))])
        });
        let mut tiles: Vec<Value> = tiles.collect();
        if tiles.is_empty() {
            tiles.push(kit::nothing(screen, "No Things Found", "Try another word.", &[]));
        }
        ("Search Thingiverse".into(), kit::collection(screen, tiles, kit::props(screen, "Search for popular Things...", screen["more"] == true)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Thingiverse, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_need_a_number() {
        assert_eq!(slim(&json!({"id": 7, "name": "Boat", "preview_image": "http://e.org/a.png"})), Some(json!({"id": "7", "name": "Boat", "picture": null})));
        for id in [json!("../x"), json!(null), json!(-1), json!(1.5)] {
            assert!(slim(&json!({"id": id})).is_none());
        }
    }

    #[test]
    fn the_most_common_tags_come_first() {
        let thing = json!({"tags": [{"name": "a", "count": 1}, {"name": "b", "count": 9}, {"name": "", "count": 99}, {"name": "c", "count": 5}, {"name": "d"}]});
        assert_eq!(top_tags(&thing).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["b", "c", "a"]);
    }
}
