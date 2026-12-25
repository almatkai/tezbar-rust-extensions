//! Wordle: the daily word of the New York Times, and words without end.
use super::art;
use crate::{play::put, random, shared};
use chrono::Utc;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View, web::Request};

const TITLE: &str = "Wordle";
const STORE: &str = "wordle";
const LETTERS: usize = 5;
const TRIES: usize = 6;
const DAILY: &str = "https://www.nytimes.com/svc/wordle/v2";
/// The word lists of the original at the revision this port was made from. They are not part of
/// this extension but are loaded once and kept.
const LISTS: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/raycast-arcade/src/wordlist";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// A shorter list is not one of them.
const FEWEST: usize = 500;

const GRAY: &str = "#787C7E";
const YELLOW: &str = "#CAB458";
const GREEN: &str = "#6BAA64";

// ---- Words ----

fn is_word(text: &str) -> bool {
    text.len() == LETTERS && text.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// The words of a list, one after the other without gaps.
fn listed(source: &str) -> Result<String, String> {
    // Every second part stands between quotation marks.
    let words: String = source.split('"').skip(1).step_by(2).filter(|word| is_word(word)).collect();
    if words.len() < FEWEST * LETTERS { Err("The word list has an unknown format".into()) } else { Ok(words) }
}

fn sound(list: &Value) -> bool {
    list.as_str().is_some_and(|words| words.len() >= FEWEST * LETTERS && words.len().is_multiple_of(LETTERS) && words.bytes().all(|byte| byte.is_ascii_lowercase()))
}

fn contains(list: &Value, word: &str) -> bool {
    let words = list.as_str().unwrap_or_default().as_bytes().as_chunks::<LETTERS>().0;
    words.iter().any(|known| known == word.as_bytes())
}

fn any_word(list: &Value) -> Result<String, String> {
    let words = list.as_str().unwrap_or_default().as_bytes().as_chunks::<LETTERS>().0;
    let word = words.get(random::below(words.len())?).ok_or("The word list is empty")?;
    Ok(String::from_utf8_lossy(word).into_owned())
}

async fn list(name: &str) -> Result<String, String> {
    let request = Request::get(format!("{LISTS}/{name}.js")).timeout(30);
    listed(&shared::send("GitHub", request).await?.text())
}

/// All words that count as a guess (`all`) and those that can be the answer (`answers`).
async fn words(ctx: &ExtensionContext) -> Result<Arc<Value>, String> {
    shared::cached("wordle:words", DAY, async {
        let kept = sdk::read_store(ctx, "words").await.unwrap_or_default();
        if sound(&kept["all"]) && sound(&kept["answers"]) {
            return Ok(kept);
        }
        let (all, answers) = tokio::try_join!(list("all"), list("allowed"))?;
        let words = json!({"all": all, "answers": answers});
        let copy = words.clone();
        // Without a copy they are loaded again next time.
        let _ = sdk::update_store(ctx, "words", move |store| {
            *store = copy;
            Ok(())
        })
        .await;
        Ok(words)
    })
    .await
}

/// The word of the day (`word`) with its number (`number`).
async fn daily(date: &str) -> Result<Arc<Value>, String> {
    shared::cached(&format!("wordle:{date}"), DAY, async {
        let reply = shared::send("The New York Times", Request::get(format!("{DAILY}/{date}.json")).timeout(20)).await?.json()?;
        let word = ui::text(&reply, "solution").to_lowercase();
        if !is_word(&word) {
            return Err("The New York Times sent no word for today".into());
        }
        Ok(json!({"word": word, "number": shared::int(&reply["days_since_launch"])}))
    })
    .await
}

// ---- Rounds ----

#[derive(Clone, Debug, Default, PartialEq)]
struct Round {
    word: String,
    guesses: Vec<String>,
}

impl Round {
    fn read(value: &Value) -> Self {
        let guesses = shared::list(&value["guesses"]).iter().filter_map(Value::as_str).filter(|word| is_word(word));
        Self { word: ui::text(value, "word").to_owned(), guesses: guesses.take(TRIES).map(str::to_owned).collect() }
    }

    fn write(&self) -> Value {
        json!({"word": self.word, "guesses": self.guesses})
    }

    fn won(&self) -> bool {
        self.guesses.last() == Some(&self.word)
    }

    fn over(&self) -> bool {
        self.won() || self.guesses.len() >= TRIES
    }

    /// The tiles as one picture.
    fn board(&self) -> String {
        let mut out = String::new();
        for row in 0..TRIES as u32 {
            let guess = self.guesses.get(row as usize);
            let marks = guess.map(|guess| marks(&self.word, guess));
            for column in 0..LETTERS as u32 {
                let place = (106 * column, 106 * row);
                let Some((colour, letter)) = marks.zip(guess).and_then(|(marks, guess)| {
                    let at = column as usize;
                    Some((marks.get(at).copied()?, guess.get(at..=at)?.to_uppercase()))
                }) else {
                    // An empty tile lets half of the background through.
                    out.push_str(&art::rect(place, (100, 100), 0, "#D4D6DA").replace("/>", r#" fill-opacity="0.5"/>"#));
                    continue;
                };
                out.push_str(&art::rect(place, (100, 100), 0, colour));
                out.push_str(&art::text(&letter, f64::from(place.0) + 50.0, f64::from(place.1) + 50.0, 43.0, "#FFFFFF"));
            }
        }
        art::picture(524, 630, &out)
    }

    fn share(&self, title: &str) -> String {
        let tries = if self.won() { self.guesses.len().to_string() } else { "X".into() };
        let mut out = format!("{title} {tries}/{TRIES}\n");
        for guess in &self.guesses {
            out.push('\n');
            out.extend(marks(&self.word, guess).map(|colour| match colour {
                GREEN => '🟩',
                YELLOW => '🟨',
                _ => '⬜',
            }));
        }
        out
    }
}

/// The colour of every letter. Right places go first, so a letter that comes up more often in the
/// guess than in the word is yellow only as often as it is really still missing.
fn marks(word: &str, guess: &str) -> [&'static str; LETTERS] {
    let mut open: Vec<u8> = word.bytes().zip(guess.bytes()).filter(|(right, letter)| right != letter).map(|(right, _)| right).collect();
    let mut out = [GRAY; LETTERS];
    for (mark, (right, letter)) in out.iter_mut().zip(word.bytes().zip(guess.bytes())) {
        if right == letter {
            *mark = GREEN;
        } else if let Some(at) = open.iter().position(|other| *other == letter) {
            open.swap_remove(at);
            *mark = YELLOW;
        }
    }
    out
}

/// What the original says after the first to the sixth try.
fn praise(tries: usize) -> &'static str {
    ["Genius", "Magnificent", "Impressive", "Splendid", "Great", "Phew"].get(tries.saturating_sub(1)).copied().unwrap_or("Phew")
}

// ---- Search field ----

/// The part of the search field that is new. The app cannot empty the field, so the words that were
/// sent stay in front of it, in `left`.
fn fresh<'a>(mut left: &'a str, field: &'a str) -> (&'a str, &'a str) {
    loop {
        if let Some(new) = field.strip_prefix(left) {
            return (left, new);
        }
        // The user has deleted a part of it: only complete words in front stay old.
        left = left.char_indices().rev().nth(LETTERS - 1).map_or("", |(at, _)| left.get(..at).unwrap_or_default());
    }
}

fn typed(state: &mut Value, field: &str) {
    let left = fresh(ui::text(state, "left"), field).0.to_owned();
    put(state, "left", left);
    put(state, "field", field);
}

fn guess(state: &Value) -> String {
    fresh(ui::text(state, "left"), ui::text(state, "field")).1.trim().to_lowercase()
}

fn forget_field(state: &mut Value) {
    let field = ui::text(state, "field").to_owned();
    put(state, "left", field);
}

// ---- Statistics ----

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0).min(1_000_000_000)
}

