//! Nano Snake: a snake on a tiny board, drawn with braille dots and steered by typing.
//!
//! The app cannot change the text of the search field while a view is open, so the board is a row of
//! the list and the field only takes the keys. Nothing runs between two pictures except an alarm:
//! while the window is hidden, no picture is asked for and the snake waits.
use crate::{
    clock::{self, now_ms},
    kit::{self, array, aside, key, set, text, Row, View},
    random,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "scores";
const WIDTH: usize = 20;
const HEIGHT: usize = 4;
const HINT: &str = "W↑ A← S↓ D→ or K↑ H← J↓ L→";

type Spot = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Up,
    Right,
    Down,
    Left,
}

const WAYS: [Way; 4] = [Way::Up, Way::Right, Way::Down, Way::Left];

impl Way {
    fn typed(letter: char) -> Option<Self> {
        Some(match letter.to_ascii_lowercase() {
            'w' | 'k' => Self::Up,
            'd' | 'l' => Self::Right,
            's' | 'j' => Self::Down,
            'a' | 'h' => Self::Left,
            _ => return None,
        })
    }

    fn number(self) -> usize {
        WAYS.iter().position(|way| *way == self).unwrap_or(0)
    }

    fn read(value: &Value) -> Option<Self> {
        WAYS.get(usize::try_from(value.as_u64()?).ok()?).copied()
    }

    fn turns_back(self, before: Self) -> bool {
        (self.number() + 2) % 4 == before.number()
    }

    /// The next field, or nothing behind the wall.
    fn from(self, (x, y): Spot) -> Option<Spot> {
        let (x, y) = match self {
            Self::Up => (x, y.checked_sub(1)?),
            Self::Right => (x + 1, y),
            Self::Down => (x, y + 1),
            Self::Left => (x.checked_sub(1)?, y),
        };
        (x < WIDTH && y < HEIGHT).then_some((x, y))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Game {
    /// The head comes first.
    snake: Vec<Spot>,
    food: Option<Spot>,
    way: Way,
    /// Turns that were typed and not made yet.
    turns: Vec<Way>,
    over: bool,
}

fn food(snake: &[Spot]) -> Result<Option<Spot>, String> {
    let free: Vec<Spot> = (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y))).filter(|spot| !snake.contains(spot)).collect();
    if free.is_empty() { Ok(None) } else { Ok(free.get(random::below(free.len())?).copied()) }
}

impl Game {
    fn new() -> Result<Self, String> {
        let snake = vec![(0, 2)];
        Ok(Self { food: food(&snake)?, snake, way: Way::Right, turns: vec![], over: false })
    }

    fn read(value: &Value) -> Option<Self> {
        let spot = |value: &Value| {
            let number = |at: usize| usize::try_from(value[at].as_u64()?).ok();
            Some((number(0)?, number(1)?)).filter(|(x, y)| *x < WIDTH && *y < HEIGHT)
        };
        let snake: Vec<Spot> = array(&value["snake"]).iter().filter_map(spot).collect();
        let turns = array(&value["turns"]).iter().filter_map(Way::read).collect();
        (!snake.is_empty()).then_some(Self { snake, food: spot(&value["food"]), way: Way::read(&value["way"])?, turns, over: value["over"] == true })
    }

    fn write(&self) -> Value {
        let turns: Vec<usize> = self.turns.iter().map(|way| way.number()).collect();
        json!({"snake": self.snake, "food": self.food, "way": self.way.number(), "turns": turns, "over": self.over})
    }

    fn score(&self) -> usize {
        self.snake.len().saturating_sub(1)
    }

    /// The time for one step. A longer snake is faster.
    fn pace(&self) -> u64 {
        125_u64.saturating_sub(5 * self.snake.len() as u64).max(75)
    }

    fn turn(&mut self, way: Way) {
        let before = self.turns.last().copied().unwrap_or(self.way);
        if way != before && !way.turns_back(before) && self.turns.len() < 8 {
            self.turns.push(way);
        }
    }

    fn step(&mut self) -> Result<(), String> {
        if !self.turns.is_empty() {
            self.way = self.turns.remove(0);
        }
        let next = self.snake.first().and_then(|head| self.way.from(*head));
        // The field of the tail is free by the time the head gets there.
        let body = &self.snake[..self.snake.len().saturating_sub(1)];
        let Some(next) = next.filter(|spot| !body.contains(spot)) else {
            self.over = true;
            return Ok(());
        };
        let eats = self.food == Some(next);
        if !eats {
            self.snake.pop();
        }
        self.snake.insert(0, next);
        if eats {
            self.food = food(&self.snake)?;
        }
        Ok(())
    }

    fn filled(&self, spot: Spot) -> bool {
        self.food == Some(spot) || self.snake.contains(&spot)
    }

