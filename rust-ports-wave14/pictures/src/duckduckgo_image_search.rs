//! DuckDuckGo image search: a grid of results that can be opened, copied, pasted or saved.
use crate::shared;
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

const SITE: &str = "https://duckduckgo.com/";
const STORE: &str = "search";
const MOST: usize = 1000;
/// A page can hold only pictures that are already shown; look at this many pages at most.
const EMPTY_PAGES: usize = 5;
const LAYOUTS: &[(&str, &str)] = &[("", "Any Size"), ("Square", "Square"), ("Tall", "Tall"), ("Wide", "Wide")];
const EXAMPLES: &[&str] = &["red panda", "northern lights", "art deco poster", "old city map", "coral reef", "steam locomotive"];

#[derive(Debug, PartialEq)]
enum Fault {
    /// DuckDuckGo wants to see a person in a browser.
    Blocked,
    Other(String),
}

struct Search {
    query: String,
    layout: String,
    license: String,
    moderate: bool,
    locale: String,
}

impl Search {
    fn new(payload: &Value, state: &Value) -> Self {
        let preferences = &payload["preferences"];
        let locale = ui::text(preferences, "locale").trim().to_lowercase();
        let known = locale.len() <= 10 && !locale.is_empty() && locale.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        Self {
            query: ui::text(state, "query").to_owned(),
            layout: ui::text(state, "layout").to_owned(),
            license: ui::text(preferences, "license").to_owned(),
            moderate: preferences["moderate"] == true,
            locale: if known { locale } else { "en-us".into() },
        }
    }

    fn filters(&self) -> String {
        let part = |name: &str, value: &str| if value.is_empty() { String::new() } else { format!("{name}:{value}") };
        format!(",,,,{},{}", part("layout", &self.layout), part("license", &self.license))
    }

    /// The same search as a page for the browser.
    fn page(&self) -> Result<Url, Fault> {
        let fields = [("q", self.query.as_str()), ("iax", "images"), ("ia", "images"), ("iaf", &self.filters())];
        Url::parse_with_params(SITE, fields).map_err(|_| Fault::Other("That search cannot be sent".into()))
    }

    async fn token(&self) -> Result<String, Fault> {
        let reply = request(self.page()?.as_str()).follow().send().await.map_err(Fault::Other)?;
        if blocked(reply.status) {
            return Err(Fault::Blocked);
        }
        let text = reply.success().map_err(Fault::Other)?.text();
        token(&text).ok_or(Fault::Blocked)
    }

    async fn results(&self, token: &str, offset: u64) -> Result<(Vec<Value>, Option<u64>), Fault> {
        let offset = offset.to_string();
        let filters = self.filters();
        let fields = [
            ("l", self.locale.as_str()),
            ("o", "json"),
            ("q", &self.query),
            ("vqd", token),
            ("f", &filters),
            ("p", if self.moderate { "1" } else { "-1" }),
            ("s", &offset),
        ];
        let address = Url::parse_with_params("https://duckduckgo.com/i.js", fields).map_err(|e| Fault::Other(e.to_string()))?;
        let reply = request(address.as_str()).header("Referer", SITE).header("Accept", "application/json").send().await;
        let reply = reply.map_err(Fault::Other)?;
        if blocked(reply.status) {
            return Err(Fault::Blocked);
        }
        let data = reply.success().and_then(|reply| reply.json()).map_err(Fault::Other)?;
        let rows = data["results"].as_array().ok_or(Fault::Blocked)?;
        Ok((rows.iter().filter_map(result).collect(), next(&data)))
    }
}

fn request(address: &str) -> web::Request {
    web::Request::get(address).header("User-Agent", "Mozilla/5.0 (compatible; Tezbar-Extension/0.1)")
}

/// 202 comes with a puzzle for people instead of results.
fn blocked(status: u16) -> bool {
    matches!(status, 202 | 403 | 418 | 429)
}

fn token(page: &str) -> Option<String> {
    let after = page.split("vqd=").nth(1)?;
    let token: String = after.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_digit() || *c == '-').take(200).collect();
    (!token.is_empty()).then_some(token)
}

fn result(raw: &Value) -> Option<Value> {
    let link = |key: &str| web::safe_link(ui::text(raw, key));
    let image = link("image")?;
    Some(json!({
        "id": match ui::text(raw, "image_token") { "" => image.as_str(), token => token },
        "title": ui::clean_line(ui::text(raw, "title"), 200),
        "source": ui::clean_line(ui::text(raw, "source"), 60),
        "size": match (raw["width"].as_u64(), raw["height"].as_u64()) {
            (Some(width), Some(height)) => format!("{width} x {height}"),
            _ => String::new(),
        },
        // The app draws only secure pictures.
        "thumbnail": link("thumbnail").filter(|link| link.starts_with("https://")),
        "site": link("url"),
        "image": image,
    }))
}

