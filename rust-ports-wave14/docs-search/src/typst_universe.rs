//! Typst Universe: the public package index, with each package's own description page.
use crate::{
    docs::{self, Listing, Step},
    markdown,
};
use chrono::DateTime;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PACKAGES: &str = "https://packages.typst.org/preview";
const WEBSITE: &str = "https://typst.app/universe";
const INDEX_LIMIT: usize = 32 * 1024 * 1024;
const README_LIMIT: usize = 2 * 1024 * 1024;
const FILTERS: [(&str, &str); 3] = [("all", "Packages and Templates"), ("packages", "Packages"), ("templates", "Templates")];

fn is_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// "0.10.2" as numbers, so that it counts as newer than "0.9.0".
fn version(raw: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = raw.split('.').map(|part| part.parse().ok()).collect();
    parts.filter(|parts| parts.len() == 3)
}

fn words(value: &Value) -> String {
    docs::list(value).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}

/// "Ann <ann@example.org>" without the address.
fn author(raw: &str) -> String {
    ui::clean_line(raw.split('<').next().unwrap_or_default(), 200)
}

/// The newest version of every package, in the order of the index.
fn latest(index: &[Value]) -> Vec<Value> {
    let mut place: HashMap<&str, usize> = HashMap::new();
    let mut found: Vec<(Vec<u64>, &Value)> = vec![];
    for package in index {
        let (name, Some(version)) = (ui::text(package, "name"), version(ui::text(package, "version"))) else { continue };
        if !is_name(name) {
            continue;
        }
        match place.get(name) {
            Some(at) if found[*at].0 >= version => {}
            Some(at) => found[*at] = (version, package),
            None => {
                place.insert(name, found.len());
                found.push((version, package));
            }
        }
    }
    found.into_iter().map(|(_, package)| entry(package)).collect()
}

fn entry(package: &Value) -> Value {
    let authors: Vec<String> = docs::list(&package["authors"]).iter().filter_map(Value::as_str).map(author).filter(|a| !a.is_empty()).collect();
    json!({
        "title": package["name"],
        "version": package["version"],
        "text": ui::clean_line(ui::text(package, "description"), 500),
        "keywords": format!("{} {}", words(&package["keywords"]), words(&package["categories"])),
        "authors": authors.join(", "),
        "license": ui::text(package, "license"),
        "categories": words(&package["categories"]),
        "repository": web::safe_link(ui::text(package, "repository")),
        "template": package["template"].is_object(),
        "updated": package["updatedAt"].as_i64(),
    })
}

async fn index() -> Result<Vec<Value>, String> {
    let index = docs::get_json(&format!("{PACKAGES}/index.json"), INDEX_LIMIT).await?;
    let found = latest(docs::list(&index));
    if found.is_empty() {
        return Err("The package index of Typst has changed, so no packages were found".into());
    }
    Ok(found)
}

fn actions(view: &mut ui::View, package: &Value) -> Vec<String> {
    let (name, version) = (ui::text(package, "title"), ui::text(package, "version"));
    let mut actions = vec![view.action("Copy Import", "copy", format!("#import \"@preview/{name}:{version}\": *"))];
    if package["template"] == true {
        actions.push(view.action("Copy Template Command", "copy", format!("typst init @preview/{name}:{version}")));
    }
    actions.extend(view.link_actions("Open in Typst Universe", "Copy URL", &format!("{WEBSITE}/package/{name}")));
    if let Some(repository) = package["repository"].as_str() {
        actions.push(view.action("Open Repository", "open", repository));
    }
    actions
}

