//! Simon: the game shows a growing sequence of colours, and the player repeats it.
//!
//! Nothing runs in the background except an alarm: a round is a list of flashes with their times,
//! and every picture is worked out from the clock.
use crate::{
    art,
    clock::{self, now_ms, put},
    random, shared,
};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const TITLE: &str = "Simon";
const LEVELS: usize = 20;
/// How long a colour is lit.
const LIT: u64 = 500;
/// From one colour to the next, and from the last one to the player's turn.
const PACE: u64 = 800;
/// From "Start Game" to the first colour.
const FIRST: u64 = 500;

struct Colour {
    name: &'static str,
    dark: &'static str,
    lit: &'static str,
}

const COLOURS: [Colour; 4] = [
    Colour { name: "Red", dark: "#D32F2F", lit: "#FFD9D9" },
    Colour { name: "Green", dark: "#2E8B3D", lit: "#D6F7DB" },
    Colour { name: "Blue", dark: "#1F6FD0", lit: "#D6E8FF" },
    Colour { name: "Yellow", dark: "#E0A800", lit: "#FFF6CC" },
];

// ---- The round ----

/// The colours of a list as places in `COLOURS`.
fn colours(value: &Value) -> Vec<usize> {
    let known = |colour: &Value| colour.as_u64().and_then(|at| usize::try_from(at).ok()).filter(|at| *at < COLOURS.len());
    shared::list(value).iter().filter_map(known).take(LEVELS).collect()
}

/// When each colour starts: the time and the colour.
fn flashes(state: &Value) -> Vec<(u64, usize)> {
    let read = |flash: &Value| Some((flash[0].as_u64()?, usize::try_from(flash[1].as_u64()?).ok()?));
    shared::list(&state["flashes"]).iter().filter_map(read).collect()
}

fn open_at(state: &Value) -> u64 {
    state["open"].as_u64().unwrap_or(0)
}

/// The colours that are lit at a moment.
fn lit(flashes: &[(u64, usize)], now: u64) -> impl Iterator<Item = &(u64, usize)> {
    flashes.iter().filter(move |(at, _)| *at <= now && now < at + LIT)
}

/// The first level shows its colour once.
fn begin(state: &mut Value, now: u64, colour: usize) {
    put(state, "phase", "play");
    put(state, "sequence", json!([colour]));
    put(state, "human", json!([]));
    put(state, "flashes", json!([[now + FIRST, colour]]));
    put(state, "open", now + FIRST + PACE);
}

/// One colour more, then the whole sequence.
fn advance(state: &mut Value, now: u64, colour: usize) {
    let mut sequence = colours(&state["sequence"]);
    sequence.push(colour);
    let start = now + PACE;
    let mut all: Vec<(u64, usize)> = flashes(state).into_iter().filter(|(at, _)| at + LIT > now).collect();
    all.extend((1..).zip(&sequence).map(|(place, colour)| (start + place * PACE, *colour)));
    put(state, "open", start + (sequence.len() as u64 + 1) * PACE);
    put(state, "sequence", json!(sequence));
    put(state, "human", json!([]));
    put(state, "flashes", json!(all));
}

/// The player's choice. `next` is the colour of the next level, if there is one.
fn pick(state: &mut Value, now: u64, colour: usize, next: usize) {
    let sequence = colours(&state["sequence"]);
    let mut human = colours(&state["human"]);
    let right = sequence.get(human.len()) == Some(&colour);
    human.push(colour);
    let mut all: Vec<(u64, usize)> = flashes(state).into_iter().filter(|(at, _)| at + LIT > now).collect();
    all.push((now, colour));
    put(state, "flashes", json!(all));
    put(state, "human", json!(human));
    if !right {
        put(state, "phase", "lost");
    } else if human.len() == sequence.len() {
        if sequence.len() < LEVELS { advance(state, now, next) } else { put(state, "phase", "won") }
    }
}

// ---- Sounds ----

/// The sounds of the original at the revision this port was made from. They are not part of this
/// extension but are loaded once and kept.
const SOUNDS: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/simon/assets";

fn file_name(colour: &Colour) -> String {
    format!("simon-{}.mp3", colour.name.to_lowercase())
}

fn is_mp3(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3") || matches!(bytes, [0xFF, second, ..] if second & 0xE0 == 0xE0)
}

async fn load(folder: &Path, colour: &Colour) -> Result<(), String> {
    let file = folder.join(file_name(colour));
    if tokio::fs::read(&file).await.is_ok_and(|bytes| is_mp3(&bytes)) {
        return Ok(());
    }
    let request = Request::get(format!("{SOUNDS}/sound{}.mp3", colour.name)).limit(256 * 1024).timeout(6);
    let bytes = shared::send("GitHub", request).await?.body;
    if !is_mp3(&bytes) {
        return Err("a sound has an unknown format".into());
    }
    tokio::fs::write(&file, bytes).await.map_err(|_| "a sound could not be saved".into())
}

