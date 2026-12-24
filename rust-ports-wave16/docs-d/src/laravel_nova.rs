//! Laravel Nova documentation of versions 1 to 4, from the search index of the Nova website.
use crate::{
    docs::{self, Listing, Step},
    search::{self, Index},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const INDEX: Index = Index { app: "BH4D9OD16A", key: "5aa44fede3f10262000a8c4f046033d5", name: "laravel_nova" };
const DOCS: &str = "https://nova.laravel.com/docs/";
const DEFAULT: &str = "3.0.0";
const VERSIONS: [&str; 4] = ["4.0.0", DEFAULT, "2.0.0", "1.0.0"];
/// Folders of the documentation in reading order. Pages without a folder come first.
const FOLDERS: [&str; 8] = ["", "resources", "search", "filters", "lenses", "actions", "metrics", "customization"];

fn known_version(name: &str) -> &'static str {
    VERSIONS.into_iter().find(|version| *version == name).unwrap_or(DEFAULT)
}

/// How many results to ask for. The setting is a text field.
fn limit(setting: &Value) -> u64 {
    let typed = setting.as_str().map_or_else(|| setting.as_f64(), |text| text.trim().parse().ok());
    typed.filter(|number: &f64| !number.is_nan()).map_or(20, |number| number.clamp(1.0, 100.0) as u64)
}

/// The page to open. Version 4 moved to new addresses. The website dropped the older versions,
/// so those pages open as the copy that the Internet Archive keeps.
fn address(url: &str) -> Option<String> {
    let (version, rest) = url.strip_prefix(DOCS)?.split_once('/')?;
    let at = rest.find('#').unwrap_or(rest.len());
    let (path, anchor) = rest.split_at(at);
    if version == "4.0" && !matches!(path, "support.html" | "code-of-conduct.html") {
        let page = match path.strip_suffix('/') {
            Some(folder) => format!("{folder}/the-basics"),
            None => path.trim_end_matches(".html").to_owned(),
        };
        return Some(format!("{DOCS}v4/{page}{anchor}"));
    }
    let year = if matches!(version, "1.0" | "2.0") { 2020 } else { 2022 };
    Some(format!("https://web.archive.org/web/{year}/{url}"))
}

fn mark_archived(mut rows: Vec<Value>) -> Vec<Value> {
    for row in &mut rows {
        if ui::text(row, "url").starts_with("https://web.archive.org/") {
            row["note"] = "Archived copy".into();
        }
    }
    rows
}

/// Every page once, from the records of all its headings.
fn pages(hits: &[Value]) -> Vec<Value> {
    let mut found: Vec<(usize, Value)> = vec![];
    for hit in hits {
        let url = ui::text(hit, "url").split('#').next().unwrap_or_default();
        let Some((_, path)) = url.strip_prefix(DOCS).and_then(|rest| rest.split_once('/')) else { continue };
        let folder = path.split_once('/').map_or("", |(folder, _)| folder);
        let section = if folder.is_empty() { "Getting Started".to_owned() } else { docs::title_case(folder) };
        let order = FOLDERS.iter().position(|known| *known == folder).unwrap_or(FOLDERS.len());
        let page = json!({"url": url, "hierarchy": {"lvl0": hit["hierarchy"]["lvl0"]}});
        for mut row in search::rows(&[page], address) {
            row["section"] = section.as_str().into();
            found.push((order, row));
        }
    }
    found.sort_by_cached_key(|(order, page)| (*order, ui::text(page, "title").to_owned()));
    mark_archived(docs::unique(found.into_iter().map(|(_, page)| page).collect()))
}

async fn load(filter: &str) -> Result<Vec<Value>, String> {
    let pages = pages(&search::hits(&INDEX, "", 1000, filter).await?);
    if pages.is_empty() {
        return Err("The search index has no pages of this version".into());
    }
    Ok(pages)
}

async fn find(query: &str, count: u64, filter: &str) -> Result<Vec<Value>, String> {
    let hits = search::hits(&INDEX, query, count, filter).await?;
    Ok(mark_archived(search::rows(&hits, address)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, _) if verb == "version" => {
            state["version"] = known_version(docs::chosen(payload)).into();
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let preferences = &payload["preferences"];
    let version = known_version(state["version"].as_str().unwrap_or_else(|| ui::text(preferences, "novaVersion")));
    let mut view = ui::View::default();
    let options = [("4.0.0", "4.0"), ("3.0.0", "3.0"), ("2.0.0", "2.0"), ("1.0.0", "1.0")];
    let listing = Listing {
        title: "Laravel Nova Documentation",
        placeholder: "Search the Nova docs",
        nothing: "No pages",
        dropdown: Some(view.dropdown("Nova version", version, "version", options.into_iter())),
        ..Listing::default()
    };
    let query = ui::text(state, "query").to_owned();
    let filter = format!("version:{version}");
    let store = format!("pages-{}", version.replace('.', "-"));
    let list = docs::cached(ctx, &store, 1, force, load(&filter));
    let found = find(&query, limit(&preferences["hitLimit"]), &filter);
    search::show(view, state, listing, "https://nova.laravel.com/docs", list, found).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_open_where_they_still_exist() {
        for (from, to) in [
            ("https://nova.laravel.com/docs/4.0/resources/fields.html#a", "https://nova.laravel.com/docs/v4/resources/fields#a"),
            ("https://nova.laravel.com/docs/4.0/search/", "https://nova.laravel.com/docs/v4/search/the-basics"),
            (
                "https://nova.laravel.com/docs/4.0/support.html",
                "https://web.archive.org/web/2022/https://nova.laravel.com/docs/4.0/support.html",
            ),
            (
                "https://nova.laravel.com/docs/1.0/resources/#b",
                "https://web.archive.org/web/2020/https://nova.laravel.com/docs/1.0/resources/#b",
            ),
        ] {
            assert_eq!(address(from).as_deref(), Some(to));
        }
        assert_eq!(address("https://elsewhere.example/docs/1.0/x"), None);
    }

    #[test]
    fn the_result_limit_stays_in_range() {
        for (setting, expected) in [
            (json!("20"), 20),
            (json!(" 7 "), 7),
            (json!("0"), 1),
            (json!("9999"), 100),
            (json!("-3"), 1),
            (json!("many"), 20),
            (json!(""), 20),
            (json!(null), 20),
            (json!(35), 35),
            (json!("1e99"), 100),
            (json!("NaN"), 20),
        ] {
            assert_eq!(limit(&setting), expected, "{setting}");
        }
    }

    #[test]
    fn headings_become_one_page_each() {
        let hit = |url: &str, title: &str| json!({"url": format!("{DOCS}3.0/{url}"), "hierarchy": {"lvl0": title, "lvl1": "Part"}});
        let found = pages(&[
            hit("metrics/defining-metrics.html#x", "Defining Metrics"),
            hit("resources/fields.html#y", "Fields"),
            hit("installation.html", "Installation"),
            hit("resources/fields.html", "Fields"),
        ]);
        let short: Vec<_> = found.iter().map(|p| (ui::text(p, "section"), ui::text(p, "title"))).collect();
        assert_eq!(short, [("Getting Started", "Installation"), ("Resources", "Fields"), ("Metrics", "Defining Metrics")]);
        assert_eq!(found[0]["note"], "Archived copy");
    }
}
