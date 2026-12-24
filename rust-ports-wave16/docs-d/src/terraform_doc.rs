//! Terraform documentation: providers, versions, pages and their text from the public registry API.
use crate::{
    docs::{self, Listing, Step},
    markdown,
};
use chrono::DateTime;
use serde_json::{json, Value};
use std::{cmp::Reverse, collections::HashSet};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const REGISTRY: &str = "https://registry.terraform.io";
/// The page list of the largest providers takes several megabytes.
const ANSWER_LIMIT: usize = 32 * 1024 * 1024;
const MAX_LIST_PAGES: u64 = 300;
const HISTORY_SIZE: usize = 100;
/// Longer documents are cut, with a note at the end.
const MAX_TEXT: usize = 600_000;

// --- Data ------------------------------------------------------------------------------------

/// "namespace/name", the only shape that may become part of an address.
fn is_name(name: &str) -> bool {
    let part = |part: &str| {
        !part.trim_matches('.').is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    name.split_once('/').is_some_and(|(space, name)| part(space) && part(name))
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
}

fn provider(row: &Value) -> Option<Value> {
    let facts = &row["attributes"];
    let name = Some(ui::text(facts, "full-name")).filter(|name| is_name(name))?;
    let logo = ui::text(facts, "logo-url");
    let logo = if logo.starts_with('/') { format!("{REGISTRY}{logo}") } else { logo.to_owned() };
    Some(json!({
        "title": name,
        "tier": ui::clean_line(ui::text(facts, "tier"), 40),
        "source": web::safe_link(ui::text(facts, "source")).unwrap_or_default(),
        "logo": web::safe_link(&logo),
    }))
}

/// Providers of all pages, the most downloaded first.
fn providers(pages: &[Value]) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut found: Vec<(u64, Value)> = pages
        .iter()
        .flat_map(|page| docs::list(&page["data"]))
        .filter_map(|row| Some((row["attributes"]["downloads"].as_u64().unwrap_or(0), provider(row)?)))
        .filter(|(_, provider)| seen.insert(ui::text(provider, "title").to_owned()))
        .collect();
    found.sort_by_key(|(downloads, _)| Reverse(*downloads));
    found.into_iter().map(|(_, provider)| provider).collect()
}

async fn load_providers() -> Result<Vec<Value>, String> {
    let address = |page: u64| format!("{REGISTRY}/v2/providers?page%5Bnumber%5D={page}&page%5Bsize%5D=100");
    let first = docs::get_json(&address(1), ANSWER_LIMIT).await?;
    let last = first["meta"]["pagination"]["total-pages"].as_u64().unwrap_or(1).min(MAX_LIST_PAGES);
    let mut pages = vec![first];
    let mut failed = vec![];
    for (page, text) in (2..=last).zip(docs::many((2..=last).map(address).collect(), ANSWER_LIMIT).await) {
        match text.ok().and_then(|text| serde_json::from_str(&text).ok()) {
            Some(data) => pages.push(data),
            None => failed.push(address(page)),
        }
    }
    // One lost answer among many should not cost the whole list.
    for text in docs::many(failed, ANSWER_LIMIT).await {
        pages.push(serde_json::from_str(&text?).map_err(|_| "The registry returned invalid JSON")?);
    }
    let found = providers(&pages);
    if found.is_empty() {
        return Err("The registry lists no providers".into());
    }
    Ok(found)
}

fn day(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw).map(|date| date.format("%b %-d, %Y").to_string()).unwrap_or_default()
}

/// The versions of a provider, the newest first.
fn versions(answer: &Value) -> Vec<Value> {
    let mut found: Vec<(&str, Value)> = docs::list(&answer["included"])
        .iter()
        .filter_map(|row| {
            let facts = &row["attributes"];
            let (id, version, tag) = (ui::text(row, "id"), ui::text(facts, "version"), ui::text(facts, "tag"));
            let title = ui::clean_line(if tag.is_empty() { version } else { tag }, 100);
            let published = ui::text(facts, "published-at");
            (is_id(id) && !version.is_empty())
                .then(|| (published, json!({"id": id, "title": title, "version": version, "tag": tag, "date": day(published)})))
        })
        .collect();
    found.sort_by_key(|(published, _)| Reverse(*published));
    found.into_iter().map(|(_, version)| version).collect()
}

const ORDER: [&str; 4] = ["overview", "guides", "resources", "data-sources"];

