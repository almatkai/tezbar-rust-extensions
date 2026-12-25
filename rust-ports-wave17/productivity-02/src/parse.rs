//! Parse: shows a copied text one word at a time, at a chosen speed.
//!
//! A task wakes the screen when the next word is due. Each redraw moves on by one word at most, so
//! that none is skipped when the app is slower than the reader. Copied texts stay in memory only.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::{sync::watch, time::Instant};

const STORE: &str = "reader";
const SPEEDS: [u32; 7] = [300, 400, 500, 600, 700, 800, 900];
const USUAL: u32 = 400;
/// Fewer words are read faster than a command opens.
const MIN_WORDS: usize = 10;
const MAX_TEXTS: usize = 6;
const MAX_DELETED: usize = 200;
/// Milliseconds between two looks at the clipboard.
const LOOK: i64 = 900;
/// Characters of a word that are shown.
const LONGEST: usize = 40;
const BAR: usize = 24;

// ---- The clock

type Clock = watch::Sender<Option<Instant>>;

fn clocks() -> MutexGuard<'static, HashMap<String, Clock>> {
    static ALL: OnceLock<Mutex<HashMap<String, Clock>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sets when this session has to be drawn again; `None` for not at all.
fn wake(ctx: &ExtensionContext, payload: &Value, wait: Option<Duration>) -> Result<(), String> {
    let session = ui::text(payload, "sessionId");
    let due = wait.map(|wait| Instant::now() + wait);
    let mut clocks = clocks();
    if let Some(clock) = clocks.get(session) {
        clock.send_replace(due);
        return Ok(());
    }
    if due.is_none() {
        return Ok(());
    }
    let (clock, mut set) = watch::channel(due);
    let screen = ctx.clone();
    ctx.spawn(async move {
        // The clock ends with the session, which drops the other side.
        loop {
            let due = *set.borrow_and_update();
            let Some(due) = due else {
                if set.changed().await.is_err() {
                    return;
                }
                continue;
            };
            tokio::select! {
                () = tokio::time::sleep_until(due) => {}
                changed = set.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    continue;
                }
            }
            if screen.invalidate().is_err() {
                return;
            }
            // The redraw sets the next time. Ask again when it got lost.
            if let Ok(Err(_)) = tokio::time::timeout(Duration::from_millis(250), set.changed()).await {
                return;
            }
        }
    })?;
    clocks.insert(session.to_owned(), clock);
    Ok(())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// How long a word is shown, in milliseconds. The end of a sentence takes twice as long.
fn delay(word: &str, speed: u32) -> i64 {
    let usual = 60_000 / i64::from(speed.max(1));
    if word.ends_with(['.', '!', '?']) { usual * 2 } else { usual }
}

// ---- What is read

fn mark(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(12).map(|byte| format!("{byte:02x}")).collect()
}

fn speed(state: &Value) -> u32 {
    state["speed"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| SPEEDS.contains(n)).unwrap_or(USUAL)
}

/// The text that is read, or was read last.
fn current(state: &Value) -> Option<&str> {
    kit::list(&state["texts"]).iter().find(|text| text["id"] == state["current"]).map(|text| ui::text(text, "text"))
}

fn begin(state: &mut Value, id: &str) {
    state["current"] = json!(id);
    state["index"] = json!(0);
    play(state);
}

/// Starts at the word that is shown.
fn play(state: &mut Value) {
    let index = kit::size(&state["index"], 0);
    let first = current(state).and_then(|text| text.split_whitespace().nth(index)).map(|word| delay(word, speed(state)));
    state["playing"] = json!(first.is_some());
    state["due"] = json!(now() + first.unwrap_or_default());
}

