//! Hidden Icons: 32 emoji, one of them different. Find it as often as you can before the time is up.
use crate::{
    clock::{self, now_ms, put},
    random, shared,
};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Find Hidden Icon";
const STORE: &str = "scores";
const CELLS: usize = 32;
const COLUMNS: usize = 8;
const MODES: [&str; 4] = ["Easy", "Medium", "Hard", "Hell"];
const TIMES: [u64; 9] = [5, 10, 15, 20, 25, 30, 40, 50, 60];

/// Emoji that are easy, harder and hardest to tell from the others of their group.
fn groups(mode: &str) -> &'static [&'static [&'static str]] {
    match mode {
        "Medium" => &[
            &["🧡", "💛", "💚", "💙", "💜", "🤎", "🖤", "🤍"],
            &["🌲", "🌳", "🌴", "🎋", "🌵", "🌿", "🍀"],
            &["🏠", "🏡", "🏘", "🏚", "🏢", "🏬", "🏫"],
            &["🥣", "🥗", "🍲", "🍜", "🍝", "🥘", "🍛"],
            &["🐕", "🐩", "🐈", "🐆", "🐅", "🦌", "🐎"],
            &["🌄", "🌅", "🌆", "🌇", "🌃", "🌌", "🌉"],
            &["🚆", "🚇", "🚈", "🚉", "🚊", "🚋", "🚝"],
        ],
        "Hard" => &[
            &["🔴", "🟠", "🟤", "🟣"],
            &["📁", "📂", "🗂", "🗃"],
            &["🌧", "🌨", "🌩", "🌦", "🌥"],
            &["♈", "♉", "♊", "♋", "♌", "♍", "♎", "♏"],
            &["🔇", "🔈", "🔉", "🔊"],
            &["🈴", "🈵", "🈹", "🈲", "🈺"],
            &["💌", "📧", "📨", "📩"],
        ],
        "Hell" => &[
            &["🕐", "🕑", "🕓", "🕔", "🕖", "🕗", "🕙", "🕚"],
            &["😀", "😃", "😄", "😁"],
            &["🙁", "😟", "😕", "🫤"],
            &["🔒", "🔓", "🔏", "🔐"],
            &["⏩", "⏭", "⏯"],
            &["🌖", "🌗", "🌘"],
            &["😙", "😗", "😚"],
        ],
        _ => &[
            &["🎺", "🎷", "🪕", "🎻", "🪇", "🎲", "🎟", "🖼", "🧸", "🪁"],
            &["🚌", "🚒", "🚁", "🚲", "🛵", "⛵", "🚤", "🛴", "🚠", "🛻"],
            &["🥕", "🌽", "🍆", "🍄", "🥨", "🧀", "🍕", "🍩", "🍉", "🥚"],
            &["🐧", "🦔", "🐠", "🦀", "🐞", "🦜", "🐿", "🦇", "🐊", "🐘"],
            &["🔑", "🔨", "🧲", "🔦", "🧹", "🪜", "🧯", "🔭", "🧭", "✂"],
            &["👑", "🎩", "🧦", "👟", "🧤", "👓", "👜", "🌂", "💍", "🧣"],
        ],
    }
}

fn mode_of(value: &Value) -> &'static str {
    MODES.iter().find(|mode| value.as_str() == Some(**mode)).copied().unwrap_or("Easy")
}

fn duration(preferences: &Value) -> u64 {
    shared::int(&preferences["allCountDownTime"]).and_then(|time| u64::try_from(time).ok()).filter(|time| TIMES.contains(time)).unwrap_or(30)
}

/// A new board: its two emoji and the place of the odd one, which is never at `last`.
fn deal(mode: &str, last: usize) -> Result<Value, String> {
    let groups = groups(mode);
    let group = groups.get(random::below(groups.len())?).copied().unwrap_or_default();
    let common = random::below(group.len())?;
    let odd = (common + 1 + random::below(group.len().saturating_sub(1))?) % group.len();
    let place = random::below(CELLS - 1)?;
    let place = if place >= last { place + 1 } else { place };
    Ok(json!({"common": group.get(common), "odd": group.get(odd), "place": place}))
}

// ---- Scores ----

fn best(scores: &Value, mode: &str) -> u64 {
    scores[mode].as_u64().unwrap_or(0).min(1_000_000)
}

fn all_best(scores: &Value) -> Map<String, Value> {
    MODES.iter().map(|mode| ((*mode).to_owned(), json!(best(scores, mode)))).collect()
}

async fn save(ctx: &ExtensionContext, scores: Map<String, Value>, mode: &'static str) -> Result<Value, String> {
    let change = move |store: &mut Value| {
        *store = json!({"best": scores, "mode": mode});
        Ok(())
    };
    sdk::update_store(ctx, STORE, change).await.map_err(|_| "The score could not be saved".into())
}

// ---- Screens ----

