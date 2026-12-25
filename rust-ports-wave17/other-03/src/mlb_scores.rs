//! MLB Scores: today's games, the standings and the players, from the public data of mlb.com.
//!
//! MLB allows individual, non-commercial use only. Its copyright note is shown with every game.
mod games;
mod players;
mod standings;

use crate::kit::{self, After, App, Fault, View};
use chrono::Local;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const API: &str = "https://statsapi.mlb.com/api";
const SERVICE: &str = "MLB";

async fn get(url: &str) -> Result<Value, Fault> {
    kit::judge(&web::Request::get(url).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(20).send().await?, SERVICE)
}

struct Mlb;

impl App for Mlb {
    fn home(&self, command: &str, payload: &Value) -> Value {
        match command {
            "searchPlayers" => json!({"kind": "players", "search": "remote"}),
            "standings" => {
                // The argument from the launcher wins over the setting.
                let chosen = ["argumentValues", "preferences"].into_iter().map(|from| kit::text(&payload[from], "firstLeague")).find(|league| !league.is_empty());
                json!({"kind": "standings", "first": if chosen == Some("NL") { "NL" } else { "AL" }})
            }
            _ => json!({"kind": "games"}),
        }
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        match kit::text(screen, "kind") {
            "players" => players::search(screen).await?,
            "player" => players::load(screen).await?,
            "standings" => standings::load(screen).await?,
            "game" => games::load(screen).await?,
            _ => games::load_all(screen).await?,
        }
        screen["at"] = json!(Local::now().timestamp_millis());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "players" => players::draw_search(screen, view),
            "player" => players::draw(screen, view),
            "standings" => standings::draw(screen, view),
            "game" => games::draw(screen, view),
            _ => games::draw_all(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }

    fn due(&self, screen: &Value) -> bool {
        games::due(screen, Local::now().timestamp_millis())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Mlb, ctx, command, op, payload, state).await
}