async fn load_sounds(ctx: &ExtensionContext) -> Result<(), String> {
    let folder = &ctx.paths.data_dir;
    let [red, green, blue, yellow] = &COLOURS;
    tokio::try_join!(load(folder, red), load(folder, green), load(folder, blue), load(folder, yellow)).map(|_| ())
}

/// The app plays files from the temporary folder only.
async fn play(ctx: &ExtensionContext, colour: usize) -> Option<()> {
    let name = file_name(COLOURS.get(colour)?);
    let bytes = tokio::fs::read(ctx.paths.data_dir.join(&name)).await.ok()?;
    let file = ctx.paths.temp_dir.join(format!("play-{name}"));
    tokio::fs::write(&file, bytes).await.ok()?;
    ctx.play_audio(&file.to_string_lossy()).await.ok().map(|_| ())
}

/// Plays the sound of a colour that has just been lit, once.
async fn sound(ctx: &ExtensionContext, state: &mut Value, now: u64) {
    let newest = lit(&flashes(state), now).copied().max_by_key(|(at, _)| *at);
    let Some((at, colour)) = newest.filter(|(at, _)| state["sounds"] == true && *at > state["heard"].as_u64().unwrap_or(0)) else { return };
    put(state, "heard", at);
    // A game without its sound is still a game.
    let _ = tokio::time::timeout(Duration::from_millis(400), play(ctx, colour)).await;
}

// ---- Screens ----

/// Four fields with a word across them.
fn poster(word: &str) -> String {
    let mut out = String::new();
    for (colour, place) in COLOURS.iter().zip([(0, 0), (242, 0), (0, 122), (242, 122)]) {
        out.push_str(&art::rect(place, (238, 118), 18, colour.dark));
    }
    out.push_str(&art::rect((60, 70), (360, 100), 22, "#1C1C1E"));
    out.push_str(&art::text(word, 240.0, 120.0, 46.0, "#FFFFFF"));
    art::picture(480, 240, &out)
}

fn page(markdown: &str, id: &str, title: &str) -> Value {
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": [id]}), vec![]);
    sdk::view(TITLE, root, vec![json!({"kind": "action", "id": id, "title": title})])
}

fn board(state: &Value, now: u64) -> Value {
    let (flashes, mut actions, mut tiles) = (flashes(state), vec![], vec![]);
    for (at, colour) in COLOURS.iter().enumerate() {
        // The ids never change, so a quick key press never meets an old one.
        let id = format!("pick-{at}");
        let shown = if lit(&flashes, now).any(|(_, other)| *other == at) { colour.lit } else { colour.dark };
        let ids = if now >= open_at(state) { vec![id.clone()] } else { vec![] };
        if !ids.is_empty() {
            actions.push(json!({"kind": "action", "id": id, "title": "Select Color"}));
        }
        tiles.push(ui::node("Grid.Item", json!({"id": colour.name, "title": colour.name, "content": {"color": shown}, "actionIds": ids}), vec![]));
    }
    tiles.push(ui::empty("Grid.EmptyView", "Nothing to search here", "Empty the search field to see the four colors again.", &[]));
    let level = colours(&state["sequence"]).len();
    let turn = if now >= open_at(state) { "your turn" } else { "watch" };
    let props = json!({"columns": 4, "searchBarPlaceholder": "Select the right colors...", "isLoading": now < open_at(state)});
    sdk::view(&format!("{TITLE}: level {level}, {turn}"), ui::node("Grid", props, tiles), actions)
}

fn draw(state: &Value, now: u64) -> Value {
    let level = colours(&state["sequence"]).len();
    match ui::text(state, "phase") {
        "play" => board(state, now),
        "won" => {
            let said = format!("You repeated all {LEVELS} levels!");
            shared::with_notice(page(&format!("{}\n\n{said}\n", poster("YOU WIN")), "again", "Play Again"), &said, true)
        }
        "lost" => {
            let said = format!("You made it to level {level}. Better luck next time!");
            shared::with_notice(page(&format!("{}\n\n{said}\n", poster("GAME OVER")), "again", "Play Again"), &said, false)
        }
        _ => page(&format!("{}\n\nWatch the colors light up, then select them in the same order.\n", poster("SIMON")), "start", "Start Game"),
    }
}

