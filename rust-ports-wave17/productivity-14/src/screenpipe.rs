//! Screenpipe: the pipes of the recorder on this computer. It is asked for its list of pipes and
//! nothing else, and nothing it says is kept on the disk.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::net::Service;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const SERVER: &str = "http://localhost:3030";

fn service() -> Service {
    let reason = |answer: &Value| ["error", "message"].iter().find_map(|name| answer[*name].as_str()).map(str::to_owned);
    Service { name: "Screenpipe", reason, secret: String::new() }
}

fn away(fault: Fault) -> Fault {
    if fault.title == "No Connection" {
        return Fault::titled("Screenpipe Is Not Running", "Nothing answers on this computer at port 3030. Start Screenpipe, then refresh.");
    }
    // The original sends no key either, so there is no setting that could help.
    if fault.settings {
        return Fault::titled("Screenpipe Wants a Key", "This version of Screenpipe answers only with a key, which this extension does not have.");
    }
    fault
}

/// The fields of a pipe that are shown.
fn pipe(pipe: &Value) -> Option<Value> {
    let id = pipe["id"].as_str().filter(|id| !id.is_empty())?;
    let port = pipe["port"].as_u64().filter(|port| (1..=65535).contains(port));
    Some(json!({"id": id, "enabled": pipe["enabled"] == true, "port": port}))
}

fn capitalised(id: &str) -> String {
    let mut chars = id.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

struct Screenpipe;

impl App for Screenpipe {
    fn home(&self, _: &Value) -> Value {
        json!({"local": true, "visits": {}})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let service = service();
        let answer = service.read(|| Request::get(format!("{SERVER}/pipes/list")).allow_http()).await.map_err(away)?;
        if answer["success"] == false {
            let why = (service.reason)(&answer).map(|why| kit::line(&why)).unwrap_or_else(|| "It gave no reason.".into());
            return Err(Fault::titled("No List of Pipes", format!("Screenpipe could not list its pipes. {why}")));
        }
        let Some(pipes) = answer["data"].as_array() else {
            return Err(Fault::titled("Unexpected Answer", "Screenpipe sent no list of pipes."));
        };
        screen["rows"] = pipes.iter().filter_map(pipe).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (mut pipes, more) = kit::matching(screen, |pipe| text(pipe, "id").to_owned());
        // What was opened last from this list comes first.
        pipes.sort_by_key(|pipe| std::cmp::Reverse(screen["visits"][text(pipe, "id")].as_u64().unwrap_or(0)));
        let rows = pipes.into_iter().map(|pipe| {
            let (id, enabled) = (text(pipe, "id"), pipe["enabled"] == true);
            let port = pipe["port"].as_u64().map(|port| port.to_string());
            let mut actions = vec![];
            if let Some(port) = port.as_ref().filter(|_| enabled) {
                actions.push(view.action("Open in Browser", "visit", json!({"id": id, "url": format!("http://localhost:{port}")})));
            }
            if enabled {
                actions.push(view.action("Disable Pipe", "switch", json!({"id": id, "to": "disable"})));
                kit::key(view, "d");
            } else {
                actions.push(view.action("Enable Pipe", "switch", json!({"id": id, "to": "enable"})));
                kit::key(view, "e");
            }
            actions.push(kit::refresh(view));
            let state = if enabled { kit::tag("Enabled", "raycast-green") } else { kit::tag("Disabled", "raycast-red") };
            Row { id, title: &capitalised(id), icon: kit::glyph("▣"), accessories: vec![kit::note(port.unwrap_or_default()), state], actions, ..Row::default() }.build()
        });
        let rows = rows.collect();
        let again = [kit::refresh(view)];
        let rows = kit::rows_or(rows, "No Pipes", "Screenpipe has no pipe with this name. Pipes are installed in the Screenpipe app.", &again);
        Page::new("Screenpipe Pipes", kit::list(rows, kit::searched("Search pipes", screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(&data, "id");
        match verb {
            "visit" => {
                tezbar_port_kit::ui::open_url(ctx, text(&data, "url")).await?;
                let latest = screen["visits"].as_object().into_iter().flatten().filter_map(|(_, at)| at.as_u64()).max().unwrap_or(0);
                if let Some(visits) = screen["visits"].as_object_mut() {
                    visits.insert(id.to_owned(), json!(latest + 1));
                }
                Ok(After::Redraw)
            }
            "switch" => {
                let to = if data["to"] == "enable" { "enable" } else { "disable" };
                let request = Request::post(format!("{SERVER}/pipes/{to}"), json!({"pipe_id": id})).allow_http();
                let answer = service().change(request, "Refresh the list to see the state of the pipe.").await.map_err(away)?;
                if answer["success"] == false {
                    let why = (service().reason)(&answer).map(|why| kit::line(&why)).unwrap_or_default();
                    return Err(Fault::titled(&format!("Could Not {} the Pipe", capitalised(to)), format!("Screenpipe refused. {why}")));
                }
                Ok(After::Changed(format!("Pipe {to}d"), kit::line(id)))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Screenpipe, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_shown_is_taken_from_a_pipe() {
        let full = json!({"id": "search", "enabled": true, "port": 3100, "source": "/srv/x", "config": {"crons": []}});
        assert_eq!(pipe(&full), Some(json!({"id": "search", "enabled": true, "port": 3100})));
        assert_eq!(pipe(&json!({"id": "x", "enabled": true, "port": 700000})).unwrap()["port"], Value::Null);
        assert_eq!((pipe(&json!({"enabled": true})), pipe(&json!("x"))), (None, None));
    }

    #[test]
    fn names_begin_with_a_capital() {
        assert_eq!([capitalised("obsidian"), capitalised("журнал"), capitalised("")], ["Obsidian", "Журнал", ""]);
    }
}
