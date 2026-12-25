//! Snake with the rules of the original extension: a wide field, and every food makes it faster.
use crate::{
    play::{self, arrow, button, letter, Button, Cell, Game, Phase},
    random,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::iter::repeat_n;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// The original has 90 to 104 columns, depending on the system and the text size. With its border
/// the field has to fit the 90 columns of a page.
const WIDTH: i32 = 88;
const HEIGHT: i32 = 18;
/// Up to 24 foods make the snake faster.
const FASTEST: u64 = 24;

#[derive(Serialize, Deserialize)]
struct Snake {
    head: Cell,
    /// The part next to the head comes first.
    body: Vec<Cell>,
    way: Cell,
    food: Option<Cell>,
    foods: u64,
    crashed: bool,
}

impl Snake {
    fn covers(&self, cell: Cell) -> bool {
        cell == self.head || self.body.contains(&cell)
    }

    fn ahead(&self, way: Cell) -> Cell {
        (self.head.0 + way.0, self.head.1 + way.1)
    }

    fn row(&self, y: i32) -> String {
        let cells = (0..WIDTH).map(|x| match (x, y) {
            cell if self.covers(cell) => '█',
            cell if self.food == Some(cell) => 'O',
            _ => ' ',
        });
        format!("║{}║", cells.collect::<String>())
    }
}

const TURNING: &[&str] = if cfg!(target_os = "macos") { &["cmd", "shift"] } else { &["opt", "shift"] };
const PAUSE: Button = button("pause", "Pause");
const CONTINUE: Button = button("start", "Continue");
const RESTART: Button = button("restart", "Restart Game");
const COPY: Button = button("copy", "Copy Score to Clipboard");
const STEERING: [Button; 8] = [
    letter("up-letter", "Up", "w"),
    letter("down-letter", "Down", "s"),
    letter("left-letter", "Left", "a"),
    letter("right-letter", "Right", "d"),
    arrow("up", "Up", "up", TURNING),
    arrow("down", "Down", "down", TURNING),
    arrow("left", "Left", "left", TURNING),
    arrow("right", "Right", "right", TURNING),
];

impl Game for Snake {
    const TITLE: &'static str = "Snake";
    const FIRST: Phase = Phase::Playing;

    fn new() -> Result<Self, String> {
        let (x, y) = (random::below(WIDTH as usize - 44)?, random::below(HEIGHT as usize - 10)?);
        let head = (20 + x as i32, 5 + y as i32);
        let food = play::free_cell(WIDTH, HEIGHT, |cell| cell == head)?;
        Ok(Self { head, body: vec![], way: (1, 0), food, foods: 0, crashed: false })
    }

    /// The original keeps the direction over a restart.
    fn again(&mut self) -> Result<(), String> {
        *self = Self { way: self.way, ..Self::new()? };
        Ok(())
    }

    fn tick(&mut self) -> Result<(), String> {
        let next = self.ahead(self.way);
        // The end of the tail counts too, although it is about to move away.
        if !(0..WIDTH).contains(&next.0) || !(0..HEIGHT).contains(&next.1) || self.covers(next) {
            self.crashed = true;
            return Ok(());
        }
        if self.food == Some(next) {
            self.foods += 1;
            self.food = play::free_cell(WIDTH, HEIGHT, |cell| cell == next || self.covers(cell))?;
        }
        self.body.insert(0, self.head);
        self.body.truncate(3 + self.foods as usize);
        self.head = next;
        Ok(())
    }

    /// A turn into the part behind the head is refused, so the snake cannot go back into itself.
    fn key(&mut self, key: &str) {
        if let Some(way) = play::direction(key).filter(|way| !self.covers(self.ahead(*way))) {
            self.way = way;
        }
    }

    fn over(&self) -> bool {
        self.crashed || self.food.is_none()
    }

    /// Up and down are slower, because a line of text is higher than a letter is wide.
    fn step(&self) -> u64 {
        let across = 150 - 5 * self.foods.min(FASTEST);
        if self.way.0 == 0 { across * 6 / 5 } else { across }
    }

    fn score(&self) -> u64 {
        self.foods
    }

    fn page(&self, _: Phase) -> String {
        let mut text = format!("Foods: {}, Speed: {}", self.foods, 1 + self.foods.min(FASTEST));
        if self.over() {
            text = format!("## {}\n\n{text}", if self.crashed { "Game Over 😝" } else { "You win 😀" });
        }
        let border = |left: char, right: char| -> String { [left].into_iter().chain(repeat_n('═', WIDTH as usize)).chain([right]).collect() };
        let mut lines = vec![border('╔', '╗')];
        lines.extend((0..HEIGHT).map(|y| self.row(y)));
        lines.push(border('╚', '╝'));
        format!("{text}\n\n{}", play::code(&lines))
    }

    fn buttons(phase: Phase) -> Vec<&'static Button> {
        let first = match phase {
            Phase::Over => return vec![&RESTART, &COPY],
            Phase::Playing => &PAUSE,
            _ => &CONTINUE,
        };
        [first, &RESTART, &COPY].into_iter().chain(&STEERING).collect()
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    play::run::<Snake>(ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snake() -> Snake {
        Snake { head: (40, 9), food: Some((0, 0)), ..Snake::new().unwrap() }
    }

    #[test]
    fn the_snake_grows_to_its_length_and_by_one_with_every_food() {
        let mut game = snake();
        for length in [1, 2, 3, 3] {
            game.tick().unwrap();
            assert_eq!(game.body.len(), length);
        }
        for foods in 1..=3 {
            game.food = Some((game.head.0 + 1, 9));
            game.tick().unwrap();
            assert_eq!((game.foods, game.body.len()), (foods, 3 + foods as usize));
            assert!(game.food.is_some_and(|food| !game.covers(food)));
        }
        assert!(game.page(Phase::Playing).starts_with("Foods: 3, Speed: 4\n"));
    }

    #[test]
    fn food_makes_it_faster_up_to_a_limit() {
        let mut game = snake();
        let mut steps = vec![];
        for (foods, way) in [(0, (1, 0)), (0, (0, 1)), (1, (1, 0)), (24, (-1, 0)), (24, (0, -1)), (90, (1, 0))] {
            (game.foods, game.way) = (foods, way);
            steps.push(game.step());
        }
        assert_eq!(steps, [150, 180, 145, 30, 36, 30]);
        assert!(game.page(Phase::Playing).contains("Foods: 90, Speed: 25"));
    }

    #[test]
    fn the_snake_cannot_turn_back_into_itself() {
        let mut game = snake();
        game.tick().unwrap();
        for key in ["left", "left-letter", "no such key"] {
            game.key(key);
            assert_eq!(game.way, (1, 0));
        }
        // Two quick turns within one step cannot do it either.
        game.key("up");
        game.key("left");
        assert_eq!(game.way, (0, -1));
        game.tick().unwrap();
        assert!(!game.over() && game.head == (41, 8));
    }

    #[test]
    fn walls_and_the_own_body_end_the_game() {
        for (way, steps) in [((1, 0), WIDTH - 41), ((-1, 0), 40), ((0, -1), 9), ((0, 1), HEIGHT - 10)] {
            let mut game = snake();
            game.food = Some(if way.0 == 0 { (0, 0) } else { (0, 1) });
            game.way = way;
            for _ in 0..steps {
                game.tick().unwrap();
            }
            assert!(!game.over(), "{way:?}");
            game.tick().unwrap();
            assert!(game.over() && game.page(Phase::Over).starts_with("## Game Over"), "{way:?}");
            game.again().unwrap();
            assert!(!game.over() && game.foods == 0 && game.way == way);
        }
        let mut game = snake();
        game.body = vec![(40, 10), (41, 10), (41, 9), (41, 8)];
        game.tick().unwrap();
        assert!(game.over());
    }

    #[test]
    fn a_full_field_wins_and_every_picture_fits_the_page() {
        let mut game = snake();
        game.head = (0, 0);
        game.food = Some((1, 0));
        game.body = (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y))).skip(2).collect();
        game.tick().unwrap();
        let page = game.page(Phase::Over);
        assert!(game.over() && page.starts_with("## You win"));
        let board: Vec<&str> = page.split("```").nth(1).unwrap().trim().lines().collect();
        assert_eq!(board.len(), HEIGHT as usize + 2);
        assert!(board.iter().all(|line| line.chars().count() == 90));
    }
}
