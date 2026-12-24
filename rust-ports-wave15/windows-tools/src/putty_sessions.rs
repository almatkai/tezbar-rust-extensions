//! PuTTY Sessions: saved sessions, a direct SSH connection, and PuTTY itself.
use crate::{
    detached::Launch,
    kit,
    programs::{self, Wanted},
    registry::{self, Hive},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "PuTTY Sessions";
const SESSIONS: &str = r"Software\SimonTatham\PuTTY\Sessions";
const PUTTY: Wanted = Wanted { file: "putty.exe", scoop: "putty", name: "PuTTY", uninstall: "PuTTY_is1" };

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Session {
    name: String,
    protocol: String,
    target: String,
}

fn session(stored: &str) -> Option<Session> {
    let key = format!(r"{SESSIONS}\{stored}");
    // Only these values: the key also holds a proxy password.
    let read = |name: &str| registry::value(Hive::User, &key, name).ok().flatten().unwrap_or_default();
    let name = programs::unescape(stored);
    let protocol = read("Protocol").to_lowercase();
    let target = if protocol == "serial" {
        match read("SerialSpeed") {
            speed if speed.is_empty() => read("SerialLine"),
            speed => format!("{} at {speed} baud", read("SerialLine")),
        }
    } else {
        match (read("UserName"), read("HostName")) {
            (user, host) if user.is_empty() || host.is_empty() => host,
            (user, host) => format!("{user}@{host}"),
        }
    };
    (!name.is_empty()).then_some(Session { name, protocol, target })
}

fn sessions() -> Result<Vec<Session>, String> {
    let mut list: Vec<Session> = registry::subkeys(Hive::User, SESSIONS)?.iter().filter_map(|key| session(key)).collect();
    list.sort_by_cached_key(|s| s.name.to_lowercase());
    Ok(list)
}

/// Whether the typed text can be the address of a server. A leading dash would be an option.
fn is_address(text: &str) -> bool {
    !text.is_empty() && text.len() <= 255 && !text.starts_with('-') && !text.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

fn draw(payload: &Value, state: &mut Value) -> Value {
    let all: Vec<Session> = serde_json::from_value(state["rows"].clone()).unwrap_or_default();
    let query = ui::text(state, "query").trim().to_owned();
    let mut view = View::default();
    let mut rows = vec![];
    if kit::switch(payload, "showOpenEntry", true) {
        let actions = vec![view.action("Open PuTTY", "open", json!([])), view.action("Open Settings", "settings", Value::Null)];
        rows.push(kit::row("open", "Open PuTTY", "Without a session", "AppWindow", &[], actions));
    }
    if let Some(reason) = state["error"].as_str() {
        let actions = vec![view.action("Try Again", "reload", Value::Null)];
        rows.push(kit::row("error", "Saved sessions could not be read", reason, "Warning", &[], actions));
    }
    let found: Vec<&Session> = all.iter().filter(|s| s.name.to_lowercase().contains(&query.to_lowercase())).collect();
    let limit = kit::shown(state);
    let mut listed = vec![];
    for (index, session) in found.iter().take(limit).enumerate() {
        let actions = vec![
            view.action("Load Session", "open", json!(["-load", session.name])),
            view.action("Copy Session Name", "copy", session.name.as_str()),
            view.action("Refresh", "reload", Value::Null),
            view.action("Open Settings", "settings", Value::Null),
        ];
        listed.push(kit::row(&format!("session-{index}"), &session.name, &session.target, "Terminal", &[&session.protocol], actions));
    }
    if !listed.is_empty() {
        rows.push(ui::section(&kit::plural(found.len(), "Session", "Sessions"), listed));
    }
    let known = all.iter().any(|s| s.name.to_lowercase() == query.to_lowercase());
    if is_address(&query) && !known {
        let actions = vec![view.action("Connect With SSH", "open", json!(["-ssh", query]))];
        let row = kit::row("direct", &format!("Connect to {query}"), "New SSH connection", "Globe", &[], actions);
        rows.push(ui::section("Direct Connection", vec![row]));
    }
    if rows.is_empty() {
        let actions = [view.action("Refresh", "reload", Value::Null)];
        let detail = if all.is_empty() { "PuTTY has no saved sessions yet. Type the address of a server to connect with SSH." } else { "No saved session has this name." };
        rows.push(kit::nothing("No sessions found", detail, &actions));
    }
    view.finish(state, TITLE, kit::list("Search sessions, or type a server address", rows, found.len() > limit))
}

async fn load(payload: &Value, state: &mut Value) -> CoreResult {
    let chosen = kit::path_setting(payload, "puttyExePath");
    let (program, list) = kit::blocking(move || (programs::resolve(&chosen, &PUTTY), sessions())).await?;
    match program {
        Ok(program) => state["program"] = json!(program.to_string_lossy()),
        Err(reason) => return Ok(kit::missing(state, TITLE, "PuTTY was not found", &reason, &[])),
    }
    state["error"] = json!(list.as_ref().err());
    state["rows"] = json!(list.unwrap_or_default());
    Ok(draw(payload, state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
        return load(payload, state).await;
    }
    if op != "extension:invoke-action" {
        let drawn = kit::moved(op, payload, state) && state["rows"].is_array();
        return Ok(if drawn { draw(payload, state) } else { sdk::unchanged() });
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
    match verb.as_str() {
        "settings" => kit::open_settings(ctx).await,
        "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Session name copied").await,
        "open" => {
            let arguments: Vec<String> = serde_json::from_value(data).map_err(|_| "Open the command again")?;
            let mut launch = Launch::new(&PathBuf::from(ui::text(state, "program")), &arguments);
            launch.maximized = kit::switch(payload, "startMaximized", false);
            kit::start_hidden(ctx, launch.start(), "PuTTY opened").await
        }
        _ => load(payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_are_offered_for_a_connection() {
        for good in ["example.com", "me@10.0.0.1", "::1", "сервер.рф"] {
            assert!(is_address(good), "{good}");
        }
        for wrong in ["", "-pw", "two words", "a\"b", "a\nb", &"x".repeat(300)] {
            assert!(!is_address(wrong), "{wrong}");
        }
    }
}