    /// Two columns and four lines of the board in one character.
    fn braille(&self) -> String {
        const DOTS: [(usize, usize); 8] = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)];
        let letter = |left: usize| {
            let dots: u32 = (0..).zip(DOTS).filter(|(_, (x, y))| self.filled((left + x, *y))).map(|(bit, _): (u32, _)| 1 << bit).sum();
            char::from_u32(0x2800 + dots).unwrap_or(' ')
        };
        format!("|{}|", (0..WIDTH).step_by(2).map(letter).collect::<String>())
    }

    /// The same board, large enough to play on.
    fn large(&self) -> String {
        let edge = "─".repeat(2 * WIDTH);
        let line = |y: usize| {
            let cells = (0..WIDTH).map(|x| {
                if self.snake.first() == Some(&(x, y)) { "▓▓" } else if self.snake.contains(&(x, y)) { "██" } else if self.food == Some((x, y)) { "()" } else { "  " }
            });
            format!("│{}│\n", cells.collect::<String>())
        };
        format!("```\n┌{edge}┐\n{}└{edge}┘\n```", (0..HEIGHT).map(line).collect::<String>())
    }
}

/// What was typed since the last look at the field. A long piece was pasted and does not count.
fn typed<'a>(before: &str, field: &'a str) -> &'a str {
    field.strip_prefix(before).filter(|new| new.chars().count() <= 3).unwrap_or_default()
}

fn draw(state: &Value, game: &Game) -> Value {
    let (score, best) = (game.score(), state["best"].as_u64());
    let best_text = best.map_or("No high score yet".to_owned(), |best| format!("Best: {best}"));
    let status = if game.over { "Game over" } else { "Playing" };
    let mut view = View::default();
    // The ids never change, so a key press never meets an old one while the board moves.
    for (id, title, shortcut) in [("restart", "Restart Game", "r"), ("copy", "Copy Score", "c")] {
        view.actions.push(json!({"kind": "action", "id": id, "title": title}));
        key(&mut view, shortcut);
    }
    let markdown = format!("{}\n\n**{status}** · Score: {score} · {best_text}\n\nType {HINT}\n", game.large());
    let mut rows = vec![];
    for (id, glyph, title, subtitle) in [("board", "🐍", game.braille(), ""), ("score", "🏆", format!("Score: {score}"), best_text.as_str())] {
        let mut row = Row { id, title: &title, subtitle, icon: kit::glyph(glyph, "primarytext"), actions: vec!["restart".into(), "copy".into()], ..Row::default() }.build();
        aside(&mut row, &markdown, vec![]);
        rows.push(row);
    }
    let title = best.map_or(format!("Score: {score}"), |best| format!("Score: {score} • Best: {best}"));
    let props = json!({"__hasServerSearch": true, "filtering": false, "isShowingDetail": true, "searchBarPlaceholder": HINT});
    sdk::view(&title, kit::list(rows, props), view.actions)
}

/// Saves a score that is higher than the saved one, and says whether it was.
async fn save(ctx: &ExtensionContext, game: &Game) -> Result<bool, String> {
    let (score, board) = (game.score(), game.braille());
    kit::change(ctx, STORE, move |store| {
        let record = score as u64 > store["best"].as_u64().unwrap_or(0);
        if record {
            set(store, "best", score);
            set(store, "board", board);
        }
        Ok(record)
    })
    .await
}

