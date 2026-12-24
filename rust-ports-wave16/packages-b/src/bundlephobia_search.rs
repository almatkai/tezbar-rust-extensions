//! Bundlephobia Search: npm packages, and the size each one adds to a bundle.
use crate::kit::{self, Found, Spec};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SPEC: Spec = Spec {
    title: "Search Bundlephobia",
    placeholder: "Type to search a package",
    hint: "Type at least two letters of a package name",
};

/// `git+https://github.com/x/y.git` as a page.
fn page_of(address: &str) -> String {
    let address = address.trim().trim_start_matches("git+").trim_end_matches(".git");
    let address = match address.strip_prefix("git://").or_else(|| address.strip_prefix("ssh://git@")) {
        Some(rest) => format!("https://{rest}"),
        None => address.to_owned(),
    };
    web::safe_link(&address).unwrap_or_default()
}

fn read(reply: &Value) -> Result<Found, String> {
    let found = reply["objects"].as_array().ok_or("npm returned an unexpected answer")?;
    let rows = found
        .iter()
        .map(|entry| &entry["package"])
        .filter(|package| !ui::text(package, "name").is_empty())
        .map(|package| {
            let link = |key: &str| page_of(ui::text(&package["links"], key));
            json!({
                "name": kit::line(package, "name", 250), "version": kit::line(package, "version", 100),
                "about": kit::line(package, "description", 1000),
                "npm": link("npm"), "homepage": link("homepage"), "repository": link("repository"),
            })
        })
        .collect();
    Ok(Found { rows, more: false })
}

async fn search(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    let found = if query.chars().count() < 2 {
        Ok(Found { rows: vec![], more: false })
    } else {
        let url = kit::address("https://registry.npmjs.org/-/v1/search", &[("text", &query), ("size", "25")]);
        web::Request::get(url).json().await.and_then(|reply| read(&reply))
    };
    kit::keep(state, found);
}

fn page(name: &str) -> String {
    format!("https://bundlephobia.com/package/{}", kit::path(name))
}

