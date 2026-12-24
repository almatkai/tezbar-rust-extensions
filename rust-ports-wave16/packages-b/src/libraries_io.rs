//! Libraries.io: search packages of every package manager, list the managers, and list the
//! packages the user watches. Every request needs the user's own API key.
use crate::kit::{self, Found, Spec};
use serde_json::{json, Value};
use std::cmp::Reverse;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://libraries.io";
/// One page of packages comes with every version of each of them.
const LIMIT: usize = 24 * 1024 * 1024;
/// The newest versions kept per package.
const VERSIONS: usize = 200;
const PER_PAGE: usize = 30;

const PACKAGES: Spec = Spec {
    title: "Search Packages",
    placeholder: "Search packages on Libraries.io",
    hint: "Type a package name or what it does",
};
const PLATFORMS: Spec = Spec {
    title: "Show Platforms",
    placeholder: "Filter platforms",
    hint: "Libraries.io returned no platforms",
};
const SUBSCRIPTIONS: Spec = Spec {
    title: "Show Subscriptions",
    placeholder: "Filter subscriptions",
    hint: "You are not watching any packages on Libraries.io",
};

fn spec(command: &str) -> &'static Spec {
    match command {
        "show-platforms" => &PLATFORMS,
        "show-subscriptions" => &SUBSCRIPTIONS,
        _ => &PACKAGES,
    }
}

async fn call(token: &str, path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    let mut query = query.to_vec();
    query.push(("api_key", token));
    let url = kit::address(&format!("{SITE}/api/{path}"), &query);
    let reply = web::Request::get(url).limit(LIMIT).timeout(30).send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err("Libraries.io rejected the API key. Check it in the extension settings.".into());
    }
    reply.success()?.json()
}

fn package(raw: &Value) -> Option<Value> {
    let name = kit::line(raw, "name", 300);
    if name.is_empty() {
        return None;
    }
    let mut versions: Vec<Value> = kit::list(&raw["versions"])
        .iter()
        .filter(|v| !ui::text(v, "number").is_empty())
        .map(|v| {
            let licence = v["spdx_expression"].as_str().filter(|l| !l.is_empty());
            let licence = licence.or_else(|| v["original_license"].as_str()).unwrap_or_default();
            let day = kit::day(ui::text(v, "published_at")).map(|d| d.format("%b %-d, %Y").to_string());
            json!({"number": kit::line(v, "number", 100), "day": day, "licence": ui::clean_line(licence, 100)})
        })
        .collect();
    let total = versions.len();
    versions.sort_by(|a, b| kit::version_order(ui::text(b, "number"), ui::text(a, "number")));
    versions.truncate(VERSIONS);
    let platform = kit::line(raw, "platform", 60);
    Some(json!({
        "id": format!("{platform}/{name}"), "name": name, "platform": platform,
        "about": kit::line(raw, "description", 600),
        "homepage": raw["homepage"], "repository": raw["repository_url"],
        "manager": raw["package_manager_url"], "download": raw["latest_download_url"],
        "versions": versions, "total": total,
    }))
}

fn read(command: &str, reply: &Value) -> Result<Found, String> {
    let all = reply.as_array().ok_or("Libraries.io returned an unexpected answer")?;
    let rows = match command {
        "show-platforms" => all
            .iter()
            .filter(|p| !ui::text(p, "name").is_empty())
            .map(|p| {
                let language = p["default_language"].as_str().or_else(|| p["defaultLanguage"].as_str()).unwrap_or_default();
                json!({"name": kit::line(p, "name", 60), "about": ui::clean_line(language, 60),
                    "count": p["project_count"].as_u64().unwrap_or_default(), "homepage": p["homepage"]})
            })
            .collect(),
        "show-subscriptions" => all.iter().filter_map(|s| package(&s["project"])).collect(),
        _ => all.iter().filter_map(package).collect(),
    };
    Ok(Found { more: command == "search-packages" && all.len() >= PER_PAGE, rows })
}

