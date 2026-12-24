//! djangopackages.org through its public API: search, category filter and package details.
use crate::shared::{self, Place, ACT, DAY, MORE, REFRESH, RUN, SEARCH, TYPING_PAUSE};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://djangopackages.org/";
const API: &str = "https://djangopackages.org/api/v4/";
const PAGE: usize = 20;
const MAX_ROWS: usize = 150;
const MAX_GRIDS: usize = 8;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"query": shared::typed(payload), "category": "all", "shown": PAGE, "open": null});
            load(ctx, false, state).await;
        }
        SEARCH => {
            let query = shared::typed(payload);
            tokio::time::sleep(TYPING_PAUSE).await;
            state["query"] = json!(query);
            state["shown"] = json!(PAGE);
            state["open"] = Value::Null;
            load(ctx, false, state).await;
        }
        MORE => state["shown"] = json!(state["shown"].as_u64().unwrap_or(0).saturating_add(PAGE as u64).min(MAX_ROWS as u64)),
        REFRESH => refresh(ctx, state).await,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                match verb.as_str() {
                    "show" => {
                        state["open"] = data;
                        load_package(ctx, false, state).await;
                    }
                    "back" => state["open"] = Value::Null,
                    "refresh" => refresh(ctx, state).await,
                    "category" => {
                        state["category"] = json!(ui::clean_line(ui::text(&payload["formValues"], "value"), 100));
                        state["shown"] = json!(PAGE);
                    }
                    "reset" => {
                        state["query"] = json!("");
                        state["category"] = json!("all");
                        load(ctx, false, state).await;
                    }
                    "package-link" => return open_link(ctx, ui::text(&data, "slug"), ui::text(&data, "field")).await,
                    _ => {
                        if let Some(done) = shared::common(ctx, &verb, &data).await {
                            return done;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(if state["open"].is_string() { package(state) } else { results(state) })
}

async fn refresh(ctx: &ExtensionContext, state: &mut Value) {
    if state["open"].is_string() {
        load_package(ctx, true, state).await;
    } else {
        load(ctx, true, state).await;
    }
}

// ---------------------------------------------------------------- Data

fn is_json(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok()
}

async fn get(ctx: &ExtensionContext, folder: &'static str, url: &str, force: bool) -> Result<(Value, Option<String>), String> {
    let place = Place { folder, name: url, max_age: DAY / 2 };
    let request = web::Request::get(url).header("Accept", "application/json").timeout(20);
    let stored = shared::fetch(ctx, place, force, request, is_json).await?;
    let value = serde_json::from_slice(&stored.bytes).map_err(|_| "The service returned invalid JSON")?;
    Ok((value, stored.notice))
}

/// A name that is safe inside an address.
fn is_slug(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 200
        && !text.starts_with('.')
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Categories and results. A missing category list only leaves the filter short.
async fn load(ctx: &ExtensionContext, force: bool, state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    let categories = format!("{API}categories/?limit=200");
    let (categories, found) = tokio::join!(get(ctx, "lists", &categories, force), search(&query));
    if let Ok((categories, _)) = categories {
        state["categories"] = json!(shared::list(&categories["results"])
            .iter()
            .map(|c| ui::clean_line(ui::text(c, "title"), 100))
            .filter(|title| !title.is_empty())
            .collect::<Vec<_>>());
    }
    match found {
        Ok(rows) => {
            state["rows"] = json!(rows);
            state["error"] = Value::Null;
        }
        Err(reason) => {
            state["rows"] = json!([]);
            state["error"] = json!(reason);
        }
    }
}

async fn search(query: &str) -> Result<Vec<Value>, String> {
    if query.is_empty() {
        return Ok(vec![]);
    }
    let url = format!("{API}search/?q={}", sdk::encode_component(query));
    let answer = web::Request::get(url).header("Accept", "application/json").timeout(20).json().await?;
    let answer = answer.as_array().ok_or("The service sent an answer this extension cannot read")?;
    let mut seen = HashSet::new();
    Ok(answer.iter().filter_map(result).filter(|row| seen.insert(row["id"].clone())).take(MAX_ROWS).collect())
}

fn result(entry: &Value) -> Option<Value> {
    let slug = ui::text(entry, "slug");
    if !is_slug(slug) {
        return None;
    }
    let grid = entry["item_type"] == "grid";
    let title = ui::clean_line(ui::text(entry, "title"), 200);
    Some(json!({
        "id": format!("{}/{slug}", if grid { "grid" } else { "package" }),
        "slug": slug,
        "grid": grid,
        "title": if title.is_empty() { slug.to_owned() } else { title },
        "about": ui::clean_line(ui::text(entry, "description"), 300),
        "category": ui::clean_line(ui::text(entry, "category"), 100),
        "stars": entry["repo_watchers"].as_u64(),
    }))
}

async fn load_package(ctx: &ExtensionContext, force: bool, state: &mut Value) {
    let slug = ui::text(state, "open").to_owned();
    match details(ctx, &slug, force).await {
        Ok((package, notice)) => {
            state["package"] = with_names(ctx, package).await;
            state["packageNotice"] = json!(notice);
            state["packageError"] = Value::Null;
        }
        Err(reason) => {
            state["package"] = Value::Null;
            state["packageError"] = json!(reason);
        }
    }
}

async fn details(ctx: &ExtensionContext, slug: &str, force: bool) -> Result<(Value, Option<String>), String> {
    if !is_slug(slug) {
        return Err("This package has an unusable name".into());
    }
    let (package, notice) = get(ctx, "packages", &format!("{API}packages/{slug}/"), force).await?;
    if package.is_object() {
        Ok((package, notice))
    } else {
        Err("The service sent an answer this extension cannot read".into())
    }
}

/// The API gives the category and the grids as addresses. Their titles are looked up, but a
/// title that does not load only shortens the page.
async fn with_names(ctx: &ExtensionContext, mut package: Value) -> Value {
    let mut wanted: Vec<(bool, String)> = vec![];
    if let Some(url) = package["category"].as_str() {
        wanted.push((false, url.to_owned()));
    }
    let grids = shared::list(&package["grids"]).iter().filter_map(Value::as_str);
    wanted.extend(grids.take(MAX_GRIDS).map(|url| (true, url.to_owned())));
    let mut running = tokio::task::JoinSet::new();
    for (at, (grid, url)) in wanted.into_iter().enumerate().filter(|(_, (_, url))| url.starts_with(API)) {
        let ctx = ctx.clone();
        running.spawn(async move {
            let answer = get(&ctx, "names", &url, false).await.ok()?.0;
            let (title, slug) = (ui::clean_line(ui::text(&answer, "title"), 100), ui::text(&answer, "slug").to_owned());
            (is_slug(&slug) && !title.is_empty()).then(|| (at, grid, json!({"title": title, "slug": slug})))
        });
    }
    let mut found = vec![];
    let _ = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while let Some(done) = running.join_next().await {
            found.extend(done.ok().flatten());
        }
    })
    .await;
    found.sort_by_key(|(at, _, _)| *at);
    package["categoryName"] = found.iter().find(|(_, grid, _)| !grid).map_or(Value::Null, |(_, _, name)| name.clone());
    package["gridNames"] = found.into_iter().filter(|(_, grid, _)| *grid).map(|(_, _, name)| name).collect();
    package
}

/// A link as the service has it, with the scheme it often lacks.
fn normalised(address: &str) -> Option<String> {
    let address = address.trim();
    if address.is_empty() {
        return None;
    }
    if address.contains("://") {
        web::safe_link(address)
    } else {
        web::safe_link(&format!("https://{}", address.trim_start_matches('/')))
    }
}

const LINKS: &[(&str, &str, &str)] = &[
    ("documentation_url", "Open Documentation", "This package lists no documentation"),
    ("pypi_url", "Open PyPI", "This package lists no PyPI page"),
    ("repo_url", "Open Repository", "This package lists no repository"),
];

async fn open_link(ctx: &ExtensionContext, slug: &str, field: &str) -> CoreResult {
    let (package, _) = details(ctx, slug, false).await?;
    let missing = LINKS.iter().find(|(name, _, _)| *name == field).map_or("There is no such link", |(_, _, text)| text);
    let link = normalised(ui::text(&package, field)).ok_or(missing)?;
    ui::open_url(ctx, &link).await
}

fn package_page(slug: &str) -> String {
    format!("{SITE}packages/p/{slug}/")
}

// ---------------------------------------------------------------- Screens

fn results(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let category = ui::text(state, "category").to_owned();
    let shown = usize::try_from(state["shown"].as_u64().unwrap_or(PAGE as u64)).unwrap_or(PAGE);
    let mut view = ui::View::default();
    let found: Vec<&Value> =
        shared::list(&state["rows"]).iter().filter(|row| category == "all" || row["category"] == category.as_str()).collect();
    let rows: Vec<Value> = found.iter().take(shown).map(|entry| row(&mut view, entry)).collect();
    let more = found.len() > shown;
    let error = ui::text(state, "error").to_owned();
    let children = if !error.is_empty() {
        let site = view.action("Open djangopackages.org", "open", SITE);
        vec![shared::trouble(&mut view, "Django Packages did not answer", &error, &[site])]
    } else if query.is_empty() {
        let site = view.action("Open djangopackages.org", "open", SITE);
        vec![ui::empty("List.EmptyView", "Search Django packages", "Type a name or a topic, for example rest or forms.", &[site])]
    } else if rows.is_empty() {
        let ids = [
            view.action("Reset Search and Filters", "reset", Value::Null),
            view.action("Refresh", "refresh", Value::Null),
            view.action("Open djangopackages.org", "open", SITE),
        ];
        let about = if category == "all" { "Try another name or topic." } else { "Nothing in this category. Choose another one, or reset." };
        vec![ui::empty("List.EmptyView", "No packages found", about, &ids)]
    } else {
        vec![ui::section(&format!("{} results", found.len()), rows)]
    };
    let mut root = shared::search_list("List", &query, "Search Django packages", children);
    root["props"]["__hasMore"] = json!(more);
    let mut names: Vec<&str> = shared::list(&state["categories"]).iter().filter_map(Value::as_str).collect();
    if category != "all" && !names.contains(&category.as_str()) {
        names.push(&category);
    }
    let options = std::iter::once(("all", "All Categories")).chain(names.into_iter().map(|name| (name, name)));
    root["props"]["searchBarAccessory"] = view.dropdown("Filter by category", &category, "category", options);
    view.finish(state, "Django Packages", root)
}

fn row(view: &mut ui::View, entry: &Value) -> Value {
    let slug = ui::text(entry, "slug");
    let mut ids = vec![];
    let page = if entry["grid"] == true {
        let page = format!("{SITE}grids/g/{slug}/");
        ids.push(view.action("Open Comparison Grid", "open", page.as_str()));
        page
    } else {
        ids.push(view.action("View Details", "show", slug));
        for (field, title, _) in LINKS {
            ids.push(view.action(title, "package-link", json!({"slug": slug, "field": field})));
        }
        let page = package_page(slug);
        ids.push(view.action("Open DjangoPackages Page", "open", page.as_str()));
        page
    };
    ids.push(view.action("Copy Package URL", "copy", page));
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let mut row = ui::list_item(ui::text(entry, "id"), ui::text(entry, "title"), ui::text(entry, "about"), None, ids);
    let mut accessories = vec![];
    let category = if entry["grid"] == true { "Grid" } else { ui::text(entry, "category") };
    if !category.is_empty() {
        accessories.push(json!({"text": category}));
    }
    if let Some(stars) = entry["stars"].as_u64().filter(|stars| *stars > 0) {
        accessories.push(json!({"text": format!("\u{2605} {}", shared::grouped(stars))}));
    }
    row["props"]["accessories"] = json!(accessories);
    row["props"]["icon"] = json!(if entry["grid"] == true { "List" } else { "Box" });
    row
}

/// The service sends a list, a JSON list inside text, or names between commas.
fn participants(value: &Value) -> Vec<String> {
    let names: Vec<String> = match value {
        Value::Array(names) => names.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        Value::String(text) => serde_json::from_str::<Vec<String>>(text)
            .unwrap_or_else(|_| text.split(',').map(str::to_owned).collect()),
        _ => vec![],
    };
    names.iter().map(|name| ui::clean_line(name, 100)).filter(|name| !name.is_empty()).collect()
}

fn package(state: &mut Value) -> Value {
    let slug = ui::text(state, "open").to_owned();
    let page = package_page(&slug);
    let error = ui::text(state, "packageError").to_owned();
    if !error.is_empty() {
        return shared::trouble_page(ui::View::default(), state, &slug, &error, &page);
    }
    let found = &state["package"];
    let title = Some(ui::clean_line(ui::text(found, "title"), 200)).filter(|t| !t.is_empty()).unwrap_or(slug.clone());
    let mut parts = vec![format!("# {}", ui::escape_markdown(&title))];
    if let Some(notice) = state["packageNotice"].as_str() {
        parts.push(format!("> {}", ui::escape_markdown(notice)));
    }
    let about = ui::bounded(ui::text(found, "repo_description"), 4000);
    parts.push(if about.trim().is_empty() { "No description.".into() } else { ui::escape_markdown(about.trim()) });
    let count = |key: &str| found[key].as_u64().map(shared::grouped);
    let version = ui::clean_line(ui::text(found, "pypi_version"), 60);
    let mut facts = vec![];
    if let Some(stars) = count("repo_watchers") {
        facts.push(format!("- **Stars** {stars}"));
    }
    if let Some(forks) = count("repo_forks") {
        facts.push(format!("- **Forks** {forks}"));
    }
    if !version.is_empty() {
        facts.push(format!("- **Version** {}", ui::escape_markdown(&version)));
    }
    if let Some(commits) = found["commits_over_52"].as_array() {
        let total: u64 = commits.iter().filter_map(Value::as_u64).fold(0, u64::saturating_add);
        facts.push(format!("- **Commits in the last year** {}", shared::grouped(total)));
    }
    if !facts.is_empty() {
        parts.push(format!("## Highlights\n\n{}", facts.join("\n")));
    }
    let people = participants(&found["participants"]);
    if !people.is_empty() {
        let mut line = people.iter().take(10).map(|name| ui::escape_markdown(name)).collect::<Vec<_>>().join(", ");
        if people.len() > 10 {
            line.push_str(&format!(" and {} more", people.len() - 10));
        }
        parts.push(format!("## Participants\n\n{line}"));
    }
    let mut view = ui::View::default();
    let mut ids = vec![];
    for (field, action, _) in LINKS {
        if let Some(link) = normalised(ui::text(found, field)) {
            ids.push(view.action(action, "open", link));
        }
    }
    ids.push(view.action("Open DjangoPackages Page", "open", page.as_str()));
    ids.push(view.action("Copy Package URL", "copy", page.as_str()));
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let root = shared::page(&mut view, parts.join("\n\n"), ids, metadata(found, &page));
    view.finish(state, &title, root)
}

fn metadata(found: &Value, page: &str) -> Vec<Value> {
    let mut rows = vec![];
    let link = |title: &str, name: &Value, folder: &str| {
        let slug = ui::text(name, "slug");
        shared::link("Detail", title, ui::text(name, "title"), &format!("{SITE}{folder}/{slug}/"))
    };
    if found["categoryName"].is_object() {
        rows.push(link("Category", &found["categoryName"], "categories"));
    }
    rows.extend(shared::list(&found["gridNames"]).iter().map(|name| link("Grid", name, "grids/g")));
    rows.push(shared::separator("Detail"));
    for (field, title) in [("repo_url", "Repository"), ("documentation_url", "Documentation"), ("pypi_url", "PyPI")] {
        if let Some(target) = normalised(ui::text(found, field)) {
            let host = target.split("://").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or(&target).to_owned();
            rows.push(shared::link("Detail", title, &host, &target));
        }
    }
    rows.push(shared::link("Detail", "Listing", "djangopackages.org", page));
    let now = chrono::Utc::now();
    for (field, title) in [("last_updated", "Last commit"), ("last_fetched", "Last checked"), ("created", "Added")] {
        let stamp = ui::text(found, field);
        if let Some(ago) = shared::ago(stamp, now) {
            rows.push(shared::label("Detail", title, &format!("{} ({ago})", stamp.split('T').next().unwrap_or_default())));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_keep_packages_and_grids_apart() {
        let row = result(&json!({"slug": "wagtail", "title": "Wagtail\n", "category": "App", "repo_watchers": 5, "item_type": "package"})).unwrap();
        assert_eq!((&row["id"], &row["title"], &row["grid"]), (&json!("package/wagtail"), &json!("Wagtail"), &json!(false)));
        assert_eq!(result(&json!({"slug": "cms", "item_type": "grid"})).unwrap()["title"], "cms");
        for bad in [json!({"slug": "../x"}), json!({"slug": ""}), json!({}), json!(1), json!({"slug": "имя"})] {
            assert!(result(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn participants_come_in_three_shapes() {
        assert_eq!(participants(&json!("[\"a\", \"b\"]")), ["a", "b"]);
        assert_eq!(participants(&json!("a, b,,c")), ["a", "b", "c"]);
        assert_eq!(participants(&json!(["a", 5])), ["a"]);
        assert!(participants(&Value::Null).is_empty() && participants(&json!("")).is_empty());
    }

    #[test]
    fn links_without_a_scheme_are_completed() {
        assert_eq!(normalised("docs.example/x").as_deref(), Some("https://docs.example/x"));
        assert_eq!(normalised("//docs.example").as_deref(), Some("https://docs.example/"));
        assert_eq!(normalised("http://a.example/").as_deref(), Some("http://a.example/"));
        for bad in ["", "  ", "ftp://a.example", "javascript://x"] {
            assert_eq!(normalised(bad), None, "{bad}");
        }
    }
}