/// Bundlephobia counts 1024 bytes to a kilobyte.
fn size(bytes: u64) -> String {
    let (mut value, mut unit) = (bytes as f64, "B");
    for next in ["kB", "MB", "GB"] {
        if value < 1024.0 {
            break;
        }
        (value, unit) = (value / 1024.0, next);
    }
    let text = format!("{value:.2}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    format!("{text} {unit}")
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = kit::list(&state["rows"])
        .iter()
        .map(|package| {
            let name = ui::text(package, "name");
            let actions = vec![
                view.action("Show Details", "details", package.clone()),
                view.action("Open on Bundlephobia", "open", page(name)),
                view.action("Copy URL", "copy", page(name)),
            ];
            kit::row(name, "raycast-Box", name, ui::text(package, "about"), &[ui::text(package, "version")], actions)
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    let mut reply = kit::results(view, state, &SPEC, sections, json!({}));
    if ui::text(state, "query").chars().count() == 1 {
        reply["root"]["children"] = json!([ui::empty("List.EmptyView", SPEC.title, SPEC.hint, &[])]);
    }
    reply
}

async fn measure(name: &str) -> Result<Value, String> {
    let url = kit::address("https://bundlephobia.com/api/size", &[("package", name)]);
    // A package that nobody asked about lately is built first.
    let reply = web::Request::get(url).timeout(60).send().await?;
    let data = reply.json();
    if !reply.ok() {
        let said = data.as_ref().map(|d| kit::plain(ui::text(&d["error"], "message"), 400)).unwrap_or_default();
        if !said.is_empty() && reply.status < 500 && reply.status != 429 {
            return Err(said);
        }
        // The builder reports a package it cannot bundle as a server error with a reason.
        let code = data.as_ref().map(|d| kit::line(&d["error"], "code", 60)).unwrap_or_default();
        if matches!(code.as_str(), "BuildError" | "EntryPointError" | "MissingDependencyError" | "InstallError") {
            return Err(format!("Bundlephobia could not build this package ({code})"));
        }
        return Err(reply.success().err().unwrap_or_default());
    }
    data.and_then(|d| if d["size"].is_u64() { Ok(d) } else { Err("Bundlephobia returned an unexpected answer".into()) })
}

async fn details(state: &mut Value) -> Value {
    state["screen"] = json!("details");
    let package = state["package"].clone();
    let name = ui::text(&package, "name");
    let result = measure(name).await;
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open on Bundlephobia", "open", page(name))];
    for (title, key) in [("Open Repository", "repository"), ("Open npm Page", "npm"), ("Open Homepage", "homepage")] {
        kit::open(&mut view, &mut actions, title, ui::text(&package, key));
    }
    actions.push(view.action("Copy URL", "copy", page(name)));
    let version = result.as_ref().ok().and_then(|d| d["version"].as_str()).unwrap_or_else(|| ui::text(&package, "version"));
    let mut markdown = format!(
        "# {}\n\n{}\n",
        ui::escape_markdown(&format!("{name}@{version}")),
        ui::escape_markdown(ui::text(&package, "about"))
    );
    let mut metadata = vec![];
    for (title, key) in [("Repository", "repository"), ("npm", "npm"), ("Homepage", "homepage")] {
        let target = ui::text(&package, key);
        if !target.is_empty() {
            metadata.push(kit::link("Detail", title, &kit::short(target, 60), target));
        }
    }
    match result {
        Ok(found) => {
            let bytes = |key: &str| size(found[key].as_u64().unwrap_or_default());
            markdown.push_str(&format!("\n## {} minified\n\n## {} minified and gzipped\n", bytes("size"), bytes("gzip")));
            let yes = |value: bool| if value { "Yes" } else { "No" };
            let module = found["hasJSModule"].as_str().is_some_and(|m| !m.is_empty());
            let shakes = module || [&found["hasJSModule"], &found["hasJSNext"], &found["isModuleType"]].iter().any(|v| **v == true);
            // Side effects can also be a list of the files that have some.
            let effects = found["hasSideEffects"].as_array().map_or(found["hasSideEffects"] == true, |files| !files.is_empty());
            metadata.push(kit::separator("Detail"));
            metadata.push(kit::label("Detail", "Tree shakeable", yes(shakes)));
            metadata.push(kit::label("Detail", "Side effects", yes(effects)));
            let count = found["dependencyCount"].as_u64().unwrap_or_default();
            metadata.push(kit::label("Detail", "Dependencies", &kit::thousands(count)));
        }
        Err(reason) => markdown.push_str(&format!(
            "\n## Size not available\n\n{}\n\nPress Refresh to try again.\n",
            ui::escape_markdown(&reason)
        )),
    }
    kit::detail(view, state, name, &markdown, metadata, actions)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::above(op, state) && op != kit::ACT {
        return Ok(sdk::unchanged());
    }
    if kit::typing(op, payload, state).await {
        search(state).await;
        return Ok(draw(state));
    }
    if op != kit::ACT {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(reply) = kit::common(ctx, &verb, &data).await {
        return reply;
    }
    match (verb.as_str(), ui::text(state, "screen")) {
        ("details", _) => {
            state["package"] = data;
            return Ok(details(state).await);
        }
        ("refresh", "details") => return Ok(details(state).await),
        ("refresh", _) => search(state).await,
        _ => state["screen"] = json!("list"),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_the_largest_fitting_unit() {
        for (bytes, said) in [(0, "0 B"), (100, "100 B"), (1023, "1023 B"), (1024, "1 kB"), (12176, "11.89 kB"), (5 << 20, "5 MB"), (u64::MAX, "17179869184 GB")] {
            assert_eq!(size(bytes), said);
        }
    }

    #[test]
    fn repository_addresses_become_pages() {
        for (raw, page) in [("git+https://github.com/x/y.git", "https://github.com/x/y"), ("git://github.com/x/y.git", "https://github.com/x/y"),
            ("git+ssh://git@github.com/x/y.git", "https://github.com/x/y"), ("https://a.org/", "https://a.org/"), ("", ""), ("javascript:1", "")] {
            assert_eq!(page_of(raw), page, "{raw}");
        }
    }

    #[test]
    fn answers_are_checked() {
        assert!(read(&json!({"message": "x"})).is_err());
        let found = read(&json!({"objects": [{"package": {"name": "@a/b", "version": "1"}}, {}]})).unwrap();
        assert_eq!((found.rows.len(), page(ui::text(&found.rows[0], "name"))), (1, "https://bundlephobia.com/package/@a/b".into()));
    }
}
