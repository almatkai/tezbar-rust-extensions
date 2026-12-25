//! The plugins of Claude Code and Codex, through their own command line programs.
use super::{pop, push, top};
use crate::{program, shared::{self, ACTION, REFRESH, RUN}};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Manage Plugins";
const CLAUDE: &str = "Claude Code";
const CODEX: &str = "Codex";
const HOSTS: [&str; 2] = [CLAUDE, CODEX];

async fn call(name: &str, args: &[&str]) -> Result<String, String> {
    let folders = program::folders(vec![]);
    let found = program::find(name, &folders).ok_or_else(|| format!("The {name} program was not found"))?;
    let output = program::run(&found, args, &folders, &[("NO_COLOR", "1")], Duration::from_secs(45)).await?;
    if output.ok { Ok(output.stdout) } else { Err(output.reason(&format!("{name} reported a problem without a reason"))) }
}

fn claude_rows(text: &str) -> Option<Vec<Value>> {
    let rows: Vec<Value> = serde_json::from_str(text.trim()).ok()?;
    let row = |row: &Value| {
        let id = row["id"].as_str()?;
        Some(json!({
            "host": CLAUDE, "id": id, "name": id.split('@').next(), "version": row["version"].as_str(), "scope": row["scope"].as_str(),
            "project": row["projectPath"].as_str(), "market": id.split_once('@').map(|(_, market)| market),
            "enabled": row["enabled"].as_bool(), "path": row["installPath"].as_str(),
        }))
    };
    Some(rows.iter().filter_map(row).collect())
}

fn codex_rows(text: &str) -> Option<Vec<Value>> {
    let reply: Value = serde_json::from_str(text.trim()).ok()?;
    let row = |row: &Value| {
        let id = row["pluginId"].as_str()?;
        let source = &row["source"];
        Some(json!({
            "host": CODEX, "id": id, "name": row["name"].as_str().or(id.split('@').next()), "version": row["version"].as_str(),
            "market": row["marketplaceName"].as_str(), "enabled": row["enabled"].as_bool(),
            "path": source["path"].as_str().filter(|_| source["source"] == "local"),
        }))
    };
    Some(reply["installed"].as_array()?.iter().filter_map(row).collect())
}

async fn load(state: &mut Value) {
    let args = ["plugin", "list", "--json"];
    let (claude, codex) = tokio::join!(call("claude", &args), call("codex", &args));
    let odd = || "It printed a list that cannot be read".to_owned();
    let results = [
        claude.and_then(|text| claude_rows(&text).ok_or_else(odd)),
        codex.and_then(|text| codex_rows(&text).ok_or_else(odd)),
    ];
    let (mut plugins, mut errors) = (vec![], vec![]);
    for (host, result) in HOSTS.iter().zip(results) {
        match result {
            Ok(rows) => plugins.extend(rows),
            Err(reason) => errors.push(json!({"host": host, "reason": reason})),
        }
    }
    state["plugins"] = json!(plugins);
    state["errors"] = json!(errors);
}

fn key(plugin: &Value) -> String {
    ["host", "id", "scope", "project"].map(|name| ui::text(plugin, name)).join(":")
}

/// The program and its arguments for a change, if it can be made from here.
fn command<'a>(plugin: &'a Value, change: &'a str) -> Option<(&'static str, Vec<&'a str>)> {
    let id = ui::text(plugin, "id");
    if !super::cli::safe_argument(id) {
        return None;
    }
    match (ui::text(plugin, "host"), change) {
        // Other scopes belong to a project, and the program has to run in its folder.
        (CLAUDE, _) if plugin["scope"] != "user" => None,
        (CLAUDE, "remove") => Some(("claude", vec!["plugin", "uninstall", id, "--scope", "user", "--keep-data", "--json"])),
        (CLAUDE, change) => Some(("claude", vec!["plugin", change, id, "--scope", "user", "--json"])),
        (CODEX, "remove") => Some(("codex", vec!["plugin", "remove", id, "--json"])),
        _ => None,
    }
}

fn status(plugin: &Value) -> (&'static str, &'static str) {
    match plugin["enabled"].as_bool() {
        Some(true) => ("Enabled", "raycast-green"),
        Some(false) => ("Disabled", "raycast-orange"),
        None => ("Unknown", "raycast-secondary-text"),
    }
}