/// Adds a finished round. `tries` is empty for a lost one.
fn count(stats: &mut Value, kind: &str, tries: Option<usize>) {
    let old = &stats[kind];
    let mut spread: Vec<u64> = (0..TRIES).map(|at| number(&old["spread"][at])).collect();
    if let Some(wins) = tries.and_then(|tries| spread.get_mut(tries.checked_sub(1)?)) {
        *wins += 1;
    }
    let (played, won) = (number(&old["played"]) + 1, number(&old["won"]) + u64::from(tries.is_some()));
    put(stats, kind, json!({"played": played, "won": won, "spread": spread}));
}

fn bars(spread: &Value) -> String {
    let wins: Vec<u64> = (0..TRIES).map(|at| number(&spread[at])).collect();
    let most = wins.iter().copied().max().unwrap_or(0).max(1);
    let mut out = String::new();
    for (row, wins) in (0u32..).zip(wins) {
        let (top, middle) = (8 + 40 * row, f64::from(23 + 40 * row));
        let digits = wins.to_string();
        out.push_str(&art::text(&(row + 1).to_string(), 20.0, middle, 15.0, "#9A9DA0"));
        out.push_str(&art::rect((40, top), ((30 + wins * 400 / most) as u32, 30), 0, GRAY));
        // The first digit always starts at the same place.
        out.push_str(&art::text(&digits, 55.0 + (digits.len() as f64 - 1.0) * 6.6, middle, 15.0, "#FFFFFF"));
    }
    art::picture(500, 248, &out)
}

