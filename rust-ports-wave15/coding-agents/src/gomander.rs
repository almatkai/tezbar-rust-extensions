//! Gomander: runs and stops the commands of the Gomander desktop app through its local server.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use tokio::task::JoinSet;

/// Gomander takes the first free port of this range.
const PORTS: std::ops::RangeInclusive<u16> = 9001..=9100;
const MAX_ROWS: usize = 200;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Groups,
    Commands,
}

impl Kind {
    fn of(command: &str) -> Self {
        if command == "manage-command" { Kind::Commands } else { Kind::Groups }
    }

    fn path(self) -> &'static str {
        match self {
            Kind::Groups => "command-groups",
            Kind::Commands => "commands",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Kind::Groups => "command group",
            Kind::Commands => "command",
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = Kind::of(command);
    match op {
        "extension:run-command" => show(kind, state, true).await,
        "extension:refresh-session" => {
            // Looking through a hundred ports every second would be wasteful; every fifth is enough.
            let tick = state["tick"].as_u64().unwrap_or(0).wrapping_add(1);
            state["tick"] = json!(tick);
            if state["port"].is_null() && !tick.is_multiple_of(5) {
                return Ok(sdk::unchanged());
            }
            show(kind, state, false).await
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = kit::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "run" | "stop" => change(ctx, kind, &verb, &data, state).await,
                _ => {
                    state["port"] = Value::Null;
                    show(kind, state, true).await
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn address(port: u16, path: &str) -> String {
    format!("http://localhost:{port}/{path}")
}

async fn is_gomander(port: u16) -> bool {
    let reply = web::Request::get(address(port, "discovery")).allow_http().timeout(2).limit(64 * 1024).json().await;
    reply.is_ok_and(|r| r["app"] == "Gomander")
}

async fn discover() -> Option<u16> {
    let mut waiting = PORTS;
    let mut tasks = JoinSet::new();
    let mut found = None::<u16>;
    loop {
        while found.is_none() && tasks.len() < 100 {
            let Some(port) = waiting.next() else { break };
            tasks.spawn(async move { is_gomander(port).await.then_some(port) });
        }
        match tasks.join_next().await {
            Some(result) => found = found.or(result.ok().flatten()),
            None => return found,
        }
        if found.is_some() {
            return found;
        }
    }
}

fn saved_port(state: &Value) -> Option<u16> {
    state["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| PORTS.contains(p))
}

enum Problem {
    Absent,
    Other(String),
}

async fn load(kind: Kind, state: &mut Value) -> Result<Vec<Value>, Problem> {
    let known = saved_port(state);
    let port = match known {
        Some(port) => port,
        None => discover().await.ok_or(Problem::Absent)?,
    };
    state["port"] = json!(port);
    let reply = web::Request::get(address(port, kind.path())).allow_http().timeout(4).send().await;
    let reply = match reply {
        Ok(reply) => reply,
        Err(_) => {
            // Closed, or moved to another port.
            state["port"] = Value::Null;
            return Err(Problem::Absent);
        }
    };
    if reply.status == 404 {
        state["port"] = Value::Null;
    }
    let data = reply.success().and_then(|r| r.json()).map_err(Problem::Other)?;
    data.as_array().cloned().ok_or_else(|| Problem::Other("Gomander sent a list Tezbar could not read".into()))
}

/// Text ids and numbers both occur; the address needs text.
fn id_of(entry: &Value) -> Option<String> {
    let id = match &entry["id"] {
        Value::String(id) => id.clone(),
        Value::Number(id) => id.to_string(),
        _ => return None,
    };
    (!id.is_empty() && id.len() <= 200).then_some(id)
}

fn running(kind: Kind, entry: &Value) -> (bool, String) {
    match kind {
        Kind::Commands => {
            let status = ui::clean_line(ui::text(entry, "status"), 60);
            let on = status.eq_ignore_ascii_case("running");
            (on, if status.is_empty() { "unknown".into() } else { status.to_lowercase() })
        }
        Kind::Groups => {
            let count = |key: &str| entry[key].as_u64().unwrap_or(0);
            (count("runningCommands") > 0, format!("{} of {} running", count("runningCommands"), count("commands")))
        }
    }
}

async fn show(kind: Kind, state: &mut Value, always: bool) -> CoreResult {
    let loaded = load(kind, state).await;
    // The view is replaced only when something changed, so a poll never disturbs the selection.
    let now = match &loaded {
        Ok(entries) => json!(entries),
        Err(Problem::Absent) => json!("absent"),
        Err(Problem::Other(reason)) => json!(reason),
    };
    if !always && state["shown"] == now {
        return Ok(sdk::unchanged());
    }
    state["shown"] = now;
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    match loaded {
        Err(problem) => {
            let (title, body) = match &problem {
                Problem::Absent => ("Gomander is not running", "Start the Gomander app. This list appears by itself soon after."),
                Problem::Other(reason) => ("Gomander did not answer as expected", reason.as_str()),
            };
            rows.push(ui::empty("List.EmptyView", title, body, std::slice::from_ref(&refresh)));
        }
        Ok(entries) => {
            for entry in entries.iter().take(MAX_ROWS) {
                let Some(id) = id_of(entry) else { continue };
                let name = ui::clean_line(ui::text(entry, "name"), 200);
                let name = if name.is_empty() { format!("Unnamed {}", kind.noun()) } else { name };
                let (on, status) = running(kind, entry);
                let target = json!({"id": id, "name": name});
                let stop = |view: &mut View| view.danger("Stop", "stop", target.clone());
                let run = |view: &mut View| view.act("Run", "run", target.clone());
                let mut actions = match (kind, on) {
                    (Kind::Commands, true) => vec![stop(&mut view)],
                    (_, false) => vec![run(&mut view)],
                    // Part of a group runs: starting the rest makes sense too.
                    (Kind::Groups, true) => vec![stop(&mut view), run(&mut view)],
                };
                actions.push(view.act("Copy Name", "copy", name.as_str()));
                actions.push(refresh.clone());
                let mut row = ui::list_item(&id, &name, "", None, actions);
                row["props"]["icon"] = match on {
                    true => json!({"source": "CircleFilled", "tintColor": "green"}),
                    false => json!({"source": "Circle", "tintColor": "secondaryText"}),
                };
                row["props"]["accessories"] = json!([{"tag": {"value": status, "color": if on { "green" } else { "secondaryText" }}}]);
                rows.push(row);
            }
            if rows.is_empty() {
                let title = format!("No {}s yet", kind.noun());
                rows.push(ui::empty("List.EmptyView", &title, "Create them in the Gomander app.", std::slice::from_ref(&refresh)));
            }
        }
    }
    let props = json!({"searchBarPlaceholder": format!("Search {}s", kind.noun()), "actionIds": [refresh]});
    Ok(view.finish(state, "Gomander", ui::node("List", props, rows)))
}

async fn change(ctx: &ExtensionContext, kind: Kind, verb: &str, target: &Value, state: &mut Value) -> CoreResult {
    let (id, name) = (ui::text(target, "id").to_owned(), ui::text(target, "name").to_owned());
    if verb == "stop" {
        let body = format!("Processes started by this {} end at once.", kind.noun());
        if !kit::confirm(ctx, &format!("Stop \"{name}\"?"), &body, "Stop").await? {
            return Ok(sdk::unchanged());
        }
    }
    let port = saved_port(state).ok_or("Gomander is not running")?;
    let path = format!("{}/{}/{verb}", kind.path(), sdk::encode_component(&id));
    let reply = web::Request::new(reqwest::Method::POST, address(port, &path)).allow_http().timeout(15).send().await?;
    if reply.status == 404 {
        return Err(format!("Gomander no longer has this {}", kind.noun()));
    }
    reply.success().map_err(|_| format!("Gomander could not {verb} \"{name}\""))?;
    let done = if verb == "run" { "Started" } else { "Stopped" };
    Ok(kit::with_notice(show(kind, state, true).await?, &format!("{done} {name}"), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_and_ids_are_read_leniently() {
        assert_eq!(running(Kind::Commands, &json!({"status": "Running"})), (true, "running".into()));
        assert_eq!(running(Kind::Commands, &json!({})), (false, "unknown".into()));
        assert_eq!(running(Kind::Groups, &json!({"commands": 3, "runningCommands": 1})), (true, "1 of 3 running".into()));
        assert_eq!(running(Kind::Groups, &json!({"commands": "x"})), (false, "0 of 0 running".into()));
        assert_eq!(id_of(&json!({"id": 7})).as_deref(), Some("7"));
        assert_eq!(id_of(&json!({"id": ""})), None);
        assert_eq!(saved_port(&json!({"port": 80})), None);
        assert_eq!(saved_port(&json!({"port": 9001})), Some(9001));
    }
}
