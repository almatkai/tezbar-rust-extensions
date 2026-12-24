//! Cover art from IMDb for films, series and games, with an optional link to Capacities.
use crate::shared;
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{self, Body, Request},
};

const IMDB: &str = "https://v2.sg.media-imdb.com/suggestion";
const CAPACITIES: &str = "https://api.capacities.io";
/// Built into every Capacities space.
const IMAGE_TYPE: &str = "MediaImage";
const IMAGE_CATEGORY: &str = "media_imageCategory";

// ---------------------------------------------------------------- IMDb

fn address(query: &str) -> String {
    let query = query.trim().to_lowercase();
    let first = query.chars().next().filter(char::is_ascii_alphanumeric).unwrap_or('_');
    format!("{IMDB}/{first}/{}.json", sdk::encode_component(&query))
}

fn kind<'a>(qid: &str, other: &'a str) -> &'a str {
    match qid {
        "movie" => "Movie",
        "tvSeries" => "TV Series",
        "tvMiniSeries" => "Miniseries",
        "tvMovie" => "TV Movie",
        "tvSpecial" => "TV Special",
        "videoGame" => "Video Game",
        "video" => "Video",
        "short" => "Short",
        "podcastSeries" => "Podcast",
        _ if other.is_empty() => "Title",
        _ => other,
    }
}

/// The image service scales a picture when its name asks for a width.
fn thumbnail(image: &str) -> String {
    match image.strip_suffix("._V1_.jpg") {
        Some(stem) => format!("{stem}._V1_QL75_UX380_.jpg"),
        None => image.to_owned(),
    }
}

fn cover(raw: &Value) -> Option<Value> {
    let (id, qid) = (ui::text(raw, "id"), ui::text(raw, "qid"));
    let title = ui::clean_line(ui::text(raw, "l"), 200);
    let image = web::safe_link(ui::text(&raw["i"], "imageUrl")).filter(|link| link.starts_with("https://"))?;
    let known = id.starts_with("tt") && id.len() < 20 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    if !known || qid.is_empty() || matches!(qid, "tvEpisode" | "podcastEpisode") || title.is_empty() {
        return None;
    }
    let mut about = vec![ui::clean_line(kind(qid, ui::text(raw, "q")), 40)];
    if let Some(year) = raw["y"].as_u64() {
        about.push(year.to_string());
    }
    if let (Some(width), Some(height)) = (raw["i"]["width"].as_u64(), raw["i"]["height"].as_u64()) {
        about.push(format!("{width}x{height}"));
    }
    Some(json!({
        "id": id,
        "title": title,
        "about": about.join(" · "),
        "thumbnail": thumbnail(&image),
        "image": image,
        "page": format!("https://www.imdb.com/title/{id}/"),
    }))
}

async fn search(query: &str) -> Result<Vec<Value>, String> {
    let reply = Request::get(address(query)).send().await?;
    if reply.status == 404 {
        return Ok(vec![]);
    }
    let data = reply.success()?.json()?;
    let found = data.as_object().ok_or("IMDb answered in a new format")?.get("d");
    Ok(shared::list(found.unwrap_or(&Value::Null)).iter().filter_map(cover).collect())
}

// ---------------------------------------------------------------- Capacities

struct Space<'a> {
    token: &'a str,
}

impl Space<'_> {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let request = Request::new(method, format!("{CAPACITIES}{path}")).bearer(self.token).header("x-capacities-api-version", "1.0.0");
        let reply = request.body(body.map_or(Body::Empty, Body::Json)).timeout(25).send().await?;
        if reply.ok() {
            return Ok(reply.json().unwrap_or(Value::Null));
        }
        let said = reply.json().ok().map(|data| ui::clean_line(ui::text(&data, "message"), 300)).unwrap_or_default();
        Err(match reply.status {
            401 | 403 => "Capacities rejected the token. Check it in the extension settings; it needs the api:read and api:write scopes.".into(),
            429 => "Capacities is rate limiting requests. Try again in a moment.".into(),
            status if said.is_empty() => format!("Capacities refused the request (HTTP {status})"),
            _ => format!("Capacities refused the request: {}", said.replace(self.token, "[token]")),
        })
    }
}

fn same(value: &Value, name: &str) -> bool {
    value.as_str().is_some_and(|value| value.trim().to_lowercase() == name.trim().to_lowercase())
}

/// Where a cover goes: the property to set for each requested type, and the image collection.
#[derive(Debug, PartialEq)]
struct Plan {
    /// `(type id, property id)`
    properties: Vec<(String, String)>,
    collection: Option<String>,
}

