//! Profiles of CC Switch for Claude Code, and its MCP servers.
mod json_file;
mod mcp;
mod profiles;

use crate::{
    kit::{self, Panel},
    vault,
};
use mcp::Server;
use profiles::{Draft, Profile, Store};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const CC_SWITCH: &str = "https://github.com/farion1231/cc-switch";
/// Servers that are switched off, by file.
const PARKED: &str = "disabled-mcp-servers";
const MODELS: [(&str, &str); 5] = [
    ("", "Default of Claude Code"),
    ("claude-fable-5-2", "Claude Fable 5.2"),
    ("claude-opus-5-6", "Claude Opus 5.6"),
    ("claude-sonnet-5-6", "Claude Sonnet 5.6"),
    ("claude-haiku-5-5", "Claude Haiku 5.5"),
];
const KEY_NAMES: [(&str, &str); 2] = [("ANTHROPIC_API_KEY", "API Key"), ("ANTHROPIC_AUTH_TOKEN", "Auth Token")];

fn store() -> Result<Store, String> {
    Ok(Store::new(&kit::home().ok_or("The home folder was not found")?))
}

fn config_path(state: &Value) -> PathBuf {
    let set = ui::text(&state["preferences"], "configPath").trim();
    kit::expand(if set.is_empty() { "~/.claude/settings.json" } else { set })
}

fn on(state: &Value, name: &str) -> bool {
    state["preferences"][name].as_bool().unwrap_or(true)
}

// ---------------------------------------------------------------- Profiles

fn date(ms: i64) -> Option<String> {
    Some(chrono::DateTime::from_timestamp_millis(ms)?.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
}

fn host(address: &str) -> String {
    url::Url::parse(address).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default()
}

fn no_cc_switch(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Get CC Switch", "open", CC_SWITCH), view.act("Refresh", "refresh", Value::Null)];
    let body = "The profiles are kept by the free app CC Switch, in the folder .cc-switch of your home folder. Install it, start it once and refresh.";
    kit::message(view, state, "CC Switch was not found", body, actions)
}

fn row(profile: &Profile, ids: Vec<String>) -> Value {
    let mut row = ui::list_item(&profile.id, &profile.name, &ui::clean_line(&profile.notes, 200), None, ids);
    let mut tags = vec![];
    if profile.config.is_none() {
        tags.push(json!({"tag": {"value": "Damaged", "color": "red"}}));
    }
    if profile.active {
        tags.push(json!({"tag": {"value": "Active", "color": "green"}}));
    }
    for text in [host(profile.address()), profile.model().to_owned()] {
        if !text.is_empty() {
            tags.push(json!({"text": ui::clean_line(&text, 80)}));
        }
    }
    if let Some(created) = profile.created.and_then(date) {
        tags.push(json!({"text": created, "tooltip": "Created"}));
    }
    row["props"]["accessories"] = json!(tags);
    row
}

async fn show_profiles(state: &mut Value) -> CoreResult {
    let store = store()?;
    if !store.exists() {
        return Ok(no_cc_switch(state));
    }
    let all = match kit::blocking(move || store.list()).await {
        Ok(all) => all,
        Err(reason) => return Ok(kit::trouble(state, "The profiles cannot be shown", &reason)),
    };
    let manage = state["command"] != "switch-profile";
    let mut view = View::default();
    let mut create = vec![];
    if manage {
        create.push(view.act("Create Profile", "create", Value::Null));
        view.shortcut(&create[0], "n", false);
    }
    let mut rows = vec![];
    for profile in &all {
        let mut ids = vec![];
        if !profile.active && profile.config.is_some() {
            ids.push(view.act("Switch to Profile", "switch", profile.id.clone()));
        }
        if manage {
            let edit = view.act("Edit Profile", "edit", profile.id.clone());
            view.shortcut(&edit, "e", false);
            let copy = view.act("Duplicate Profile", "duplicate", profile.id.clone());
            view.shortcut(&copy, "d", false);
            ids.extend([edit, copy]);
            ids.extend(create.iter().cloned());
            ids.push(view.danger("Delete Profile", "delete", profile.id.clone()));
        }
        rows.push(row(profile, ids));
    }
    let title = if manage { "Claude Code Profiles" } else { "Switch Profile" };
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No profiles yet", if manage { "Create one here or in CC Switch." } else { "Create one with Manage Profiles or in CC Switch." }, &create));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search profiles"}), rows);
    Ok(view.finish(state, title, root))
}

