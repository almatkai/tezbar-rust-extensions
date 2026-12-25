//! Raycast Arcade: Tetris, Chrome Dino, Wordle, Snake and 2048.
mod art;
mod dino;
mod game2048;
mod snake;
mod tetris;
mod wordle;

use crate::{play, shared};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View};

struct Entry {
    command: &'static str,
    title: &'static str,
    icon: &'static str,
    about: &'static str,
    highlights: &'static [&'static str],
    /// The page on Wikipedia.
    page: &'static str,
}

const GAMES: &[Entry] = &[
    Entry {
        command: "tetris",
        title: "Tetris",
        icon: "🧱",
        about: "Turn and move the falling pieces with W, A, S and D, and fill whole lines to clear them. Space drops a piece.",
        highlights: &["No-Modifier Controls", "ASCII", "High-Refresh Game", "Classic"],
        page: "Tetris",
    },
    Entry {
        command: "wordle",
        title: "Wordle",
        icon: "🔤",
        about: "Find a word of five letters in six tries. The colours show which letters are right.\n\n- **Daily Wordle** is the puzzle of the New York Times, with a new word every day.\n- **Wordle Unlimited** goes on for as long as you like.",
        highlights: &["Color", "SVG", "Multi-Mode"],
        page: "Wordle",
    },
    Entry {
        command: "dino",
        title: "Chrome Dino",
        icon: "🦖",
        about: "Run through the desert and jump over the cacti with Enter. The longer the run, the faster it gets.",
        highlights: &["High-Refresh", "Classic", "ASCII"],
        page: "Dinosaur_Game",
    },
    Entry {
        command: "game2048",
        title: "2048",
        icon: "🔢",
        about: "Shift the tiles with W, A, S and D. Equal numbers merge, until one of them is 2048.",
        highlights: &["SVG", "Color", "Classic"],
        page: "2048_(video_game)",
    },
    Entry {
        command: "snake",
        title: "Snake",
        icon: "🐍",
        about: "Steer the snake to the apples with W, A, S and D. The walls and its own tail end the game.",
        highlights: &["ASCII", "High-Refresh", "Classic", "Modifier-Less"],
        page: "Snake_(video_game_genre)",
    },
];

fn search(state: &mut Value) -> Value {
    let mut view = View::default();
    let rows = GAMES
        .iter()
        .map(|game| {
            let play = view.action(&format!("Play {}", game.title), "play", game.command);
            let row = shared::with_icon(shared::row(game.command, game.title, "", &[], &[play]), game.icon);
            let words: Vec<String> = game.highlights.iter().map(|word| (*word).to_owned()).collect();
            let mut facts = shared::labels(shared::PANEL, &[("Author", "EvanZhouDev".into())]);
            facts.extend(shared::tags(shared::PANEL, "Highlights", &words));
            facts.extend(shared::link(shared::PANEL, "Wikipedia", game.title, &format!("https://en.wikipedia.org/wiki/{}", game.page)));
            shared::with_detail(row, &format!("# {}\n\n{}", game.title, game.about), facts)
        })
        .collect();
    let root = ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search for your favorite game..."}), rows);
    view.finish(state, "Search Games", root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "tetris" => play::run::<tetris::Tetris>(ctx, op, payload, state).await,
        "dino" => play::run::<dino::Dino>(ctx, op, payload, state).await,
        "snake" => play::run::<snake::Snake>(ctx, op, payload, state).await,
        "wordle" => wordle::handle(ctx, op, payload, state).await,
        "game2048" => game2048::handle(ctx, op, payload, state).await,
        _ => match op {
            "extension:run-command" => Ok(search(state)),
            "extension:invoke-action" => match ui::route(state, payload) {
                Some((_, game)) => {
                    ctx.host("host.window.launchCommand", json!({"commandName": game, "launchContext": {}})).await?;
                    Ok(sdk::unchanged())
                }
                None => Ok(search(state)),
            },
            _ => Ok(sdk::unchanged()),
        },
    }
}
