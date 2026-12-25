//! A typing test: random words, typed in the search field.
use crate::{
    play::{now_ms, put},
    random, shared,
};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Raytyping";
const LENGTHS: [(&str, &str); 4] = [("10", "10 words"), ("25", "25 words"), ("50", "50 words"), ("100", "100 words")];

/// Short everyday words, chosen so that every letter of the alphabet comes up.
const WORDS: &[&str] = &[
    "above", "across", "after", "again", "almost", "along", "always", "animal", "answer", "apple", "april", "around", "autumn", "away",
    "bake", "balance", "basket", "beach", "because", "before", "behind", "below", "better", "between", "bicycle", "bird", "blue", "boat",
    "book", "bottle", "brave", "bread", "bridge", "bright", "bring", "brother", "build", "button", "cabin", "camera", "candle", "carry",
    "castle", "chair", "change", "cheese", "circle", "city", "clean", "climb", "clock", "cloud", "coffee", "cold", "colour", "copper",
    "corner", "cotton", "count", "country", "cousin", "cream", "cross", "dance", "dinner", "door", "dream", "drive", "early", "earth",
    "easy", "engine", "enough", "evening", "every", "explain", "family", "farm", "fast", "feather", "field", "finger", "fire", "flower",
    "follow", "forest", "fresh", "friend", "frozen", "garden", "gentle", "giant", "glass", "gold", "grape", "green", "guess", "guitar",
    "hammer", "happy", "harbour", "heavy", "hello", "honey", "horse", "house", "hungry", "island", "jacket", "jelly", "journey", "juice",
    "jump", "kettle", "kind", "king", "kitchen", "kite", "ladder", "lake", "laugh", "leaf", "lemon", "letter", "light", "listen",
    "little", "lucky", "magic", "map", "market", "maybe", "meadow", "mirror", "money", "moon", "morning", "mountain", "music", "narrow",
    "near", "needle", "never", "night", "north", "notice", "ocean", "often", "only", "orange", "other", "outside", "paint", "paper",
    "pencil", "people", "piano", "picture", "plain", "planet", "plate", "pocket", "poem", "purple", "puzzle", "quick", "quiet", "quite",
    "rabbit", "rain", "reach", "ready", "river", "road", "rocket", "round", "sail", "salt", "school", "season", "seven", "shadow",
    "sharp", "shoulder", "silver", "simple", "sister", "sleep", "slow", "small", "smile", "snow", "soft", "south", "spoon", "spring",
    "square", "star", "station", "stone", "story", "street", "strong", "summer", "sweet", "table", "teach", "thank", "thunder", "ticket",
    "today", "together", "tower", "train", "travel", "tree", "under", "until", "useful", "valley", "velvet", "village", "violin", "visit",
    "voice", "walk", "warm", "water", "weather", "wheel", "whisper", "window", "winter", "wonder", "wooden", "world", "write", "yellow",
    "young", "zebra", "zero",
];

fn words(count: usize) -> Result<String, String> {
    let mut words: Vec<&str> = vec![];
    while words.len() < count {
        let word = WORDS.get(random::below(WORDS.len())?).copied().unwrap_or_default();
        // The same word twice in a row reads like a mistake.
        if words.last() != Some(&word) {
            words.push(word);
        }
    }
    Ok(words.join(" "))
}

fn length(name: &str) -> &'static str {
    LENGTHS.iter().find(|(known, _)| *known == name).map_or("10", |(known, _)| known)
}

fn reset(state: &mut Value) -> Result<(), String> {
    let count = ui::text(state, "length").parse().unwrap_or(10);
    // The app cannot empty the search field. What is in it now does not belong to the new test.
    let left = state["field"].as_str().unwrap_or_default().to_owned();
    for (key, value) in [("words", json!(words(count)?)), ("left", json!(left)), ("typed", json!(""))] {
        put(state, key, value);
    }
    for key in ["started", "ms"] {
        put(state, key, Value::Null);
    }
    for key in ["keys", "wrong"] {
        put(state, key, 0);
    }
    Ok(())
}

/// The part of the field that belongs to this test, and the old part in front of it.
fn own<'a>(left: &'a str, field: &'a str) -> (&'a str, &'a str) {
    match field.strip_prefix(left) {
        Some(typed) => (left, typed),
        // The user deletes the old text.
        None if left.starts_with(field) => (field, ""),
        // The user has replaced it.
        None => ("", field),
    }
}

