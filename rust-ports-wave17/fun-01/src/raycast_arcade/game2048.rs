//! 2048 as a coloured board. The board is kept until the user comes back.
use super::art;
use crate::{
    play::{self, arrow, button, letter, put, Button, Cell},
    random, shared,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "2048";
const STORE: &str = "2048";
const SIDE: usize = 4;
/// The largest number that can come up on sixteen places is 131072.
const LARGEST: u32 = 131_072;

/// Zero is an empty place.
#[derive(Clone, Debug, Default, PartialEq)]
struct Board([[u32; SIDE]; SIDE]);

/// Pushes one line to its start. A number that has just been merged does not merge again.
fn push(line: [u32; SIDE]) -> [u32; SIDE] {
    let mut out: Vec<(u32, bool)> = vec![];
    for number in line.into_iter().filter(|number| *number > 0) {
        match out.last_mut() {
            Some((last, merged)) if !*merged && *last == number => {
                *last += number;
                *merged = true;
            }
            _ => out.push((number, false)),
        }
    }
    let mut line = [0; SIDE];
    for (place, (number, _)) in line.iter_mut().zip(out) {
        *place = number;
    }
    line
}

impl Board {
    fn new() -> Result<Self, String> {
        let mut board = Self::default();
        board.add()?;
        Ok(board)
    }

    /// Puts a 2 on a free place, or a 4 in one of ten cases.
    fn add(&mut self) -> Result<(), String> {
        let number = if random::below(10)? == 0 { 4 } else { 2 };
        let place = play::free_cell(SIDE as i32, SIDE as i32, |(x, y)| self.0[y as usize][x as usize] > 0)?;
        if let Some((x, y)) = place {
            self.0[y as usize][x as usize] = number;
        }
        Ok(())
    }

    /// The board after a push without a new number; `None` when nothing moves.
    fn pushed(&self, way: Cell) -> Option<Self> {
        let mut next = self.clone();
        for index in 0..SIDE {
            let place = |step: usize| match way {
                (-1, _) => (index, step),
                (1, _) => (index, SIDE - 1 - step),
                (_, -1) => (step, index),
                _ => (SIDE - 1 - step, index),
            };
            let line = push(std::array::from_fn(|step| self.0[place(step).0][place(step).1]));
            for (step, number) in line.into_iter().enumerate() {
                next.0[place(step).0][place(step).1] = number;
            }
        }
        (next != *self).then_some(next)
    }

    fn over(&self) -> bool {
        [(0, -1), (0, 1), (-1, 0), (1, 0)].into_iter().all(|way| self.pushed(way).is_none())
    }

    /// A saved board, if it is one.
    fn read(value: &Value) -> Option<Self> {
        let cells: [[u32; SIDE]; SIDE] = serde_json::from_value(value.clone()).ok()?;
        let numbers: Vec<u32> = cells.iter().flatten().copied().filter(|number| *number > 0).collect();
        let sound = numbers.iter().all(|number| number.is_power_of_two() && (2..=LARGEST).contains(number));
        (sound && !numbers.is_empty()).then_some(Self(cells))
    }

    fn picture(&self) -> String {
        let mut out = art::rect((625, 0), (1000, 1000), 20, "#BCAC9F");
        for (y, row) in (0u32..).zip(self.0) {
            for (x, number) in (0u32..).zip(row) {
                let (left, top) = (655 + 243 * x, 30 + 243 * y);
                let (tile, text) = colours(number);
                out.push_str(&art::rect((left, top), (213, 213), 20, tile));
                if number > 0 {
                    let digits = number.to_string();
                    let height = [72.0, 60.0, 53.0, 48.0, 44.0].get(digits.len() - 1).copied().unwrap_or(40.0);
                    out.push_str(&art::text(&digits, f64::from(left) + 106.5, f64::from(top) + 106.5, height, text));
                }
            }
        }
        art::picture(2250, 1000, &out)
    }
}

/// The colours of a tile and of its number.
fn colours(number: u32) -> (&'static str, &'static str) {
    let tile = match number {
        0 => "#CCC1B4",
        2 => "#EEE4DA",
        4 => "#EEDEC9",
        8 => "#F2B178",
        16 => "#EC8E53",
        32 => "#F47D60",
        64 => "#F65E3B",
        128 => "#EDCF72",
        256 => "#F2D04B",
        512 => "#EFC850",
        1024 => "#EDC53F",
        2048 => "#EDC22E",
        _ => "#3C3A31",
    };
    (tile, if number < 8 { "#776E65" } else { "#FFFFFF" })
}

const SHIFT: &[&str] = &["shift"];
const RESTART: Button = Button {
    id: "restart",
    title: "Restart",
    key: "r",
    modifiers: if cfg!(target_os = "macos") { &["cmd", "shift"] } else { &["ctrl", "shift"] },
    section: "",
};
const REPLAY: Button = button("replay", "Replay");
const SHIFTING: [Button; 8] = [
    letter("left-letter", "Shift Left", "a"),
    letter("right-letter", "Shift Right", "d"),
    letter("up-letter", "Shift Up", "w"),
    letter("down-letter", "Shift Down", "s"),
    arrow("left", "Shift Left", "left", SHIFT),
    arrow("right", "Shift Right", "right", SHIFT),
    arrow("up", "Shift Up", "up", SHIFT),
    arrow("down", "Shift Down", "down", SHIFT),
];

fn draw(board: &Board) -> Value {
    let buttons: Vec<&Button> = if board.over() { vec![&REPLAY] } else { std::iter::once(&RESTART).chain(&SHIFTING).collect() };
    play::screen(TITLE, &board.picture(), &buttons)
}

fn announced(board: &Board) -> Value {
    let reply = draw(board);
    if board.over() { shared::with_notice(reply, "Game Over", false) } else { reply }
}

async fn save(ctx: &ExtensionContext, board: &Board) -> Result<(), String> {
    let cells = json!(board.0);
    sdk::update_store(ctx, STORE, move |store| {
        put(store, "board", cells);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let board = match Board::read(&store["board"]) {
            Some(board) => board,
            None => Board::new()?,
        };
        *state = json!({"board": board.0});
        return Ok(announced(&board));
    }
    if op != "extension:invoke-action" {
        return Ok(sdk::unchanged());
    }
    let mut board = match Board::read(&state["board"]) {
        Some(board) => board,
        None => Board::new()?,
    };
    match ui::text(payload, "actionId") {
        "restart" if !board.over() => {
            if !shared::confirm(ctx, "Are you sure you want to restart?", "The numbers on the board will be lost.", "Restart").await? {
                return Ok(sdk::unchanged());
            }
            board = Board::new()?;
        }
        "replay" if board.over() => board = Board::new()?,
        key => {
            let Some(next) = play::direction(key).and_then(|way| board.pushed(way)) else { return Ok(draw(&board)) };
            board = next;
            board.add()?;
        }
    }
    put(state, "board", json!(board.0));
    Ok(match save(ctx, &board).await {
        Ok(()) => announced(&board),
        Err(_) => shared::with_notice(draw(&board), "The board could not be saved", false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_numbers_merge_once_in_a_move() {
        for (line, pushed) in [
            ([0, 2, 0, 2], [4, 0, 0, 0]),
            ([2, 2, 2, 2], [4, 4, 0, 0]),
            ([2, 2, 2, 0], [4, 2, 0, 0]),
            ([2, 2, 4, 0], [4, 4, 0, 0]),
            ([4, 2, 2, 0], [4, 4, 0, 0]),
            ([4, 4, 8, 16], [8, 8, 16, 0]),
            ([2, 4, 2, 4], [2, 4, 2, 4]),
        ] {
            assert_eq!(push(line), pushed, "{line:?}");
        }
    }

    #[test]
    fn every_direction_merges_from_its_own_side() {
        let row = |line| Board([line, [0; 4], [0; 4], [0; 4]]);
        assert_eq!(row([2, 2, 2, 0]).pushed((-1, 0)), Some(row([4, 2, 0, 0])));
        assert_eq!(row([2, 2, 2, 0]).pushed((1, 0)), Some(row([0, 0, 2, 4])));
        let column = |line: [u32; 4]| Board(line.map(|number| [0, number, 0, 0]));
        assert_eq!(column([2, 2, 2, 0]).pushed((0, -1)), Some(column([4, 2, 0, 0])));
        assert_eq!(column([2, 2, 2, 0]).pushed((0, 1)), Some(column([0, 0, 2, 4])));
        assert_eq!(row([2, 4, 0, 0]).pushed((-1, 0)), None, "Without a change there is no new number");
    }

    #[test]
    fn a_game_begins_with_one_number_and_ends_when_nothing_fits() {
        for _ in 0..50 {
            let board = Board::new().unwrap();
            let numbers: Vec<u32> = board.0.iter().flatten().copied().filter(|number| *number > 0).collect();
            assert!(numbers == [2] || numbers == [4], "{numbers:?}");
            assert!(!board.over());
        }
        let full = |corner| Board([[corner, 4, 2, 4], [4, 2, 4, 2], [2, 4, 2, 4], [4, 2, 4, 2]]);
        assert!(full(2).over() && !full(4).over());
    }

    #[test]
    fn damaged_boards_are_not_used() {
        let board = Board([[2, 0, 0, 0], [0; 4], [0; 4], [0, 0, 0, LARGEST]]);
        assert_eq!(Board::read(&json!(board.0)), Some(board));
        let one = |number: u32| json!(Board([[number, 0, 0, 0], [0; 4], [0; 4], [0; 4]]).0);
        assert!(Board::read(&one(2)).is_some());
        for bad in [json!(null), json!([[2]]), one(0), one(1), one(3), one(1 << 30)] {
            assert_eq!(Board::read(&bad), None, "{bad}");
        }
    }

    #[test]
    fn the_picture_stays_small_with_the_largest_numbers() {
        let picture = Board([[LARGEST; 4]; 4]).picture();
        assert!(picture.starts_with("![](data:image/svg+xml;base64,") && picture.len() < 40_000, "{}", picture.len());
        assert_eq!((colours(4).1, colours(8).1, colours(4096).0), ("#776E65", "#FFFFFF", "#3C3A31"));
    }
}