/// Moves on by one word when it is time. False when nothing changed.
fn advance(state: &mut Value, now: i64) -> bool {
    let due = state["due"].as_i64().unwrap_or_default();
    if state["playing"] != true || now < due {
        return false;
    }
    let index = kit::size(&state["index"], 0) + 1;
    match current(state).and_then(|text| text.split_whitespace().nth(index)).map(|word| delay(word, speed(state))) {
        // A late redraw is made up for, but each word stays long enough to be read.
        Some(next) => {
            state["due"] = json!((due + next).max(now + next / 2));
            state["index"] = json!(index);
        }
        None => state["playing"] = json!(false),
    }
    true
}

/// Looks for a new text on the clipboard and starts it.
async fn look(ctx: &ExtensionContext, state: &mut Value) -> Result<bool, String> {
    state["looked"] = json!(now());
    // Pictures and files are no reason to complain.
    let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await.map(|reply| kit::said_by_host(&reply)).unwrap_or_default();
    let text = copied.trim();
    let id = mark(text);
    if state["seen"] == id.as_str() {
        return Ok(false);
    }
    state["seen"] = json!(id);
    if text.len() > kit::MAX_TEXT || text.split_whitespace().take(MIN_WORDS).count() < MIN_WORDS {
        return Ok(false);
    }
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved settings of the reader are damaged")?;
    if kit::list(&store["deleted"]).iter().any(|deleted| *deleted == id.as_str()) {
        return Ok(false);
    }
    if !state["texts"].is_array() {
        state["texts"] = json!([]);
    }
    if let Some(texts) = state["texts"].as_array_mut() {
        texts.retain(|known| known["id"] != id.as_str());
        texts.insert(0, json!({"id": id, "text": text}));
        texts.truncate(MAX_TEXTS);
    }
    begin(state, &id);
    Ok(true)
}