fn preferences_action(view: &mut View) -> String {
    let id = shared::shortcut(view, "Open Extension Preferences", "settings", Value::Null, &["cmd", "shift"], ",");
    if let Some(action) = view.actions.last_mut().and_then(Value::as_object_mut) {
        action.insert("section".into(), json!("Settings"));
    }
    id
}

fn lobby(state: &mut Value, seconds: u64) -> Value {
    let mut view = View::default();
    let actions = [
        view.action("Start Game", "start", Value::Null),
        shared::shortcut(&mut view, "Score History", "history", Value::Null, &["cmd"], "h"),
        preferences_action(&mut view),
    ];
    let menu = view.dropdown("Difficulty mode", mode_of(&state["mode"]), "mode", MODES.iter().map(|mode| (*mode, *mode)));
    let text = format!("One of {CELLS} icons is different from the others. The name of the action tells which one to find.");
    let empty = ui::empty("Grid.EmptyView", "Press Enter to start the game", &text, &actions);
    let props = json!({"columns": COLUMNS, "filtering": false, "actionIds": actions, "searchBarAccessory": menu, "searchBarPlaceholder": format!("Find the hidden icon in {seconds} seconds")});
    view.finish(state, TITLE, ui::node("Grid", props, vec![empty]))
}

/// The ids stay the same during a game, so a quick key press never meets an old one.
fn board(state: &Value, now: u64) -> Value {
    let (mode, board) = (mode_of(&state["mode"]), &state["board"]);
    let left = state["end"].as_u64().unwrap_or(0).saturating_sub(now).div_ceil(1000);
    let score = state["score"].as_u64().unwrap_or(0);
    let title = format!("Find {}   Score: {score}   Time left: {left}s", ui::text(board, "odd"));
    let mut actions = vec![];
    let tiles = (0..CELLS).map(|cell| {
        let (id, icon) = (format!("cell-{cell}"), if board["place"] == cell { &board["odd"] } else { &board["common"] });
        actions.push(json!({"kind": "action", "id": id, "title": title}));
        ui::node("Grid.Item", json!({"id": id, "title": "", "content": icon, "actionIds": [id, "settings"]}), vec![])
    });
    let tiles = tiles.collect();
    actions.push(json!({"kind": "action", "id": "settings", "title": "Open Extension Preferences", "section": "Settings", "shortcut": {"modifiers": ["cmd", "shift"], "key": ","}}));
    let only = [ui::node("List.Dropdown.Item", json!({"value": mode, "title": mode}), vec![])];
    let menu = ui::node("List.Dropdown", json!({"tooltip": "Difficulty mode", "value": mode, "actionId": "same-mode"}), only.into());
    let props = json!({"columns": COLUMNS, "filtering": false, "searchBarAccessory": menu, "searchBarPlaceholder": title});
    sdk::view(TITLE, ui::node("Grid", props, tiles), actions)
}

fn score_page(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.action("Clear History Score", "clear", Value::Null), preferences_action(&mut view)];
    let page = state["page"].clone();
    let heading = if page["record"] == true { "🎉 Your Score 🎉" } else { "Your Score" };
    let score = page["score"].as_u64().unwrap_or(0);
    // Keycaps are the largest digits a text can have.
    let digits: String = score.to_string().chars().map(|digit| format!("{digit}\u{fe0f}\u{20e3} ")).collect();
    let markdown = format!("# {heading}\n\n{} Mode\n\n# {digits}\n", mode_of(&page["mode"]));
    let rows = MODES.iter().map(|mode| (format!("{mode} Mode"), best(&state["best"], mode).to_string()));
    let rows = rows.map(|(title, text)| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]));
    let mut facts = vec![ui::node("Detail.Metadata.Label", json!({"title": "Highest scores", "text": ""}), vec![])];
    facts.extend(rows);
    let mut root = shared::detail(&markdown, &actions, facts);
    if let Some(props) = root["props"].as_object_mut() {
        props.insert("backActionId".into(), json!(view.callback("lobby", Value::Null)));
    }
    view.finish(state, "Score", root)
}

fn draw(state: &mut Value, payload: &Value) -> Value {
    if state["end"].is_u64() {
        board(state, now_ms())
    } else if state["page"].is_object() {
        score_page(state)
    } else {
        lobby(state, duration(&payload["preferences"]))
    }
}

// ---- Steps ----

async fn finish(ctx: &ExtensionContext, state: &mut Value) -> Value {
    clock::stop(state);
    put(state, "end", Value::Null);
    let (mode, score) = (mode_of(&state["mode"]), state["score"].as_u64().unwrap_or(0));
    let record = score > best(&state["best"], mode);
    put(state, "page", json!({"mode": mode, "score": score, "record": record}));
    if !record {
        return score_page(state);
    }
    let mut scores = all_best(&state["best"]);
    scores.insert(mode.into(), json!(score));
    let saved = save(ctx, scores.clone(), mode).await;
    put(state, "best", json!(scores));
    match saved {
        Ok(_) => shared::with_notice(score_page(state), &format!("New record in {mode} mode: {score}"), true),
        Err(error) => shared::with_notice(score_page(state), &error, false),
    }
}

