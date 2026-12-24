//! TuneBlade: finds computers that run TuneBlade and controls the AirPlay speakers they feed.
use crate::kit::{self, MAIN_KEY};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

#[cfg(any(not(feature = "fixture-network"), test))]
#[path = "tuneblade/mdns.rs"]
mod mdns;

/// A web server that announced itself on the local network.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Service {
    pub name: String,
    pub address: String,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Status {
    Disconnected,
    Connecting,
    Connected,
    Standby,
    Disconnecting,
    Unknown,
}

impl Status {
    fn from_code(code: &str) -> Self {
        match code.trim() {
            "0" => Self::Disconnected,
            "10" => Self::Connecting,
            "100" => Self::Connected,
            "200" => Self::Standby,
            "400" => Self::Disconnecting,
            _ => Self::Unknown,
        }
    }

    fn look(self) -> (&'static str, &'static str) {
        match self {
            Self::Disconnected => ("Disconnected", "#8E8E93"),
            Self::Connecting => ("Connecting…", "yellow"),
            Self::Connected => ("Connected", "green"),
            Self::Standby => ("Standby", "orange"),
            Self::Disconnecting => ("Disconnecting…", "yellow"),
            Self::Unknown => ("Unknown", "#8E8E93"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Speaker {
    id: String,
    name: String,
    status: Status,
    volume: u32,
}

#[cfg(not(feature = "fixture-network"))]
async fn search() -> Result<Vec<Service>, String> {
    mdns::browse().await
}

#[cfg(feature = "fixture-network")]
async fn search() -> Result<Vec<Service>, String> {
    let found = crate::fixture::read()?["services"].clone();
    serde_json::from_value(found).map_err(|e| e.to_string())
}

/// One speaker per line: id, status code, volume, name.
fn speakers(text: &str) -> Result<Vec<Speaker>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut words = line.split_whitespace();
            let (id, status, volume) = (words.next(), words.next(), words.next().and_then(|v| v.parse::<f64>().ok()));
            let name = ui::clean_line(&words.collect::<Vec<_>>().join(" "), 200);
            match (id, status, volume) {
                (Some(id), Some(status), Some(volume)) if !name.is_empty() && status.parse::<u32>().is_ok() => Ok(Speaker {
                    id: ui::bounded(id, 200),
                    name,
                    status: Status::from_code(status),
                    volume: volume.clamp(0.0, 100.0).round() as u32,
                }),
                _ => Err("This device answered, but not like TuneBlade. Check that its remote control is turned on.".into()),
            }
        })
        .collect()
}

async fn ask(service: &Service, path: &str) -> Result<String, String> {
    let host = match service.address.contains(':') {
        true => format!("[{}]", service.address),
        false => service.address.clone(),
    };
    let url = format!("http://{host}:{}/v2/{path}", service.port);
    let reply = Request::get(url).allow_http().timeout(4).limit(256 * 1024).send().await?;
    if reply.status == 404 {
        return Err("This device is not TuneBlade, or its remote control is turned off.".into());
    }
    Ok(reply.success()?.text())
}

fn services_view(state: &mut Value, found: &Result<Vec<Service>, String>) -> Value {
    let mut view = View::default();
    let again = view.action("Search Again", "search", Value::Null);
    kit::shortcut(&mut view, &again, &[MAIN_KEY], "r");
    let children = match found {
        Ok(services) if !services.is_empty() => services
            .iter()
            .map(|service| {
                let control = view.action("Control", "control", json!(service));
                let id = format!("{}:{}", service.address, service.port);
                ui::list_item(&id, &service.name, "", Some(&service.address), vec![control, again.clone()])
            })
            .collect(),
        Ok(_) => {
            let words = "Start TuneBlade on a computer in this network and turn on its remote control. \
                         A firewall can also hide it.";
            vec![ui::empty("List.EmptyView", "No TuneBlade found", words, &[again])]
        }
        Err(reason) => vec![ui::empty("List.EmptyView", "The network could not be searched", reason, &[again])],
    };
    let props = json!({"searchBarPlaceholder": "Search devices"});
    view.finish(state, "TuneBlade Devices", ui::node("List", props, children))
}

fn speaker_row(view: &mut View, speaker: &Speaker) -> Value {
    let mut ids = vec![];
    match speaker.status {
        Status::Connected | Status::Standby => ids.push(view.action("Disconnect", "disconnect", json!(speaker))),
        Status::Disconnected | Status::Unknown => ids.push(view.action("Connect", "connect", json!(speaker))),
        // It is on its way; there is nothing to press until it arrives.
        Status::Connecting | Status::Disconnecting => {}
    }
    let volume = view.action("Set Volume", "volume", json!(speaker));
    kit::shortcut(view, &volume, &[MAIN_KEY, "shift"], "v");
    let refresh = view.action("Refresh", "refresh", Value::Null);
    kit::shortcut(view, &refresh, &[MAIN_KEY], "r");
    ids.extend([volume, refresh]);
    let (word, colour) = speaker.status.look();
    let mut item = ui::list_item(&speaker.id, &speaker.name, word, Some(&format!("Volume {}%", speaker.volume)), ids);
    item["props"]["icon"] = json!({"source": "Circle", "tintColor": colour});
    item
}

fn speakers_view(state: &mut Value, service: &Service, found: &Result<Vec<Speaker>, String>) -> Value {
    let mut view = View::default();
    let children = match found {
        Ok(speakers) if !speakers.is_empty() => {
            speakers.iter().map(|speaker| speaker_row(&mut view, speaker)).collect()
        }
        other => {
            let again = view.action("Try Again", "refresh", Value::Null);
            let (title, words) = match other {
                Err(reason) => ("No answer from TuneBlade", reason.as_str()),
                Ok(_) => ("No speakers", "TuneBlade has not found any AirPlay speaker yet."),
            };
            vec![ui::empty("List.EmptyView", title, words, &[again])]
        }
    };
    let props = json!({"backActionId": view.callback("back", Value::Null), "searchBarPlaceholder": "Search speakers"});
    view.finish(state, &service.name, ui::node("List", props, children))
}

fn volume_view(state: &mut Value, speaker: &Speaker) -> Value {
    let mut view = View::default();
    let submit = view.submit("Set Volume", "set-volume", json!(speaker));
    let field = json!({
        "id": "volume", "title": "Volume", "placeholder": "0 to 100", "required": true,
        "defaultValue": speaker.volume.to_string(),
    });
    let props = json!({"actionIds": [submit], "backActionId": view.callback("refresh", Value::Null)});
    view.finish(state, &speaker.name, ui::node("Form", props, vec![ui::node("Form.TextField", field, vec![])]))
}

/// Asks for the speakers and draws them. A tick that brings nothing new leaves the screen alone.
async fn refresh(state: &mut Value, service: &Service, tick: bool) -> Value {
    let found = match ask(service, "").await {
        Ok(text) => speakers(&text),
        Err(reason) => Err(reason),
    };
    let drawn = json!(found);
    if tick && state["drawn"] == drawn {
        return sdk::unchanged();
    }
    state["drawn"] = drawn;
    state["screen"] = json!("speakers");
    speakers_view(state, service, &found)
}

async fn change(service: &Service, verb: &str, speaker: &Speaker, form: &Value) -> Result<String, String> {
    let id = sdk::encode_component(&speaker.id);
    let name = &speaker.name;
    if verb == "set-volume" {
        let volume = kit::word(form)
            .parse::<u32>()
            .ok()
            .filter(|volume| *volume <= 100)
            .ok_or("The volume is a whole number from 0 to 100")?;
        ask(service, &format!("{id}/Volume/{volume}")).await?;
        return Ok(format!("{name}: volume {volume}%"));
    }
    let word = if verb == "connect" { "Connect" } else { "Disconnect" };
    let status = Status::from_code(&ask(service, &format!("{id}/Status/{word}")).await?);
    match status {
        Status::Unknown => Ok(format!("{name}: request sent")),
        status => Ok(format!("{name}: {}", status.look().0.trim_end_matches('…').to_lowercase())),
    }
}

pub async fn handle(
    _ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({});
            ("search".to_owned(), Value::Null)
        }
        // Only the list of speakers has something to follow.
        "extension:refresh-session" if state["screen"] == "speakers" => ("tick".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or(("refresh".into(), Value::Null)),
        _ => return Ok(sdk::unchanged()),
    };
    let service = match verb.as_str() {
        "control" => {
            state["service"] = data.clone();
            state["drawn"] = Value::Null;
            serde_json::from_value::<Service>(data.clone()).ok()
        }
        "search" => None,
        _ => serde_json::from_value(state["service"].clone()).ok(),
    };
    let Some(service) = service.filter(|_| verb != "back") else {
        let found = if verb == "back" && state["services"].is_array() {
            serde_json::from_value(state["services"].clone()).map_err(|_| "Search again".to_owned())
        } else {
            search().await
        };
        state["services"] = json!(found.clone().ok());
        state["service"] = Value::Null;
        state["screen"] = json!("services");
        return Ok(services_view(state, &found));
    };
    let speaker = || serde_json::from_value::<Speaker>(data.clone()).map_err(|_| "That speaker is no longer listed");
    match verb.as_str() {
        "volume" => {
            state["screen"] = json!("form");
            Ok(volume_view(state, &speaker()?))
        }
        "connect" | "disconnect" | "set-volume" => {
            let done = change(&service, &verb, &speaker()?, &payload["formValues"]["volume"]).await?;
            Ok(kit::with_notice(refresh(state, &service, false).await, Ok(done)))
        }
        verb => Ok(refresh(state, &service, verb == "tick").await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_become_speakers() {
        let found = speakers("AA:BB 100 48 Living Room 🙂\r\n\nCC 0 0 Кухня\n").unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].name.as_str(), found[0].status, found[0].volume), ("Living Room 🙂", Status::Connected, 48));
        assert_eq!((found[1].name.as_str(), found[1].status), ("Кухня", Status::Disconnected));
        assert!(speakers("").unwrap().is_empty());
        for bad in ["<html> <body> 5 x", "id 100 48", "id 100 loud Name", "one"] {
            assert!(speakers(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn status_codes() {
        for (code, status) in [("10", Status::Connecting), ("200\n", Status::Standby), ("400", Status::Disconnecting), ("7", Status::Unknown)] {
            assert_eq!(Status::from_code(code), status);
        }
    }
}
