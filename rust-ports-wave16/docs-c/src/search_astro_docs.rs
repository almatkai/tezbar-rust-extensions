//! Astro docs: the pages of docs.astro.build in the chosen language, and its full-text search.
use crate::{
    algolia,
    docs::{self, Listing, Step},
    html, menu,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: algolia::Site =
    algolia::Site { app: "7AFBU8EPJU", key: "4440670147c44d744fd8da35ff652518", name: "docs.astro.build" };
const DOCS: &str = "https://docs.astro.build/";
/// Page titles shown above the full-text results.
const PAGES: usize = 12;

/// The language in the addresses of the website. The setting calls Polish "po".
fn language(preferences: &Value) -> String {
    match ui::text(preferences, "language") {
        "po" => "pl".into(),
        code if (2..=5).contains(&code.len()) && code.chars().all(|c| c.is_ascii_lowercase() || c == '-') => code.into(),
        _ => "en".into(),
    }
}

fn pages(page: &str) -> Vec<Value> {
    let nav = html::inner(page, |tag| tag.attr("id").as_deref() == Some("starlight__sidebar")).unwrap_or_default();
    let mut found = menu::links(nav, DOCS, |tag| tag.name == "summary", |tag| !tag.has_class("tab-link"));
    found.retain(|entry| ui::text(entry, "url").starts_with(DOCS));
    // The tutorial comes first on the website, but most searches are for the guides.
    found.sort_by_key(|entry| ui::text(entry, "url").contains("/tutorial/"));
    found
}

async fn load(language: &str) -> Result<Vec<Value>, String> {
    let found = pages(&docs::get(&format!("{DOCS}{language}/getting-started/"), 4 * 1024 * 1024).await?);
    if found.is_empty() {
        return Err("The menu of the Astro documentation has changed and could not be read".into());
    }
    Ok(found)
}

async fn search(query: &str, language: &str) -> Result<Vec<Value>, String> {
    let filter = format!("lang:{language}");
    let ask = json!({"indexName": "astro", "query": query, "hitsPerPage": 40, "facetFilters": [filter]});
    let hits = algolia::search(&SITE, vec![ask]).await?;
    let mut found = algolia::unique(hits.iter().flatten().filter_map(algolia::entry).collect());
    found.iter_mut().for_each(|entry| entry["section"] = "In the text".into());
    Ok(found)
}

/// Pages with a matching title, then results from the text. One of the two is enough; trouble
/// with the other one is returned as a notice.
async fn matches(ctx: &ExtensionContext, query: &str, language: &str, force: bool) -> Result<(Vec<Value>, Option<String>), String> {
    let store = format!("pages-{language}");
    let menu = docs::cached(ctx, &store, force, load(language));
    if query.is_empty() {
        return menu.await.map(|loaded| (docs::list(&loaded.data).to_vec(), loaded.warning));
    }
    let (menu, found) = tokio::join!(menu, search(query, language));
    let mut rows = vec![];
    let mut warning = match menu {
        Ok(loaded) => {
            for page in docs::rank(docs::list(&loaded.data), query).into_iter().take(PAGES) {
                rows.push(json!({"title": page["title"], "subtitle": page["section"], "url": page["url"], "section": "Pages"}));
            }
            loaded.warning
        }
        Err(reason) if found.is_err() => return Err(reason),
        Err(reason) => Some(reason),
    };
    match found {
        Ok(found) => rows.extend(found),
        Err(reason) if rows.is_empty() => return Err(reason),
        Err(reason) => warning = Some(reason),
    }
    Ok((rows, warning))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, _) if verb == "settings" => return docs::open_settings(ctx).await,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    docs::pause(op).await;
    let language = language(&payload["preferences"]);
    let home = format!("{DOCS}{language}/getting-started/");
    let query = ui::text(state, "query").to_owned();
    let (found, warning) = match matches(ctx, &query, &language, force).await {
        Ok((rows, warning)) => (Ok(rows), warning),
        Err(reason) => (Err(reason), None),
    };
    let mut view = ui::View::default();
    let listing = Listing {
        title: "Astro Documentation",
        placeholder: "Search the Astro documentation",
        nothing: "Nothing found",
        shared: vec![
            view.action("Open the Astro Documentation", "open", home.as_str()),
            view.action("Open Settings", "settings", Value::Null),
        ],
        ..Listing::default()
    };
    let mut reply = docs::show_hits(view, state, listing, found, &home, |view, entry| {
        let mut item = docs::link_row(view, entry, None);
        // The same page can be in both groups.
        item["props"]["id"] = format!("{} {}", ui::text(entry, "section"), ui::text(entry, "url")).into();
        item
    });
    if let Some(reason) = warning {
        let title = if query.is_empty() { "Showing an older copy" } else { "Some results are missing" };
        reply["effects"] = json!([{"kind": "toast", "style": "failure", "title": title, "message": reason}]);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_is_read_without_tabs() {
        let page = "<a href=/en/skip/>no</a><nav id=\"starlight__sidebar\"><a href=\"#__tab-tutorial\" class=\"tab-link\">Tutorial</a>\
            <details><summary><span>Start <svg></svg></span></summary><a href=/en/tutorial/0/>Build</a></details>\
            <details><summary>Guides</summary><a href=/en/guides/images/>Images <span>New</span></a>\
            <a href=https://example.com/x>Out</a></details></nav>";
        let found = pages(page);
        let short: Vec<_> = found.iter().map(|e| (ui::text(e, "section"), ui::text(e, "title"))).collect();
        assert_eq!(short, [("Guides", "Images New"), ("Start", "Build")]);
        assert!(pages("").is_empty());
    }

    #[test]
    fn the_setting_becomes_an_address() {
        for (setting, expected) in [("po", "pl"), ("pt-br", "pt-br"), ("", "en"), ("../x", "en"), ("deutsch", "en")] {
            assert_eq!(language(&json!({"language": setting})), expected);
        }
        assert_eq!(language(&Value::Null), "en");
    }
}