fn profile_form(state: &mut Value, profile: Option<&Profile>) -> Value {
    let mut view = View::default();
    let (title, save) = match profile {
        Some(profile) => ("Edit Profile", view.send("Save Changes", "save", profile.id.clone())),
        None => ("Create Profile", view.send("Create Profile", "save", Value::Null)),
    };
    let back = view.hook("back", Value::Null);
    let old = profile.cloned().unwrap_or_default();
    let known = MODELS.iter().any(|(id, _)| *id == old.model());
    let text = |id: &str, title: &str, value: &str, hint: &str| ui::node("Form.TextField", json!({"id": id, "title": title, "defaultValue": value, "placeholder": hint}), vec![]);
    let hint = if old.key_name().is_some() { "Saved. Leave empty to keep it" } else { "Not needed when you sign in with your Claude account" };
    let mut fields = vec![
        text("name", "Name", &old.name, "Work"),
        text("description", "Description", &old.notes, "What this profile is for"),
        ui::node("Form.PasswordField", json!({"id": "apiKey", "title": "Key", "placeholder": hint}), vec![]),
        kit::choice("keyName", "Kind of Key", old.key_name().unwrap_or(KEY_NAMES[0].0), &kit::pairs(&KEY_NAMES)),
        text("address", "Service Address", old.address(), "Only for services other than Anthropic"),
        kit::choice("model", "Model", if known { old.model() } else { "" }, &kit::pairs(&MODELS)),
        text("otherModel", "Other Model", if known { "" } else { old.model() }, "A model that is not in the list"),
    ];
    if old.key_name().is_some() {
        fields.insert(3, ui::node("Form.Checkbox", json!({"id": "forgetKey", "title": "", "label": "Remove the saved key", "defaultValue": false}), vec![]));
    }
    if old.active {
        fields.push(ui::node("Form.Description", json!({"text": "This profile is active. Changes reach Claude Code when you switch to it again."}), vec![]));
    }
    let root = ui::node("Form", json!({"actionIds": [save], "backActionId": back}), fields);
    view.finish(state, title, root)
}

fn draft(payload: &Value) -> Result<Draft, String> {
    let name = ui::clean_line(kit::field(payload, "name"), 200);
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let address = kit::field(payload, "address").trim();
    let address = match address {
        "" => String::new(),
        given => tezbar_port_kit::web::safe_link(given).map(|_| given.trim_end_matches('/').to_owned()).ok_or("The service address must start with https:// or http://")?,
    };
    let other = ui::clean_line(kit::field(payload, "otherModel"), 200);
    let key = kit::field(payload, "apiKey").trim().to_owned();
    if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The key contains characters a key cannot have".into());
    }
    Ok(Draft {
        name,
        notes: ui::bounded(kit::field(payload, "description").trim(), 2000),
        key,
        key_name: kit::field(payload, "keyName").to_owned(),
        forget_key: payload["formValues"]["forgetKey"] == true,
        address,
        model: if other.is_empty() { kit::field(payload, "model").to_owned() } else { other },
    })
}

async fn switch(ctx: &ExtensionContext, state: &mut Value, id: &str) -> CoreResult {
    let (store, wanted) = (store()?, id.to_owned());
    let name = kit::blocking(move || store.find(&wanted)).await?.name;
    let (target, backup) = (config_path(state), on(state, "autoBackup"));
    if on(state, "confirmSwitch") {
        let copy = if backup { "A copy of the present file is kept next to it." } else { "No copy is kept: backups are off in the extension settings." };
        let body = format!("The service, key and model in {} change. Your other settings stay. {copy}", target.display());
        if !kit::confirm(ctx, &format!("Switch to “{}”?", kit::clip(&name, 80)), &body, "Switch").await? {
            return Ok(sdk::unchanged());
        }
    }
    let (store, id) = (self::store()?, id.to_owned());
    let name = kit::blocking(move || store.switch(&id, &target, backup)).await?;
    let notice = format!("Claude Code uses {name} from its next start");
    Ok(kit::with_notice(show_profiles(state).await?, &notice, true))
}