/// How many of the letters added since `before` are wrong, and how many were added.
fn judge(test: &str, before: &str, now: &str) -> (u64, u64) {
    let same = before.chars().zip(now.chars()).take_while(|(old, new)| old == new).count();
    let added: Vec<bool> = now.chars().enumerate().skip(same).map(|(at, letter)| test.chars().nth(at) == Some(letter)).collect();
    (added.iter().filter(|right| !**right).count() as u64, added.len() as u64)
}

/// Five characters count as one word, so long and short words weigh the same.
fn speed(right: usize, ms: u64) -> u64 {
    if ms == 0 {
        return 0;
    }
    (right as f64 / 5.0 / (ms as f64 / 60_000.0)).round() as u64
}

fn right(test: &str, typed: &str) -> usize {
    test.chars().zip(typed.chars()).filter(|(wanted, letter)| wanted == letter).count()
}

fn accuracy(keys: u64, wrong: u64) -> u64 {
    (keys.saturating_sub(wrong) * 100 + keys / 2).checked_div(keys).unwrap_or(100)
}

/// The test with the typed part in bold and the first mistake marked.
fn progress(test: &str, typed: &str) -> String {
    let good = test.chars().zip(typed.chars()).take_while(|(wanted, letter)| wanted == letter).count();
    let done: String = test.chars().take(good).collect();
    let rest: String = test.chars().skip(good).collect();
    // Bold text must not end in a space.
    let gap = if done.ends_with(' ') { " " } else { "" };
    let mut out = if done.trim().is_empty() { String::new() } else { format!("**{}**{gap}", done.trim_end()) };
    if typed.chars().count() > good {
        let wrong: String = typed.chars().skip(good).take(20).collect();
        let next = rest.chars().next().map(|letter| if letter == ' ' { "a space".to_owned() } else { format!("\"{letter}\"") });
        out.push_str(&rest);
        out.push_str(&format!("\n\n---\n\nYou typed \"{}\"", ui::escape_markdown(&wrong)));
        out.push_str(&next.map(|next| format!(", expected is {next}")).unwrap_or_default());
    } else {
        out.push_str(&rest);
    }
    out
}

fn draw(state: &mut Value, now: u64) -> Value {
    let test = ui::text(state, "words").to_owned();
    let typed = ui::text(state, "typed").to_owned();
    let (keys, wrong) = (state["keys"].as_u64().unwrap_or(0), state["wrong"].as_u64().unwrap_or(0));
    let finished = state["ms"].as_u64();
    let ms = finished.or_else(|| state["started"].as_u64().map(|start| now.saturating_sub(start))).unwrap_or(0);
    let pace = format!("{} wpm", speed(right(&test, &typed), ms));
    let mut view = View::default();
    let mut actions = vec![view.action("Reload", "reload", Value::Null)];
    let length = ui::text(state, "length").to_owned();
    let menu = view.dropdown("Word Amount", &length, "length", LENGTHS.into_iter());
    let good = test.starts_with(&typed);
    let (markdown, facts) = if finished.is_some() {
        let accuracy = format!("{} %", accuracy(keys, wrong));
        actions.push(view.action("Copy Result", "copy", format!("{pace}, {accuracy} accuracy, {}", shared::count(test.split(' ').count(), "word"))));
        let seconds = format!("{}.{} s", ms / 1000, ms % 1000 / 100);
        let facts = [("Speed", pace.clone()), ("Accuracy", accuracy), ("Mistakes", wrong.to_string()), ("Time", seconds)];
        ("## Done\n\nPress Enter for new words.".to_owned(), shared::labels(shared::PANEL, &facts))
    } else {
        (progress(&test, &typed), vec![])
    };
    let mut row = shared::row("test", &pace, "", &[], &actions);
    row["props"]["icon"] = json!({"source": "Clock", "tintColor": if good || finished.is_some() { "green" } else { "red" }});
    let row = shared::with_detail(row, &markdown, facts);
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "isShowingDetail": true, "actionIds": actions,
        "searchBarPlaceholder": "Type the words here", "searchBarAccessory": menu,
    });
    view.finish(state, TITLE, ui::node("List", props, vec![row]))
}