fn plan(structures: &[Value], types: &str, property: &str, collection: &str) -> Result<Plan, String> {
    let names: Vec<&str> = types.split(',').map(str::trim).filter(|name| !name.is_empty()).collect();
    if names.is_empty() || property.trim().is_empty() {
        return Err("Set the Capacities object types and the cover property in the extension settings.".into());
    }
    let mut properties = vec![];
    for name in names {
        let found = structures.iter().find(|s| same(&s["title"], name) || same(&s["pluralName"], name));
        let found = found.ok_or_else(|| format!("Your Capacities space has no object type named \"{name}\""))?;
        let field = shared::list(&found["propertyDefinitions"]).iter().find(|p| same(&p["name"], property) && p["type"] == "entity");
        let field = field.ok_or_else(|| format!("\"{name}\" has no property named \"{property}\" that links to an object"))?;
        if field["writable"] != true {
            return Err(format!("Capacities does not let apps change \"{property}\" of \"{name}\""));
        }
        let ids = found["id"].as_str().zip(field["id"].as_str()).ok_or("Capacities answered in a new format")?;
        properties.push((ids.0.to_owned(), ids.1.to_owned()));
    }
    let collection = match collection.trim() {
        "" => None,
        name => {
            let images = structures.iter().find(|s| s["id"] == IMAGE_TYPE).map(|s| shared::list(&s["collections"])).unwrap_or_default();
            let found = images.iter().find(|c| same(&c["title"], name)).and_then(|c| c["id"].as_str());
            Some(found.ok_or_else(|| format!("Your Capacities space has no image collection named \"{name}\""))?.to_owned())
        }
    };
    Ok(Plan { properties, collection })
}

/// Adds the cover to the object with the same title. `None` when the user said no.
async fn add_cover(ctx: &ExtensionContext, preferences: &Value, cover: &Value) -> Result<Option<String>, String> {
    let space = Space { token: ui::text(preferences, "capacitiesApiToken").trim() };
    let title = ui::text(cover, "title");
    let structures = space.call(Method::GET, "/space/structures", None).await?;
    let preference = |key: &str| ui::text(preferences, key);
    let plan = plan(
        shared::list(&structures["structures"]),
        preference("capacitiesObjectType"),
        preference("capacitiesCoverProperty"),
        preference("capacitiesImageCollection"),
    )?;
    let types: Vec<&str> = plan.properties.iter().map(|(id, _)| id.as_str()).collect();
    let found = space.call(Method::POST, "/objects/search", Some(json!({"query": title, "structureIds": types, "limit": 1}))).await?;
    let target = &found["results"][0];
    let target_id = target["id"].as_str().ok_or_else(|| format!("No object in Capacities matches \"{title}\""))?;
    let property = plan.properties.iter().find(|(id, _)| target["structureId"] == id.as_str()).map(|(_, property)| property);
    let property = property.ok_or("Capacities returned an object of another type")?;
    let name = ui::clean_line(ui::text(target, "title"), 200);
    let question = format!("The poster is uploaded to your Capacities space and becomes the cover of \"{name}\". A cover it already has is replaced.");
    if !shared::confirm(ctx, &format!("Set the cover of \"{name}\"?"), &question, "Set Cover").await? {
        return Ok(None);
    }
    let image = json!({"url": cover["image"], "properties": {"title": {"type": "title", "title": {"value": format!("{title} cover")}}}});
    let created = space.call(Method::POST, "/object/url", Some(image)).await?;
    let created = created["id"].as_str().ok_or("Capacities did not say which image it created")?;
    let link = async {
        let label = json!({"type": "label", "label": [{"id": "cover", "name": "Cover"}]});
        let mut image = json!({"id": created, "properties": {IMAGE_CATEGORY: label}});
        if let Some(collection) = &plan.collection {
            image["collections"] = json!([collection]);
        }
        space.call(Method::PATCH, "/object", Some(image)).await?;
        let cover = json!({"type": "entity", "entity": [{"id": created}]});
        space.call(Method::PATCH, "/object", Some(json!({"id": target_id, "properties": {property.as_str(): cover}}))).await
    };
    if let Err(reason) = link.await {
        // Do not leave an unused image behind.
        let undo = format!("/object?id={}", sdk::encode_component(created));
        let left = space.call(Method::DELETE, &undo, None).await.is_err();
        return Err(if left { format!("{reason} The uploaded image is still in Capacities.") } else { reason });
    }
    Ok(Some(name))
}

// ---------------------------------------------------------------- screens