fn begin(state: &mut Value) -> Result<(), String> {
    let game = Game::new()?;
    set(state, "due", now_ms() + game.pace());
    set(state, "game", game.write());
    Ok(())
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let Some(mut game) = Game::read(&state["game"]) else { return Ok(sdk::unchanged()) };
    let mut said = None;
    let now = now_ms();
    if game.over {
        return Ok(draw(state, &game));
    }
    // One step for each picture: a snake that catches up would run into the wall unseen.
    if now >= state["due"].as_u64().unwrap_or(0) {
        game.step()?;
        set(state, "due", now + game.pace());
        set(state, "game", game.write());
    }
    if game.over {
        clock::stop(state);
        match save(ctx, &game).await {
            Ok(true) => {
                set(state, "best", game.score());
                said = Some((format!("New high score: {}", game.score()), true));
            }
            Ok(false) => {}
            Err(_) => said = Some(("The score could not be saved".into(), false)),
        }
    } else {
        clock::wake_at(ctx, state, state["due"].as_u64().unwrap_or(now))?;
    }
    let view = draw(state, &game);
    Ok(match said {
        Some((line, good)) => kit::with_toast(view, &line, "", good),
        None => view,
    })
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let field = ui::bounded(text(payload, "searchText"), 20_000);
    match op {
        "extension:run-command" => {
            let best = sdk::read_store(ctx, STORE).await?["best"].as_u64();
            *state = json!({"field": field, "best": best});
            begin(state)?;
        }
        "extension:search-text-changed" => {
            if let Some(mut game) = Game::read(&state["game"]) {
                typed(text(state, "field"), &field).chars().filter_map(Way::typed).for_each(|way| game.turn(way));
                set(state, "game", game.write());
            }
            set(state, "field", field);
        }
        "extension:invoke-action" => match text(payload, "actionId") {
            "restart" => begin(state)?,
            "copy" => {
                let Some(game) = Game::read(&state["game"]) else { return Ok(sdk::unchanged()) };
                return ui::copy_text(ctx, &format!("🐍 Nano Snake, score {}\n{}", game.score(), game.braille()), "Score Copied").await;
            }
            _ => {}
        },
        "extension:refresh-session" if state["game"]["over"] != true => {}
        "extension:dispose-session" => {
            clock::stop(state);
            return Ok(sdk::unchanged());
        }
        _ => return Ok(sdk::unchanged()),
    }
    show(ctx, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(snake: &[Spot], food: Spot, way: Way) -> Game {
        Game { snake: snake.to_vec(), food: Some(food), way, turns: vec![], over: false }
    }

    #[test]
    fn the_snake_moves_eats_and_grows() {
        let mut game = game(&[(0, 2)], (2, 2), Way::Right);
        game.step().unwrap();
        assert_eq!((&game.snake, game.score()), (&vec![(1, 2)], 0));
        game.step().unwrap();
        assert_eq!((&game.snake, game.score()), (&vec![(2, 2), (1, 2)], 1));
        assert!(game.food.is_some_and(|spot| !game.snake.contains(&spot)));
    }

    #[test]
    fn walls_and_the_own_body_end_the_game() {
        for (head, way) in [((0, 0), Way::Up), ((0, 0), Way::Left), ((19, 3), Way::Right), ((19, 3), Way::Down)] {
            let mut game = game(&[head], (5, 1), way);
            game.step().unwrap();
            assert!(game.over && game.snake == [head]);
        }
        let mut bitten = game(&[(1, 1), (1, 2), (2, 2), (2, 1), (2, 0)], (9, 0), Way::Right);
        bitten.step().unwrap();
        assert!(bitten.over);
        // The end of the tail moves away in the same step.
        let mut circle = game(&[(1, 1), (1, 2), (2, 2), (2, 1)], (9, 0), Way::Right);
        circle.step().unwrap();
        assert!(!circle.over && circle.snake[0] == (2, 1));
    }

    #[test]
    fn turns_wait_in_line_and_never_go_back() {
        let mut game = game(&[(5, 2), (4, 2)], (9, 0), Way::Right);
        for letter in "ahWaзj".chars() {
            if let Some(way) = Way::typed(letter) {
                game.turn(way);
            }
        }
        // Left is refused at first; after up it is fine, and so is down after left.
        assert_eq!(game.turns, [Way::Up, Way::Left, Way::Down]);
        game.step().unwrap();
        game.step().unwrap();
        assert_eq!((game.snake[0], game.way), ((4, 1), Way::Left));
    }

    #[test]
    fn a_longer_snake_is_faster() {
        let pace = |length: usize| game(&vec![(0, 0); length], (1, 1), Way::Right).pace();
        assert_eq!([1, 5, 10, 80].map(pace), [120, 100, 75, 75]);
    }

    #[test]
    fn the_board_is_drawn_in_dots() {
        let game = game(&[(1, 3), (0, 3)], (2, 0), Way::Right);
        assert_eq!(game.braille(), format!("|\u{28c0}\u{2801}{}|", "\u{2800}".repeat(8)));
        assert!(game.large().contains("│██▓▓") && game.large().contains("()"));
    }

    #[test]
    fn only_new_letters_count() {
        assert_eq!(typed("wa", "wad"), "d");
        assert_eq!(typed("wa", "wadsw"), "dsw");
        for (before, field) in [("wa", "w"), ("wa", ""), ("", "pasted words"), ("wa", "xyz"), ("wa", "wa")] {
            assert_eq!(typed(before, field), "", "{before} {field}");
        }
    }

    #[test]
    fn a_game_survives_being_saved_and_nonsense_does_not() {
        let mut one = game(&[(3, 1), (2, 1)], (7, 3), Way::Down);
        one.turn(Way::Left);
        assert_eq!(Game::read(&one.write()), Some(one));
        for bad in [json!(null), json!({"snake": []}), json!({"snake": [[99, 1]], "way": 1}), json!({"snake": [[1, 1]], "way": 9})] {
            assert_eq!(Game::read(&bad), None);
        }
        let full: Vec<Spot> = (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y))).collect();
        assert_eq!(food(&full), Ok(None));
    }
}
