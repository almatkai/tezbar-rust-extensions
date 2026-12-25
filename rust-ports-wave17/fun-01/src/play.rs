//! What the games that move by themselves share: the clock, the keys and the screen.
//!
//! The app draws a new picture when the extension asks for one, so a clock task asks at every step
//! and the game moves on when the app comes to fetch the picture. While the window is hidden nothing
//! is fetched, so the game waits.
use crate::random;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, OnceLock, PoisonError,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Milliseconds on a clock that never jumps, counted from the first use in this process.
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub fn put(state: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(fields) = state.as_object_mut() {
        fields.insert(key.to_owned(), value.into());
    }
}

// ---- Clock ----

/// The app drops a key press that meets a drawing on its way, so pictures are at least this far
/// apart. A game with shorter steps makes several of them for one picture.
const PICTURE: u64 = 50;
/// After a longer break the game goes on from where it was instead of catching up.
const MOST_STEPS: u64 = 5;

static NEXT: AtomicU64 = AtomicU64::new(1);
/// The running clocks with the time between two pictures in milliseconds.
static CLOCKS: Mutex<BTreeMap<u64, u64>> = Mutex::new(BTreeMap::new());

fn clocks() -> MutexGuard<'static, BTreeMap<u64, u64>> {
    CLOCKS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pace_of(id: u64) -> Option<u64> {
    clocks().get(&id).copied()
}

fn start_clock(ctx: &ExtensionContext, state: &mut Value, step: u64) -> Result<(), String> {
    stop_clock(state);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    clocks().insert(id, step.max(PICTURE));
    let session = ctx.clone();
    let started = ctx.spawn(async move {
        while let Some(pace) = pace_of(id) {
            tokio::time::sleep(Duration::from_millis(pace)).await;
            if pace_of(id).is_none() || session.invalidate().is_err() {
                break;
            }
        }
        clocks().remove(&id);
    });
    if started.is_err() {
        clocks().remove(&id);
        return started;
    }
    put(state, "clock", id);
    put(state, "at", now_ms());
    Ok(())
}

fn stop_clock(state: &mut Value) {
    if let Some(id) = state["clock"].as_u64() {
        clocks().remove(&id);
    }
    put(state, "clock", Value::Null);
}

/// How many steps are due after `waited` milliseconds, and how much of that time they use up.
fn due(waited: u64, step: u64) -> (u64, u64) {
    if step >= PICTURE {
        // One step for one picture. A picture that comes for another reason moves nothing.
        return if waited >= step / 2 { (1, waited) } else { (0, 0) };
    }
    let steps = waited / step.max(1);
    if steps > MOST_STEPS { (MOST_STEPS, waited) } else { (steps, steps * step) }
}

// ---- Keys and screen ----

pub struct Button {
    pub id: &'static str,
    pub title: &'static str,
    /// A key with its modifiers, or an empty key.
    pub key: &'static str,
    pub modifiers: &'static [&'static str],
    pub section: &'static str,
}

pub const fn button(id: &'static str, title: &'static str) -> Button {
    Button { id, title, key: "", modifiers: &[], section: "" }
}

pub const fn arrow(id: &'static str, title: &'static str, key: &'static str, modifiers: &'static [&'static str]) -> Button {
    Button { id, title, key, modifiers, section: "Arrow keys" }
}

/// Letters work alone on a screen without a text field.
pub const fn letter(id: &'static str, title: &'static str, key: &'static str) -> Button {
    Button { id, title, key, modifiers: &[], section: "Letter keys" }
}

/// A page of text whose actions keep their ids, so that a quick key press never meets an old id.
pub fn screen(title: &str, markdown: &str, buttons: &[&Button]) -> Value {
    let actions = buttons
        .iter()
        .map(|button| {
            let mut action = json!({"kind": "action", "id": button.id, "title": button.title});
            if !button.key.is_empty() {
                action["shortcut"] = json!({"modifiers": button.modifiers, "key": button.key});
            }
            if !button.section.is_empty() {
                action["section"] = json!(button.section);
            }
            action
        })
        .collect();
    let ids: Vec<&str> = buttons.iter().map(|button| button.id).collect();
    sdk::view(title, ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]), actions)
}

/// Lines in a font whose letters all have the same width.
pub fn code(lines: &[String]) -> String {
    format!("```\n{}\n```\n", lines.join("\n"))
}

// ---- A grid ----

/// Column and row.
pub type Cell = (i32, i32);

pub fn direction(key: &str) -> Option<Cell> {
    Some(match key.trim_end_matches("-letter") {
        "up" => (0, -1),
        "down" => (0, 1),
        "left" => (-1, 0),
        "right" => (1, 0),
        _ => return None,
    })
}

/// A random cell of the grid that is not taken.
pub fn free_cell(width: i32, height: i32, taken: impl Fn(Cell) -> bool) -> Result<Option<Cell>, String> {
    let free: Vec<Cell> = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).filter(|cell| !taken(*cell)).collect();
    if free.is_empty() {
        return Ok(None);
    }
    Ok(free.get(random::below(free.len())?).copied())
}