async fn fetch(command: &str, token: &str, state: &Value, page: u64) -> Result<Found, String> {
    let reply = match command {
        "show-platforms" => call(token, "platforms", &[]).await?,
        "show-subscriptions" => call(token, "subscriptions", &[]).await?,
        _ => {
            let query = ui::text(state, "query");
            if query.is_empty() {
                return Ok(Found { rows: vec![], more: false });
            }
            let (page, size) = (page.to_string(), PER_PAGE.to_string());
            let mut asked = vec![("q", query), ("page", page.as_str()), ("per_page", size.as_str())];
            let platform = ui::text(state, "platform");
            if !platform.is_empty() {
                asked.push(("platforms", platform));
            }
            call(token, "search", &asked).await?
        }
    };
    read(command, &reply)
}

async fn load(command: &str, token: &str, state: &mut Value) {
    let found = fetch(command, token, state, 1).await;
    kit::keep(state, found);
}

fn setup(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Settings", "settings", Value::Null),
        view.action("Get an API Key", "open", format!("{SITE}/api")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let markdown = "# Add your Libraries.io API key\n\nLibraries.io answers only with a personal key. Sign in at \
        libraries.io, open the API page and copy the key shown there. Then paste it as \"Libraries.io API Key\" in the \
        settings of this extension and press Refresh.";
    // The screen is not a list yet, so that Refresh loads one.
    state["rows"] = Value::Null;
    kit::finish(view, state, "Libraries.io", ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

fn platform_row(view: &mut ui::View, platform: &Value) -> Value {
    let name = ui::text(platform, "name");
    let mut actions = vec![];
    kit::open(view, &mut actions, "Open Libraries.io Page", &format!("{SITE}/{}", kit::path(name)));
    kit::open(view, &mut actions, "Open Homepage", ui::text(platform, "homepage"));
    actions.push(view.action("Copy Platform Name", "copy", name));
    let count = format!("{} packages", kit::thousands(platform["count"].as_u64().unwrap_or_default()));
    kit::row(name, "raycast-Box", name, ui::text(platform, "about"), &[&count], actions)
}

fn package_row(view: &mut ui::View, index: usize, found: &Value) -> Value {
    let (name, platform) = (ui::text(found, "name"), ui::text(found, "platform"));
    let page = format!("{SITE}/{}/{}", sdk::encode_component(&platform.to_lowercase()), sdk::encode_component(name));
    let mut actions = vec![];
    kit::open(view, &mut actions, "Open Libraries.io Page", &page);
    kit::open(view, &mut actions, "Open Homepage", ui::text(found, "homepage"));
    kit::open(view, &mut actions, "Open Repository", ui::text(found, "repository"));
    kit::open(view, &mut actions, "Open Package Manager Page", ui::text(found, "manager"));
    actions.push(view.action("Show Dependencies", "dependencies", index));
    actions.push(view.action("Show Versions", "versions", index));
    kit::open(view, &mut actions, "Download Latest Release", ui::text(found, "download"));
    actions.push(view.action("Copy Package Name", "copy", name));
    kit::row(ui::text(found, "id"), "raycast-Box", name, ui::text(found, "about"), &[platform], actions)
}

fn draw(command: &str, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    // Platforms and subscriptions arrive complete, so the search field filters them.
    let filter = if command == "search-packages" { "" } else { ui::text(state, "query") };
    let rows: Vec<Value> = kit::list(&state["rows"])
        .iter()
        .enumerate()
        .filter(|(_, r)| kit::matches(filter, &[ui::text(r, "name"), ui::text(r, "about"), ui::text(r, "platform")]))
        .take(kit::MOST_ROWS)
        .map(|(index, found)| match command {
            "show-platforms" => platform_row(&mut view, found),
            _ => package_row(&mut view, index, found),
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    let platform = ui::text(state, "platform");
    let props = if command == "search-packages" && !platform.is_empty() {
        json!({"searchBarPlaceholder": format!("Search {platform} packages on Libraries.io")})
    } else {
        json!({})
    };
    kit::results(view, state, spec(command), sections, props)
}

fn versions(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let package = state["package"].clone();
    let filter = ui::text(state, "filter");
    let kept = kit::list(&package["versions"]);
    let found: Vec<&Value> = kept.iter().filter(|v| kit::matches(filter, &[ui::text(v, "number"), ui::text(v, "licence")])).collect();
    let (count, limit) = (found.len(), kit::shown(state));
    let rows: Vec<Value> = found
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(index, version)| {
            let number = ui::text(version, "number");
            let copy = view.action("Copy Version Number", "copy", number);
            let notes = [ui::text(version, "licence"), ui::text(version, "day")];
            kit::row(&format!("version-{index}"), "raycast-Tag", number, "", &notes, vec![copy])
        })
        .collect();
    let total = package["total"].as_u64().unwrap_or_default();
    let mut title = format!("{} on {}", ui::text(&package, "name"), ui::text(&package, "platform"));
    if total > kept.len() as u64 {
        title = format!("{title}: the newest {} of {} versions", kept.len(), kit::thousands(total));
    }
    let sections = if rows.is_empty() { vec![] } else { vec![ui::section(&title, rows)] };
    kit::sublist(view, state, "Versions", count > limit, sections, json!({"searchBarPlaceholder": "Filter versions"}))
}

async fn load_dependencies(token: &str, state: &mut Value) {
    let package = &state["package"];
    let part = |key: &str| sdk::encode_component(ui::text(package, key));
    let path = format!("{}/{}/latest/dependencies", part("platform"), part("name"));
    let found = call(token, &path, &[]).await.and_then(|reply| {
        let all = reply["dependencies"].as_array().ok_or("Libraries.io returned an unexpected answer")?;
        let mut rows: Vec<Value> = all
            .iter()
            .filter(|d| !ui::text(d, "name").is_empty())
            .map(|d| {
                let state = if d["deprecated"] == true { "deprecated" } else if d["outdated"] == true { "outdated" } else { "" };
                json!({"name": kit::line(d, "name", 300), "needs": kit::line(d, "requirements", 200),
                    "kind": kit::line(d, "kind", 60), "state": state})
            })
            .collect();
        rows.sort_by_key(|d| {
            let kind = ui::text(d, "kind");
            (Reverse(kind.eq_ignore_ascii_case("runtime")), kind.to_lowercase(), ui::text(d, "name").to_lowercase())
        });
        Ok(rows)
    });
    (state["dependencies"], state["problem"]) = match found {
        Ok(rows) => (json!(rows), Value::Null),
        Err(reason) => (json!([]), json!(reason)),
    };
}

fn dependencies(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    if let Some(reason) = state["problem"].as_str() {
        let problem = ui::empty("List.EmptyView", "Could not load the dependencies", reason, &[]);
        return kit::sublist(view, state, "Dependencies", false, vec![problem], json!({}));
    }
    let filter = ui::text(state, "filter");
    let all = kit::list(&state["dependencies"]);
    if all.is_empty() {
        let none = ui::empty("List.EmptyView", "No dependencies", "Libraries.io lists none for this package", &[]);
        return kit::sublist(view, state, "Dependencies", false, vec![none], json!({}));
    }
    let found: Vec<&Value> = all.iter().filter(|d| kit::matches(filter, &[ui::text(d, "name"), ui::text(d, "kind")])).collect();
    let (count, limit) = (found.len(), kit::shown(state));
    let rows: Vec<Value> = found
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(index, dependency)| {
            let name = ui::text(dependency, "name");
            let copy = view.action("Copy Package Name", "copy", name);
            let notes = [ui::text(dependency, "needs"), ui::text(dependency, "state"), ui::text(dependency, "kind")];
            kit::row(&format!("dependency-{index}"), "raycast-Box", name, "", &notes, vec![copy])
        })
        .collect();
    let title = format!("{} on {}", ui::text(&state["package"], "name"), ui::text(&state["package"], "platform"));
    let sections = if rows.is_empty() { vec![] } else { vec![ui::section(&title, rows)] };
    kit::sublist(view, state, "Dependencies", count > limit, sections, json!({"searchBarPlaceholder": "Filter dependencies"}))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let token = ui::text(&payload["preferences"], "token").trim();
    if op == kit::ACT {
        let (verb, data) = ui::route(state, payload).unwrap_or_default();
        if let Some(reply) = kit::common(ctx, &verb, &data).await {
            return reply;
        }
        if token.is_empty() {
            return Ok(setup(state));
        }
        match (verb.as_str(), ui::text(state, "screen")) {
            ("versions" | "dependencies", _) => {
                let index = data.as_u64().and_then(|i| usize::try_from(i).ok()).unwrap_or(usize::MAX);
                state["package"] = kit::list(&state["rows"]).get(index).cloned().ok_or("This package is no longer in the list")?;
                kit::enter(state, &verb);
                if verb == "versions" {
                    return Ok(versions(state));
                }
                load_dependencies(token, state).await;
                return Ok(dependencies(state));
            }
            ("refresh", "versions") => return Ok(versions(state)),
            ("refresh", "dependencies") => {
                load_dependencies(token, state).await;
                return Ok(dependencies(state));
            }
            ("refresh", _) => load(command, token, state).await,
            _ => state["screen"] = json!("list"),
        }
        return Ok(draw(command, state));
    }
    if op == kit::RUN {
        state["platform"] = json!(kit::line(&payload["argumentValues"], "platform", 100));
    }
    if kit::above(op, state) {
        if !kit::narrow(op, payload, state) {
            return Ok(sdk::unchanged());
        }
        return Ok(if state["screen"] == "versions" { versions(state) } else { dependencies(state) });
    }
    if op == kit::RUN || (op == kit::SEARCH && command == "search-packages") {
        kit::typing(op, payload, state).await;
        if token.is_empty() {
            return Ok(setup(state));
        }
        load(command, token, state).await;
    } else if op == kit::SEARCH {
        state["query"] = json!(kit::typed(payload));
    } else if op == kit::MORE && !token.is_empty() {
        let found = fetch(command, token, state, kit::next_page(state)).await?;
        kit::append(state, found, "id");
    } else {
        return Ok(sdk::unchanged());
    }
    if token.is_empty() {
        return Ok(setup(state));
    }
    Ok(draw(command, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_sorted_and_limited() {
        let many: Vec<Value> = (0..450).map(|n| json!({"number": format!("1.{n}.0"), "published_at": "2024-01-02T00:00:00.000Z"})).collect();
        let found = package(&json!({"name": "react", "platform": "NPM", "versions": many})).unwrap();
        let versions = kit::list(&found["versions"]);
        assert_eq!((versions.len(), &versions[0]["number"], &found["total"]), (VERSIONS, &json!("1.449.0"), &json!(450)));
        assert_eq!(versions[0]["day"], "Jan 2, 2024");
        assert!(package(&json!({"name": null})).is_none());
    }

    #[test]
    fn each_command_reads_its_own_answer() {
        let platforms = read("show-platforms", &json!([{"name": "NPM", "project_count": 5, "default_language": "JavaScript"}, {}])).unwrap();
        assert_eq!((platforms.rows.len(), &platforms.rows[0]["about"]), (1, &json!("JavaScript")));
        let watched = read("show-subscriptions", &json!([{"project": {"name": "a", "platform": "Pypi"}}, {"project": null}])).unwrap();
        assert_eq!(watched.rows[0]["id"], "Pypi/a");
        assert!(read("search-packages", &json!({"error": "x"})).is_err());
    }
}