fn render(payload: &Value, state: &mut Value, problem: Option<&str>) -> Value {
    let mut view = View::default();
    let linked = !ui::text(&payload["preferences"], "capacitiesApiToken").trim().is_empty();
    let mut rows: Vec<Value> = vec![];
    for (index, item) in shared::list(&state["found"]).iter().enumerate() {
        let image = ui::text(item, "image");
        let mut ids = vec![view.action("Copy Image", "copy-image", index)];
        if linked {
            ids.push(view.action("Add as Cover in Capacities", "cover", index));
        }
        ids.push(view.action("Copy Image URL", "copy", image));
        ids.push(view.action("Open Image in Browser", "open", image));
        ids.push(view.action("View on IMDb", "open", ui::text(item, "page")));
        let props = json!({
            "id": item["id"], "title": item["title"], "subtitle": item["about"], "content": item["thumbnail"], "actionIds": ids,
        });
        rows.push(ui::node("Grid.Item", props, vec![]));
    }
    if rows.is_empty() {
        rows.push(match problem {
            Some(reason) => shared::nothing(&mut view, true, "The search failed", reason, vec![]),
            None if ui::text(state, "query").is_empty() => {
                ui::empty("Grid.EmptyView", "Type to search IMDb", "Find posters of films, series, anime and games.", &[])
            }
            None => shared::nothing(&mut view, true, "No covers found", "Try another spelling. Single episodes are left out.", vec![]),
        });
    }
    let root = ui::node(
        "Grid",
        json!({
            "columns": 4,
            "searchBarPlaceholder": "Search films, series, anime and games",
            "__hasServerSearch": true,
            "filtering": false,
        }),
        rows,
    );
    shared::finish(view, state, "Cover Art", root)
}

async fn run(payload: &Value, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let found = if query.is_empty() { Ok(vec![]) } else { search(&query).await };
    let problem = found.as_ref().err().cloned();
    state["found"] = json!(found.unwrap_or_default());
    render(payload, state, problem.as_deref())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": ui::clean_line(ui::text(payload, "searchText"), 200)});
            Ok(run(payload, state).await)
        }
        "extension:search-text-changed" => {
            tokio::time::sleep(Duration::from_millis(250)).await;
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 200));
            Ok(run(payload, state).await)
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            let item = data.as_u64().and_then(|index| state["found"].get(index as usize)).cloned();
            match (verb.as_str(), item) {
                ("copy-image", Some(item)) => {
                    let bytes = shared::picture(ui::text(&item, "image")).await?;
                    Ok(ui::hud(shared::copy_picture(ctx, bytes).await?))
                }
                ("cover", Some(item)) => Ok(match add_cover(ctx, &payload["preferences"], &item).await? {
                    Some(name) => ui::toast("Cover added", &name, true),
                    None => sdk::unchanged(),
                }),
                ("refresh", _) => Ok(run(payload, state).await),
                _ => Ok(render(payload, state, None)),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_use_the_first_letter() {
        assert_eq!(address(" The Matrix "), format!("{IMDB}/t/the%20matrix.json"));
        assert_eq!(address("Ёлки"), format!("{IMDB}/_/%D1%91%D0%BB%D0%BA%D0%B8.json"));
        assert_eq!(address("a/../b?c"), format!("{IMDB}/a/a%2F..%2Fb%3Fc.json"));
    }

    #[test]
    fn only_titles_with_a_cover_are_kept() {
        let good = json!({"id": "tt1", "l": "Ёлки 🎄", "qid": "movie", "y": 2010, "i": {"imageUrl": "https://m.io/a._V1_.jpg", "width": 2, "height": 3}});
        let kept = cover(&good).unwrap();
        assert_eq!((&kept["about"], &kept["thumbnail"]), (&json!("Movie · 2010 · 2x3"), &json!("https://m.io/a._V1_QL75_UX380_.jpg")));
        for (key, value) in [("id", json!("nm1")), ("id", json!("tt/../x")), ("qid", json!("tvEpisode")), ("qid", json!(null)), ("l", json!("")), ("i", json!(null))] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(cover(&bad).is_none(), "{key}");
        }
    }

    #[test]
    fn the_plan_names_what_is_missing() {
        let field = |writable: bool| json!([{"id": "p1", "name": "Cover image", "type": "entity", "writable": writable}]);
        let space = [
            json!({"id": "s1", "title": "Movie", "pluralName": "Movies", "propertyDefinitions": field(true)}),
            json!({"id": "s2", "title": "Game", "pluralName": "Games", "propertyDefinitions": field(false)}),
            json!({"id": IMAGE_TYPE, "title": "Image", "collections": [{"id": "c1", "title": "Covers"}]}),
        ];
        let ready = plan(&space, " movies ,", "COVER image", "covers").unwrap();
        assert_eq!(ready, Plan { properties: vec![("s1".into(), "p1".into())], collection: Some("c1".into()) });
        for (types, property, collection, says) in [
            ("", "Cover image", "", "Set the Capacities object types"),
            ("Books", "Cover image", "", "no object type named \"Books\""),
            ("Movie", "Poster", "", "no property named \"Poster\""),
            ("Game", "Cover image", "", "does not let apps change"),
            ("Movie", "Cover image", "Nope", "no image collection named \"Nope\""),
        ] {
            let error = plan(&space, types, property, collection).unwrap_err();
            assert!(error.contains(says), "{error}");
        }
    }
}
