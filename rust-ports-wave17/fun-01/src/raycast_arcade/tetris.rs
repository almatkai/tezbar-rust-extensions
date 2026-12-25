//! Tetris with the rules of the original: 22 rows of which 21 are visible, clockwise rotation without
//! wall kicks, and a hard drop that locks at the next step.
use crate::{
    play::{self, button, letter, Button, Game, Phase},
    random,
};
use serde::{Deserialize, Serialize};

const WIDTH: usize = 10;
const HEIGHT: usize = 22;
const LEVELS: u64 = 15;

type Shape = Vec<Vec<bool>>;

const SHAPES: [&[&str]; 7] = [
    &["....", "####", "....", "...."],
    &["#..", "###", "..."],
    &["..#", "###", "..."],
    &["##", "##"],
    &[".##", "##.", "..."],
    &[".#.", "###", "..."],
    &["##.", ".##", "..."],
];

fn shape(rows: &[&str]) -> Shape {
    rows.iter().map(|row| row.chars().map(|mark| mark == '#').collect()).collect()
}

fn shuffled(shapes: &[&[&str]]) -> Result<Vec<Shape>, String> {
    let mut bag: Vec<Shape> = shapes.iter().map(|rows| shape(rows)).collect();
    for last in (1..bag.len()).rev() {
        bag.swap(last, random::below(last + 1)?);
    }
    Ok(bag)
}