async fn profile_action(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    let store = store()?;
    let id = data.as_str().unwrap_or_default().to_owned();
    let notice = match verb {
        "create" => return Ok(profile_form(state, None)),
        "edit" => {
            let profile = kit::blocking(move || store.find(&id)).await?;
            if profile.config.is_none() {
                return Err("The saved settings of this profile are damaged. Repair it in CC Switch.".into());
            }
            return Ok(profile_form(state, Some(&profile)));
        }
        "switch" => return switch(ctx, state, &id).await,
        "save" => {
            let draft = draft(payload)?;
            kit::blocking(move || if id.is_empty() { store.create(&draft) } else { store.update(&id, &draft) }).await?;
            "Profile saved"
        }
        "duplicate" => {
            kit::blocking(move || store.duplicate(&id)).await?;
            "Profile duplicated"
        }
        "delete" => {
            let wanted = id.clone();
            let name = kit::blocking(move || store.find(&wanted)).await?.name;
            let question = format!("Delete “{}”?", kit::clip(&name, 80));
            if !kit::confirm(ctx, &question, "The profile and its key are also removed from CC Switch. They cannot be restored.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let store = self::store()?;
            kit::blocking(move || store.delete(&id)).await?;
            "Profile deleted"
        }
        _ => return show_profiles(state).await,
    };
    Ok(kit::with_notice(show_profiles(state).await?, notice, true))
}

// ---------------------------------------------------------------- MCP servers

fn mcp_file(state: &Value) -> PathBuf {
    mcp::file(&config_path(state), kit::home().as_deref())
}

async fn parked(ctx: &ExtensionContext, file: &std::path::Path) -> CoreResult {
    let all = vault::load(ctx, PARKED).await?;
    Ok(all.get(file.to_string_lossy().as_ref()).cloned().unwrap_or(json!({})))
}

/// Puts a server that is off into protected storage, or takes it out with `None`.
async fn park(ctx: &ExtensionContext, file: &std::path::Path, name: &str, config: Option<&Value>) -> Result<(), String> {
    let mut all = vault::load(ctx, PARKED).await?;
    let key = file.to_string_lossy().into_owned();
    let mut own = all[key.as_str()].as_object().cloned().unwrap_or_default();
    let known = own.shift_remove(name).is_some();
    match config {
        Some(config) => {
            own.insert(name.into(), config.clone());
        }
        None if !known => return Ok(()),
        None => {}
    }
    all[key] = Value::Object(own);
    vault::save(ctx, PARKED, all).await
}

async fn servers(ctx: &ExtensionContext, state: &Value) -> Result<Vec<Server>, String> {
    let file = mcp_file(state);
    let off = parked(ctx, &file).await?;
    kit::blocking(move || mcp::list(&file, &off)).await
}

async fn find(ctx: &ExtensionContext, state: &Value, data: &Value) -> Result<Server, String> {
    let name = data.as_str().unwrap_or_default();
    servers(ctx, state).await?.into_iter().find(|server| server.name == name).ok_or_else(|| "This server no longer exists".into())
}

/// What the server is, without anything that can hold a key.
fn describe(config: &Value) -> String {
    if mcp::kind(config) == "stdio" {
        return ui::clean_line(ui::text(config, "command"), 200);
    }
    host(ui::text(config, "url"))
}

async fn show_servers(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let all = match servers(ctx, state).await {
        Ok(all) => all,
        Err(reason) => return Ok(kit::trouble(state, "The MCP servers cannot be shown", &reason)),
    };
    let mut view = View::default();
    let add = view.act("Add Server", "add", Value::Null);
    view.shortcut(&add, "n", false);
    let mut rows = vec![];
    for server in &all {
        let edit = view.act("Edit Server", "edit", server.name.clone());
        view.shortcut(&edit, "e", false);
        let title = if server.on { "Turn Off Server" } else { "Turn On Server" };
        let toggle = view.act(title, "toggle", server.name.clone());
        let ids = vec![edit, toggle, add.clone(), view.danger("Delete Server", "delete", server.name.clone())];
        let mut row = ui::list_item(&server.name, &server.name, &describe(&server.config), None, ids);
        let (state, color) = if server.on { ("On", "green") } else { ("Off", "secondary") };
        row["props"]["accessories"] = json!([{"text": mcp::kind(&server.config)}, {"tag": {"value": state, "color": color}}]);
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No MCP servers yet", "Add a server that Claude Code can use in every project.", &[add]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search servers"}), rows);
    Ok(view.finish(state, "MCP Servers", root))
}

