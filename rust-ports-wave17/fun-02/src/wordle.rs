//! Wordle: one word per day in English and German, and the history of all games.
use crate::{
    art,
    clock::{self, now_ms, put},
    shared,
};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone};
use serde_json::{json, Value};
use std::{cmp::Reverse, collections::BTreeMap, sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View, web::Request};

const TITLE: &str = "Wordle";
const HISTORY: &str = "Wordle History";
const STORE: &str = "games";
const LETTERS: usize = 5;
const TRIES: usize = 6;
/// The word lists of the original at the revision this port was made from. They are not part of
/// this extension but are loaded once and kept.
const LISTS: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/wordle/src/constants/words";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// A shorter list is not one of them.
const FEWEST: usize = 500;
/// Games that are kept, which are several years of both languages.
const MOST_GAMES: usize = 4000;

const GRAY: &str = "#55595E";
const YELLOW: &str = "#C2A33C";
const GREEN: &str = "#5B9E56";
const RED: &str = "#D0453B";
const OPEN: &str = "#8E949B";
const PAPER: &str = "#2B2E33";

struct Language {
    code: &'static str,
    flag: &'static str,
    keys: [&'static str; 3],
}

const LANGUAGES: [Language; 2] = [
    Language { code: "en-US", flag: "🇺🇸", keys: ["qwertyuiop", "asdfghjkl", "zxcvbnm"] },
    Language { code: "de-DE", flag: "🇩🇪", keys: ["qwertzuiop", "asdfghjkl", "yxcvbnm"] },
];

fn language(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.code == code)
}

// ---- Words ----

