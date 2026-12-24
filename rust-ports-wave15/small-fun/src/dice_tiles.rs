//! Dice Tiles: roll two dice, clear the tiles that add up to the roll, keep your health.
use crate::{
    kit,
    random::{self, Source},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TILES: u64 = 10;
const HEALTH: u64 = 30;
const STORE: &str = "score";
/// Wins needed for each life symbol.
const TIERS: [(u64, &str); 6] = [(0, "❤️"), (5, "💖"), (10, "💎"), (20, "🏆"), (40, "🎖️"), (80, "👑")];
/// From this many wins on, every life has its own random symbol.
const TOP: u64 = 500;
const PARTY: [&str; 10] = ["💎", "🏆", "🌟", "🚀", "🎖️", "🛡️", "🎉", "🔥", "✨", "🥳"];
const FACES: [&str; 6] = ["⚀", "⚁", "⚂", "⚃", "⚄", "⚅"];

const HELP: &str = "# How to play

1. Roll the two dice.
2. Select tiles that add up to the dice, and check the selection.
3. A right sum clears those tiles. A wrong sum costs as much health as the dice show.

Clear all ten tiles to win. You lose when your health is gone.

More wins unlock new life symbols at 5, 10, 20, 40, 80 and 500 wins.

Enter does the next step. Every tile has a shortcut: Ctrl (Cmd on a Mac) and its number, with 0 for tile 10. The actions menu lists them all.
";

fn numbers(value: &Value) -> Vec<u64> {
    value.as_array().into_iter().flatten().filter_map(Value::as_u64).collect()
}

fn new_game(state: &mut Value, random: Source) -> Result<(), String> {
    let mut party = String::new();
    for _ in 0..HEALTH {
        party.push_str(random::pick(&PARTY, random)?);
    }
    state["tiles"] = json!((1..=TILES).collect::<Vec<_>>());
    state["health"] = json!(HEALTH);
    state["dice"] = json!([]);
    state["selected"] = json!([]);
    state["over"] = json!(false);
    state["party"] = json!(party);
    state["message"] = json!("Roll the dice to start.");
    Ok(())
}

fn life_symbol(wins: u64) -> &'static str {
    TIERS.iter().rev().find(|(needed, _)| wins >= *needed).map_or("❤️", |(_, symbol)| symbol)
}

fn health_bar(health: u64, wins: u64, party: &str) -> String {
    let mut bar = String::new();
    if wins >= TOP {
        // A symbol can be two characters, so cut by symbols and not by characters.
        let mut rest = party;
        for _ in 0..health {
            let Some(symbol) = PARTY.iter().find(|symbol| rest.starts_with(**symbol)) else { break };
            bar.push_str(symbol);
            rest = &rest[symbol.len()..];
        }
    } else {
        bar = life_symbol(wins).repeat(health.min(HEALTH) as usize);
    }
    format!("{bar} ({health})")
}

fn next_reward(wins: u64) -> String {
    let mut goals = TIERS.iter().map(|(needed, _)| *needed).chain([TOP]);
    match goals.find(|needed| *needed > wins).map(|needed| needed - wins) {
        Some(1) => "Next reward after 1 more win".into(),
        Some(more) => format!("Next reward after {more} more wins"),
        None => "Every reward is unlocked".into(),
    }
}

fn board(state: &Value) -> String {
    let (tiles, dice, selected) = (numbers(&state["tiles"]), numbers(&state["dice"]), numbers(&state["selected"]));
    let (wins, losses) = (state["wins"].as_u64().unwrap_or(0), state["losses"].as_u64().unwrap_or(0));
    let mut text = format!(
        "# Dice Tiles\n\n**Health** {}\n\n**Wins** {wins} · **Losses** {losses} · {}\n\n{}\n\n",
        health_bar(state["health"].as_u64().unwrap_or(0), wins, ui::text(state, "party")),
        next_reward(wins),
        ui::text(state, "message"),
    );
    if let [first, second] = dice[..] {
        let face = |n: u64| FACES.get((n as usize).wrapping_sub(1)).copied().unwrap_or("?");
        text.push_str(&format!(
            "# {} {}\n\n**Dice:** {first} + {second} = {} · **Selected:** {}\n\n",
            face(first),
            face(second),
            first + second,
            selected.iter().sum::<u64>(),
        ));
    }
    let row: Vec<_> =
        tiles.iter().map(|t| if selected.contains(t) { format!("[{t}]") } else { format!(" {t} ") }).collect();
    let row = if row.is_empty() { "none left".into() } else { row.join(" ") };
    text + &format!("**Tiles**\n\n```\n{row}\n```\n")
}

fn show(state: &mut Value) -> Value {
    let mut view = View::default();
    let (dice, selected) = (numbers(&state["dice"]), numbers(&state["selected"]));
    let over = state["over"] == true;
    let help = state["help"] == true;
    let (title, verb) = match (help, over, dice.is_empty()) {
        (true, ..) => ("Back to the Game", "help"),
        (_, true, _) => ("New Game", "new"),
        (_, _, true) => ("Roll Dice", "roll"),
        _ => ("Check Selection", "check"),
    };
    let mut actions = vec![view.action(title, verb, Value::Null)];
    if !help {
        if !over && !dice.is_empty() {
            for tile in numbers(&state["tiles"]) {
                let title = format!("{} {tile}", if selected.contains(&tile) { "Deselect" } else { "Select" });
                let key = (tile % 10).to_string();
                actions.push(kit::keyed(&mut view, &title, ("tile", json!(tile)), &["cmd"], &key));
            }
        }
        actions.push(kit::keyed(&mut view, "Show Help", ("help", Value::Null), &["cmd"], "h"));
        if !over {
            actions.push(kit::keyed(&mut view, "Start Over", ("new", Value::Null), &["cmd"], "r"));
        }
    }
    let markdown = if help { HELP.to_owned() } else { board(state) };
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    view.finish(state, "Dice Tiles", root)
}