fn turned(shape: &Shape) -> Shape {
    let width = shape.first().map_or(0, Vec::len);
    (0..width).map(|column| shape.iter().rev().map(|row| row.get(column) == Some(&true)).collect()).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Piece {
    x: i32,
    y: i32,
    shape: Shape,
}

impl Piece {
    fn new(shape: Shape) -> Self {
        Self { x: if shape.len() == 2 { 4 } else { 3 }, y: 0, shape }
    }

    fn moved(&self, x: i32, y: i32) -> Self {
        Self { x: self.x + x, y: self.y + y, shape: self.shape.clone() }
    }

    /// The row and the column of every block. A place outside the counting range is `usize::MAX`.
    fn blocks(&self) -> Vec<(usize, usize)> {
        let place = |start: i32, step: usize| usize::try_from(i64::from(start) + step as i64).unwrap_or(usize::MAX);
        let rows = self.shape.iter().enumerate();
        rows.flat_map(|(row, blocks)| {
            blocks.iter().enumerate().filter(|(_, block)| **block).map(move |(column, _)| (place(self.y, row), place(self.x, column)))
        })
        .collect()
    }
}

#[derive(Serialize, Deserialize)]
pub struct Tetris {
    /// The blocks that lie; the falling piece is not among them.
    board: Vec<Vec<bool>>,
    piece: Piece,
    /// The first one comes next.
    bag: Vec<Shape>,
    points: u64,
    lines: u64,
    since: u64,
    lost: bool,
}

impl Tetris {
    fn fits(&self, piece: &Piece) -> bool {
        piece.blocks().iter().all(|(row, column)| self.board.get(*row).and_then(|row| row.get(*column)) == Some(&false))
    }

    fn try_piece(&mut self, piece: Piece) {
        if self.fits(&piece) {
            self.piece = piece;
        }
    }

    fn level(&self) -> u64 {
        self.lines / 10 + 1
    }

    /// The next piece. The original starts a new bag as soon as one piece is left in the old one.
    fn deal(&mut self) -> Result<Piece, String> {
        if self.bag.is_empty() {
            self.bag = shuffled(&SHAPES)?;
        }
        let piece = Piece::new(self.bag.remove(0));
        if self.bag.len() <= 1 {
            self.bag = shuffled(&SHAPES)?;
        }
        Ok(piece)
    }

    fn lock(&mut self) {
        for (row, column) in self.piece.blocks() {
            if let Some(block) = self.board.get_mut(row).and_then(|row| row.get_mut(column)) {
                *block = true;
            }
        }
        self.board.retain(|row| row.contains(&false));
        let cleared = HEIGHT - self.board.len().min(HEIGHT);
        let mut board = vec![vec![false; WIDTH]; cleared];
        board.append(&mut self.board);
        self.board = board;
        // The lines count for the level that was reached before them.
        self.points += [0, 100, 300, 500, 800].get(cleared).copied().unwrap_or(0) * self.level();
        self.lines += cleared as u64;
    }

    fn picture(&self) -> Vec<String> {
        let falling = self.piece.blocks();
        let cells = |blocks: &mut dyn Iterator<Item = bool>| blocks.map(|block| if block { "██" } else { "  " }).collect::<String>();
        let seconds = play::now_ms().saturating_sub(self.since) / 1000;
        let rows = self.board.iter().enumerate().skip(1);
        rows.map(|(row, blocks)| {
            let blocks = cells(&mut blocks.iter().enumerate().map(|(column, block)| *block || falling.contains(&(row, column))));
            let side = match row {
                3 => " NEXT:".into(),
                4..=7 => {
                    let next = self.bag.first().and_then(|next| next.get(row - 4));
                    next.map(|next| format!(" {}", cells(&mut next.iter().copied()))).unwrap_or_default()
                }
                9 => format!(" LVL:    {}", self.level()),
                10 => format!(" TIME:   {:02}:{:02}", seconds / 60, seconds % 60),
                11 => format!(" LINES:  {:06}", self.lines),
                12 => format!(" POINTS: {:06}", self.points),
                _ => String::new(),
            };
            format!("│{blocks}│{side}").trim_end().to_owned()
        })
        .collect()
    }
}

const PAUSE: Button = button("pause", "Pause");
const LEFT: Button = letter("left", "Move Piece Left", "a");
const RIGHT: Button = letter("right", "Move Piece Right", "d");
const DOWN: Button = letter("down", "Move Piece Down", "s");
const ROTATE: Button = letter("rotate", "Rotate Piece", "w");
const DROP: Button = letter("drop", "Drop Piece", "space");
const UNPAUSE: Button = button("start", "Unpause");
const RESTART: Button = button("restart", "Restart");

const HELP: &str = "# Game Paused\n\nPress Enter to go on.\n\n# Controls\n\n- `A` and `D` move the piece to the left and to the right\n- `W` rotates it clockwise\n- `S` moves it down by one row\n- `Space` drops it to the ground\n\n# Rules\n\nFill a row completely to clear it. Several rows at once score more, and every ten rows the pieces fall faster. The game ends when a new piece has no room. More about [Tetris on Wikipedia](https://en.wikipedia.org/wiki/Tetris).\n";

impl Game for Tetris {
    const TITLE: &'static str = "Tetris";
    const FIRST: Phase = Phase::Playing;

    /// The original always begins with the long piece.
    fn new() -> Result<Self, String> {
        let [first, others @ ..] = &SHAPES;
        let board = vec![vec![false; WIDTH]; HEIGHT];
        Ok(Self { board, piece: Piece::new(shape(first)), bag: shuffled(others)?, points: 0, lines: 0, since: play::now_ms(), lost: false })
    }

    /// The bag goes on over a restart.
    fn again(&mut self) -> Result<(), String> {
        let piece = self.deal()?;
        *self = Self { piece, bag: std::mem::take(&mut self.bag), ..Self::new()? };
        Ok(())
    }

    fn tick(&mut self) -> Result<(), String> {
        let lower = self.piece.moved(0, 1);
        if self.fits(&lower) {
            self.piece = lower;
        } else if self.piece.y == 0 {
            self.lost = true;
        } else {
            self.lock();
            self.piece = self.deal()?;
        }
        Ok(())
    }

    fn key(&mut self, key: &str) {
        match key {
            "left" => self.try_piece(self.piece.moved(-1, 0)),
            "right" => self.try_piece(self.piece.moved(1, 0)),
            "down" => self.try_piece(self.piece.moved(0, 1)),
            "rotate" => self.try_piece(Piece { shape: turned(&self.piece.shape), ..self.piece }),
            "drop" => {
                for _ in 0..HEIGHT {
                    self.try_piece(self.piece.moved(0, 1));
                }
            }
            _ => {}
        }
    }

    fn over(&self) -> bool {
        self.lost
    }

    /// The gravity of a level is rounded to hundredths of a row per frame, with 60 frames a second.
    fn step(&self) -> u64 {
        let level = self.level().min(LEVELS);
        let gravity = (70 + (level - 1) * 20 + 7) / 14;
        100_000 / (gravity * 60)
    }

    fn score(&self) -> u64 {
        self.points
    }

    fn page(&self, phase: Phase) -> String {
        match phase {
            Phase::Paused => HELP.into(),
            Phase::Over => {
                let lines: Vec<String> = (1..HEIGHT)
                    .map(|row| {
                        let (text, side) = match row {
                            10 => ("GAME", "    PRESS ENTER"),
                            11 => ("OVER", "    TO RESTART"),
                            _ => ("", ""),
                        };
                        format!("│{text:^20}│{side}")
                    })
                    .collect();
                play::code(&lines)
            }
            _ => play::code(&self.picture()),
        }
    }

    fn buttons(phase: Phase) -> Vec<&'static Button> {
        match phase {
            Phase::Paused => vec![&UNPAUSE],
            Phase::Over => vec![&RESTART],
            _ => vec![&PAUSE, &LEFT, &RIGHT, &DOWN, &ROTATE, &DROP],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(piece: usize) -> Tetris {
        Tetris { piece: Piece::new(shape(SHAPES[piece])), ..Tetris::new().unwrap() }
    }

    /// Fills `rows` from the bottom except for the column `gap`.
    fn fill(game: &mut Tetris, rows: usize, gap: usize) {
        for row in game.board.iter_mut().skip(HEIGHT - rows) {
            *row = (0..WIDTH).map(|column| column != gap).collect();
        }
    }

    #[test]
    fn full_lines_go_and_score_by_number_and_level() {
        for (rows, points) in [(1, 100), (2, 300), (3, 500), (4, 800)] {
            for level in [1, 3] {
                let mut game = game(0);
                game.lines = (level - 1) * 10;
                fill(&mut game, rows, 9);
                game.board[HEIGHT - rows - 1][0] = true;
                game.key("rotate");
                for _ in 0..WIDTH {
                    game.key("right");
                }
                game.key("drop");
                assert!(game.board[HEIGHT - 1][0] && game.lines == (level - 1) * 10, "A drop locks at the next step");
                game.tick().unwrap();
                assert_eq!((game.points, game.lines), (points * level, (level - 1) * 10 + rows as u64));
                assert!(game.board.len() == HEIGHT && game.board[HEIGHT - 1][0], "What was above has not come down");
                let left: usize = game.board.iter().flatten().filter(|block| **block).count();
                assert_eq!(left, 1 + 4 - rows, "{rows} rows");
            }
        }
    }

    #[test]
    fn a_line_with_a_gap_stays() {
        let mut game = game(3);
        fill(&mut game, 2, 0);
        game.key("drop");
        game.tick().unwrap();
        assert_eq!((game.points, game.lines), (0, 0));
        assert!(game.board[HEIGHT - 1][1] && !game.board[HEIGHT - 1][0] && game.board[HEIGHT - 3][4]);
    }

    #[test]
    fn rotation_is_clockwise_and_refused_at_the_wall() {
        assert_eq!(turned(&shape(SHAPES[1])), shape(&[".##", ".#.", ".#."]));
        for rows in SHAPES {
            let start = shape(rows);
            assert_eq!(turned(&turned(&turned(&turned(&start)))), start);
        }
        let mut game = game(0);
        game.key("rotate");
        let upright = game.piece.clone();
        for _ in 0..WIDTH {
            game.key("left");
        }
        assert_eq!(game.piece.x, -2, "The upright piece stands in the first column");
        game.key("rotate");
        assert_eq!((game.piece.x, &game.piece.shape), (-2, &upright.shape), "There are no wall kicks");
        game.key("right");
        game.key("right");
        game.key("rotate");
        assert_ne!(game.piece.shape, upright.shape);
    }

    #[test]
    fn walls_and_blocks_stop_a_piece() {
        let mut game = game(3);
        for _ in 0..20 {
            game.key("right");
        }
        assert_eq!(game.piece.x, 8);
        for _ in 0..50 {
            game.key("down");
        }
        assert_eq!(game.piece.y, HEIGHT as i32 - 2);
        game.key("no such key");
        game.tick().unwrap();
        assert!(game.board[HEIGHT - 1][9] && game.piece.y == 0);
    }

    #[test]
    fn a_piece_without_room_ends_the_game_and_a_restart_empties_the_board() {
        let mut game = game(3);
        for _ in 0..HEIGHT / 2 {
            assert!(!game.over());
            game.piece = Piece::new(shape(SHAPES[3]));
            game.key("drop");
            game.tick().unwrap();
        }
        assert!(game.over() && game.page(Phase::Over).contains("PRESS ENTER"));
        game.points = 700;
        game.again().unwrap();
        assert!(!game.over() && game.points == 0 && game.level() == 1 && game.board.iter().flatten().all(|block| !block));
    }

    #[test]
    fn every_ten_lines_are_faster_until_level_fifteen() {
        let mut game = game(0);
        let speeds: Vec<u64> = (0..17).map(|tens| {
            game.lines = tens * 10;
            game.step()
        }).collect();
        assert_eq!((speeds[0], speeds[1], speeds[14], speeds[16]), (333, 277, 66, 66));
        assert!(speeds.windows(2).all(|pair| pair[0] >= pair[1]));
    }

    #[test]
    fn a_bag_has_different_pieces_and_the_picture_shows_the_next_one() {
        let bag = shuffled(&SHAPES).unwrap();
        assert!(SHAPES.iter().all(|rows| bag.contains(&shape(rows))));
        let mut game = game(3);
        for _ in 0..40 {
            let next = game.bag[0].clone();
            assert_eq!(game.deal().unwrap().shape, next);
            assert!(game.bag.len() >= 2);
        }
        game.bag[0] = shape(SHAPES[0]);
        let picture = game.picture();
        assert!(picture.len() == HEIGHT - 1 && picture.iter().all(|line| line.chars().count() < 60));
        assert!(picture[0].contains("████") && picture[2].ends_with("NEXT:") && picture[4].ends_with(" ████████"), "{picture:#?}");
    }
}