fn resources(answer: &Value) -> Vec<Value> {
    let mut found: Vec<Value> = docs::list(&answer["included"])
        .iter()
        .filter_map(|row| {
            let facts = &row["attributes"];
            let (id, slug) = (ui::text(row, "id"), ui::text(facts, "slug"));
            let title = Some(ui::text(facts, "title")).filter(|title| !title.is_empty()).unwrap_or(slug);
            // Some providers list the same page again for other languages.
            let kept = is_id(id) && !title.is_empty() && matches!(ui::text(facts, "language"), "" | "hcl");
            let subcategory = ui::clean_line(ui::text(facts, "subcategory"), 200);
            kept.then(|| {
                json!({
                    "id": id,
                    "title": ui::clean_line(title, 300),
                    "slug": slug,
                    "category": ui::clean_line(ui::text(facts, "category"), 60),
                    "subcategory": subcategory,
                    "subtitle": subcategory,
                    "path": ui::text(facts, "path"),
                })
            })
        })
        .collect();
    let place = |row: &Value| ORDER.iter().position(|name| *name == ui::text(row, "category")).unwrap_or(ORDER.len());
    found.sort_by_cached_key(|row| (place(row), ui::text(row, "category").to_owned(), ui::text(row, "title").to_lowercase()));
    found
}

fn categories(resources: &[Value]) -> Vec<&str> {
    let mut found: Vec<&str> = vec![];
    for category in resources.iter().map(|r| ui::text(r, "category")).filter(|c| !c.is_empty()) {
        if !found.contains(&category) {
            found.push(category);
        }
    }
    found
}

/// Adds path segments to an address; each one is encoded.
fn address(base: &str, segments: &[&str]) -> String {
    let Ok(mut url) = url::Url::parse(base) else { return base.to_owned() };
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().extend(segments);
    }
    url.into()
}

fn website(provider: &Value, version: &str, resource: Option<&Value>) -> String {
    let base = format!("{REGISTRY}/providers/{}", ui::text(provider, "title"));
    match resource {
        Some(r) if !matches!(ui::text(r, "category"), "" | "overview") => {
            address(&base, &[version, "docs", ui::text(r, "category"), ui::text(r, "slug")])
        }
        _ => address(&base, &[version, "docs"]),
    }
}

/// The file in the repository of the provider. The registry only reads repositories on GitHub.
fn raw_file(provider: &Value, version: &Value, resource: &Value) -> Option<String> {
    let repository = ui::text(provider, "source").strip_prefix("https://github.com/")?.trim_end_matches('/');
    let (tag, path) = (ui::text(version, "tag"), ui::text(resource, "path"));
    if tag.is_empty() || path.is_empty() || !is_name(repository) {
        return None;
    }
    let segments: Vec<&str> = std::iter::once(tag).chain(path.split('/')).collect();
    Some(address(&format!("https://raw.githubusercontent.com/{repository}"), &segments))
}

/// The text of a page without its header, with the marks for notes turned into quotes.
fn readable(source: &str) -> String {
    let source = source.trim_start_matches('\u{feff}').trim_start();
    let body = source
        .strip_prefix("---")
        .filter(|rest| rest.starts_with(['\n', '\r']))
        .and_then(|rest| rest.split_once("\n---").map(|(_, body)| body.trim_start_matches('-')))
        .unwrap_or(source);
    let cut = body.len() > MAX_TEXT;
    let mut text = String::with_capacity(body.len().min(MAX_TEXT) + 200);
    let mut in_code = false;
    for line in ui::bounded(body, MAX_TEXT).lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        }
        match ["~>", "->", "!>"].iter().find_map(|mark| line.strip_prefix(*mark)).filter(|_| !in_code) {
            // The empty line keeps the note out of the paragraph before it.
            Some(note) => text.push_str(&format!("\n> {}", note.trim_start())),
            None => text.push_str(line),
        }
        text.push('\n');
    }
    if cut {
        text.push_str("\n\nThis page is very long and was cut here. The website has all of it.\n");
    }
    markdown::clean(&text, &web::safe_link)
}

async fn load_text(resource: &Value, raw: Option<&str>, force: bool) -> Result<String, String> {
    let address = format!("{REGISTRY}/v2/provider-docs/{}", ui::text(resource, "id"));
    let answer = docs::page(&address, ANSWER_LIMIT, force).await.and_then(|text| {
        let answer: Value = serde_json::from_str(&text).map_err(|_| "The registry returned invalid JSON")?;
        let content = ui::text(&answer["data"]["attributes"], "content");
        if content.trim().is_empty() { Err("The registry has no text for this page".into()) } else { Ok(content.to_owned()) }
    });
    match (answer, raw) {
        (Ok(text), _) => Ok(readable(&text)),
        (Err(reason), Some(raw)) => docs::page(raw, ANSWER_LIMIT, force).await.map(|text| readable(&text)).map_err(|_| reason),
        (Err(reason), None) => Err(reason),
    }
}