/// Settles the selection. Returns the score to raise when that ends the game.
fn check(state: &mut Value) -> Option<&'static str> {
    let (mut tiles, dice, selected) = (numbers(&state["tiles"]), numbers(&state["dice"]), numbers(&state["selected"]));
    let (rolled, chosen) = (dice.iter().sum::<u64>(), selected.iter().sum::<u64>());
    state["dice"] = json!([]);
    state["selected"] = json!([]);
    if rolled == chosen {
        tiles.retain(|tile| !selected.contains(tile));
        state["tiles"] = json!(tiles);
        state["message"] = json!(format!("✅ {chosen} is right. Roll again."));
        return tiles.is_empty().then_some("wins");
    }
    let health = state["health"].as_u64().unwrap_or(0).saturating_sub(rolled);
    state["health"] = json!(health);
    state["message"] = json!(format!("❌ {chosen} is not {rolled}. You lose {rolled} health."));
    (health == 0).then_some("losses")
}

async fn finish(ctx: &ExtensionContext, key: &'static str, state: &mut Value) -> Result<(), String> {
    let raise = move |stored: &mut Value| {
        stored[key] = json!(stored[key].as_u64().unwrap_or(0) + 1);
        Ok(())
    };
    let stored = sdk::update_store(ctx, STORE, raise)
        .await
        .map_err(|_| "The score could not be saved. Check the selection again.")?;
    state[key] = stored[key].clone();
    state["over"] = json!(true);
    state["message"] = json!(if key == "wins" {
        "🎉 You cleared every tile. You win!"
    } else {
        "💀 Your health is gone. You lose this game."
    });
    Ok(())
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, state: &mut Value) -> CoreResult {
    let playing = state["over"] != true;
    let rolled = !numbers(&state["dice"]).is_empty();
    match verb {
        "help" => state["help"] = json!(state["help"] != true),
        "new" => new_game(state, &mut random::below)?,
        "roll" if playing && !rolled => {
            state["dice"] = json!([random::below(6)? + 1, random::below(6)? + 1]);
            state["message"] = json!("Select tiles that add up to the dice.");
        }
        "tile" if playing && rolled => {
            let tile = data.as_u64().unwrap_or(0);
            let mut selected = numbers(&state["selected"]);
            if selected.contains(&tile) {
                selected.retain(|other| *other != tile);
            } else if numbers(&state["tiles"]).contains(&tile) {
                selected.push(tile);
            }
            state["selected"] = json!(selected);
        }
        "check" if playing && rolled => {
            if let Some(key) = check(state) {
                finish(ctx, key, state).await?;
            }
        }
        _ => {}
    }
    Ok(show(state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let stored = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved score could not be read")?;
            state["wins"] = json!(stored["wins"].as_u64().unwrap_or(0));
            state["losses"] = json!(stored["losses"].as_u64().unwrap_or(0));
            new_game(state, &mut random::below)?;
            Ok(show(state))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, &verb, &data, state).await,
            None => Ok(show(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(tiles: &[u64], dice: [u64; 2], selected: &[u64], health: u64) -> Value {
        json!({"tiles": tiles, "dice": dice, "selected": selected, "health": health})
    }

    #[test]
    fn a_right_sum_clears_tiles_and_the_last_one_wins() {
        let mut state = game(&[1, 4, 7], [2, 3], &[1, 4], 30);
        assert_eq!(check(&mut state), None);
        assert_eq!((numbers(&state["tiles"]), numbers(&state["dice"])), (vec![7], vec![]));
        let mut state = game(&[7], [3, 4], &[7], 30);
        assert_eq!(check(&mut state), Some("wins"));
    }

    #[test]
    fn a_wrong_sum_costs_health_and_can_lose() {
        let mut state = game(&[1, 4], [6, 3], &[], 10);
        assert_eq!(check(&mut state), None);
        assert_eq!((&state["health"], numbers(&state["tiles"])), (&json!(1), vec![1, 4]));
        let mut state = game(&[1, 4], [6, 3], &[1], 5);
        assert_eq!(check(&mut state), Some("losses"));
        assert_eq!(state["health"], 0);
    }

    #[test]
    fn rewards_grow_with_the_wins() {
        assert_eq!([0, 4, 5, 79, 80, 499].map(life_symbol), ["❤️", "❤️", "💖", "🎖️", "👑", "👑"]);
        assert_eq!(next_reward(4), "Next reward after 1 more win");
        assert_eq!(next_reward(100), "Next reward after 400 more wins");
        assert_eq!(next_reward(500), "Every reward is unlocked");
        assert_eq!(health_bar(2, 0, ""), "❤️❤️ (2)");
        assert_eq!(health_bar(2, 500, "🛡️🚀🎖️"), "🛡️🚀 (2)");
        assert_eq!(health_bar(5, 500, "🛡️?"), "🛡️ (5)");
    }

    #[test]
    fn a_new_game_starts_full() {
        let mut state = json!({});
        new_game(&mut state, &mut |_| Ok(5)).unwrap();
        assert_eq!(numbers(&state["tiles"]).len(), 10);
        assert_eq!(health_bar(30, 500, ui::text(&state, "party")).matches("🛡️").count(), 30);
    }
}