/// The moments at which the picture changes.
fn changes(state: &Value) -> Vec<u64> {
    let mut moments = vec![open_at(state)];
    for (at, _) in flashes(state) {
        moments.extend([at, at + LIT]);
    }
    moments
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut trouble = None;
    match op {
        "extension:run-command" => {
            clock::stop(state);
            let sounds = payload["preferences"]["enableSounds"] != false && ctx.supports("audio.local.v1");
            *state = json!({"phase": "lobby", "sounds": sounds});
        }
        "extension:refresh-session" if state["phase"] == "play" => {}
        "extension:invoke-action" => match (ui::text(payload, "actionId"), ui::text(state, "phase")) {
            ("start", "lobby") => {
                if state["sounds"] == true {
                    if let Err(error) = load_sounds(ctx).await {
                        trouble = Some(format!("Playing without sounds: {error}"));
                        put(state, "sounds", false);
                    }
                }
                begin(state, now_ms(), random::below(COLOURS.len())?);
                clock::wake_at(ctx, state, changes(state))?;
            }
            ("again", "won" | "lost") => *state = json!({"phase": "lobby", "sounds": state["sounds"]}),
            (id, "play") if now_ms() >= open_at(state) => {
                if let Some(colour) = (0..COLOURS.len()).find(|at| id == format!("pick-{at}")) {
                    pick(state, now_ms(), colour, random::below(COLOURS.len())?);
                    if state["phase"] == "play" { clock::wake_at(ctx, state, changes(state))? } else { clock::stop(state) }
                }
            }
            _ => {}
        },
        "extension:dispose-session" => {
            clock::stop(state);
            return Ok(sdk::unchanged());
        }
        _ => return Ok(sdk::unchanged()),
    }
    let now = now_ms();
    sound(ctx, state, now).await;
    let view = draw(state, now);
    Ok(match trouble {
        Some(text) => shared::with_notice(view, &text, false),
        None => view,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colours that are lit at a moment, and whether the player may choose.
    fn seen(state: &Value, now: u64) -> (Vec<usize>, bool) {
        (lit(&flashes(state), now).map(|(_, colour)| *colour).collect(), now >= open_at(state))
    }

    #[test]
    fn the_first_colour_comes_after_half_a_second() {
        let mut state = json!({});
        begin(&mut state, 1000, 2);
        for (now, expected) in [(1499, (vec![], false)), (1500, (vec![2], false)), (1999, (vec![2], false)), (2000, (vec![], false)), (2299, (vec![], false)), (2300, (vec![], true))] {
            assert_eq!(seen(&state, now), expected, "{now}");
        }
        assert_eq!(changes(&state), [2300, 1500, 2000]);
    }

    #[test]
    fn a_full_sequence_adds_a_level() {
        let mut state = json!({});
        begin(&mut state, 0, 0);
        pick(&mut state, 5000, 0, 3);
        assert_eq!(colours(&state["sequence"]), [0, 3]);
        // The chosen colour is lit at once; then 800 ms of rest, and one colour every 800 ms.
        for (now, expected) in [(5000, (vec![0], false)), (5500, (vec![], false)), (6600, (vec![0], false)), (7400, (vec![3], false)), (7900, (vec![], false)), (8199, (vec![], false)), (8200, (vec![], true))] {
            assert_eq!(seen(&state, now), expected, "{now}");
        }
        pick(&mut state, 9000, 0, 1);
        assert_eq!((&state["phase"], colours(&state["human"]).len(), open_at(&state)), (&json!("play"), 1, 8200));
        pick(&mut state, 9100, 2, 1);
        assert_eq!((&state["phase"], colours(&state["sequence"]).len()), (&json!("lost"), 2));
    }

    #[test]
    fn twenty_levels_win() {
        let mut state = json!({});
        begin(&mut state, 0, 0);
        for level in 1..=LEVELS {
            assert_eq!((&state["phase"], colours(&state["sequence"]).len()), (&json!("play"), level));
            for colour in colours(&state["sequence"]) {
                pick(&mut state, 1_000_000 * level as u64, colour, level % 4);
            }
        }
        assert_eq!(state["phase"], "won");
        assert!(draw(&state, 0)["root"]["props"]["markdown"].as_str().unwrap().contains("all 20 levels"));
    }

    #[test]
    fn odd_state_does_no_harm() {
        assert!(flashes(&json!({"flashes": [[1], ["x", 2], 5, [3, -1]]})).is_empty());
        assert!(colours(&json!([9, "x", null, 1])) == [1] && is_mp3(b"ID3x") && !is_mp3(b"<h") && !is_mp3(b""));
        assert_eq!(board(&json!({}), 5)["root"]["children"].as_array().unwrap().len(), 5);
    }
}
