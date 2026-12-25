//! Snake as the arcade has it: 30 by 18 cells, a constant speed and 100 points for an apple.
use crate::play::{self, arrow, button, letter, Button, Cell, Game, Phase};
use serde::{Deserialize, Serialize};

const WIDTH: i32 = 30;
const HEIGHT: i32 = 18;

#[derive(Serialize, Deserialize)]
pub struct Snake {
    /// The head comes first.
    body: Vec<Cell>,
    way: Cell,
    queued: Cell,
    /// There is none when the snake fills the field.
    food: Option<Cell>,
    score: u64,
    dead: bool,
}

fn food(body: &[Cell]) -> Result<Option<Cell>, String> {
    play::free_cell(WIDTH, HEIGHT, |cell| body.contains(&cell))
}

impl Snake {
    fn frame(&self, rows: impl Iterator<Item = String>) -> String {
        let mut lines = vec![format!("┌{}RAYCAST ARCADE{}┐", "─".repeat(22), "─".repeat(24))];
        lines.extend(rows.map(|row| format!("│{row}│")));
        lines.push(format!("└{}┤SCORE: {:06}├{}┘", "─".repeat(22), self.score, "─".repeat(23)));
        play::code(&lines)
    }

    fn message(&self, first: &str, second: &str) -> String {
        self.frame((0..HEIGHT).map(|row| format!("{:^60}", match row {
            8 => first,
            9 => second,
            _ => "",
        })))
    }

    fn cell(&self, cell: Cell) -> &'static str {
        if self.food == Some(cell) {
            return "██";
        }
        match self.body.iter().rposition(|part| *part == cell) {
            Some(place) if place % 2 == 0 => "░░",
            Some(_) => "▒▒",
            None => "  ",
        }
    }
}

const SHIFT: &[&str] = &["shift"];
const PLAY: Button = button("start", "Play");
const PAUSE: Button = button("pause", "Pause");
const UNPAUSE: Button = button("start", "Unpause");
const REPLAY: Button = button("restart", "Replay");
const STEERING: [Button; 8] = [
    letter("up-letter", "Up", "w"),
    letter("down-letter", "Down", "s"),
    letter("left-letter", "Left", "a"),
    letter("right-letter", "Right", "d"),
    arrow("up", "Up", "up", SHIFT),
    arrow("down", "Down", "down", SHIFT),
    arrow("left", "Left", "left", SHIFT),
    arrow("right", "Right", "right", SHIFT),
];

const HELP: &str = "# Game Paused\n\nPress Enter to go on.\n\n# Rules\n\nEat the apples, which are the filled squares. Each one is worth 100 points and makes the snake longer. The walls and the snake's own body end the game.\n\n# Controls\n\n`W`, `A`, `S` and `D` steer the snake.\n";

impl Game for Snake {
    const TITLE: &'static str = "Snake";
    const FIRST: Phase = Phase::Ready;

    fn new() -> Result<Self, String> {
        let body: Vec<Cell> = (0..3).map(|part| (WIDTH / 2 - part, HEIGHT / 2)).collect();
        Ok(Self { food: food(&body)?, body, way: (1, 0), queued: (1, 0), score: 0, dead: false })
    }

    fn tick(&mut self) -> Result<(), String> {
        self.way = self.queued;
        let Some(head) = self.body.first().map(|head| (head.0 + self.way.0, head.1 + self.way.1)) else { return Ok(()) };
        // The end of the tail counts too, although it is about to move away.
        if !(0..WIDTH).contains(&head.0) || !(0..HEIGHT).contains(&head.1) || self.body.contains(&head) {
            self.dead = true;
            return Ok(());
        }
        self.body.insert(0, head);
        self.body.pop();
        if self.food == Some(head) {
            self.food = food(&self.body)?;
            // The new part waits under the head and becomes visible with the next step.
            self.body.push(head);
            self.score += 100;
        }
        Ok(())
    }

    fn key(&mut self, key: &str) {
        if let Some(wanted) = play::direction(key) {
            self.queued = if wanted == (-self.way.0, -self.way.1) { self.way } else { wanted };
        }
    }

    fn over(&self) -> bool {
        self.dead || self.food.is_none()
    }

    fn step(&self) -> u64 {
        250
    }

    fn score(&self) -> u64 {
        self.score
    }

    fn page(&self, phase: Phase) -> String {
        match phase {
            Phase::Ready => self.message("RAYCAST SNAKE.", "PRESS ENTER TO PLAY."),
            Phase::Over => self.message("GAME OVER!", "PRESS ENTER TO TRY AGAIN"),
            Phase::Paused => HELP.into(),
            Phase::Playing => self.frame((0..HEIGHT).map(|y| (0..WIDTH).map(|x| self.cell((x, y))).collect())),
        }
    }

    fn buttons(phase: Phase) -> Vec<&'static Button> {
        match phase {
            Phase::Ready => vec![&PLAY],
            Phase::Paused => vec![&UNPAUSE],
            Phase::Over => vec![&REPLAY],
            Phase::Playing => std::iter::once(&PAUSE).chain(&STEERING).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snake() -> Snake {
        Snake { food: Some((0, 0)), ..Snake::new().unwrap() }
    }

    #[test]
    fn an_apple_scores_and_makes_the_snake_longer() {
        let mut game = snake();
        for (score, length) in [(100, 4), (200, 5)] {
            game.food = Some((game.body[0].0 + 1, 9));
            game.tick().unwrap();
            assert_eq!((game.score, game.body.len()), (score, length));
            assert!(game.food.is_some_and(|food| !game.body.contains(&food)));
        }
        game.food = Some((0, 0));
        game.tick().unwrap();
        assert_eq!(game.body, [(18, 9), (17, 9), (16, 9), (15, 9), (14, 9)]);
        assert!(!game.over());
    }

    #[test]
    fn the_snake_cannot_turn_back() {
        let mut game = snake();
        for key in ["left", "left-letter"] {
            game.key(key);
            assert_eq!(game.queued, (1, 0));
        }
        // Up and at once left: the snake still goes to the right, so left is refused, as in the original.
        game.key("up-letter");
        game.key("left-letter");
        game.tick().unwrap();
        assert_eq!(game.body[0], (16, 9));
        game.key("up-letter");
        game.tick().unwrap();
        game.key("left-letter");
        game.tick().unwrap();
        assert_eq!(game.body[0], (15, 8));
        assert!(!game.over());
    }

    #[test]
    fn walls_and_the_own_body_end_the_game() {
        let mut game = snake();
        for _ in 0..14 {
            game.tick().unwrap();
        }
        assert!(!game.over() && game.body[0].0 == WIDTH - 1);
        game.tick().unwrap();
        assert!(game.over());

        let mut game = snake();
        game.body = vec![(5, 5), (5, 6), (6, 6), (6, 5), (6, 4)];
        game.tick().unwrap();
        assert!(game.over());
        game.again().unwrap();
        assert!(!game.over() && game.score == 0 && game.body.len() == 3);
    }

    #[test]
    fn every_page_has_the_same_size() {
        let game = snake();
        for phase in [Phase::Ready, Phase::Playing, Phase::Over] {
            let page = game.page(phase);
            let lines: Vec<&str> = page.lines().collect();
            assert_eq!(lines.len(), HEIGHT as usize + 4);
            assert!(lines[1..lines.len() - 1].iter().all(|line| line.chars().count() == 62), "{page}");
        }
        assert!(game.page(Phase::Playing).contains("░░▒▒░░") && game.page(Phase::Playing).contains("██"));
    }
}