// --- History ---------------------------------------------------------------------------------

fn same_page(a: &Value, b: &Value) -> bool {
    ui::text(&a["provider"], "title") == ui::text(&b["provider"], "title")
        && a["version"]["id"] == b["version"]["id"]
        && a["resource"]["id"] == b["resource"]["id"]
}

fn add_to_history(history: &mut Vec<Value>, visit: Value) {
    history.retain(|known| !same_page(known, &visit));
    history.insert(0, visit);
    history.truncate(HISTORY_SIZE);
}

async fn record(ctx: &ExtensionContext, visit: Value) {
    // A page is worth reading even when the history cannot be saved.
    let _ = sdk::update_store(ctx, "history", move |store| {
        let mut history = docs::list(&store["pages"]).to_vec();
        add_to_history(&mut history, visit);
        *store = json!({"pages": history});
        Ok(())
    })
    .await;
}

async fn show_history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, "history").await?;
    let rows: Vec<Value> = docs::list(&store["pages"])
        .iter()
        .map(|visit| {
            let (provider, version, resource) = (&visit["provider"], &visit["version"], &visit["resource"]);
            json!({
                "title": resource["title"],
                "subtitle": format!("{} {}", ui::text(provider, "title"), ui::text(version, "version")),
                "keywords": format!("{} {}", ui::text(resource, "category"), ui::text(resource, "subcategory")),
                "visit": visit,
            })
        })
        .collect();
    let listing = Listing {
        title: "Terraform Doc History",
        placeholder: "Search the pages you opened",
        nothing: "Pages you open in Terraform Doc will be listed here",
        offline: true,
        ..Listing::default()
    };
    Ok(docs::show_list(ui::View::default(), state, listing, &rows, |view, row| {
        let visit = &row["visit"];
        let actions = page_actions(view, visit, true);
        let id = format!("{}/{}", ui::text(&visit["version"], "id"), ui::text(&visit["resource"], "id"));
        let kind = ui::text(&visit["resource"], "category");
        let mut item = ui::list_item(&id, ui::text(row, "title"), ui::text(row, "subtitle"), Some(kind), actions);
        item["props"]["icon"] = visit["provider"]["logo"].clone();
        item
    }))
}

// --- Screens ---------------------------------------------------------------------------------

/// The actions for one page of documentation. `visit` holds its provider, version and resource.
fn page_actions(view: &mut ui::View, visit: &Value, can_show: bool) -> Vec<String> {
    let (provider, version, resource) = (&visit["provider"], &visit["version"], &visit["resource"]);
    let mut actions = vec![];
    if can_show {
        actions.push(view.action("Show Documentation", "page", visit.clone()));
    }
    actions.push(view.action("Open in Browser", "open", website(provider, ui::text(version, "version"), Some(resource))));
    if let Some(raw) = raw_file(provider, version, resource) {
        actions.push(view.action("Open Raw Doc in Browser", "open", raw));
    }
    actions
}

async fn show_providers(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let view = ui::View::default();
    let mut listing =
        Listing { title: "Terraform Doc", placeholder: "Search providers", nothing: "No providers", ..Listing::default() };
    // The complete list takes many requests and changes slowly.
    let loaded = match docs::cached(ctx, "providers", 7, force, load_providers()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, &format!("{REGISTRY}/browse/providers")),
    };
    listing.warning = loaded.warning;
    docs::show_list(view, state, listing, docs::list(&loaded.data), |view, provider| {
        let name = ui::text(provider, "title");
        let screen = json!({"kind": "versions", "provider": provider});
        let actions = vec![
            view.action("Show Versions", "screen", screen),
            view.action("Open in Browser", "open", format!("{REGISTRY}/providers/{name}")),
        ];
        let mut row = ui::list_item(name, name, "", Some(ui::text(provider, "tier")), actions);
        row["props"]["icon"] = provider["logo"].clone();
        row
    })
}

async fn answer(url: &str, force: bool) -> CoreResult {
    let text = docs::page(url, ANSWER_LIMIT, force).await?;
    serde_json::from_str(&text).map_err(|_| "The registry returned invalid JSON".into())
}