fn is_word(text: &str) -> bool {
    text.len() == LETTERS && text.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// The words of a list in their order, one after the other without gaps. The order decides which
/// word belongs to a day, so nothing may be left out.
fn listed(source: &str) -> Result<String, String> {
    // Every second part stands between quotation marks.
    let words: Vec<&str> = source.split('"').skip(1).step_by(2).collect();
    if words.len() < FEWEST || !words.iter().all(|word| is_word(word)) {
        return Err("the word list has an unknown format".into());
    }
    Ok(words.concat())
}

fn sound(list: &Value) -> bool {
    list.as_str().is_some_and(|words| words.len() >= FEWEST * LETTERS && words.len().is_multiple_of(LETTERS) && words.bytes().all(|byte| byte.is_ascii_lowercase()))
}

fn each_word(list: &Value) -> &[[u8; LETTERS]] {
    list.as_str().unwrap_or_default().as_bytes().as_chunks::<LETTERS>().0
}

fn contains(list: &Value, word: &str) -> bool {
    each_word(list).iter().any(|known| known == word.as_bytes())
}

async fn words(ctx: &ExtensionContext, code: &str) -> Result<Arc<Value>, String> {
    let name = format!("words-{code}");
    shared::cached(&name, DAY, async {
        let kept = sdk::read_store(ctx, &name).await.unwrap_or_default();
        if sound(&kept["words"]) {
            return Ok(kept["words"].clone());
        }
        let words = json!(listed(&shared::send("GitHub", Request::get(format!("{LISTS}/{code}.ts")).timeout(20)).await?.text())?);
        let copy = json!({"words": words});
        // Without a copy the list is loaded again next time.
        let _ = sdk::update_store(ctx, &name, move |store| {
            *store = copy;
            Ok(())
        })
        .await;
        Ok(words)
    })
    .await
}

/// One step of the hash the original uses, with JavaScript's mix of whole numbers and 32 bits.
fn fold(hash: i64, text: &str) -> i64 {
    if text.is_empty() {
        return hash;
    }
    let last = text.encode_utf16().fold(hash, |hash, unit| {
        let shifted = i64::from((hash as i32).wrapping_shl(5));
        i64::from((shifted - hash + i64::from(unit)) as i32)
    });
    if last < 0 { last * -2 } else { last }
}

fn hash(text: &str) -> i64 {
    ["[object String]", "string", text].iter().fold(0, |hash, part| fold(hash, part))
}

/// The place of a day's word in a list of `total` words.
fn place(date: NaiveDate, total: usize) -> usize {
    let (day, month) = (i64::from(date.day()), i64::from(date.month0()));
    let hash = hash(&format!("{day}raycast{month}salt{}", date.year()));
    let number = if hash % 2 == 0 { (hash + 1) * day } else { (hash + 3) * (month - day) };
    usize::try_from(number.unsigned_abs() % (total.max(1) as u64)).unwrap_or(0)
}

fn word_of(date: NaiveDate, list: &Value) -> Result<String, String> {
    let words = each_word(list);
    let word = words.get(place(date, words.len())).ok_or("The word list is empty")?;
    Ok(String::from_utf8_lossy(word).into_owned())
}

// ---- Games ----

#[derive(Clone, Debug, PartialEq)]
struct Game {
    code: &'static str,
    date: NaiveDate,
    word: String,
    guesses: Vec<String>,
}

impl Game {
    fn read(value: &Value) -> Option<Self> {
        let word = ui::text(value, "solution");
        let guesses = shared::list(&value["wordsOfGuesses"]).iter().filter_map(Value::as_str).filter(|word| is_word(word));
        Some(Self {
            code: language(ui::text(value, "language"))?.code,
            date: ui::text(value, "date").parse().ok()?,
            word: is_word(word).then(|| word.to_owned())?,
            guesses: guesses.take(TRIES).map(str::to_owned).collect(),
        })
    }

    fn write(&self) -> Value {
        json!({"language": self.code, "date": self.date.to_string(), "solution": self.word, "wordsOfGuesses": self.guesses})
    }

    fn won(&self) -> bool {
        self.guesses.contains(&self.word)
    }

    fn over(&self) -> bool {
        self.won() || self.guesses.len() >= TRIES
    }

    /// A game of an earlier day cannot go on.
    fn standing(&self, today: NaiveDate) -> &'static str {
        if self.won() {
            "Success"
        } else if self.date != today || self.over() {
            "Failure"
        } else {
            "In progress"
        }
    }

    fn day(&self) -> String {
        self.date.format("%m/%d/%Y").to_string()
    }

    fn summary(&self) -> String {
        let flag = language(self.code).map_or("", |language| language.flag);
        let mut out = format!("Wordle • {} • {flag}\n{} • {}/{TRIES} Attempts\n", self.day(), if self.won() { "✅" } else { "❌" }, self.guesses.len());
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

/// The best that is known about every letter.
fn known(game: &Game) -> BTreeMap<char, &'static str> {
    let rank = |colour: &str| [GRAY, YELLOW, GREEN].iter().position(|other| *other == colour);
    let mut out = BTreeMap::new();
    for guess in &game.guesses {
        for (letter, colour) in guess.chars().zip(marks(&game.word, guess)) {
            let best = out.entry(letter).or_insert(colour);
            if rank(colour) > rank(best) {
                *best = colour;
            }
        }
    }
    out
}

// ---- Pictures ----

const TILE: u32 = 80;
const STEP: u32 = TILE + 6;
const WIDTH: u32 = STEP * LETTERS as u32 - 6;

/// A tile with a letter, or an empty one with a frame.
fn tile(row: u32, column: u32, letter: Option<char>, fill: Option<&str>, frame: &str) -> String {
    let (x, y) = (STEP * column, STEP * row);
    let mut out = art::rect((x, y), (TILE, TILE), 6, fill.unwrap_or(frame));
    if fill.is_none() {
        out.push_str(&art::rect((x + 4, y + 4), (TILE - 8, TILE - 8), 3, PAPER));
    }
    if let Some(letter) = letter {
        let middle = f64::from(TILE) / 2.0;
        out.push_str(&art::text(&letter.to_uppercase().to_string(), f64::from(x) + middle, f64::from(y) + middle, 36.0, "#FFFFFF"));
    }
    out
}

fn guessed(row: u32, guess: &str, colours: [&str; LETTERS]) -> String {
    (0..).zip(guess.chars().zip(colours)).map(|(column, (letter, colour))| tile(row, column, Some(letter), Some(colour), OPEN)).collect()
}

/// The tiles, with the word that is being typed (`input`) and whether it can count.
fn tiles(game: &Game, input: &str, wrong: bool) -> String {
    let mut out = String::new();
    for row in 0..TRIES as u32 {
        if let Some(guess) = game.guesses.get(row as usize) {
            out.push_str(&guessed(row, guess, marks(&game.word, guess)));
            continue;
        }
        let mut typed = if row as usize == game.guesses.len() { input } else { "" }.chars();
        for column in 0..LETTERS as u32 {
            let letter = typed.next();
            out.push_str(&tile(row, column, letter, None, if wrong && letter.is_some() { RED } else { OPEN }));
        }
    }
    out
}

fn keyboard(game: &Game, top: u32) -> String {
    let (known, mut out) = (known(game), String::new());
    let keys = language(game.code).map_or([""; 3], |language| language.keys);
    for (row, letters) in (0u32..).zip(keys) {
        let left = (WIDTH + 6).saturating_sub(42 * letters.len() as u32) / 2;
        for (column, letter) in (0u32..).zip(letters.chars()) {
            let (x, y) = (left + 42 * column, top + 50 * row);
            out.push_str(&art::rect((x, y), (36, 44), 5, known.get(&letter).copied().unwrap_or(OPEN)));
            out.push_str(&art::text(&letter.to_uppercase().to_string(), f64::from(x) + 18.0, f64::from(y) + 22.0, 16.0, "#FFFFFF"));
        }
    }
    out
}

fn board(game: &Game, input: &str, wrong: bool) -> String {
    let top = STEP * TRIES as u32 + 14;
    art::picture(WIDTH, top + 144, &format!("{}{}", tiles(game, input, wrong), keyboard(game, top)))
}

/// The page with the rules.
fn rules() -> Value {
    let example = |guess: &str, at: usize, colour: &'static str| {
        let row: String = (0..).zip(guess.chars().enumerate()).map(|(column, (place, letter))| tile(0, column, Some(letter), (place == at).then_some(colour), OPEN)).collect();
        art::picture(WIDTH, TILE, &row)
    };
    let markdown = format!(
        "# How To Play\n\nFind the word of the day in {TRIES} tries. Every guess is a real word with {LETTERS} letters. After each one the tiles show how close you are.\n\n{}\n\n**W** is in the word and in the right place.\n\n{}\n\n**I** is in the word, but in another place.\n\n{}\n\n**U** is not in the word.\n\nA new word comes every day at midnight.\n",
        example("weary", 0, GREEN),
        example("pills", 1, YELLOW),
        example("vague", 3, GRAY),
    );
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ["back"], "backActionId": "back"}), vec![]);
    sdk::view(TITLE, root, vec![button("back", "Back to the Game")])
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

