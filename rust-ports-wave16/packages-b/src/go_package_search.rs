//! Go Package Search: pkg.go.dev through its JSON API.
use crate::kit::{self, Found, Spec};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://pkg.go.dev";
const SPEC: Spec = Spec {
    title: "Search Go Packages",
    placeholder: "Search Go packages",
    hint: "Type a package name, such as gin",
};

fn read(reply: &Value) -> Result<Found, String> {
    // Without results the list is null, but the total is always there.
    if !reply["total"].is_number() {
        return Err("pkg.go.dev returned an unexpected answer".into());
    }
    let rows = kit::list(&reply["items"])
        .iter()
        .filter(|item| !ui::text(item, "packagePath").is_empty())
        .map(|item| {
            json!({
                "path": kit::line(item, "packagePath", 500),
                "standard": item["modulePath"] == "std",
                "version": kit::line(item, "version", 60),
                "about": kit::line(item, "synopsis", 600),
                "importers": item["importedByCounts"]["packages"].as_u64().unwrap_or_default(),
            })
        })
        .collect();
    Ok(Found { rows, more: false })
}

async fn search(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    let found = if query.is_empty() {
        Ok(Found { rows: vec![], more: false })
    } else {
        let url = kit::address(&format!("{SITE}/v1/search"), &[("q", &query), ("limit", "25")]);
        // A search that nobody made recently can take half a minute.
        web::Request::get(url).timeout(45).json().await.and_then(|reply| read(&reply))
    };
    kit::keep(state, found);
}

/// `gin` for `github.com/gin-gonic/gin`; a major version such as `/v2` is not the name.
fn name(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or(path);
    let is_version = last.strip_prefix('v').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if is_version { parts.next().unwrap_or(last) } else { last }
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let (title, url) = if query.is_empty() {
        ("Open pkg.go.dev".to_owned(), SITE.to_owned())
    } else {
        (format!("Search \u{201c}{}\u{201d}", kit::short(&query, 60)), kit::address(&format!("{SITE}/search"), &[("q", &query)]))
    };
    let said = match state["error"].as_str() {
        Some(reason) => format!("Search failed: {reason}"),
        None if query.is_empty() => String::new(),
        None => "on pkg.go.dev".into(),
    };
    let open = view.action("Open in Browser", "open", url);
    let website = kit::row("website", "raycast-MagnifyingGlass", &title, &said, &[], vec![open]);
    let rows: Vec<Value> = kit::list(&state["rows"])
        .iter()
        .map(|package| {
            let path = ui::text(package, "path");
            let mut actions = vec![];
            kit::open(&mut view, &mut actions, "Open in Browser", &format!("{SITE}/{}", kit::path(path)));
            actions.push(view.action("Copy Package Path", "copy", path));
            let standard = package["standard"] == true;
            if !standard {
                actions.push(view.action("Copy Download Command", "copy", format!("go get {path}")));
            }
            let importers = package["importers"].as_u64().filter(|n| *n > 0);
            let importers = importers.map(|n| format!("{} importers", kit::compact(n))).unwrap_or_default();
            let notes = [if standard { "standard library" } else { "" }, &importers, ui::text(package, "version")];
            let mut row = kit::row(path, "raycast-Box", name(path), ui::text(package, "about"), &notes, actions);
            if ui::text(package, "about").is_empty() {
                row["props"]["subtitle"] = json!(kit::short(path, 90));
            }
            row
        })
        .collect();
    let mut sections = vec![ui::section("Website", vec![website])];
    sections.extend(kit::rows_for(state, rows));
    kit::results(view, state, &SPEC, sections, json!({}))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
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
    if verb == "refresh" {
        search(state).await;
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_named_without_their_major_version() {
        for (path, expected) in [("github.com/gin-gonic/gin", "gin"), ("github.com/labstack/echo/v4", "echo"),
            ("encoding/json", "json"), ("fmt", "fmt"), ("v2", "v2"), ("a.org/v", "v"), ("", "")] {
            assert_eq!(name(path), expected, "{path}");
        }
    }

    #[test]
    fn answers_are_checked() {
        assert!(read(&json!({"items": null, "total": 0})).unwrap().rows.is_empty());
        assert!(read(&json!({"code": 400, "message": "x"})).is_err());
        let found = read(&json!({"total": 2, "items": [{"packagePath": "encoding/json", "modulePath": "std"}, {}, 7]})).unwrap();
        assert_eq!((found.rows.len(), &found.rows[0]["standard"]), (1, &json!(true)));
    }
}