async fn show_versions(state: &mut Value, force: bool) -> Value {
    let provider = state["screen"]["provider"].clone();
    let name = ui::text(&provider, "title");
    let view = ui::View::default();
    let listing =
        Listing { title: name, placeholder: "Search versions", nothing: "No versions", back: true, ..Listing::default() };
    match answer(&format!("{REGISTRY}/v2/providers/{name}?include=provider-versions"), force).await {
        Err(reason) => docs::show_failure(view, state, listing, &reason, &format!("{REGISTRY}/providers/{name}")),
        Ok(answer) => docs::show_list(view, state, listing, &versions(&answer), |view, version| {
            let screen = json!({"kind": "resources", "provider": provider, "version": version});
            let actions = vec![
                view.action("Show Pages", "screen", screen),
                view.action("Open in Browser", "open", website(&provider, ui::text(version, "version"), None)),
            ];
            let mut row = ui::list_item(ui::text(version, "id"), ui::text(version, "title"), "", Some(ui::text(version, "date")), actions);
            row["props"]["icon"] = provider["logo"].clone();
            row
        }),
    }
}

async fn show_resources(state: &mut Value, force: bool) -> Value {
    let (provider, version) = (state["screen"]["provider"].clone(), state["screen"]["version"].clone());
    let title = format!("{} {}", ui::text(&provider, "title"), ui::text(&version, "version"));
    let mut view = ui::View::default();
    let mut listing =
        Listing { title: &title, placeholder: "Search pages", nothing: "No pages", back: true, ..Listing::default() };
    let url = format!("{REGISTRY}/v2/provider-versions/{}?include=provider-docs", ui::text(&version, "id"));
    let mut found = match answer(&url, force).await {
        Ok(answer) => resources(&answer),
        Err(reason) => {
            let link = website(&provider, ui::text(&version, "version"), None);
            return docs::show_failure(view, state, listing, &reason, &link);
        }
    };
    let known = categories(&found);
    let selected = Some(ui::text(&state["screen"], "category")).filter(|c| known.contains(c)).unwrap_or("all").to_owned();
    let options = std::iter::once(("all", "All")).chain(known.iter().map(|c| (*c, *c)));
    listing.dropdown = Some(view.dropdown("Kind of Page", &selected, "category", options));
    if selected != "all" {
        found.retain(|resource| ui::text(resource, "category") == selected);
    }
    for resource in &mut found {
        resource["section"] = resource["category"].clone();
    }
    docs::show_list(view, state, listing, &found, |view, resource| {
        let visit = json!({"provider": provider, "version": version, "resource": resource});
        let actions = page_actions(view, &visit, true);
        let kind = ui::text(resource, "category");
        let mut row = ui::list_item(ui::text(resource, "id"), ui::text(resource, "title"), ui::text(resource, "subtitle"), Some(kind), actions);
        row["props"]["icon"] = "Document".into();
        row
    })
}