fn actions(view: &mut View, plugin: &Value) -> Vec<String> {
    let mut ids = vec![];
    let path = ui::text(plugin, "path");
    if !path.is_empty() {
        ids.push(view.action("Show in File Manager", "reveal", path));
    }
    ids.push(view.action("Copy Plugin ID", "copy", ui::text(plugin, "id")));
    if !path.is_empty() {
        ids.push(view.action("Copy Plugin Path", "copy", path));
    }
    if let Some(enabled) = plugin["enabled"].as_bool() {
        let (change, title) = if enabled { ("disable", "Disable Plugin") } else { ("enable", "Enable Plugin") };
        if command(plugin, change).is_some() {
            ids.push(view.action(title, change, plugin.clone()));
        }
    }
    if command(plugin, "remove").is_some() {
        ids.push(view.action("Remove Plugin", "remove", plugin.clone()));
        shared::shortcut(view, &["ctrl"], "x");
    }
    ids.push(view.action("Refresh Plugins", "refresh", Value::Null));
    shared::shortcut(view, &["cmd"], "r");
    ids
}

fn detail(state: &mut Value, plugin: &Value) -> Value {
    let mut view = View::default();
    let name = ui::text(plugin, "name").to_owned();
    let (back, ids) = (view.callback("back", Value::Null), actions(&mut view, plugin));
    let fields = [
        ("Host", ui::text(plugin, "host")), ("Status", status(plugin).0), ("ID", ui::text(plugin, "id")), ("Version", ui::text(plugin, "version")),
        ("Scope", ui::text(plugin, "scope")), ("Project", ui::text(plugin, "project")), ("Marketplace", ui::text(plugin, "market")), ("Location", ui::text(plugin, "path")),
    ];
    let lines = fields.iter().filter(|(_, text)| !text.is_empty()).map(|(label, text)| format!("**{label}:** {}", ui::escape_markdown(&shared::glimpse(text, 1000))));
    let mut markdown = format!("# {}\n\n{}", ui::escape_markdown(&name), lines.collect::<Vec<_>>().join("\n\n"));
    if plugin["host"] == CLAUDE && plugin["scope"] != "user" {
        markdown.push_str("\n\nThis plugin belongs to a project. Open the project in Claude Code to change it.");
    }
    let root = ui::node("Detail", json!({"navigationTitle": name, "backActionId": back, "markdown": markdown, "actionIds": ids}), vec![]);
    shared::finish(view, state, &name, root)
}