fn next(data: &Value) -> Option<u64> {
    let link = Url::parse("https://duckduckgo.com/").ok()?.join(data["next"].as_str()?).ok()?;
    let offset = link.query_pairs().find(|(name, _)| name == "s")?.1.parse().ok()?;
    (offset > 0).then_some(offset)
}

/// Adds the next pictures to the ones in `state`.
async fn load(search: &Search, state: &mut Value) -> Result<(), Fault> {
    let token = match state["token"].as_str() {
        Some(token) => token.to_owned(),
        None => search.token().await?,
    };
    let mut results = shared::list(&state["results"]).to_vec();
    let mut known: HashSet<String> = results.iter().map(|r| ui::text(r, "id").to_owned()).collect();
    let mut offset = state["offset"].as_u64().unwrap_or(0);
    let mut more = None;
    for _ in 0..EMPTY_PAGES {
        let (found, following) = search.results(&token, offset).await?;
        let fresh: Vec<Value> = found.into_iter().filter(|r| known.insert(ui::text(r, "id").to_owned())).collect();
        more = following.filter(|following| *following > offset);
        let done = !fresh.is_empty() || more.is_none();
        results.extend(fresh);
        offset = more.unwrap_or(offset);
        if done {
            break;
        }
    }
    results.truncate(MOST);
    state["more"] = json!(more.is_some() && results.len() < MOST);
    state["results"] = json!(results);
    state["offset"] = json!(offset);
    state["token"] = json!(token);
    Ok(())
}

async fn start(payload: &Value, state: &mut Value) -> Value {
    for key in ["results", "offset", "token", "more"] {
        state[key] = Value::Null;
    }
    let search = Search::new(payload, state);
    if search.query.chars().count() < 2 {
        return render(payload, state, None);
    }
    let problem = load(&search, state).await.err();
    render(payload, state, problem)
}

fn tile(view: &mut View, index: usize, result: &Value) -> Value {
    let image = ui::text(result, "image");
    let mut ids = vec![view.action("Open Image in Browser", "open", image)];
    ids.push(view.action("Paste Image", "paste", index));
    if let Some(site) = result["site"].as_str() {
        ids.push(view.action("Open Site in Browser", "open", site));
    }
    ids.push(view.action("Copy Image", "copy-image", index));
    ids.push(view.action("Save Image", "save", index));
    ids.push(view.action("Copy Image URL", "copy", image));
    if let Some(site) = result["site"].as_str() {
        ids.push(view.action("Copy Site URL", "copy", site));
    }
    let subtitle = [ui::text(result, "size"), ui::text(result, "source")].join(" ");
    ui::node(
        "Grid.Item",
        json!({
            "id": format!("image-{index}"),
            "title": ui::text(result, "title"),
            "subtitle": subtitle.trim(),
            "content": result["thumbnail"],
            "actionIds": ids,
        }),
        vec![],
    )
}