/// Why a guess does not count.
fn objection(game: &Game, list: &Value, guess: &str) -> Option<&'static str> {
    match guess.chars().count() {
        count if count < LETTERS => Some("Not enough letters"),
        count if count > LETTERS => Some("Too many letters"),
        _ if game.guesses.iter().any(|old| old == guess) => Some("Already guessed"),
        _ if !contains(list, guess) => Some("Not in word list"),
        _ => None,
    }
}

// ---- The game ----

/// The time to the next word, or nothing when it is there.
fn countdown(date: NaiveDate, now: DateTime<Local>) -> Option<TimeDelta> {
    let midnight = date.checked_add_days(Days::new(1))?.and_time(NaiveTime::MIN);
    // Where the clocks change at midnight that time does not exist.
    let left = match Local.from_local_datetime(&midnight).earliest() {
        Some(midnight) => midnight.signed_duration_since(now),
        None => midnight.signed_duration_since(now.naive_local()),
    };
    (left > TimeDelta::zero()).then_some(left)
}

fn waiting(date: NaiveDate, now: DateTime<Local>) -> String {
    countdown(date, now).map_or("The next puzzle is available".into(), |left| {
        let seconds = left.num_seconds();
        format!("Next puzzle in {:02}h {:02}m {:02}s", seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
    })
}

fn button(id: &str, title: &str) -> Value {
    json!({"kind": "action", "id": id, "title": title})
}

/// The ids never change, so that a key press never meets an old one while the clock redraws.
fn draw(state: &Value, game: &Game, list: &Value) -> Value {
    if state["help"] == true {
        return rules();
    }
    let guess = guess(state);
    let (rows, buttons, picture) = if game.over() {
        let result = if game.won() { format!("Solved in {} of {TRIES}", game.guesses.len()) } else { format!("The word was {}", game.word.to_uppercase()) };
        let now = Local::now();
        let mut buttons = vec![button("summary", "Show Summary"), button("help", "How To Play")];
        if countdown(game.date, now).is_none() {
            buttons.insert(0, button("next", "Play the Next Puzzle"));
        }
        ([(if game.won() { "🏆" } else { "❌" }, result), ("⏰", waiting(game.date, now))], buttons, board(game, "", false))
    } else {
        let trouble = objection(game, list, &guess);
        let status = match (guess.chars().count(), trouble) {
            (0, _) => format!("Type a {LETTERS}-letter word"),
            (count, _) if count < LETTERS => format!("{count}/{LETTERS} letters"),
            (_, Some("Already guessed")) => "Already guessed".into(),
            (_, Some(_)) => "Invalid word".into(),
            (_, None) => "Valid word".into(),
        };
        let wrong = guess.chars().count() >= LETTERS && trouble.is_some();
        let icon = if wrong { "⚠️" } else { "✏️" };
        let buttons = vec![button("guess", "Make Guess"), button("help", "How To Play")];
        ([("🎯", format!("Guess {} of {TRIES}", game.guesses.len() + 1)), (icon, status)], buttons, board(game, &guess, wrong))
    };
    let ids: Vec<String> = buttons.iter().map(|button| ui::text(button, "id").to_owned()).collect();
    let rows = (0..).zip(rows).map(|(at, (icon, title)): (u8, _)| {
        shared::with_detail(shared::with_icon(shared::row(&format!("row-{at}"), &title, "", &[], &ids), icon), &picture, vec![])
    });
    let props = json!({"isShowingDetail": true, "filtering": false, "__hasServerSearch": true, "searchBarPlaceholder": "Enter your guess"});
    sdk::view(&format!("{TITLE} {}", game.code), ui::node("List", props, rows.collect()), buttons)
}

async fn games(ctx: &ExtensionContext) -> Result<Vec<Game>, String> {
    let store = sdk::read_store(ctx, STORE).await?;
    let mut games: Vec<Game> = shared::list(&store["games"]).iter().filter_map(Game::read).collect();
    games.sort_by_key(|game| Reverse(game.date));
    Ok(games)
}

/// Changes the saved games. Games this version cannot read are left alone.
async fn change(ctx: &ExtensionContext, keep: impl Fn(&Game) -> bool + Send + 'static, add: Option<Game>) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        let mut games = shared::list(&store["games"]).to_vec();
        games.retain(|game| Game::read(game).is_none_or(|game| keep(&game)));
        games.extend(add.as_ref().map(Game::write));
        games.drain(..games.len().saturating_sub(MOST_GAMES));
        *store = json!({"games": games});
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn open(ctx: &ExtensionContext, state: &mut Value, code: &'static str) -> CoreResult {
    let list = match words(ctx, code).await {
        Ok(list) => list,
        Err(error) => return Ok(shared::failed(state, TITLE, &error)),
    };
    let today = Local::now().date_naive();
    let saved = games(ctx).await?.into_iter().find(|game| game.code == code && game.date == today);
    let game = match saved {
        Some(game) => game,
        None => Game { code, date: today, word: word_of(today, &list)?, guesses: vec![] },
    };
    put(state, "game", game.write());
    show(ctx, state, &game, &list)
}

/// Draws the game, and once more in a second if the clock is to be seen.
fn show(ctx: &ExtensionContext, state: &mut Value, game: &Game, list: &Value) -> CoreResult {
    if game.over() && state["help"] != true && countdown(game.date, Local::now()).is_some() {
        clock::wake_at(ctx, state, vec![now_ms() + 1000])?;
    } else {
        clock::stop(state);
    }
    Ok(draw(state, game, list))
}

async fn submit(ctx: &ExtensionContext, state: &mut Value, mut game: Game, list: &Value) -> CoreResult {
    let word = guess(state);
    if let Some(reason) = objection(&game, list, &word) {
        return Ok(shared::with_notice(draw(state, &game, list), &format!("Invalid guess: {reason}"), false));
    }
    forget_field(state);
    game.guesses.push(word);
    put(state, "game", game.write());
    let (code, date) = (game.code, game.date);
    let saved = change(ctx, move |old| old.code != code || old.date != date, Some(game.clone())).await;
    let reply = show(ctx, state, &game, list)?;
    Ok(if saved.is_err() { shared::with_notice(reply, "The game could not be saved", false) } else { reply })
}

async fn play(ctx: &ExtensionContext, code: &'static str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            clock::stop(state);
            // What is in the field now was typed before the game was there.
            let field = ui::bounded(ui::text(payload, "searchText"), 4000);
            *state = json!({"field": field, "left": field});
            return open(ctx, state, code).await;
        }
        "extension:search-text-changed" => typed(state, &ui::bounded(ui::text(payload, "searchText"), 4000)),
        "extension:refresh-session" | "extension:invoke-action" => {}
        "extension:dispose-session" => {
            clock::stop(state);
            return Ok(sdk::unchanged());
        }
        _ => return Ok(sdk::unchanged()),
    }
    let Some(game) = Game::read(&state["game"]) else {
        // The list could not be loaded yet.
        return if op == "extension:invoke-action" { open(ctx, state, code).await } else { Ok(sdk::unchanged()) };
    };
    let list = words(ctx, code).await?;
    if op == "extension:invoke-action" {
        match ui::text(payload, "actionId") {
            "guess" if !game.over() => return submit(ctx, state, game, &list).await,
            "next" if game.over() => return open(ctx, state, code).await,
            "summary" => {
                launch(ctx, "show_history", json!({"language": code})).await?;
                return Ok(sdk::unchanged());
            }
            "help" => put(state, "help", true),
            "back" => put(state, "help", false),
            _ => {}
        }
    }
    show(ctx, state, &game, &list)
}