fn statistics(stats: &Value) -> String {
    let mut out = "# Wordle Statistics\n".to_owned();
    for (kind, name, article) in [("daily", "Daily", "a"), ("unlimited", "Unlimited", "an")] {
        let (played, won) = (number(&stats[kind]["played"]), number(&stats[kind]["won"]));
        out.push_str(&format!("\n## {name} Games\n\n"));
        if played == 0 {
            out.push_str(&format!("Finish {article} {name} game to see its statistics.\n"));
            continue;
        }
        let share = (won * 100 + played / 2) / played;
        let bars = bars(&stats[kind]["spread"]);
        out.push_str(&format!(
            "| Played | Won | Lost | Win % |\n|---|---|---|---|\n| {played} | {won} | {} | {share} % |\n\n### Guess Distribution\n\n{bars}\n",
            played.saturating_sub(won)
        ));
    }
    out
}

// ---- Screen ----

/// The next word comes at midnight in UTC, because the original asks for the date in UTC.
fn waiting(minute_of_day: u32) -> String {
    match (24 * 60 - minute_of_day.min(24 * 60)) / 60 {
        0 => "< 1h".into(),
        hours => format!("{hours}h"),
    }
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let (daily, unlimited) = (Round::read(&state["daily"]), Round::read(&state["unlimited"]));
    let guess = shared::shorten(&guess(state).to_uppercase(), 12);
    let mut title = "Daily Wordle".to_owned();
    if daily.won() {
        let now = Utc::now().time();
        title = format!("{title} (Next in {})", waiting(chrono::Timelike::num_seconds_from_midnight(&now) / 60));
    }
    let mut rows = vec![];
    for (kind, title, icon, round) in [("daily", title.as_str(), "📅", &daily), ("unlimited", "Wordle Unlimited", "🔁", &unlimited)] {
        let mut actions = vec![];
        if round.over() {
            if kind == "unlimited" {
                actions.push(view.action("Replay", "replay", Value::Null));
            }
            actions.push(view.action("Share", "share", kind));
        } else {
            actions.push(view.action("Submit Guess", "submit", kind));
            if kind == "unlimited" {
                actions.push(view.action("Give Up", "give-up", Value::Null));
            }
        }
        let pending = if round.over() { String::new() } else { guess.clone() };
        let row = shared::with_icon(shared::row(kind, title, "", &[pending], &actions), icon);
        rows.push(shared::with_detail(row, &round.board(), vec![]));
    }
    let row = shared::with_icon(shared::row("stats", "Wordle Statistics", "", &[], &[]), "📊");
    rows.push(shared::with_detail(row, &statistics(&state["stats"]), vec![]));
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "isShowingDetail": true,
        "searchBarPlaceholder": "Enter your guess here...",
    });
    view.finish(state, TITLE, ui::node("List", props, rows))
}

// ---- Steps ----

