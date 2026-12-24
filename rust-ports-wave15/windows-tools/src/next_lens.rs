//! next-lens: API and page routes of a Next.js project, from the next-lens server on this computer.
use crate::kit::{self, effect};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const USUAL_PORT: u16 = 9453;
const START: &str = "npx next-lens@latest raycast";
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// The port from the settings, and whether the setting was usable.
fn port(payload: &Value) -> (u16, bool) {
    let value = &payload["preferences"]["nextLensPort"];
    let text = value.as_str().map_or_else(|| value.as_u64().map(|n| n.to_string()).unwrap_or_default(), |t| t.trim().to_owned());
    match text.parse::<u16>() {
        _ if text.is_empty() => (USUAL_PORT, true),
        Ok(port) if port > 0 => (port, true),
        _ => (USUAL_PORT, false),
    }
}

async fn load(command: &str, payload: &Value, state: &mut Value) {
    let (port, usable) = port(payload);
    state["note"] = if usable { Value::Null } else { json!(format!("The port in the settings is not a number from 1 to 65535, so {USUAL_PORT} is used.")) };
    let page = if command == "list-api-routes" { "routes" } else { "pages" };
    let answer = web::Request::get(format!("http://localhost:{port}/api/{page}")).allow_http().timeout(8).json().await;
    state["error"] = Value::Null;
    state["rows"] = json!([]);
    match answer {
        Ok(Value::Array(rows)) => {
            let good = |row: &Value| row["path"].is_string() && row["file"].is_string();
            state["rows"] = rows.into_iter().filter(good).take(5000).collect();
        }
        Ok(_) => state["error"] = json!("Another program answers on this port. Check the port in the extension settings."),
        Err(reason) => state["error"] = json!(reason),
    }
}

fn methods(row: &Value) -> Vec<&str> {
    let list = row["methods"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let list: Vec<&str> = list.collect();
    // The usual order first, then anything unknown.
    let mut sorted: Vec<&str> = METHODS.into_iter().filter(|m| list.contains(m)).collect();
    sorted.extend(list.iter().copied().filter(|m| !METHODS.contains(m)));
    sorted
}

fn colour(word: &str) -> &'static str {
    match word {
        "GET" | "co-located" => "green",
        "POST" | "inherited" => "blue",
        "PUT" => "orange",
        "PATCH" => "yellow",
        "DELETE" => "red",
        "HEAD" | "OPTIONS" => "purple",
        _ => "secondaryText",
    }
}

fn tag(text: &str, word: &str) -> Value {
    json!({"tag": {"value": text, "color": colour(word)}, "text": text})
}

fn failure(view: &mut View, reason: &str) -> Value {
    let actions = [view.action("Try Again", "reload", Value::Null), view.action("Copy Start Command", "copy", START), view.action("Open Settings", "settings", Value::Null)];
    kit::nothing("next-lens did not answer", &format!("{reason} Run \"{START}\" in the folder of your Next.js project."), &actions)
}

fn draw(command: &str, state: &mut Value) -> Value {
    let api = command == "list-api-routes";
    let title = if api { "API Routes" } else { "Page Routes" };
    let all = state["rows"].as_array().cloned().unwrap_or_default();
    let (query, method) = (ui::text(state, "query").to_owned(), ui::text(state, "method").to_owned());
    let mut view = View::default();
    let fits = |row: &&Value| {
        let known = methods(row);
        (method.is_empty() || known.contains(&method.as_str())) && kit::matches(&query, &format!("{} {}", ui::text(row, "path"), known.join(" ")))
    };
    let found: Vec<&Value> = all.iter().filter(fits).collect();
    let limit = kit::shown(state);
    let mut rows = vec![];
    if let Some(reason) = state["error"].as_str() {
        let reason = format!("{}.", reason.trim_end_matches('.'));
        rows.push(failure(&mut view, &reason));
    } else if found.is_empty() {
        let actions = [view.action("Refresh", "reload", Value::Null)];
        let detail = if all.is_empty() { "next-lens found none in this project." } else { "None fits this search." };
        rows.push(kit::nothing("No routes found", detail, &actions));
    } else {
        for (index, route) in found.iter().take(limit).enumerate() {
            let mut actions = vec![view.action(if api { "Open in IDE" } else { "Open Page in IDE" }, "open", ui::text(route, "file"))];
            let mut notes = vec![];
            if api {
                notes.extend(methods(route).into_iter().take(12).map(|m| tag(m, m)));
            } else {
                for (key, name) in [("loading", "Loading UI"), ("error", "Error UI")] {
                    let status = Some(ui::text(route, key)).filter(|s| !s.is_empty()).unwrap_or("missing");
                    notes.push(tag(&format!("{key}: {status}"), status));
                    let file = ui::text(route, &format!("{key}Path"));
                    if status != "missing" && !file.is_empty() {
                        actions.push(view.action(&format!("Open {name} in IDE"), "open", file));
                    }
                }
            }
            actions.push(view.action("Copy Path", "copy", ui::text(route, "path")));
            actions.push(view.action("Copy File Path", "copy", ui::text(route, "file")));
            actions.push(view.action("Refresh", "reload", Value::Null));
            let mut row = kit::row(&format!("route-{index}"), &ui::clean_line(ui::text(route, "path"), 500), "", "Link", &[], actions);
            row["props"]["accessories"] = json!(notes);
            rows.push(row);
        }
    }
    let mut root = kit::list(if api { "Search API routes" } else { "Search page routes" }, rows, found.len() > limit);
    if api && !all.is_empty() {
        let used: Vec<&str> = METHODS.into_iter().filter(|m| all.iter().any(|row| methods(row).contains(m))).collect();
        let options = [("", "All Methods")].into_iter().chain(used.into_iter().map(|m| (m, m)));
        root["props"]["searchBarAccessory"] = view.dropdown("HTTP Method", &method, "method", options);
    }
    let mut reply = view.finish(state, title, root);
    if let Some(note) = state["note"].take().as_str() {
        reply["effects"] = ui::toast(note, "", false)["effects"].take();
    }
    reply
}

