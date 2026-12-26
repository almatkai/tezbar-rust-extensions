//! Prompts of the open agency-agents collection: browse, read and copy them.
mod library;

use crate::kit::{self, text, After, App, Fault, View, ASIDE};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Agency;

/// The agents of a division, and of one of its groups when the screen names one.
fn members<'a>(screen: &'a Value, group: Option<&str>) -> Vec<&'a Value> {
    kit::array(&screen["agents"]).iter().filter(|agent| group.is_none_or(|group| text(agent, "group") == group)).collect()
}

fn agent_row(agent: &Value, view: &mut View) -> Value {
    let file = text(agent, "file");
    let mut ids = vec![view.action("View Agent", "push", json!({"screen": "prompt", "file": file, "name": agent["name"]}))];
    ids.push(view.action("Copy Agent", "copy-agent", file));
    kit::key(view, &["cmd"], "enter");
    ids.push(view.action("Open With", "push", json!({"screen": "apps", "file": file})));
    let part = |title: &str, name: &str| {
        let value = text(agent, name);
        if value.is_empty() { String::new() } else { format!("{title}{}", kit::quoted(value)) }
    };
    let about = text(agent, "about");
    let about = if about.is_empty() { String::new() } else { format!("*{}*", kit::quoted(about)) };
    let parts = [part("# ", "name"), about, part("## Description\n\n", "description"), part("## Vibe\n\n", "vibe")];
    let markdown = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
    let mut row = kit::row(file, text(agent, "name"), "", text(agent, "icon"), &[], ids);
    row["children"] = json!([ui::node(ASIDE, json!({"markdown": markdown}), vec![])]);
    row
}

fn draw_divisions(screen: &Value, view: &mut View) -> (String, Value) {
    let agents = kit::array(&screen["agents"]);
    let mut divisions: Vec<&str> = agents.iter().map(|agent| text(agent, "division")).collect();
    divisions.sort_unstable();
    divisions.dedup();
    divisions.sort_by_key(|division| library::label(division).to_lowercase());
    let update = |view: &mut View| {
        let id = view.action("Update Agents", "update", Value::Null);
        kit::key(view, &["cmd", "shift"], "u");
        id
    };
    let mut rows = vec![];
    for division in divisions {
        let own: Vec<&Value> = agents.iter().filter(|agent| text(agent, "division") == division).collect();
        let icon = own.first().map(|agent| text(agent, "area")).unwrap_or_default();
        let ids = vec![view.action("Browse Agents", "push", json!({"screen": "division", "division": division})), update(view)];
        rows.push(kit::row(division, &library::label(division), "", icon, &[&kit::count(own.len(), "agent")], ids));
    }
    if rows.is_empty() {
        let id = update(view);
        rows.push(ui::empty("List.EmptyView", "No Agents Yet", "Update the agents to load the newest prompts from GitHub.", &[id]));
    }
    ("AI Agency".into(), ui::node("List", json!({"searchBarPlaceholder": "Browse agents"}), rows))
}