async fn show_list(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let filter = FILTERS.iter().find(|(id, _)| *id == ui::text(state, "filter")).map_or("all", |(id, _)| id);
    let mut view = ui::View::default();
    let mut listing = Listing {
        title: "Typst Universe",
        placeholder: "Search packages and templates",
        nothing: "No packages",
        dropdown: Some(view.dropdown("Kind", filter, "filter", FILTERS.into_iter())),
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "packages", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, WEBSITE),
    };
    listing.warning = loaded.warning;
    let packages: Vec<Value> = docs::list(&loaded.data)
        .iter()
        .filter(|package| filter == "all" || (package["template"] == true) == (filter == "templates"))
        .cloned()
        .collect();
    docs::show_list(view, state, listing, &packages, |view, package| {
        let mut ids = vec![view.action("Show Details", "details", package.clone())];
        ids.extend(actions(view, package));
        let name = ui::text(package, "title");
        let mut item = ui::list_item(name, name, ui::text(package, "text"), None, ids);
        item["props"]["accessories"] = json!([{"text": ui::text(package, "authors")}, {"tag": ui::text(package, "version")}]);
        item
    })
}

async fn show_package(state: &mut Value, force: bool) -> Value {
    let package = state["screen"]["package"].clone();
    let (name, version) = (ui::text(&package, "title"), ui::text(&package, "version"));
    let readme = docs::page(&format!("{PACKAGES}/readmes/{name}-{version}.md"), README_LIMIT, force).await;
    let mut view = ui::View::default();
    let mut ids = actions(&mut view, &package);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let markdown = match readme {
        Ok(text) => {
            ids.push(refresh);
            // Pictures and links next to the README are not published with the package index.
            let text = markdown::clean(&text, &|target| web::safe_link(target));
            if text.is_empty() { "This package has no description page.".into() } else { ui::bounded(&text, 1_500_000) }
        }
        Err(reason) => {
            ids.insert(0, refresh);
            docs::failure_text("Could not load the description", &reason)
        }
    };
    let mut facts: Vec<Value> = [("Authors", "authors"), ("Version", "version"), ("License", "license"), ("Categories", "categories")]
        .iter()
        .filter(|(_, key)| !ui::text(&package, key).is_empty())
        .map(|(label, key)| docs::fact(label, ui::text(&package, key)))
        .collect();
    if let Some(date) = package["updated"].as_i64().and_then(|at| DateTime::from_timestamp(at, 0)) {
        facts.push(docs::fact("Updated", &date.format("%Y-%m-%d").to_string()));
    }
    facts.extend(package["repository"].as_str().and_then(|url| docs::fact_link("Repository", "Open repository", url)));
    docs::show_page(view, state, name, &markdown, ids, facts)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, _) if verb == "filter" => {
            state["filter"] = docs::chosen(payload).into();
            state["shown"] = docs::PAGE.into();
            false
        }
        Step::Verb(verb, package) if verb == "details" => {
            docs::push(state, json!({"page": true, "package": package}));
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    if state["screen"].is_object() {
        return Ok(show_package(state, force).await);
    }
    Ok(show_list(ctx, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_version_is_kept() {
        let package = |name: &str, version: &str| json!({"name": name, "version": version, "authors": ["Ann <a@b.example>", "<x>"], "keywords": ["a"], "categories": ["b", "c"]});
        let found = latest(&[package("x", "0.9.0"), package("y", "1.0.0"), package("x", "0.10.0"), package("x", "0.2.0"),
            package("bad name\"", "1.0.0"), package("z", "one"), json!({"name": "w"}), json!(null)]);
        let short: Vec<_> = found.iter().map(|p| (ui::text(p, "title"), ui::text(p, "version"))).collect();
        assert_eq!(short, [("x", "0.10.0"), ("y", "1.0.0")]);
        assert_eq!((&found[0]["authors"], &found[0]["keywords"]), (&json!("Ann"), &json!("a b, c")));
        assert_eq!((&found[0]["repository"], &found[0]["template"]), (&Value::Null, &json!(false)));
    }

    #[test]
    fn versions_are_numbers() {
        assert!(version("0.10.0") > version("0.9.9"));
        assert_eq!(version("1.0"), None);
        assert_eq!(version("1.0.0-beta"), None);
    }
}