/// Keeps both boards, and counts a finished round of `kind`, whose `tries` are empty if it was lost.
async fn save(ctx: &ExtensionContext, state: &mut Value, finished: Option<(&'static str, Option<usize>)>) -> Result<(), String> {
    let daily = json!({"date": state["date"], "guesses": state["daily"]["guesses"]});
    let unlimited = state["unlimited"].clone();
    let store = sdk::update_store(ctx, STORE, move |store| {
        let mut stats = if store["stats"].is_object() { store["stats"].take() } else { json!({}) };
        if let Some((kind, tries)) = finished {
            count(&mut stats, kind, tries);
        }
        *store = json!({"daily": daily, "unlimited": unlimited, "stats": stats});
        Ok(())
    })
    .await?;
    put(state, "stats", store["stats"].clone());
    Ok(())
}

async fn open(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let date = Utc::now().format("%Y-%m-%d").to_string();
    let (words, today) = match tokio::try_join!(words(ctx), daily(&date)) {
        Ok(loaded) => loaded,
        Err(error) => return Ok(shared::failed(state, TITLE, &error)),
    };
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let mut daily = Round { word: ui::text(&today, "word").to_owned(), guesses: vec![] };
    if store["daily"]["date"] == date.as_str() {
        daily.guesses = Round::read(&store["daily"]).guesses;
    }
    let mut unlimited = Round::read(&store["unlimited"]);
    if !contains(&words["answers"], &unlimited.word) {
        unlimited = Round { word: any_word(&words["answers"])?, guesses: vec![] };
    }
    for (key, value) in [
        ("date", json!(date)),
        ("number", today["number"].clone()),
        ("daily", daily.write()),
        ("unlimited", unlimited.write()),
        ("stats", store["stats"].clone()),
    ] {
        put(state, key, value);
    }
    let reply = draw(state);
    Ok(match (daily.over(), daily.won()) {
        (true, true) => shared::with_notice(reply, "Daily Word Completed! Try out Wordle Unlimited.", true),
        (true, false) => shared::with_notice(reply, "Already Completed. You were not able to guess the word in 6 attempts.", false),
        _ => reply,
    })
}

async fn submit(ctx: &ExtensionContext, state: &mut Value, kind: &'static str) -> CoreResult {
    let mut round = Round::read(&state[kind]);
    if round.over() {
        return Ok(shared::with_notice(draw(state), "This round is over", false));
    }
    let word = guess(state);
    if word.chars().count() < LETTERS {
        return Ok(shared::with_notice(draw(state), "Too short.", false));
    }
    if word != round.word && !contains(&words(ctx).await?["all"], &word) {
        let text = format!("\"{}\" is not a valid word.", shared::shorten(&word, 30));
        return Ok(shared::with_notice(draw(state), &text, false));
    }
    forget_field(state);
    round.guesses.push(word);
    put(state, kind, round.write());
    let tries = round.guesses.len();
    let finished = round.over().then_some((kind, round.won().then_some(tries)));
    let saved = save(ctx, state, finished).await;
    let reply = draw(state);
    Ok(if saved.is_err() {
        shared::with_notice(reply, "The game could not be saved", false)
    } else if round.won() {
        shared::with_notice(reply, praise(tries), true)
    } else if round.over() {
        shared::with_notice(reply, &format!("The word was \"{}\"", round.word.to_uppercase()), false)
    } else {
        reply
    })
}

/// A new unlimited round. One that was not over yet is given up and counts as lost.
async fn replay(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let old = Round::read(&state["unlimited"]);
    let words = words(ctx).await?;
    forget_field(state);
    put(state, "unlimited", Round { word: any_word(&words["answers"])?, guesses: vec![] }.write());
    let finished = (!old.over()).then_some(("unlimited", None));
    let saved = save(ctx, state, finished).await;
    let reply = draw(state);
    Ok(if saved.is_err() {
        shared::with_notice(reply, "The game could not be saved", false)
    } else if finished.is_some() {
        shared::with_notice(reply, &format!("The word was \"{}\"", old.word.to_uppercase()), false)
    } else {
        reply
    })
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            // What is in the field now was typed before the game was there.
            let field = ui::bounded(ui::text(payload, "searchText"), 4000);
            *state = json!({"field": field, "left": field});
            open(ctx, state).await
        }
        "extension:search-text-changed" => {
            typed(state, &ui::bounded(ui::text(payload, "searchText"), 4000));
            Ok(if state["daily"].is_object() { draw(state) } else { sdk::unchanged() })
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, _)) if verb == "refresh" => open(ctx, state).await,
            Some((verb, kind)) if verb == "submit" => submit(ctx, state, if kind == "daily" { "daily" } else { "unlimited" }).await,
            Some((verb, _)) if verb == "replay" || verb == "give-up" => replay(ctx, state).await,
            Some((verb, kind)) if verb == "share" => {
                let text = if kind == "daily" {
                    Round::read(&state["daily"]).share(&format!("Wordle {}", shared::show(&state["number"])))
                } else {
                    Round::read(&state["unlimited"]).share("Wordle Unlimited")
                };
                ui::copy_text(ctx, &text, "Copied results to clipboard").await
            }
            _ if state["daily"].is_object() => Ok(draw(state)),
            _ => open(ctx, state).await,
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colours(word: &str, guess: &str) -> String {
        marks(word, guess).iter().map(|colour| match *colour {
            GREEN => 'g',
            YELLOW => 'y',
            _ => '-',
        }).collect()
    }

    fn round(word: &str, guesses: &[&str]) -> Round {
        Round { word: word.into(), guesses: guesses.iter().map(|guess| (*guess).to_owned()).collect() }
    }

    #[test]
    fn repeated_letters_are_coloured_as_often_as_they_are_there() {
        for (word, guess, expected) in [
            ("crane", "crane", "ggggg"),
            ("crane", "nacre", "yyyyg"),
            ("abbey", "babes", "yygg-"),
            // One L is in its place, so the other two are not in the word.
            ("world", "lilly", "---g-"),
            ("hello", "level", "yg--y"),
            ("robot", "floor", "--ygy"),
            ("aabbb", "ccaaa", "--yy-"),
            ("mouse", "vivid", "-----"),
        ] {
            assert_eq!(colours(word, guess), expected, "{word} {guess}");
        }
    }

    #[test]
    fn a_round_ends_with_the_word_or_after_six_tries() {
        assert!(!round("crane", &["slate"]).over());
        assert!(round("crane", &["slate", "crane"]).won());
        let lost = round("crane", &["slate"; 6]);
        assert!(lost.over() && !lost.won());
        assert_eq!(lost.share("Wordle 5").lines().next(), Some("Wordle 5 X/6"));
        assert_eq!(round("crane", &["nacre", "crane"]).share("Wordle Unlimited"), "Wordle Unlimited 2/6\n\n🟨🟨🟨🟨🟩\n🟩🟩🟩🟩🟩");
        assert_eq!((praise(1), praise(6)), ("Genius", "Phew"));
        let damaged = json!({"word": "crane", "guesses": ["жук", "toolong", 5, "slate"]});
        assert_eq!(Round::read(&damaged), round("crane", &["slate"]));
        assert!(round("crane", &["slate"]).board().len() > 1000 && round("жуки", &["slate"]).board().starts_with("![]("));
    }

    #[test]
    fn sent_words_in_the_field_do_not_count_again() {
        let mut state = json!({"left": "", "field": ""});
        for (field, expected) in [("cran", "cran"), ("CRANE", "crane")] {
            typed(&mut state, field);
            assert_eq!(guess(&state), expected);
        }
        forget_field(&mut state);
        assert_eq!(guess(&state), "");
        for (field, expected) in [("CRANEsl", "sl"), ("CRANEslate", "slate")] {
            typed(&mut state, field);
            assert_eq!(guess(&state), expected);
        }
        forget_field(&mut state);
        // Deleting reopens the last word, and a replaced text counts completely.
        for (field, expected) in [("CRANEslat", "slat"), ("CRAN", "cran"), ("CRANk", "crank"), ("", ""), ("Ж🎉", "ж🎉")] {
            typed(&mut state, field);
            assert_eq!(guess(&state), expected, "{field}");
        }
    }

    #[test]
    fn lists_are_checked_and_searched_by_word() {
        let source = "  \"abbbb\",\n".repeat(FEWEST);
        let list = json!(listed(&format!("export default [\n{source}  \"crane\", \"slate\", \"no\"]")).unwrap());
        assert!(sound(&list) && contains(&list, "crane") && contains(&list, "slate"));
        // "bcran" stands in the text, but across two words.
        assert!(!contains(&list, "bcran") && !contains(&list, "no") && !contains(&list, ""));
        assert!(is_word(&any_word(&list).unwrap()));
        for bad in ["", "<html>", "export default [\"crane\"]"] {
            assert!(listed(bad).is_err());
        }
        assert!(!sound(&json!("crane")) && !sound(&json!(5)) && any_word(&json!("")).is_err());
    }

    #[test]
    fn statistics_count_each_kind_for_itself() {
        let mut stats = json!({"daily": 5});
        assert!(statistics(&stats).contains("Finish a Daily game") && statistics(&json!(null)).contains("Finish an Unlimited game"));
        count(&mut stats, "daily", Some(3));
        count(&mut stats, "daily", None);
        count(&mut stats, "unlimited", None);
        assert_eq!(stats["daily"], json!({"played": 2, "won": 1, "spread": [0, 0, 1, 0, 0, 0]}));
        let text = statistics(&stats);
        assert!(text.contains("| 2 | 1 | 1 | 50 % |") && text.contains("| 1 | 0 | 1 | 0 % |"), "{text}");
    }

    #[test]
    fn the_time_to_the_next_word() {
        assert_eq!((waiting(0), waiting(23 * 60), waiting(23 * 60 + 1), waiting(9999)), ("24h".into(), "1h".into(), "< 1h".into(), "< 1h".into()));
    }
}