async fn set_speed(ctx: &ExtensionContext, state: &mut Value, speed: u32) -> Result<(), String> {
    state["speed"] = json!(speed);
    let saved = sdk::update_store(ctx, STORE, move |store| {
        store["speed"] = json!(speed);
        Ok(())
    });
    saved.await.map(|_| ()).map_err(|_| "The speed could not be saved".into())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut notice = None;
    match op {
        "extension:run-command" => {
            let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved settings of the reader are damaged")?;
            let chosen = kit::preference(payload, "wpm").parse::<u32>().ok().filter(|speed| SPEEDS.contains(speed)).unwrap_or(USUAL);
            *state = json!({"speed": chosen});
            if store["speed"].is_u64() {
                state["speed"] = store["speed"].clone();
            }
            look(ctx, state).await?;
        }
        "extension:dispose-session" => {
            clocks().remove(ui::text(payload, "sessionId"));
            return Ok(sdk::unchanged());
        }
        "extension:refresh-session" => {
            let mut changed = advance(state, now());
            // The next word is more urgent than the clipboard.
            if !changed && now() - state["looked"].as_i64().unwrap_or_default() >= LOOK {
                changed = look(ctx, state).await?;
            }
            if !changed {
                return Ok(sdk::unchanged());
            }
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let id = data.as_str().unwrap_or_default();
            let text = kit::list(&state["texts"]).iter().find(|text| text["id"] == id).map(|text| ui::text(text, "text").to_owned());
            let place = SPEEDS.iter().position(|known| *known == speed(state)).unwrap_or(1);
            match verb.as_str() {
                "read" => begin(state, id),
                "play" => {
                    let last = current(state).map_or(0, |text| text.split_whitespace().count()).saturating_sub(1);
                    if kit::size(&state["index"], 0) >= last {
                        state["index"] = json!(0);
                    }
                    play(state);
                }
                "pause" => state["playing"] = json!(false),
                "faster" | "slower" => {
                    let next = if verb == "faster" { place.checked_add(1) } else { place.checked_sub(1) };
                    let next = next.and_then(|next| SPEEDS.get(next)).copied();
                    let next = next.ok_or(if verb == "faster" { "This is the highest speed" } else { "This is the lowest speed" })?;
                    set_speed(ctx, state, next).await?;
                    notice = Some(format!("{next} words per minute"));
                }
                "speed" => {
                    let chosen = kit::field(payload, "value").parse::<u32>().ok().filter(|speed| SPEEDS.contains(speed));
                    set_speed(ctx, state, chosen.ok_or("Choose a speed from the list")?).await?;
                }
                "copy" => return ui::copy_text(ctx, &text.ok_or("This text is no longer in the list")?, "Copied").await,
                "delete" => {
                    remember_deleted(ctx, id).await?;
                    if let Some(texts) = state["texts"].as_array_mut() {
                        texts.retain(|known| known["id"] != id);
                    }
                    if state["current"] == id {
                        let next = ui::text(&state["texts"][0], "id").to_owned();
                        begin(state, &next);
                    }
                    notice = Some("Deleted from this list".into());
                }
                "open" => return ui::open_url(ctx, id).await,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    let wait = state["due"].as_i64().filter(|_| state["playing"] == true).map(|due| Duration::from_millis(u64::try_from(due - now()).unwrap_or_default()));
    wake(ctx, payload, wait)?;
    let view = screen(state);
    Ok(match notice {
        Some(text) => kit::with_notice(view, &text, true),
        None => view,
    })
}

/// Remembers a deleted text by its mark, so that it does not come back from the clipboard.
async fn remember_deleted(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    let saved = sdk::update_store(ctx, STORE, move |store| {
        if !store["deleted"].is_array() {
            store["deleted"] = json!([]);
        }
        if let Some(all) = store["deleted"].as_array_mut() {
            all.retain(|known| *known != id.as_str());
            all.insert(0, json!(id));
            all.truncate(MAX_DELETED);
        }
        Ok(())
    });
    saved.await.map(|_| ()).map_err(|_| "The text could not be deleted".into())
}

/// A word as a heading. The letter to look at stands out, and stays at about the same place.
fn heading(word: &str) -> String {
    let letters: Vec<char> = word.chars().take(LONGEST + 1).collect();
    let focus = letters.len().min(LONGEST) / 2;
    let part = |letters: &[char]| ui::escape_markdown(&letters.iter().collect::<String>());
    let (before, after) = (&letters[..focus], letters.get(focus + 1..LONGEST.min(letters.len())).unwrap_or_default());
    let more = if letters.len() > LONGEST { "…" } else { "" };
    let indent = "\u{a0}".repeat(8usize.saturating_sub(focus) * 2);
    let letter = letters[focus];
    // Signs like emoji or accents belong to their neighbours and cannot stand alone.
    let single = letter.is_alphanumeric() && after.first().is_none_or(|next| next.is_alphanumeric() || next.is_ascii_punctuation());
    if single {
        format!("# {indent}{}`{letter}`{}{more}", part(before), part(after))
    } else {
        format!("# {indent}{}{}{more}", part(&letters[..=focus]), part(after))
    }
}

fn reading(state: &Value, text: &str) -> String {
    let (index, speed) = (kit::size(&state["index"], 0), speed(state));
    let count = text.split_whitespace().count();
    let Some(word) = text.split_whitespace().nth(index) else { return String::new() };
    let filled = if count > 1 { index * BAR / (count - 1) } else { BAR };
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(BAR - filled.min(BAR)));
    let status = match (state["playing"] == true, index + 1 >= count) {
        (true, _) => String::new(),
        (false, true) => " · finished".into(),
        (false, false) => " · paused".into(),
    };
    format!("\u{a0}\n\n{}\n\n\u{a0}\n\n{bar}\n\n{} of {count} words · {speed} words per minute{status}", heading(word), index + 1)
}

fn screen(state: &mut Value) -> Value {
    let mut view = View::default();
    let texts = kit::list(&state["texts"]).to_vec();
    let playing = state["playing"] == true;
    let rows: Vec<Value> = texts
        .iter()
        .map(|known| {
            let (id, text) = (ui::text(known, "id"), ui::text(known, "text"));
            let own = state["current"] == id;
            let mut actions = vec![match (own, playing) {
                (true, true) => view.act("Pause", "pause", Value::Null),
                (true, false) => view.act("Play", "play", Value::Null),
                (false, _) => view.act("Read This Text", "read", id),
            }];
            actions.push(view.act("Increase Speed", "faster", Value::Null));
            actions.push(view.act("Decrease Speed", "slower", Value::Null));
            actions.push(view.act("Copy Text", "copy", id));
            actions.push(view.act("Delete From This List", "delete", id));
            actions.push(view.act("Open the Original on GitHub", "open", "https://github.com/traf/parse"));
            actions.push(view.act("Open @traf on X", "open", "https://x.com/traf"));
            let title: String = ui::clean_line(text, 1000).chars().take(60).collect();
            let mut row = ui::list_item(id, &title, "", None, actions);
            let shown = if own { reading(state, text) } else { kit::plain(&kit::clip(text, 1000)) };
            kit::panel(&mut row, &shown, vec![]);
            row
        })
        .collect();
    let any = !rows.is_empty();
    let children = if any {
        rows
    } else {
        let hint = format!("Copy a text of at least {MIN_WORDS} words. It starts here by itself.");
        vec![ui::empty("List.EmptyView", "Nothing to read", &hint, &[])]
    };
    let hook = view.hook("speed", Value::Null);
    let options = SPEEDS.iter().map(|speed| ui::node("List.Dropdown.Item", json!({"value": speed.to_string(), "title": format!("{speed} words per minute")}), vec![]));
    let speeds = ui::node("List.Dropdown", json!({"tooltip": "Speed", "value": speed(state).to_string(), "actionId": hook}), options.collect());
    let props = json!({
        "navigationTitle": "Parse",
        "searchBarPlaceholder": "Search the copied texts",
        "isShowingDetail": any,
        "searchBarAccessory": speeds,
    });
    kit::show(view, state, "Parse", ui::node("List", props, children))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Один. two three";

    fn state() -> Value {
        let mut state = json!({"speed": 600, "texts": [{"id": "a", "text": TEXT}]});
        begin(&mut state, "a");
        state
    }

    #[test]
    fn each_word_has_its_time() {
        assert_eq!((delay("word", 300), delay("end.", 300), delay("really?!", 600), delay("3.5", 600)), (200, 400, 200, 100));
        let mut state = state();
        let start = state["due"].as_i64().unwrap() - 200;
        assert!(!advance(&mut state, start + 199));
        assert!(advance(&mut state, start + 200));
        assert_eq!((state["index"].clone(), state["due"].as_i64()), (json!(1), Some(start + 300)));
        // A long break moves on by one word only, and gives it half of its time at least.
        assert!(advance(&mut state, start + 9_000));
        assert_eq!((state["index"].clone(), state["due"].as_i64()), (json!(2), Some(start + 9_050)));
        assert!(advance(&mut state, start + 9_100));
        assert_eq!((state["index"].clone(), state["playing"].clone()), (json!(2), json!(false)));
        assert!(!advance(&mut state, i64::MAX));
    }

    #[test]
    fn the_middle_letter_stands_out() {
        assert!(heading("reading").ends_with("rea`d`ing"));
        assert!(heading("я").ends_with("`я`") && heading("a*b").ends_with("a\\*b"));
        assert!(heading("👋🏽").ends_with("👋🏽") && heading("e\u{301}e\u{301}").ends_with("e\u{301}e\u{301}"));
        let long = heading(&"x".repeat(500));
        assert!(long.ends_with('…') && long.chars().count() < 80, "{long}");
        assert_eq!(heading("ab").matches('\u{a0}').count(), 14);
    }

    #[test]
    fn progress_fits_the_bar() {
        let mut state = state();
        for (index, filled) in [(0, 0), (1, 12), (2, 24)] {
            state["index"] = json!(index);
            let shown = reading(&state, TEXT);
            assert_eq!((shown.matches('█').count(), shown.matches('░').count()), (filled, BAR - filled));
        }
        assert_eq!(reading(&json!({"index": 9}), TEXT), "");
    }
}
