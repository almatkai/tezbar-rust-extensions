//! Steam Player Counts: how many people play well-known games right now.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    net::Service,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

/// The games of the original by their numbers in the Steam store. Thirteen of its numbers belonged
/// to other games than their names said; here number and name agree.
const GAMES: &[(u32, &str)] = &[
    (730, "Counter-Strike 2"),
    (570, "Dota 2"),
    (1172470, "Apex Legends"),
    (578080, "PUBG: BATTLEGROUNDS"),
    (271590, "Grand Theft Auto V"),
    (252490, "Rust"),
    (1938090, "Call of Duty"),
    (440, "Team Fortress 2"),
    (1091500, "Cyberpunk 2077"),
    (1174180, "Red Dead Redemption 2"),
    (359550, "Tom Clancy's Rainbow Six Siege"),
    (1245620, "Elden Ring"),
    (1599340, "Lost Ark"),
    (431960, "Wallpaper Engine"),
    (1086940, "Baldur's Gate 3"),
    (1326470, "Sons Of The Forest"),
    (230410, "Warframe"),
    (346110, "ARK: Survival Evolved"),
    (1085660, "Destiny 2"),
    (105600, "Terraria"),
    (2195250, "EA SPORTS FC 24"),
    (252950, "Rocket League"),
    (292030, "The Witcher 3: Wild Hunt"),
    (218620, "PAYDAY 2"),
    (550, "Left 4 Dead 2"),
    (1203220, "NARAKA: BLADEPOINT"),
    (582010, "Monster Hunter: World"),
    (1151340, "Fallout 76"),
    (381210, "Dead by Daylight"),
    (236390, "War Thunder"),
    (1551360, "Forza Horizon 5"),
    (1811260, "FIFA 23"),
    (945360, "Among Us"),
    (1063730, "New World"),
    (2073850, "The Finals"),
    (1517290, "Battlefield 2042"),
    (1238840, "Battlefield 1"),
    (1238810, "Battlefield V"),
    (1238860, "Battlefield 4"),
    (646570, "Slay the Spire"),
    (1172620, "Sea of Thieves"),
    (594650, "Hunt: Showdown"),
    (304930, "Unturned"),
    (322330, "Don't Starve Together"),
    (1716740, "Starfield"),
    (1240440, "Halo Infinite"),
    (2357570, "Overwatch 2"),
    (391540, "Undertale"),
    (620, "Portal 2"),
    (400, "Portal"),
    (413150, "Stardew Valley"),
    (1145360, "Hades"),
    (1426210, "It Takes Two"),
    (377160, "Fallout 4"),
    (489830, "The Elder Scrolls V: Skyrim Special Edition"),
    (72850, "The Elder Scrolls V: Skyrim"),
    (22380, "Fallout: New Vegas"),
    (22370, "Fallout 3"),
    (38410, "Fallout 2"),
    (38400, "Fallout"),
    (1623730, "Palworld"),
    (1446780, "MONSTER HUNTER RISE"),
    (553850, "Helldivers 2"),
    (2842040, "Star Wars Outlaws"),
];

struct Steam;

fn service() -> Service {
    Service { name: "Steam", reason: |_| None, secret: String::new() }
}

fn question(id: u32) -> web::Request {
    web::Request::get(format!("https://api.steampowered.com/ISteamUserStats/GetNumberOfCurrentPlayers/v1/?appid={id}")).timeout(8).limit(64 * 1024)
}

/// The number of players, or null when Steam does not know the game.
fn players(answer: &Value) -> Value {
    let answer = &answer["response"];
    if answer["result"] == 1 { json!(answer["player_count"].as_u64()) } else { Value::Null }
}

/// Most players first; games without a number at the end, in their usual order.
fn ranked(mut rows: Vec<Value>) -> Vec<Value> {
    rows.sort_by_key(|row| std::cmp::Reverse(row["players"].as_u64().map_or(-1, |players| i64::try_from(players).unwrap_or(i64::MAX))));
    rows
}

impl App for Steam {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        // The first question also finds out whether Steam answers at all.
        let first = service().read(|| question(GAMES[0].0)).await?;
        let jobs = GAMES[1..].iter().map(|(id, _)| async move {
            let reply = question(*id).send().await.ok()?;
            reply.json().ok()
        });
        let rest = kit::together(jobs.collect(), 8).await;
        let answers = std::iter::once(Some(first)).chain(rest);
        let rows = GAMES.iter().zip(answers).map(|((id, name), answer)| json!({"id": id, "name": name, "players": answer.as_ref().map_or(Value::Null, players)}));
        screen["rows"] = ranked(rows.collect()).into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (found, more) = kit::matching(screen, |row| text(row, "name").to_owned());
        let mut rows = vec![];
        for row in found {
            let id = kit::id(&row["id"]);
            let count = row["players"].as_u64().map_or("Not available".into(), |players| format!("{} players", kit::grouped(players)));
            let mut item = Row { id: &id, title: text(row, "name"), accessories: vec![kit::note(count)], actions: vec![kit::refresh(view)], ..Row::default() }.build();
            item["props"]["icon"] = json!({"source": format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{id}/header.jpg"), "mask": "roundedRectangle"});
            rows.push(item);
        }
        let again = kit::refresh(view);
        let rows = kit::rows_or(rows, "No Games Found", "None of the games in this list has that name.", &[again]);
        Page::new("Steam Player Counts", kit::list(rows, kit::searched("Search games", screen, more)))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Steam, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_a_ranking() {
        assert_eq!(players(&json!({"response": {"player_count": 5, "result": 1}})), json!(5));
        for bad in [json!({"response": {"result": 42}}), json!({"response": {"player_count": "5", "result": 1}}), json!([]), Value::Null] {
            assert_eq!(players(&bad), Value::Null, "{bad}");
        }
        let row = |name: &str, players: Value| json!({"name": name, "players": players});
        let names: Vec<Value> = ranked(vec![row("a", Value::Null), row("b", json!(0)), row("c", json!(u64::MAX)), row("d", Value::Null), row("e", json!(7))]).iter().map(|row| row["name"].clone()).collect();
        assert_eq!(names, ["c", "e", "b", "a", "d"]);
    }

    #[test]
    fn every_game_is_listed_once() {
        let mut ids: Vec<u32> = GAMES.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!((ids.len(), GAMES.len()), (64, 64));
    }
}