// ---- A game that moves by itself ----

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    Ready,
    Playing,
    Paused,
    Over,
}

pub trait Game: Serialize + DeserializeOwned {
    const TITLE: &'static str;
    /// `Playing` for a game that runs as soon as it is opened.
    const FIRST: Phase;

    fn new() -> Result<Self, String>;
    /// A new round after this one.
    fn again(&mut self) -> Result<(), String> {
        *self = Self::new()?;
        Ok(())
    }
    fn tick(&mut self) -> Result<(), String>;
    fn key(&mut self, key: &str);
    fn over(&self) -> bool;
    /// Milliseconds between two steps.
    fn step(&self) -> u64;
    /// The result for "Copy Score".
    fn score(&self) -> u64;
    fn page(&self, phase: Phase) -> String;
    /// The first one belongs to Enter. The ids `start`, `pause`, `restart` and `copy` are handled
    /// here, all others go to the game.
    fn buttons(phase: Phase) -> Vec<&'static Button>;
}

fn phase_of(state: &Value) -> Phase {
    serde_json::from_value(state["phase"].clone()).unwrap_or(Phase::Ready)
}

fn enter<G: Game>(ctx: &ExtensionContext, state: &mut Value, game: &G, phase: Phase) -> Result<(), String> {
    if phase == Phase::Playing {
        start_clock(ctx, state, game.step())?;
    } else {
        stop_clock(state);
    }
    put(state, "phase", json!(phase));
    Ok(())
}

/// Keeps the game for the next call and draws it.
fn draw<G: Game>(state: &mut Value, game: &G) -> CoreResult {
    if game.over() {
        stop_clock(state);
        put(state, "phase", json!(Phase::Over));
    } else if let Some(id) = state["clock"].as_u64() {
        if let Some(pace) = clocks().get_mut(&id) {
            *pace = game.step().max(PICTURE);
        }
    }
    put(state, "game", serde_json::to_value(game).map_err(|_| "The game could not be kept")?);
    let phase = phase_of(state);
    Ok(screen(G::TITLE, &game.page(phase), &G::buttons(phase)))
}

pub async fn run<G: Game>(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            stop_clock(state);
            *state = json!({});
            let game = G::new()?;
            enter(ctx, state, &game, G::FIRST)?;
            return draw(state, &game);
        }
        "extension:dispose-session" => {
            stop_clock(state);
            return Ok(sdk::unchanged());
        }
        "extension:refresh-session" | "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let phase = phase_of(state);
    let mut game: G = match serde_json::from_value(state["game"].clone()) {
        Ok(game) => game,
        Err(_) => G::new()?,
    };
    if op == "extension:refresh-session" {
        let at = state["at"].as_u64().unwrap_or(0);
        let (steps, used) = due(now_ms().saturating_sub(at), game.step());
        if phase != Phase::Playing || steps == 0 {
            return Ok(sdk::unchanged());
        }
        put(state, "at", at + used);
        for _ in 0..steps {
            if !game.over() {
                game.tick()?;
            }
        }
        return draw(state, &game);
    }
    // A key can arrive when its button is already gone, because the game has just ended.
    let pressed = ui::text(payload, "actionId");
    if G::buttons(phase).iter().any(|button| button.id == pressed) {
        match pressed {
            "copy" => return ui::copy_text(ctx, &game.score().to_string(), "Copied to Clipboard").await,
            "pause" => enter(ctx, state, &game, Phase::Paused)?,
            "start" => enter(ctx, state, &game, Phase::Playing)?,
            "restart" => {
                game.again()?;
                enter(ctx, state, &game, Phase::Playing)?;
            }
            key => game.key(key),
        }
    }
    draw(state, &game)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_cells_are_really_free() {
        for _ in 0..50 {
            assert_eq!(free_cell(3, 2, |cell| cell != (2, 1)).unwrap(), Some((2, 1)));
        }
        assert_eq!(free_cell(3, 2, |_| true).unwrap(), None);
    }

    #[test]
    fn slow_games_make_one_step_and_fast_ones_keep_their_speed() {
        assert_eq!((due(100, 250), due(240, 250), due(9000, 250)), ((0, 0), (1, 240), (1, 9000)));
        assert_eq!((due(10, 25), due(60, 25), due(125, 25), due(9000, 25)), ((0, 0), (2, 50), (5, 125), (5, 9000)));
    }

    #[test]
    fn both_kinds_of_keys_steer() {
        assert_eq!((direction("left"), direction("left-letter"), direction("copy")), (Some((-1, 0)), Some((-1, 0)), None));
        let view = screen("T", "x", &[&arrow("up", "Up", "up", &["shift"]), &letter("up-letter", "Up", "w"), &button("pause", "Pause")]);
        assert_eq!(view["actions"][0]["shortcut"], json!({"modifiers": ["shift"], "key": "up"}));
        assert_eq!(view["actions"][1]["shortcut"], json!({"modifiers": [], "key": "w"}));
        assert_eq!(view["actions"][2]["shortcut"], Value::Null);
    }
}