fn render(payload: &Value, state: &mut Value, problem: Option<Fault>) -> Value {
    let mut view = View::default();
    let layout = ui::text(state, "layout").to_owned();
    let layouts = view.dropdown("Image layout", &layout, "layout", LAYOUTS.iter().copied());
    let query = ui::text(state, "query").trim().to_owned();
    let mut rows: Vec<Value> = shared::list(&state["results"]).iter().enumerate().map(|(i, r)| tile(&mut view, i, r)).collect();
    if rows.is_empty() {
        let browser = Search::new(payload, state).page().ok().map(|page| view.action("Open Search in Browser", "open", page.as_str()));
        rows.push(match problem {
            Some(Fault::Blocked) => shared::nothing(
                &mut view,
                true,
                "DuckDuckGo refused this request",
                "It sometimes does that to apps. Open the search in your browser, or try again later.",
                browser.into_iter().collect(),
            ),
            Some(Fault::Other(reason)) => shared::nothing(&mut view, true, "The search failed", &reason, browser.into_iter().collect()),
            None if query.chars().count() < 2 => {
                let example = EXAMPLES.get(shared::random(EXAMPLES.len())).copied().unwrap_or("red panda");
                let id = view.action("Use Example Search", "example", example);
                ui::empty("Grid.EmptyView", "Type to search for images", &format!("For example: {example}"), &[id])
            }
            None => shared::nothing(&mut view, true, "No images found", "Try other words or another layout.", browser.into_iter().collect()),
        });
    }
    let root = ui::node(
        "Grid",
        json!({
            "searchBarPlaceholder": "Search images on DuckDuckGo",
            "__hasServerSearch": true,
            "filtering": false,
            "searchBarAccessory": layouts,
            "pagination": {"pageSize": 100, "hasMore": state["more"] == true},
        }),
        rows,
    );
    let title = if query.is_empty() { "Image Search".to_owned() } else { format!("Images of {}", ui::clean_line(&query, 60)) };
    shared::finish(view, state, &title, root)
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::common(ctx, &verb, &data).await {
        return done;
    }
    let chosen = data.as_u64().and_then(|index| state["results"].get(index as usize)).cloned();
    match (verb.as_str(), chosen) {
        ("copy-image", Some(result)) => {
            let bytes = shared::picture(ui::text(&result, "image")).await?;
            Ok(ui::hud(shared::copy_picture(ctx, bytes).await?))
        }
        ("paste", Some(result)) => {
            let bytes = shared::picture(ui::text(&result, "image")).await?;
            shared::copy_picture(ctx, bytes).await?;
            ui::checked(ctx.host("host.clipboard.paste", json!({})).await?, "Tezbar could not paste into the active app")?;
            // A notice would bring the launcher back in front of that app.
            Ok(sdk::unchanged())
        }
        ("save", Some(result)) => {
            let bytes = shared::picture(ui::text(&result, "image")).await?;
            let folder = ui::text(&payload["preferences"], "saveDirectory");
            let path = shared::save_picture(folder, ui::text(&result, "title"), bytes).await?;
            Ok(ui::toast("Image saved", &path.to_string_lossy(), true))
        }
        ("layout", _) => {
            let wanted = ui::text(&payload["formValues"], "value").to_owned();
            if LAYOUTS.iter().any(|(value, _)| *value == wanted) {
                state["layout"] = json!(wanted);
                sdk::update_store(ctx, STORE, move |store| {
                    store["layout"] = json!(wanted);
                    Ok(())
                })
                .await?;
            }
            Ok(start(payload, state).await)
        }
        ("example", _) => {
            state["query"] = data;
            Ok(start(payload, state).await)
        }
        ("refresh", _) => Ok(start(payload, state).await),
        _ => Ok(render(payload, state, None)),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            *state = json!({"layout": ui::text(&saved, "layout"), "query": ui::bounded(ui::text(payload, "searchText"), 400).trim()});
            Ok(start(payload, state).await)
        }
        "extension:search-text-changed" => {
            let query = ui::bounded(ui::text(payload, "searchText"), 400).trim().to_owned();
            if query.chars().count() < 2 {
                // Clearing the field keeps the pictures that were found.
                return Ok(sdk::unchanged());
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            state["query"] = json!(query);
            Ok(start(payload, state).await)
        }
        "extension:load-more" if state["more"] == true => match load(&Search::new(payload, state), state).await {
            Ok(()) => Ok(render(payload, state, None)),
            Err(Fault::Blocked) => Ok(ui::toast("DuckDuckGo refused to send more images", "Try again later", false)),
            Err(Fault::Other(reason)) => Ok(ui::toast("Could not load more images", &reason, false)),
        },
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_found_in_the_page() {
        assert_eq!(token("x vqd=\"4-123-45\"; y").as_deref(), Some("4-123-45"));
        assert_eq!(token("a&vqd=4-9&b").as_deref(), Some("4-9"));
        for page in ["", "vqd=", "vqd=\"жж\"", "no token"] {
            assert_eq!(token(page), None);
        }
    }

    #[test]
    fn filters_follow_the_settings() {
        let payload = json!({"preferences": {"license": "Any", "locale": " DE-de ", "moderate": true}});
        let search = Search::new(&payload, &json!({"query": "кот & 🐈", "layout": "Wide"}));
        assert_eq!((search.filters().as_str(), search.locale.as_str()), (",,,,layout:Wide,license:Any", "de-de"));
        assert!(search.page().unwrap().as_str().contains("q=%D0%BA%D0%BE%D1%82+%26+%F0%9F%90%88"));
        let plain = Search::new(&json!({"preferences": {"locale": "../x"}}), &json!({}));
        assert_eq!((plain.filters().as_str(), plain.locale.as_str(), plain.moderate), (",,,,,", "en-us", false));
    }

    #[test]
    fn unusable_results_are_dropped() {
        assert!(result(&json!({"image": "javascript:x"})).is_none());
        assert!(result(&json!(5)).is_none());
        let kept = result(&json!({"image": "http://a.b/c.jpg", "thumbnail": "http://a.b/t.jpg", "title": "Я\n🖼"})).unwrap();
        assert_eq!((&kept["id"], &kept["thumbnail"], &kept["title"]), (&json!("http://a.b/c.jpg"), &Value::Null, &json!("Я 🖼")));
        assert_eq!(next(&json!({"next": "i.js?q=a&s=100&o=json"})), Some(100));
        for bad in [json!({}), json!({"next": "i.js?q=a"}), json!({"next": "i.js?s=0"})] {
            assert_eq!(next(&bad), None);
        }
    }
}
