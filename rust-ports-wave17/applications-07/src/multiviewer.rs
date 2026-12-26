//! MultiViewer for F1: its players, over the GraphQL interface it offers on the computer it runs on.
//! That can be another computer; its address is a setting.
use crate::kit::{self, array, text, After, App, Call, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const PLAYERS: &str = "query { players { id state { muted paused } streamData { title } driverData { tla firstName lastName teamName } } }";
const PAUSE: &str = "mutation ($id: ID!, $paused: Boolean) { playerSetPaused(id: $id, paused: $paused) }";
/// Without a value it turns the sound over.
const MUTE: &str = "mutation ($id: ID!) { playerSetMuted(id: $id) }";
const SYNC: &str = "mutation ($id: ID!) { playerSync(id: $id) }";
const SERVICE: &str = "MultiViewer";

struct Server(String);

impl Server {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        kit::server(preferences, "graphql-endpoint", "GraphQL address", "http://localhost:10101/api/graphql", true).map(Self)
    }

    /// The `data` of an answer. A change is sent once.
    async fn ask(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        let mut request = Request::post(self.0.as_str(), json!({"query": query, "variables": variables}));
        if self.0.starts_with("http:") {
            request = request.allow_http();
        }
        let absent = |error| Fault::setup("MultiViewer Not Reached", format!("{error} Start MultiViewer, or check its address in the extension settings."));
        let mut answer = kit::judge(request.send().await.map_err(absent)?, SERVICE)?;
        if let Some(error) = array(&answer["errors"]).first() {
            let said = ui::clean_line(text(error, "message"), 300);
            return Err(Fault::titled("MultiViewer Refused", if said.is_empty() { "It gave no reason.".into() } else { said }));
        }
        let data = answer.get_mut("data").map(Value::take).filter(Value::is_object);
        data.ok_or_else(|| kit::unreadable(SERVICE))
    }

    async fn players(&self) -> Result<Vec<Value>, Fault> {
        let data = self.ask(PLAYERS, json!({})).await?;
        let players = data["players"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
        Ok(players.iter().take(500).filter_map(slim).collect())
    }
}

fn slim(raw: &Value) -> Option<Value> {
    let id = raw["id"].as_str().map(str::to_owned).or_else(|| raw["id"].as_i64().map(|id| id.to_string()))?;
    let (driver, stream) = (&raw["driverData"], text(&raw["streamData"], "title"));
    let title = if driver.is_object() {
        format!("{} {} - {}", text(driver, "firstName"), text(driver, "lastName"), text(driver, "teamName"))
    } else if stream.is_empty() {
        "Unknown".into()
    } else {
        stream.to_owned()
    };
    Some(json!({
        "id": id, "title": ui::clean_line(&title, 300), "tla": ui::clean_line(text(driver, "tla"), 20),
        "muted": raw["state"]["muted"] == true, "paused": raw["state"]["paused"] == true,
    }))
}

/// Pauses everything if anything plays, and goes on with everything if nothing does.
async fn toggle(preferences: &Value) -> Result<&'static str, Fault> {
    let server = Server::new(preferences)?;
    let players = server.players().await?;
    if players.is_empty() {
        return Ok("No players are open in MultiViewer");
    }
    let playing = players.iter().any(|player| player["paused"] != true);
    let mut failed = vec![];
    for player in &players {
        if let Err(fault) = server.ask(PAUSE, json!({"id": player["id"], "paused": playing})).await {
            failed.push(fault);
        }
    }
    match failed.first() {
        None => Ok("Toggled player play states"),
        Some(fault) => Err(Fault::titled(&format!("{} of {} Players Not Toggled", failed.len(), players.len()), fault.message.clone())),
    }
}

struct Players;

impl App for Players {
    fn home(&self, _call: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        screen["players"] = json!(Server::new(call.preferences())?.players().await?);
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        let players = array(&screen["players"]);
        let mut rows = vec![];
        for player in players {
            let (muted, paused, id) = (player["muted"] == true, player["paused"] == true, text(player, "id"));
            let actions = vec![
                view.action(if muted { "Unmute" } else { "Mute" }, "mute", id),
                view.action(if paused { "Play" } else { "Pause" }, "pause", id),
                view.action("Sync to This Player", "sync", id),
                kit::refresh(view, "Refresh"),
            ];
            let row = Row {
                id,
                title: text(player, "title"),
                subtitle: if muted { "Muted" } else if paused { "Paused" } else { "Playing" },
                accessories: vec![kit::tag(text(player, "tla"), "primary-text")],
                actions,
                ..Default::default()
            };
            rows.push(row.build());
        }
        let children = if rows.is_empty() {
            let again = kit::refresh(view, "Refresh");
            vec![ui::empty("List.EmptyView", "No Players", "Open a stream in MultiViewer, then refresh.", &[again])]
        } else {
            vec![ui::node("List.Section", json!({"title": "Players", "subtitle": players.len().to_string()}), rows)]
        };
        Page::new("Manage Players", kit::list(children, json!({"filtering": true, "searchBarPlaceholder": "Search players"})))
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let server = Server::new(call.preferences())?;
        let Some(player) = screen["players"].as_array_mut().and_then(|all| all.iter_mut().find(|player| player["id"] == data)) else {
            return Ok(After::Reload);
        };
        match verb {
            "mute" => {
                server.ask(MUTE, json!({"id": data})).await?;
                player["muted"] = json!(player["muted"] != true);
            }
            "pause" => {
                let paused = player["paused"] != true;
                server.ask(PAUSE, json!({"id": data, "paused": paused})).await?;
                player["paused"] = json!(paused);
            }
            "sync" => {
                server.ask(SYNC, json!({"id": data})).await?;
                return Ok(After::Said("Players synced".into()));
            }
            _ => return Ok(After::Stay),
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "manage-players" {
        return kit::serve(&Players, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Ok(sdk::no_view(toggle(&payload["preferences"]).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_are_named_after_their_driver_or_stream() {
        let driver = json!({"id": "1", "state": {"muted": true, "paused": false}, "streamData": {"title": "OBC"}, "driverData": {"tla": "VER", "firstName": "Max", "lastName": "Verstappen", "teamName": "Red Bull"}});
        assert_eq!(slim(&driver).unwrap(), json!({"id": "1", "title": "Max Verstappen - Red Bull", "tla": "VER", "muted": true, "paused": false}));
        assert_eq!(slim(&json!({"id": 7, "state": null, "streamData": {"title": "F1\nLive"}})).unwrap()["title"], "F1 Live");
        assert_eq!(slim(&json!({"id": "2", "streamData": null})).unwrap()["title"], "Unknown");
        for bad in [json!(null), json!([]), json!("x"), json!({"id": null})] {
            assert!(slim(&bad).is_none());
        }
    }
}