/// The chosen editor: a path, or a name that has to be looked up.
async fn editor(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let chosen = &payload["preferences"]["ideApp"];
    let text = chosen.as_str().unwrap_or_default().trim();
    let (path, name) = if text.contains(['/', '\\']) { (text, "") } else { (ui::text(chosen, "path"), text) };
    let name = if name.is_empty() { ui::text(chosen, "name").trim() } else { name };
    if path.starts_with("shell:AppsFolder\\") || (Path::new(path).is_absolute() && Path::new(path).exists()) {
        return Ok(path.to_owned());
    }
    if path.is_empty() && name.is_empty() {
        return Err("Choose your IDE in the extension settings".into());
    }
    let apps = effect(ctx, "host.apps.list", json!({})).await?;
    let same = |app: &&Value| ui::text(app, "name").eq_ignore_ascii_case(name) && !ui::text(app, "path").is_empty();
    let found = apps.as_array().into_iter().flatten().filter(same).min_by_key(|app| ui::text(app, "path").starts_with("shell:"));
    let known = if name.is_empty() { path } else { name };
    found.map(|app| ui::text(app, "path").to_owned()).ok_or_else(|| format!("{known} was not found. Choose your IDE again in the extension settings."))
}

async fn open(ctx: &ExtensionContext, payload: &Value, file: &str) -> CoreResult {
    if !Path::new(file).is_absolute() || !Path::new(file).is_file() {
        return Err("That file no longer exists. Refresh the list.".into());
    }
    let editor = editor(ctx, payload).await?;
    effect(ctx, "host.shell.openWithApp", json!({"path": file, "appPath": editor})).await?;
    Ok(ui::hud("Opened in your IDE"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
        load(command, payload, state).await;
        return Ok(draw(command, state));
    }
    if op != "extension:invoke-action" {
        return Ok(if kit::moved(op, payload, state) { draw(command, state) } else { sdk::unchanged() });
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "settings" => kit::open_settings(ctx).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "open" => open(ctx, payload, text).await,
        "method" => {
            let method = ui::text(&payload["formValues"], "value");
            state["method"] = json!(Some(method).filter(|m| METHODS.contains(m)).unwrap_or_default());
            state["shown"] = json!(kit::PAGE);
            Ok(draw(command, state))
        }
        _ => {
            load(command, payload, state).await;
            Ok(draw(command, state))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_port_falls_back() {
        let read = |value: Value| port(&json!({"preferences": {"nextLensPort": value}}));
        assert_eq!((read(Value::Null), read(json!("  "))), ((9453, true), (9453, true)));
        assert_eq!((read(json!(" 8080 ")), read(json!(3000))), ((8080, true), (3000, true)));
        for wrong in ["0", "65536", "-1", "порт", "80 80"] {
            assert_eq!(read(json!(wrong)), (9453, false), "{wrong}");
        }
    }

    #[test]
    fn methods_have_a_fixed_order() {
        assert_eq!(methods(&json!({"methods": ["TRACE", "DELETE", 5, "GET"]})), ["GET", "DELETE", "TRACE"]);
        assert!(methods(&json!({})).is_empty());
    }
}
