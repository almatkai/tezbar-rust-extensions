//! Type the Alphabet: how long it takes to type A to Z in the search field.
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Type the Alphabet";
const STORE: &str = "best";
const LETTERS: usize = 26;

/// Milliseconds on a clock that never jumps, counted from the first use in this process.
fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn letter(index: usize) -> char {
    char::from(b'A' + (index % LETTERS) as u8)
}

fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

/// What the user has just typed. The app cannot empty the search field for an extension, so the
/// field also holds everything typed before.
fn typed<'a>(before: &str, now: &'a str) -> &'a str {
    if let Some(new) = now.strip_prefix(before) {
        return new;
    }
    // A shorter rest of the old text means that letters were deleted. One single letter instead
    // of the old text means that the user selected everything and typed.
    if before.starts_with(now) && (now.chars().count() != 1 || before.chars().count() == 2) {
        return "";
    }
    now
}

/// The times in milliseconds since the first letter, one per letter so far.
fn times(state: &Value) -> Vec<u64> {
    state["times"].as_array().into_iter().flatten().filter_map(Value::as_u64).take(LETTERS).collect()
}

/// Counts the right letters in `new` and leaves out the wrong ones. True if one was right.
fn advance(state: &mut Value, new: &str, now: u64) -> bool {
    let mut times = times(state);
    let before = times.len();
    for c in new.chars() {
        if times.len() < LETTERS && c.to_ascii_uppercase() == letter(times.len()) {
            if times.is_empty() {
                state["started"] = json!(now);
            }
            times.push(now.saturating_sub(state["started"].as_u64().unwrap_or(now)));
        }
    }
    let moved = times.len() > before;
    state["times"] = json!(times);
    moved
}

fn playing(state: &mut Value, now: u64) -> Value {
    let done = times(state).len();
    let mut view = View::default();
    let mut lines = vec![];
    let mut actions = vec![];
    if done == 0 {
        lines.push("Type the alphabet from A to Z. The clock starts with the A.".to_owned());
    } else {
        actions.push(view.action("Reset", "reset", Value::Null));
        lines.push((0..done).map(letter).collect());
        lines.push(format!("{} seconds", seconds(now.saturating_sub(state["started"].as_u64().unwrap_or(now)))));
    }
    if let Some(best) = state["best"].as_u64() {
        lines.push(format!("Best time: {} seconds", seconds(best)));
    }
    let next = letter(done).to_string();
    let props = json!({"__hasServerSearch": true, "filtering": false, "actionIds": actions,
                       "searchBarPlaceholder": "Type here. Press Enter to start again"});
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", &next, &lines.join("\n"), &actions)]);
    view.finish(state, TITLE, root)
}

fn statistics(state: &mut Value) -> Value {
    let times = times(state);
    let total = times.last().copied().unwrap_or(0);
    let best = state["best"].as_u64().unwrap_or(total);
    let mut markdown = format!("# Total time: {} seconds\n\n**Best time: {} seconds**\n", seconds(total), seconds(best));
    if state["record"] == true {
        markdown.push_str("\nThat is a new record.\n");
    }
    markdown.push_str("\n| Letter | Time |\n| --- | --- |\n");
    for (index, time) in times.iter().enumerate() {
        let previous = if index == 0 { 0 } else { times[index - 1] };
        markdown.push_str(&format!("| {} | {} s |\n", letter(index), seconds(time.saturating_sub(previous))));
    }
    let mut view = View::default();
    let actions = [
        view.action("Reset", "reset", Value::Null),
        view.action("Copy Time", "copy", seconds(total)),
        view.action("Copy Statistics", "copy", markdown.as_str()),
    ];
    let back = view.callback("reset", Value::Null);
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    view.finish(state, TITLE, root)
}

fn draw(state: &mut Value, now: u64) -> Value {
    if times(state).len() == LETTERS { statistics(state) } else { playing(state, now) }
}

/// Keeps the time if it is a record. Another window may have saved a better one meanwhile.
async fn finished(ctx: &ExtensionContext, state: &mut Value) -> Option<String> {
    let total = times(state).last().copied()?;
    let saved = sdk::update_store(ctx, STORE, move |store| {
        if store["ms"].as_u64().is_none_or(|best| total < best) {
            store["ms"] = json!(total);
        }
        Ok(())
    })
    .await;
    let known = state["best"].as_u64();
    let best = saved.as_ref().ok().and_then(|store| store["ms"].as_u64()).unwrap_or_else(|| known.map_or(total, |best| best.min(total)));
    state["record"] = json!(best == total && known != Some(total));
    state["best"] = json!(best);
    saved.err().map(|_| "The best time could not be saved".into())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let now = now_ms();
    match op {
        "extension:run-command" => {
            let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            *state = json!({"text": "", "times": [], "best": store["ms"].as_u64()});
        }
        "extension:search-text-changed" => {
            let text = ui::bounded(ui::text(payload, "searchText"), 4000);
            let new = typed(ui::text(state, "text"), &text).to_owned();
            state["text"] = json!(text);
            let before = times(state).len();
            if before == LETTERS || !advance(state, &new, now) {
                return Ok(sdk::unchanged());
            }
            if times(state).len() == LETTERS {
                let problem = finished(ctx, state).await;
                let reply = draw(state, now);
                return Ok(match problem {
                    Some(problem) => crate::shared::with_notice(reply, &problem, false),
                    None => reply,
                });
            }
        }
        // Keeps the clock on screen running.
        "extension:refresh-session" => {
            if !(1..LETTERS).contains(&times(state).len()) {
                return Ok(sdk::unchanged());
            }
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
            Some(_) => {
                state["times"] = json!([]);
                state["record"] = json!(false);
            }
            None => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_letters_count() {
        for (before, now, new) in [
            ("", "a", "a"),
            ("abc", "abcd", "d"),
            ("abc", "abcdef", "def"),
            ("abc", "ab", ""),
            ("abc", "", ""),
            // Backspace down to one letter is not the same as replacing the text with it.
            ("ab", "a", ""),
            ("abcxyz", "abc", ""),
            ("abcxyz", "a", "a"),
            ("hello", "a", "a"),
            ("Ж", "Жa", "a"),
        ] {
            assert_eq!(typed(before, now), new, "{before} -> {now}");
        }
    }

    #[test]
    fn wrong_letters_wait_and_times_start_with_the_a() {
        let mut state = json!({});
        assert!(!advance(&mut state, "b1Ж", 50));
        assert!(advance(&mut state, "xA", 100));
        assert!(advance(&mut state, "ccb", 350));
        assert_eq!(times(&state), [0, 250]);
        assert!(!advance(&mut state, "ab", 900));
        assert!(advance(&mut state, "cdefghijklmnopqrstuvwxyzabc", 1100));
        assert_eq!((times(&state).len(), times(&state)[25]), (26, 1000));
        let shown = statistics(&mut state)["root"]["props"]["markdown"].to_string();
        assert!(shown.contains("Total time: 1.000 seconds") && shown.contains("| B | 0.250 s |") && shown.contains("| Z | 0.000 s |"), "{shown}");
    }
}