async fn click(ctx: &ExtensionContext, payload: &Value, state: &mut Value, cell: usize) -> CoreResult {
    let now = now_ms();
    if now >= state["end"].as_u64().unwrap_or(0) {
        return Ok(finish(ctx, state).await);
    }
    if state["board"]["place"] == cell {
        let score = state["score"].as_u64().unwrap_or(0) + 1;
        put(state, "score", score);
    }
    // Every choice deals a new board, right or wrong.
    put(state, "board", deal(mode_of(&state["mode"]), cell)?);
    Ok(draw(state, payload))
}

fn start(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (now, seconds) = (now_ms(), duration(&payload["preferences"]));
    put(state, "board", deal(mode_of(&state["mode"]), 0)?);
    put(state, "score", 0);
    put(state, "end", now + seconds * 1000);
    put(state, "page", Value::Null);
    clock::wake_at(ctx, state, (1..=seconds).map(|second| now + second * 1000).collect())?;
    Ok(draw(state, payload))
}

async fn clear(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if !shared::confirm(ctx, "Clear History Score", "Set the highest score of every mode back to zero?", "Clear").await? {
        return Ok(sdk::unchanged());
    }
    let none = all_best(&Value::Null);
    save(ctx, none.clone(), mode_of(&state["mode"])).await?;
    put(state, "best", json!(none));
    Ok(shared::with_notice(score_page(state), "The scores are cleared", true))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            clock::stop(state);
            let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            *state = json!({"mode": mode_of(&store["mode"]), "best": all_best(&store["best"])});
            return Ok(draw(state, payload));
        }
        "extension:refresh-session" => {
            return Ok(match state["end"].as_u64() {
                None => sdk::unchanged(),
                Some(end) if now_ms() >= end => finish(ctx, state).await,
                Some(_) => draw(state, payload),
            });
        }
        "extension:dispose-session" => clock::stop(state),
        "extension:invoke-action" if state["end"].is_u64() => {
            let id = ui::text(payload, "actionId");
            if id == "settings" {
                return shared::open_settings(ctx).await;
            }
            if let Some(cell) = (0..CELLS).find(|cell| id == format!("cell-{cell}")) {
                return click(ctx, payload, state, cell).await;
            }
            return Ok(draw(state, payload));
        }
        "extension:invoke-action" => {
            let verb = ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default();
            match verb.as_str() {
                "start" => return start(ctx, payload, state),
                "settings" => return shared::open_settings(ctx).await,
                "clear" => return clear(ctx, state).await,
                "history" => put(state, "page", json!({"mode": state["mode"], "score": 0, "record": false})),
                "lobby" => put(state, "page", Value::Null),
                "mode" => {
                    let mode = mode_of(&payload["formValues"]["value"]);
                    put(state, "mode", mode);
                    // The choice counts for this game even if it cannot be kept.
                    let _ = save(ctx, all_best(&state["best"]), mode).await;
                }
                _ => {}
            }
            return Ok(draw(state, payload));
        }
        _ => {}
    }
    Ok(sdk::unchanged())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_odd_icon_differs_and_moves() {
        for mode in MODES {
            for group in groups(mode) {
                let mut sorted = group.to_vec();
                sorted.sort_unstable();
                sorted.dedup();
                assert_eq!(sorted.len(), group.len(), "{group:?}");
                // The app shows a longer text as a picture that is missing.
                assert!(group.len() > 2 && group.iter().all(|icon| icon.chars().count() <= 4 && !icon.is_ascii()));
            }
            for last in [0, 7, CELLS - 1].into_iter().cycle().take(300) {
                let board = deal(mode, last).unwrap();
                let place = board["place"].as_u64().unwrap() as usize;
                assert!(place < CELLS && place != last && board["common"] != board["odd"] && board["odd"].is_string(), "{board}");
            }
        }
    }

    #[test]
    fn settings_and_scores_are_checked() {
        assert_eq!((duration(&json!({"allCountDownTime": "5"})), duration(&json!({"allCountDownTime": "-1"})), duration(&json!(null))), (5, 30, 30));
        assert_eq!((mode_of(&json!("Hell")), mode_of(&json!("easy")), mode_of(&json!(3))), ("Hell", "Easy", "Easy"));
        assert_eq!(all_best(&json!({"Easy": 3, "Hell": "x", "Other": 9})).values().filter_map(Value::as_u64).sum::<u64>(), 3);
    }

    #[test]
    fn the_board_has_one_odd_cell_and_tells_the_time() {
        let state = json!({"mode": "Hard", "end": 31_000, "score": 4, "board": {"common": "🔈", "odd": "🔇", "place": 9}});
        let view = board(&state, 1_500);
        let tiles = view["root"]["children"].as_array().unwrap();
        assert_eq!((tiles.len(), tiles.iter().filter(|tile| tile["props"]["content"] == "🔇").count()), (32, 1));
        assert_eq!(view["actions"][0]["title"], "Find 🔇   Score: 4   Time left: 30s");
    }
}