fn draw(state: &mut Value) -> Value {
    let plugins = state["plugins"].as_array().cloned().unwrap_or_default();
    if let Some(open) = top(state).filter(|screen| screen["screen"] == "plugin") {
        if let Some(plugin) = plugins.iter().find(|plugin| key(plugin) == ui::text(open, "key")).cloned() {
            return detail(state, &plugin);
        }
        pop(state);
    }
    let mut view = View::default();
    let host = ui::text(state, "host").to_owned();
    let accessory = view.dropdown("Filter by Host", &host, "host", [("", "All Hosts"), (CLAUDE, CLAUDE), (CODEX, CODEX)].into_iter());
    let mut children = vec![];
    for name in HOSTS.iter().filter(|name| host.is_empty() || host == **name) {
        let own: Vec<&Value> = plugins.iter().filter(|plugin| plugin["host"] == **name).collect();
        let rows: Vec<Value> = own
            .iter()
            .take(300)
            .map(|plugin| {
                let mut ids = vec![view.action("View Plugin Details", "details", key(plugin))];
                ids.extend(actions(&mut view, plugin));
                let project = ui::text(plugin, "project").rsplit(['/', '\\']).next().unwrap_or_default();
                let subtitle = if project.is_empty() { ui::text(plugin, "id") } else { project };
                let mut row = ui::list_item(&key(plugin), &ui::clean_line(ui::text(plugin, "name"), 200), &ui::clean_line(subtitle, 200), None, ids);
                let (label, tint) = status(plugin);
                let texts = ["scope", "version"].map(|name| ui::text(plugin, name)).into_iter().filter(|text| !text.is_empty()).map(|text| json!({"text": shared::glimpse(text, 60)}));
                row["props"]["accessories"] = json!(texts.chain([json!({"tag": {"value": label, "color": tint}})]).collect::<Vec<_>>());
                row["props"]["icon"] = shared::icon("Box", if plugin["enabled"] == false { "raycast-secondary-text" } else { "raycast-blue" });
                row["props"]["keywords"] = json!([plugin["id"], plugin["host"], ui::text(plugin, "market"), ui::text(plugin, "project")]);
                row
            })
            .collect();
        if !rows.is_empty() {
            children.push(ui::section(&format!("{name} — {} installed", own.len()), rows));
        }
    }
    let refresh = view.action("Refresh Plugins", "refresh", Value::Null);
    for error in state["errors"].as_array().into_iter().flatten() {
        let name = ui::text(error, "host");
        let mut row = ui::list_item(&format!("error-{name}"), &format!("The plugins of {name} could not be loaded"), ui::text(error, "reason"), None, vec![refresh.clone()]);
        row["props"]["icon"] = shared::icon("Warning", "raycast-orange");
        children.push(ui::section(&format!("{name} Unavailable"), vec![row]));
    }
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Installed Plugins", "Claude Code and Codex have no plugins that match.", &[refresh]));
    }
    let mut root = ui::node("List", json!({"navigationTitle": TITLE, "searchBarPlaceholder": "Search installed plugins", "filtering": true}), children);
    root["props"]["searchBarAccessory"] = accessory;
    shared::finish(view, state, TITLE, root)
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"host": "", "stack": []});
            load(state).await;
        }
        REFRESH => load(state).await,
        ACTION => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "refresh" => load(state).await,
                "host" => state["host"] = json!(ui::text(&payload["formValues"], "value")),
                "details" => push(state, json!({"screen": "plugin", "key": text})),
                "back" => pop(state),
                "copy" => return ui::copy_text(ctx, text, "Copied to the clipboard").await,
                "reveal" => {
                    ctx.host("host.shell.reveal", json!({"path": text})).await?;
                    return Ok(sdk::unchanged());
                }
                "enable" | "disable" | "remove" => {
                    let (name, host) = (ui::text(&data, "name"), ui::text(&data, "host"));
                    if verb == "remove" {
                        let message = if host == CLAUDE { "It is uninstalled for your user. The data it has saved is kept." } else { "The plugin and its local copy are removed." };
                        if !shared::confirm(ctx, &format!("Remove {} from {host}?", shared::glimpse(name, 100)), message, "Remove Plugin").await? {
                            return Ok(sdk::unchanged());
                        }
                    }
                    let (program, args) = command(&data, &verb).ok_or("This plugin cannot be changed from here")?;
                    call(program, &args).await?;
                    load(state).await;
                    let done = match verb.as_str() {
                        "enable" => "Plugin enabled",
                        "disable" => "Plugin disabled",
                        _ => "Plugin removed",
                    };
                    return Ok(shared::with_notice(draw(state), done, true));
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_read_and_odd_ones_refused() {
        let rows = claude_rows(r#"[{"id":"a@m","version":"1","scope":"user","enabled":true,"installPath":"/x"},{"id":5}]"#).unwrap();
        assert_eq!((rows.len(), &rows[0]["name"], &rows[0]["market"]), (1, &json!("a"), &json!("m")));
        let rows = codex_rows(r#"{"installed":[{"pluginId":"b@m","source":{"source":"git","path":"/y"}}]}"#).unwrap();
        assert_eq!((&rows[0]["name"], &rows[0]["path"], status(&rows[0]).0), (&json!("b"), &Value::Null, "Unknown"));
        assert!(claude_rows("{}").is_none() && codex_rows("[]").is_none() && codex_rows("").is_none());
    }

    #[test]
    fn only_own_plugins_can_be_changed() {
        let plugin = |host: &str, scope: &str, id: &str| json!({"host": host, "scope": scope, "id": id});
        assert_eq!(command(&plugin(CLAUDE, "user", "a@m"), "disable").unwrap().1, ["plugin", "disable", "a@m", "--scope", "user", "--json"]);
        assert!(command(&plugin(CLAUDE, "project", "a@m"), "remove").is_none());
        assert!(command(&plugin(CODEX, "", "a"), "enable").is_none() && command(&plugin(CODEX, "", "a"), "remove").is_some());
        assert!(command(&plugin(CODEX, "", "--all"), "remove").is_none() && command(&plugin(CODEX, "", "a&b"), "remove").is_none());
    }
}
