//! Laracasts: all series with their episodes, from the data inside the pages of laracasts.com.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://laracasts.com";
const PAGE_LIMIT: usize = 6 * 1024 * 1024;
const MAX_PAGES: u64 = 40;

/// The JSON that the website hands to its own scripts.
fn page_data(page: &str) -> Result<Value, String> {
    let find = || {
        let rest = &page[page.find("<script data-page=\"app\"")?..];
        let rest = &rest[rest.find('>')? + 1..];
        let mut data: Value = serde_json::from_str(&rest[..rest.find("</script>")?]).ok()?;
        Some(data["props"].take()).filter(Value::is_object)
    };
    find().ok_or_else(|| "The page of laracasts.com could not be read. The website may have changed.".to_owned())
}

fn address(path: &str) -> String {
    if path.starts_with('/') { format!("{SITE}{path}") } else { path.to_owned() }
}

fn series(data: &Value) -> Vec<Value> {
    let row = |item: &Value| {
        let facts = [ui::text(&item["taxonomy"], "name"), ui::text(item, "runTime")];
        json!({
            "title": ui::clean_line(ui::text(item, "title"), 300),
            "subtitle": ui::clean_line(ui::text(item, "difficultyLevel"), 60),
            "note": facts.into_iter().filter(|fact| !fact.is_empty()).collect::<Vec<_>>().join(" \u{b7} "),
            "keywords": format!("{} {}", ui::text(&item["taxonomy"], "name"), ui::text(&item["author"]["profile"], "full_name")),
            "text": ui::clean_line(ui::text(item, "strippedBody"), 1500),
            "icon": web::safe_link(ui::text(item, "thumbnail")),
            "url": address(ui::text(item, "path")),
        })
    };
    docs::unique(docs::list(&data["series"]["data"]).iter().map(row).collect())
}

async fn catalog() -> Result<Vec<Value>, String> {
    let first = page_data(&docs::get(&format!("{SITE}/series"), PAGE_LIMIT).await?)?;
    let last = first["series"]["meta"]["last_page"].as_u64().unwrap_or(1).min(MAX_PAGES);
    let mut found = series(&first);
    for page in docs::many((2..=last).map(|n| format!("{SITE}/series?page={n}")).collect(), PAGE_LIMIT).await {
        found.extend(series(&page_data(&page?)?));
    }
    if found.is_empty() {
        return Err("laracasts.com lists no series. The website may have changed.".into());
    }
    Ok(docs::unique(found))
}

fn episodes(data: &Value) -> Vec<Value> {
    let mut found = vec![];
    for chapter in docs::list(&data["series"]["chapters"]) {
        for episode in docs::list(&chapter["episodes"]) {
            let mut facts = vec![ui::text(episode, "lengthForHumans")];
            if episode["free"] == true {
                facts.push("Free");
            }
            facts.retain(|fact| !fact.is_empty());
            let title = ui::clean_line(ui::text(episode, "title"), 300);
            let number = episode["position"].as_u64().map(|n| format!("{n}. ")).unwrap_or_default();
            found.push(json!({
                "title": format!("{number}{title}"),
                "section": ui::clean_line(ui::text(chapter, "heading"), 200),
                "note": facts.join(" \u{b7} "),
                "text": ui::clean_line(ui::text(episode, "excerpt"), 600),
                "url": address(ui::text(episode, "path")),
            }));
        }
    }
    docs::unique(found)
}

async fn show_episodes(state: &mut Value, force: bool) -> Value {
    let title = ui::text(&state["screen"], "title").to_owned();
    let url = ui::text(&state["screen"], "url").to_owned();
    let view = ui::View::default();
    let listing =
        Listing { title: &title, placeholder: "Search episodes", nothing: "No episodes yet", back: true, ..Listing::default() };
    match docs::page(&url, PAGE_LIMIT, force).await.and_then(|page| page_data(&page)) {
        Ok(data) => docs::show_list(view, state, listing, &episodes(&data), docs::link_row),
        Err(reason) => docs::show_failure(view, state, listing, &reason, &url),
    }
}

fn website_search(query: &str) -> String {
    let mut url = Url::parse("https://laracasts.com/series").ok();
    if let Some(url) = url.as_mut().filter(|_| !query.is_empty()) {
        url.query_pairs_mut().append_pair("q", query);
    }
    url.map(String::from).unwrap_or_default()
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) if verb == "episodes" => {
            docs::push(state, data);
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    if state["screen"].is_object() {
        return Ok(show_episodes(state, force).await);
    }
    let mut view = ui::View::default();
    let website = website_search(ui::text(state, "query"));
    let mut listing = Listing { title: "Laracasts", placeholder: "Search Laracasts", nothing: "No series", ..Listing::default() };
    let loaded = match docs::cached(ctx, "series", 1, force, catalog()).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(docs::show_failure(view, state, listing, &reason, &website)),
    };
    listing.warning = loaded.warning;
    listing.shared = vec![view.action("Search on Laracasts", "open", website)];
    Ok(docs::show_list(view, state, listing, docs::list(&loaded.data), |view, series| {
        let mut row = docs::link_row(view, series);
        let (title, url) = (&series["title"], &series["url"]);
        let episodes = view.action("Show Episodes", "episodes", json!({"title": title, "url": url}));
        if let Some(ids) = row["props"]["actionIds"].as_array_mut() {
            ids.insert(1, episodes.into());
        }
        row["props"]["icon"] = series["icon"].clone();
        row
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_of_a_page_is_found() {
        let page = "<html><script src=x></script><script data-page=\"app\" type=\"application/json\">{\"props\":{\"a\":\"\\/b\"}}</script>";
        assert_eq!(page_data(page).unwrap(), json!({"a": "/b"}));
        for bad in ["", "<script data-page=\"app\"", "<script data-page=\"app\">{}</script>", "<script data-page=\"app\">{</script>"] {
            assert!(page_data(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn series_and_episodes_become_rows() {
        let data = json!({"series": {"data": [
            {"title": "Eloquent", "difficultyLevel": "Advanced", "runTime": "2h 12m", "taxonomy": {"name": "Frameworks"},
             "author": {"profile": {"full_name": "J R"}}, "strippedBody": "Fast\n\u{44f}", "thumbnail": "https://i.example/a.png", "path": "/series/e"},
            {"title": "No path"},
        ]}});
        let found = series(&data);
        assert_eq!(found.len(), 1);
        assert_eq!((ui::text(&found[0], "note"), ui::text(&found[0], "url")), ("Frameworks \u{b7} 2h 12m", "https://laracasts.com/series/e"));
        let data = json!({"series": {"chapters": [{"heading": "Start", "episodes": [
            {"title": "Hello", "position": 1, "lengthForHumans": "4m 43s", "free": true, "path": "/episodes/1"}, {"title": "Draft"}]}]}});
        assert_eq!(
            episodes(&data),
            [json!({"title": "1. Hello", "section": "Start", "note": "4m 43s \u{b7} Free", "text": "", "url": "https://laracasts.com/episodes/1"})]
        );
        assert!(series(&json!({})).is_empty() && episodes(&json!({"series": 3})).is_empty());
    }

    #[test]
    fn the_website_search_is_encoded() {
        assert_eq!(website_search(""), "https://laracasts.com/series");
        assert_eq!(website_search("a&b \u{44f}"), "https://laracasts.com/series?q=a%26b+%D1%8F");
    }
}