fn server_form(state: &mut Value, server: Option<&Server>) -> Value {
    let mut view = View::default();
    let (title, save) = match server {
        Some(server) => ("Edit Server", view.send("Save Changes", "save", server.name.clone())),
        None => ("Add Server", view.send("Add Server", "save", Value::Null)),
    };
    let back = view.hook("back", Value::Null);
    let nothing = json!({});
    let config = server.map_or(&nothing, |server| &server.config);
    let args: Vec<&str> = kit::list(&config["args"]).iter().filter_map(Value::as_str).collect();
    let field = |kind: &str, id: &str, title: &str, value: &str, hint: &str| ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": hint}), vec![]);
    let saved = |key: &str, example: &str| {
        let names = mcp::names(&config[key]);
        if names.is_empty() { example.to_owned() } else { format!("Saved: {}. Write a new line to change one, only its name to remove it.", names.join(", ")) }
    };
    let mut fields = vec![
        field("Form.TextField", "name", "Name", server.map_or("", |s| &s.name), "github"),
        kit::choice("transportType", "Kind", mcp::kind(config), &kit::pairs(&mcp::TYPES)),
        ui::node("Form.Description", json!({"title": "Local Program", "text": "For stdio"}), vec![]),
        field("Form.TextField", "command", "Program", ui::text(config, "command"), "npx"),
        field("Form.TextArea", "args", "Arguments", &args.join("\n"), "One per line"),
        field("Form.TextArea", "env", "Variables", "", &saved("env", "NAME=value, one per line")),
        ui::node("Form.Description", json!({"title": "Web Server", "text": "For HTTP and SSE"}), vec![]),
        field("Form.TextField", "url", "Address", ui::text(config, "url"), "https://example.com/mcp"),
        field("Form.TextArea", "headers", "Headers", "", &saved("headers", "Authorization: Bearer …, one per line")),
    ];
    fields.push(ui::node("Form.Checkbox", json!({"id": "enabled", "title": "", "label": "Turned on", "defaultValue": server.is_none_or(|s| s.on)}), vec![]));
    let root = ui::node("Form", json!({"actionIds": [save], "backActionId": back}), fields);
    view.finish(state, title, root)
}

/// Brings a server into the wanted state. It is saved in its new place before it leaves the old.
async fn place(ctx: &ExtensionContext, state: &Value, before: Option<&str>, server: &Server) -> Result<(), String> {
    let file = mcp_file(state);
    let older = before.map(str::to_owned);
    if !server.on {
        park(ctx, &file, &server.name, Some(&server.config)).await?;
    }
    let (target, new) = (file.clone(), server.clone());
    kit::blocking(move || mcp::write(&target, older.as_deref(), &new.name, new.on.then_some(&new.config))).await?;
    if server.on {
        park(ctx, &file, &server.name, None).await?;
    }
    match before.filter(|before| *before != server.name) {
        Some(before) => park(ctx, &file, before, None).await,
        None => Ok(()),
    }
}

async fn save_server(ctx: &ExtensionContext, payload: &Value, state: &Value, data: &Value) -> Result<(), String> {
    let old = match data {
        Value::Null => None,
        name => Some(find(ctx, state, name).await?),
    };
    let (name, config) = mcp::from_form(payload, old.as_ref().map(|server| &server.config))?;
    let renamed = old.as_ref().is_none_or(|old| old.name != name);
    if renamed && servers(ctx, state).await?.iter().any(|server| server.name == name) {
        return Err(format!("There already is a server named {name}"));
    }
    let server = Server { name, config, on: payload["formValues"]["enabled"] != false };
    place(ctx, state, old.as_ref().map(|old| old.name.as_str()), &server).await
}

async fn server_action(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    let notice = match verb {
        "add" => return Ok(server_form(state, None)),
        "edit" => {
            let server = find(ctx, state, data).await?;
            return Ok(server_form(state, Some(&server)));
        }
        "save" => {
            save_server(ctx, payload, state, data).await?;
            "Server saved"
        }
        "toggle" => {
            let mut server = find(ctx, state, data).await?;
            server.on = !server.on;
            place(ctx, state, None, &server).await?;
            if server.on { "Server turned on" } else { "Server turned off" }
        }
        "delete" => {
            let server = find(ctx, state, data).await?;
            if !kit::confirm(ctx, &format!("Delete the server “{}”?", server.name), "Claude Code can no longer use it. Its settings cannot be restored.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let file = mcp_file(state);
            let (target, name) = (file.clone(), server.name.clone());
            kit::blocking(move || mcp::write(&target, None, &name, None)).await?;
            park(ctx, &file, &server.name, None).await?;
            "Server deleted"
        }
        _ => return show_servers(ctx, state).await,
    };
    Ok(kit::with_notice(show_servers(ctx, state).await?, notice, true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let servers = command == "manage-mcp";
    match op {
        "extension:run-command" => {
            *state = json!({"preferences": payload["preferences"], "command": command});
            if servers { show_servers(ctx, state).await } else { show_profiles(state).await }
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => match kit::common(ctx, &verb, &data).await {
                Some(result) => result,
                None if servers => server_action(ctx, payload, state, &verb, &data).await,
                None => profile_action(ctx, payload, state, &verb, &data).await,
            },
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}