fn type_text(state: &mut Value, field: String, now: u64) {
    let test = ui::text(state, "words").to_owned();
    let before = ui::text(state, "typed").to_owned();
    let (left, typed) = own(ui::text(state, "left"), &field);
    let (left, typed) = (left.to_owned(), typed.chars().take(test.chars().count()).collect::<String>());
    put(state, "left", left);
    put(state, "field", field);
    if state["ms"].is_u64() {
        // The test is over; what is typed now is only noted, so that the next one can skip it.
        return;
    }
    let (wrong, keys) = judge(&test, &before, &typed);
    if !typed.is_empty() && !state["started"].is_u64() {
        put(state, "started", now);
    }
    for (key, more) in [("wrong", wrong), ("keys", keys)] {
        let sum = state[key].as_u64().unwrap_or(0) + more;
        put(state, key, sum);
    }
    if typed.chars().count() == test.chars().count() {
        put(state, "ms", now.saturating_sub(state["started"].as_u64().unwrap_or(now)).max(1));
    }
    put(state, "typed", typed);
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let now = now_ms();
    match op {
        "extension:run-command" => {
            let saved = shared::remembered(ctx, "length").await;
            *state = json!({"length": length(&saved), "field": ui::bounded(ui::text(payload, "searchText"), 4000)});
            reset(state)?;
        }
        "extension:search-text-changed" => type_text(state, ui::bounded(ui::text(payload, "searchText"), 8000), now),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, text)) if verb == "copy" => return ui::copy_text(ctx, text.as_str().unwrap_or_default(), "Result copied").await,
            Some((verb, _)) if verb == "length" => {
                let chosen = length(ui::text(&payload["formValues"], "value"));
                put(state, "length", chosen);
                shared::remember(ctx, Map::from_iter([("length".to_owned(), json!(chosen))])).await;
                reset(state)?;
            }
            Some(_) => reset(state)?,
            None => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test() -> Value {
        json!({"words": "ab cd", "left": "old", "field": "old", "typed": "", "keys": 0, "wrong": 0, "length": "10"})
    }

    #[test]
    fn the_word_list_is_clean() {
        let all: std::collections::BTreeSet<_> = WORDS.iter().collect();
        assert_eq!(all.len(), WORDS.len());
        assert!(WORDS.iter().all(|word| word.bytes().all(|b| b.is_ascii_lowercase())));
        let text = words(100).unwrap();
        assert_eq!(text.split(' ').count(), 100);
        assert_eq!(length("7"), "10");
    }

    #[test]
    fn old_text_in_the_field_does_not_count() {
        assert_eq!(own("old", "olda"), ("old", "a"));
        assert_eq!(own("old", "ol"), ("ol", ""));
        assert_eq!(own("old", "x"), ("", "x"));
        assert_eq!(own("Ж🎉", "Ж🎉a"), ("Ж🎉", "a"));
    }

    #[test]
    fn a_run_with_a_corrected_mistake() {
        let mut state = test();
        for (field, now) in [("olda", 1000), ("oldax", 1200), ("olda", 1400), ("oldab ", 1600), ("oldab cd", 4000)] {
            type_text(&mut state, field.into(), now);
        }
        assert_eq!((&state["ms"], &state["wrong"], &state["keys"]), (&json!(3000), &json!(1), &json!(6)));
        assert_eq!((speed(5, 3000), accuracy(6, 1), accuracy(0, 0), speed(5, 0)), (20, 83, 100, 0));
        type_text(&mut state, "oldab cde".into(), 5000);
        assert_eq!((&state["ms"], &state["keys"]), (&json!(3000), &json!(6)));
        reset(&mut state).unwrap();
        assert_eq!((&state["left"], &state["typed"]), (&json!("oldab cde"), &json!("")));
    }

    #[test]
    fn the_text_shows_how_far_it_is_right() {
        assert_eq!(progress("ab cd", ""), "ab cd");
        assert_eq!(progress("ab cd", "ab "), "**ab** cd");
        assert!(progress("ab cd", "ab*").starts_with("**ab** cd") && progress("ab cd", "ab*").contains("\\*\", expected is a space"));
        assert!(progress("ab cd", "Ж🎉").contains("expected is \"a\""));
    }

    #[test]
    fn too_much_text_at_once_ends_the_test() {
        let mut state = test();
        type_text(&mut state, "Ж🎉".repeat(3000), 10);
        assert_eq!((&state["ms"], &state["wrong"]), (&json!(1), &json!(5)));
    }
}