async fn launch(ctx: &ExtensionContext, command: &str, context: Value) -> Result<(), String> {
    let reply = ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": context})).await?;
    ui::checked(reply, "Tezbar could not open the command").map(|_| ())
}

// ---- History ----

/// The solution of a running game is not among the words, so that a search cannot give it away.
fn found(game: &Game, today: NaiveDate, query: &str) -> bool {
    let standing = game.standing(today);
    let solution = if standing == "In progress" { "" } else { &game.word };
    shared::matches(&format!("{} {} {standing} {solution} {}", game.day(), game.code, game.guesses.join(" ")), query)
}

fn history(state: &mut Value, games: &[Game], today: NaiveDate) -> Value {
    let screen = shared::top(state);
    let chosen = ui::text(&screen, "language").to_owned();
    let mut view = View::default();
    let options = [("all", "All")].into_iter().chain(LANGUAGES.iter().map(|language| (language.code, language.code)));
    let menu = shared::menu(&mut view, "Languages", &chosen, json!({"$key": "language", "pages": 1}), options);
    let mut all = games.iter().filter(|game| language(&chosen).is_none_or(|language| language.code == game.code)).peekable();
    let mut props = json!({"searchBarPlaceholder": "Filter by state, guess or solution"});
    let mut rows = vec![];
    if all.peek().is_none() {
        let mut order: Vec<&str> = LANGUAGES.iter().map(|language| language.code).collect();
        order.sort_by_key(|code| *code != chosen);
        let starts: Vec<String> = order.iter().map(|code| view.action(&format!("Start Playing ({code})"), "play", *code)).collect();
        rows.push(ui::empty("List.EmptyView", "No games yet", "Play your first puzzle, and it will be listed here.", &starts));
        props["actionIds"] = json!(starts);
    } else {
        let found: Vec<&Game> = all.filter(|game| found(game, today, ui::text(&screen, "q"))).collect();
        let (shown, pagination) = shared::page(state, found.len());
        props["isShowingDetail"] = json!(true);
        props["pagination"] = pagination;
        for game in found.into_iter().take(shown) {
            let (standing, key) = (game.standing(today), json!([game.code, game.date.to_string()]));
            let running = standing == "In progress";
            let first = if running { view.action("Continue Playing", "play", game.code) } else { view.action("Copy Summary", "copy", game.summary()) };
            let actions = [first, view.action("Delete Summary", "delete", key), view.action("Delete All Summaries", "delete-all", Value::Null)];
            let row = shared::row(&format!("{}-{}", game.code, game.date), &game.day(), game.code, &[standing.into()], &actions);
            let solution = if running { standing.to_owned() } else { game.word.to_uppercase() };
            let picture = art::picture(WIDTH, STEP * TRIES as u32 - 6, &tiles(game, "", false));
            rows.push(shared::with_detail(row, &format!("{picture}\n\n**{solution}** · {}\n", shared::count(game.guesses.len(), "attempt")), vec![]));
        }
    }
    props["searchBarAccessory"] = menu;
    shared::finish(state, view, HISTORY, ui::node("List", props, rows))
}

