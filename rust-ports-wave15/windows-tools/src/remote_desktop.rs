//! Remote Desktop: the computers that Windows' own client was connected to.
use crate::{
    detached::Launch,
    kit, places,
    registry::{self, Hive},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Remote Desktop";
const CLIENT: &str = r"SOFTWARE\Microsoft\Terminal Server Client";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Computer {
    host: String,
    user: String,
}

/// A name that can stand behind `/v:`.
fn is_host(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 255 && !text.contains(['"', '/']) && !text.contains(char::is_control)
}

/// The computers used last come first, in the order that the client itself shows.
fn ordered(mut recent: Vec<(u32, String)>, known: Vec<Computer>) -> Vec<Computer> {
    recent.sort();
    let mut list: Vec<Computer> = vec![];
    let named = |list: &[Computer], host: &str| list.iter().any(|c| c.host.eq_ignore_ascii_case(host));
    for (_, host) in recent {
        if !named(&list, &host) {
            let user = known.iter().find(|c| c.host.eq_ignore_ascii_case(&host)).map(|c| c.user.clone());
            list.push(Computer { host, user: user.unwrap_or_default() });
        }
    }
    for computer in known {
        if !named(&list, &computer.host) {
            list.push(computer);
        }
    }
    list.retain(|c| is_host(&c.host));
    list
}

fn computers() -> Result<Vec<Computer>, String> {
    let servers = format!(r"{CLIENT}\Servers");
    let known = registry::subkeys(Hive::User, &servers)?.into_iter().map(|host| {
        let user = registry::value(Hive::User, &format!(r"{servers}\{host}"), "UsernameHint").ok().flatten();
        Computer { host, user: user.unwrap_or_default() }
    });
    let known = known.collect();
    let default = format!(r"{CLIENT}\Default");
    let mut recent = vec![];
    for name in registry::names(Hive::User, &default)? {
        let place = name.get(..3).filter(|start| start.eq_ignore_ascii_case("MRU")).and_then(|_| name.get(3..)?.parse().ok());
        if let (Some(place), Some(host)) = (place, registry::value(Hive::User, &default, &name)?) {
            recent.push((place, host.trim().to_owned()));
        }
    }
    Ok(ordered(recent, known))
}

fn draw(state: &mut Value) -> Value {
    let all: Vec<Computer> = serde_json::from_value(state["rows"].clone()).unwrap_or_default();
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let found: Vec<&Computer> = all.iter().filter(|c| kit::matches(&query, &format!("{} {}", c.host, c.user))).collect();
    let limit = kit::shown(state);
    let mut rows = vec![];
    if let Some(reason) = state["error"].as_str() {
        let actions = [view.action("Try Again", "reload", Value::Null)];
        rows.push(kit::nothing("The connections could not be read", reason, &actions));
    } else if found.is_empty() {
        let actions = [view.action("Refresh", "reload", Value::Null)];
        let detail = if all.is_empty() { "Connect once with Remote Desktop and the computer appears here." } else { "No computer fits this search." };
        rows.push(kit::nothing("No connections found", detail, &actions));
    } else {
        let mut listed = vec![];
        for (index, computer) in found.iter().take(limit).enumerate() {
            let actions = vec![
                view.action("Connect", "connect", computer.host.as_str()),
                view.action("Copy Hostname", "copy", computer.host.as_str()),
                view.action("Refresh", "reload", Value::Null),
            ];
            listed.push(kit::row(&format!("computer-{index}"), &computer.host, "", "HardDrive", &[&computer.user], actions));
        }
        rows.push(ui::section("Recent Connections", listed));
    }
    view.finish(state, TITLE, kit::list("Search computers", rows, found.len() > limit))
}

async fn load(state: &mut Value) -> CoreResult {
    let list = kit::blocking(computers).await?;
    state["error"] = json!(list.as_ref().err());
    state["rows"] = json!(list.unwrap_or_default());
    Ok(draw(state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
        return load(state).await;
    }
    if op != "extension:invoke-action" {
        return Ok(if kit::moved(op, payload, state) { draw(state) } else { sdk::unchanged() });
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
    let host = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "copy" => ui::copy_text(ctx, host, "Hostname copied").await,
        "connect" => {
            let client = places::system_program("mstsc.exe");
            if !client.is_file() {
                return Err("This Windows has no Remote Desktop client (mstsc.exe)".into());
            }
            // The client asks for the password itself.
            let launch = Launch::new(&client, &[&format!("/v:{host}"), "/prompt"]);
            kit::start_hidden(ctx, launch.start(), &format!("Connecting to {host}")).await
        }
        _ => load(state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_used_computer_comes_first() {
        let known = |host: &str, user: &str| Computer { host: host.into(), user: user.into() };
        let recent = vec![(10, "ten".into()), (2, "OFFICE".into()), (0, "сервер:3390".into()), (1, "office".into()), (3, String::new())];
        let list = ordered(recent, vec![known("Attic", ""), known("office", r"WORK\me"), known("bad\"name", "")]);
        assert_eq!(list, [known("сервер:3390", ""), known("office", r"WORK\me"), known("ten", ""), known("Attic", "")]);
        assert!(ordered(vec![], vec![]).is_empty());
    }
}