async fn show_page(state: &mut Value, force: bool) -> Value {
    let visit = state["screen"]["visit"].clone();
    let title = ui::text(&visit["resource"], "title");
    let raw = raw_file(&visit["provider"], &visit["version"], &visit["resource"]);
    let text = load_text(&visit["resource"], raw.as_deref(), force).await;
    let mut view = ui::View::default();
    let mut actions = page_actions(&mut view, &visit, false);
    let text = text.unwrap_or_else(|reason| {
        actions.insert(0, view.action("Refresh", "refresh", Value::Null));
        docs::failure_text(title, &reason)
    });
    docs::show_page(view, state, title, &text, actions)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) => match verb.as_str() {
            "screen" => {
                docs::push(state, data);
                false
            }
            "page" => {
                record(ctx, data.clone()).await;
                docs::push(state, json!({"page": true, "kind": "page", "visit": data}));
                false
            }
            "category" => {
                state["screen"]["category"] = docs::chosen(payload).into();
                state["shown"] = docs::PAGE.into();
                false
            }
            _ => return Ok(sdk::unchanged()),
        },
    };
    match ui::text(&state["screen"], "kind") {
        "versions" => Ok(show_versions(state, force).await),
        "resources" => Ok(show_resources(state, force).await),
        "page" => Ok(show_page(state, force).await),
        _ if command == "list_history" => show_history(ctx, state).await,
        _ => Ok(show_providers(ctx, state, force).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(id: usize) -> Value {
        json!({"provider": {"title": "a/b"}, "version": {"id": "1"}, "resource": {"id": id.to_string()}})
    }

    #[test]
    fn providers_are_sorted_and_checked() {
        let row = |name: &str, downloads: u64, logo: &str| {
            json!({"attributes": {"full-name": name, "downloads": downloads, "logo-url": logo, "tier": "official", "source": "https://github.com/a/b"}})
        };
        let found = providers(&[
            json!({"data": [row("a/small", 1, "/images/a.svg"), row("../x", 9, ""), row("a/b/c", 9, "")]}),
            json!({"data": [row("a/big", 5, "https://i.example/b"), row("a/small", 1, "")]}),
            json!({"error": true}),
        ]);
        assert_eq!(found.iter().map(|p| ui::text(p, "title")).collect::<Vec<_>>(), ["a/big", "a/small"]);
        assert_eq!(found[1]["logo"], "https://registry.terraform.io/images/a.svg");
    }

    #[test]
    fn versions_start_with_the_newest() {
        let row = |id: &str, version: &str, at: &str| json!({"id": id, "attributes": {"version": version, "tag": format!("v{version}"), "published-at": at}});
        let found = versions(&json!({"included": [
            row("1", "1.0.0", "2020-01-02T00:00:00Z"), row("2", "2.0.0", "2023-12-15T02:15:00Z"), row("../3", "3.0.0", ""), row("4", "4.0.0", ""),
        ]}));
        assert_eq!(found[0], json!({"id": "2", "title": "v2.0.0", "version": "2.0.0", "tag": "v2.0.0", "date": "Dec 15, 2023"}));
        assert_eq!(found.iter().map(|v| ui::text(v, "id")).collect::<Vec<_>>(), ["2", "1", "4"]);
        assert!(versions(&json!([])).is_empty());
    }

    #[test]
    fn pages_are_ordered_by_kind() {
        let row = |id: &str, category: &str, title: &str, language: &str| {
            json!({"id": id, "attributes": {"category": category, "title": title, "slug": title, "language": language, "subcategory": null}})
        };
        let found = resources(&json!({"included": [
            row("1", "functions", "arn", "hcl"), row("2", "resources", "b", "hcl"), row("3", "resources", "a", "hcl"),
            row("4", "overview", "index", "hcl"), row("5", "resources", "a", "python"), row("", "resources", "x", "hcl"),
        ]}));
        assert_eq!(found.iter().map(|r| ui::text(r, "id")).collect::<Vec<_>>(), ["4", "3", "2", "1"]);
        assert_eq!(categories(&found), ["overview", "resources", "functions"]);
    }

    #[test]
    fn addresses_are_built_and_encoded() {
        let provider = json!({"title": "hashicorp/aws", "source": "https://github.com/hashicorp/terraform-provider-aws"});
        let version = json!({"version": "5.31.0", "tag": "v5.31.0"});
        let resource = json!({"category": "resources", "slug": "s3 bucket?", "path": "website/docs/r/s3 #.md"});
        assert_eq!(website(&provider, "5.31.0", Some(&resource)), "https://registry.terraform.io/providers/hashicorp/aws/5.31.0/docs/resources/s3%20bucket%3F");
        assert_eq!(website(&provider, "5.31.0", Some(&json!({"category": "overview"}))), "https://registry.terraform.io/providers/hashicorp/aws/5.31.0/docs");
        assert_eq!(
            raw_file(&provider, &version, &resource).as_deref(),
            Some("https://raw.githubusercontent.com/hashicorp/terraform-provider-aws/v5.31.0/website/docs/r/s3%20%23.md")
        );
        assert_eq!(raw_file(&json!({"source": "https://gitlab.com/a/b"}), &version, &resource), None);
    }

    #[test]
    fn text_loses_its_header_and_keeps_code() {
        let source = "---\npage_title: x\n---\n\n# Resource \u{1f642}\n~> **Note** careful\n\n```hcl\n-> kept <b>\n```\n---\nend";
        assert_eq!(readable(source), "# Resource \u{1f642}\n\n> **Note** careful\n\n```hcl\n-> kept <b>\n```\n---\nend");
        assert_eq!(readable("--- not a header"), "--- not a header");
        assert_eq!(readable(""), "");
        let long = readable(&"\u{44f} ".repeat(MAX_TEXT));
        assert!(long.len() < MAX_TEXT + 200 && long.ends_with("has all of it."));
    }

    #[test]
    fn the_history_is_short_and_has_no_doubles() {
        let mut history = vec![];
        for id in 0..150 {
            add_to_history(&mut history, visit(id));
        }
        add_to_history(&mut history, visit(100));
        assert_eq!(history.len(), HISTORY_SIZE);
        assert_eq!((&history[0], &history[1]), (&visit(100), &visit(149)));
    }
}