async fn show_history(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let wanted = language(ui::text(&payload["launchContext"], "language")).map_or("all", |language| language.code);
    let root = json!({"screen": "history", "q": "", "language": wanted, "pages": 1});
    let mut said = None;
    match shared::step(ctx, op, payload, state, root).await? {
        shared::Step::Done(reply) => return Ok(reply),
        shared::Step::Show(_) => {}
        shared::Step::Other => match ui::route(state, payload) {
            Some((verb, code)) if verb == "play" => {
                let language = code.as_str().and_then(language).ok_or("Unknown language")?;
                launch(ctx, &format!("play_{}", language.code), json!({})).await?;
                return Ok(sdk::unchanged());
            }
            Some((verb, key)) if verb == "delete" => {
                if shared::confirm(ctx, "Delete this summary?", "The saved guesses of this puzzle will be gone for good.", "Delete Summary").await? {
                    change(ctx, move |game| key != json!([game.code, game.date.to_string()]), None).await?;
                    said = Some("Summary deleted");
                }
            }
            Some((verb, _)) if verb == "delete-all"
                && shared::confirm(ctx, "Delete all summaries?", "The saved guesses of all puzzles, also in the other language, will be gone for good.", "Delete All").await? =>
            {
                change(ctx, |_| false, None).await?;
                said = Some("All summaries deleted");
            }
            _ => {}
        },
    }
    let games = games(ctx).await?;
    let reply = history(state, &games, Local::now().date_naive());
    Ok(match said {
        Some(text) => shared::with_notice(reply, text, true),
        None => reply,
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command.strip_prefix("play_").and_then(language) {
        Some(language) => play(ctx, language.code, op, payload, state).await,
        None => show_history(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn game(word: &str, guesses: &[&str]) -> Game {
        Game { code: "en-US", date: day("2026-12-25"), word: word.into(), guesses: guesses.iter().map(|guess| (*guess).to_owned()).collect() }
    }

    /// The expected values come from running the original's functions.
    #[test]
    fn the_word_of_a_day_is_the_one_of_the_original() {
        assert_eq!((format!("{:08x}", hash("abc")), format!("{:08x}", hash(""))), ("1a3ae0ac".into(), "bba68bf6".into()));
        for (date, short, long) in [
            ("2026-12-25", 425, 2007),
            ("2027-01-01", 822, 561),
            ("2026-12-11", 713, 1286),
            ("2026-08-31", 69, 792),
            ("2025-02-14", 846, 1493),
            ("2026-07-12", 84, 1596),
        ] {
            assert_eq!((place(day(date), 1000), place(day(date), 2309)), (short, long), "{date}");
        }
        assert_eq!(place(day("2026-12-25"), 0), 0);
    }

    #[test]
    fn repeated_letters_are_coloured_as_often_as_they_are_there() {
        for (word, guess, expected) in [
            ("crane", "crane", "ggggg"),
            ("crane", "nacre", "yyyyg"),
            ("abbey", "babes", "yygg-"),
            ("world", "lilly", "---g-"),
            ("hello", "level", "yg--y"),
            ("aabbb", "ccaaa", "--yy-"),
        ] {
            let colours: String = marks(word, guess).iter().map(|colour| match *colour {
                GREEN => 'g',
                YELLOW => 'y',
                _ => '-',
            }).collect();
            assert_eq!(colours, expected, "{word} {guess}");
        }
        // L is yellow in the first guess and green in the second.
        let known = known(&game("hello", &["level", "helps"]));
        assert_eq!((known[&'l'], known[&'e'], known[&'v'], known.get(&'z')), (GREEN, GREEN, GRAY, None));
    }

    #[test]
    fn games_end_and_are_summed_up() {
        let (today, later) = (day("2026-12-25"), day("2026-12-26"));
        let running = game("crane", &["slate"]);
        assert_eq!((running.standing(today), running.standing(later)), ("In progress", "Failure"));
        assert_eq!(game("crane", &["slate"; 6]).standing(today), "Failure");
        let won = game("crane", &["nacre", "crane"]);
        assert_eq!(won.standing(later), "Success");
        assert_eq!(won.summary(), "Wordle • 12/25/2026 • 🇺🇸\n✅ • 2/6 Attempts\n\n🟨🟨🟨🟨🟩\n🟩🟩🟩🟩🟩");
        assert_eq!(Game::read(&won.write()), Some(won));
        for bad in [json!(null), json!({"language": "xx", "date": "2026-12-25", "solution": "crane"}), json!({"language": "de-DE", "date": "soon", "solution": "crane"}), json!({"language": "de-DE", "date": "2026-12-25", "solution": "жук"})] {
            assert_eq!(Game::read(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_search_does_not_give_the_running_word_away() {
        let (today, running) = (day("2026-12-25"), game("crane", &["slate"]));
        assert!(found(&running, today, "SLATE progress") && found(&running, today, "12/25") && !found(&running, today, "crane"));
        assert!(found(&running, day("2026-12-26"), "crane failure"));
    }

    #[test]
    fn guesses_are_checked() {
        let list = json!(listed(&format!("export const X = [{}\"crane\", \"slate\"];", "\"abbbb\", ".repeat(FEWEST))).unwrap());
        assert!(sound(&list) && contains(&list, "crane") && !contains(&list, "bcran"));
        let game = game("crane", &["slate"]);
        for (guess, expected) in [("", Some("Not enough letters")), ("жуки", Some("Not enough letters")), ("cranes", Some("Too many letters")), ("slate", Some("Already guessed")), ("zzzzz", Some("Not in word list")), ("crane", None)] {
            assert_eq!(objection(&game, &list, guess), expected, "{guess}");
        }
        for bad in ["", "<html>", "[\"crane\"]"] {
            assert!(listed(bad).is_err());
        }
        assert!(listed(&"\"abbbb\", \"Umlaut\", ".repeat(FEWEST)).is_err() && !sound(&json!(5)));
        assert!(word_of(day("2026-12-25"), &json!("")).is_err());
    }

    #[test]
    fn sent_words_in_the_field_do_not_count_again() {
        let mut state = json!({"left": "", "field": ""});
        typed(&mut state, "CRANE");
        assert_eq!(guess(&state), "crane");
        forget_field(&mut state);
        for (field, expected) in [("CRANE", ""), ("CRANEsl", "sl"), ("CRANEslate", "slate"), ("CRAN", "cran"), ("CRANk", "crank"), ("", ""), ("Ж🎉", "ж🎉")] {
            typed(&mut state, field);
            assert_eq!(guess(&state), expected, "{field}");
        }
    }

    #[test]
    fn the_clock_runs_to_midnight() {
        let at = |text: &str| Local.from_local_datetime(&text.parse::<chrono::NaiveDateTime>().unwrap()).earliest().unwrap();
        assert_eq!(waiting(day("2026-12-10"), at("2026-12-10T21:58:03")), "Next puzzle in 02h 01m 57s");
        assert_eq!(waiting(day("2026-12-10"), at("2026-12-11T00:00:00")), "The next puzzle is available");
        assert!(countdown(NaiveDate::MAX, Local::now()).is_none());
    }

    #[test]
    fn boards_show_what_is_typed() {
        let game = game("crane", &["slate"]);
        assert_ne!(board(&game, "cra", false), board(&game, "", false));
        assert_ne!(board(&game, "zzzzz", true), board(&game, "zzzzz", false));
        assert!(board(&game, "ж<\"", true).starts_with("![](data:image/svg+xml;base64,"));
    }
}