fn draw_division(screen: &Value, view: &mut View) -> (String, Value) {
    let division = text(screen, "division");
    let mut title = library::label(division);
    let mut parts = vec![];
    let mut groups: Vec<&str> = members(screen, None).iter().map(|agent| text(agent, "group")).filter(|group| !group.is_empty()).collect();
    groups.sort_unstable();
    groups.dedup();
    if let Some(group) = screen["group"].as_str() {
        title = library::subgroup(group).0;
        parts.extend(members(screen, Some(group)).into_iter().map(|agent| agent_row(agent, view)));
    } else if division == library::GAMES && !groups.is_empty() {
        let alone: Vec<Value> = members(screen, Some("")).into_iter().map(|agent| agent_row(agent, view)).collect();
        if !alone.is_empty() {
            parts.push(kit::section("Agents", "", alone));
        }
        groups.sort_by_key(|group| library::subgroup(group).0.to_lowercase());
        let rows = groups.into_iter().map(|group| {
            let (label, icon) = library::subgroup(group);
            let id = view.action("Browse Agents", "push", json!({"screen": "division", "division": division, "group": group}));
            kit::row(group, &label, "", icon, &[&kit::count(members(screen, Some(group)).len(), "agent")], vec![id])
        });
        parts.push(kit::section("Sub-Divisions", "", rows.collect()));
    } else {
        parts.extend(members(screen, None).into_iter().map(|agent| agent_row(agent, view)));
    }
    let hint = format!("Search {title} agents");
    (title, ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": hint}), parts))
}

fn draw_apps(screen: &Value, view: &mut View) -> (String, Value) {
    let mut rows = vec![];
    for (index, app) in kit::array(&screen["apps"]).iter().enumerate() {
        let id = view.action("Open With This App", "open-with", json!({"file": screen["file"], "app": app["path"]}));
        rows.push(kit::row(&format!("app-{index}"), text(app, "name"), "", "raycast-document", &[], vec![id]));
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Apps Found", "Tezbar did not find any installed apps.", &[]));
    }
    ("Open With".into(), ui::node("List", json!({"searchBarPlaceholder": "Search apps"}), rows))
}

impl App for Agency {
    fn home(&self) -> Value {
        json!({"screen": "divisions"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let root = library::root(ctx);
        let file = text(screen, "file").to_owned();
        match text(screen, "screen") {
            "prompt" => {
                let prompt = kit::blocking(move || library::prompt(&root, &file)).await?;
                kit::set(screen, "prompt", prompt);
            }
            "apps" => {
                let reply = ctx.host("host.apps.list", json!({})).await?;
                let apps = kit::array(reply.get("apps").unwrap_or(&reply)).iter().filter(|app| !text(app, "path").is_empty() && !text(app, "name").is_empty());
                let mut apps: Vec<Value> = apps.take(1000).map(|app| json!({"name": app["name"], "path": app["path"]})).collect();
                apps.sort_by_cached_key(|app| text(app, "name").to_lowercase());
                kit::set(screen, "apps", apps);
            }
            _ => {
                let from = root.clone();
                let mut agents = kit::blocking(move || Ok(library::agents(&from))).await?;
                if agents.is_empty() {
                    library::sync(ctx).await?;
                    agents = kit::blocking(move || Ok(library::agents(&root))).await?;
                }
                if let Some(division) = screen["division"].as_str() {
                    agents.retain(|agent| text(agent, "division") == division);
                }
                kit::set(screen, "agents", agents);
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "screen") {
            "divisions" => draw_divisions(screen, view),
            "division" => draw_division(screen, view),
            "apps" => draw_apps(screen, view),
            _ => {
                let file = text(screen, "file");
                let ids = vec![view.action("Copy Agent", "copy-agent", file), view.action("Open With", "push", json!({"screen": "apps", "file": file}))];
                // Shown as the page it is; pictures would be loaded from anywhere, so they become links.
                let markdown = kit::plain(text(screen, "prompt"), 400_000).replace("![", "[");
                (text(screen, "name").to_owned(), kit::detail(&markdown, vec![], ids))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb == "update" {
            let files = library::sync(ctx).await?;
            return Ok(After::Changed("Agents Updated".into(), format!("{} loaded", kit::count(files, "file"))));
        }
        let root = library::root(ctx);
        if verb == "open-with" {
            let path = library::path(&root, text(&data, "file"))?;
            let request = json!({"path": path.to_string_lossy(), "appPath": data["app"]});
            ui::checked(ctx.host("host.shell.openWithApp", request).await?, "Tezbar could not open the file with this app")?;
            return Ok(After::Stay);
        }
        let file = data.as_str().unwrap_or_default().to_owned();
        let prompt = kit::blocking(move || library::prompt(&root, &file)).await?;
        ui::checked(sdk::copy(ctx, &prompt).await?, "Tezbar could not write to the clipboard")?;
        // The prompt is there to be pasted somewhere else.
        let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
        Ok(After::Said("Agent Copied".into(), String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "refresh-agents" {
        return kit::serve(&Agency, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let files = library::sync(ctx).await?;
    Ok(sdk::no_view(&format!("Agents updated, {} loaded", kit::count(files, "file"))))
}
