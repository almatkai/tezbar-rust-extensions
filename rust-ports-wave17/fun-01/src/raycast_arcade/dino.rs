//! Chrome Dino with the speeds and distances of the original. The drawings are made for this port.
use crate::{
    play::{self, button, Button, Game, Phase},
    random,
};
use serde::{Deserialize, Serialize};

/// The original has 106 or 92 columns, depending on the text size. A page of the app has room for 90.
const WIDTH: usize = 88;
const HEIGHT: usize = 20;
const GROUND: i32 = 16;

const CACTI: [&[&str]; 5] = [
    &["  █  ", "█ █ █", "▀▀█▀▀", "  █  "],
    &["  █▄ ", "▄ ██ ", "▀███▀", "  ██ "],
    &["▄█  ", "██ █", "███▀", "██  "],
    &[" ▄█  ", " ██ ▄", "▀███▀", " ██  "],
    &["  ▄    ", "█ █ ▄█ ", "▀██▀██▀", " ██  █ "],
];
const CLOUDS: [&[&str]; 3] = [
    &["    ░░░░░░░░", "  ░░░░░░░░░░░░░", "░░░░░░░░░░░"],
    &["     ░░░░░", " ░░░░░░░░░░░░", "░░░░░░░░░░░░░░░"],
    &["  ░░░░░░░", "░░░░░░░░░░░░░░", "     ░░░░░░░░░░"],
];
const BODY: [&str; 5] = ["         ▄▄▄▄▄▄ ", "        ██ █████", "  ▄    ▄█████▄▄ ", "  ██▄▄███████ ▀ ", "   ▀███████▀    "];
const HURT: &str = "        ██X█████";
const LEGS: [&str; 2] = ["     █▄  ▀▀     ", "     ▀▀  █▄     "];
const LEGS_IN_THE_AIR: &str = "     █▄  █▄     ";
const GAME_OVER: [&str; 8] = [
    "                  ",
    " G A M E  O V E R ",
    "                  ",
    "      ▄▀▀▀▄▄█     ",
    "      █    ██     ",
    "      █     ▄     ",
    "       ▀▄▄▄▀      ",
    "                  ",
];

type Scene = Vec<Vec<char>>;

/// Everything but the spaces, with the first line in `row`.
fn paint(scene: &mut Scene, lines: &[&str], row: i32, column: i32) {
    for (y, line) in (row..).zip(lines) {
        for (x, mark) in (column..).zip(line.chars()).filter(|(_, mark)| *mark != ' ') {
            if let Some(cell) = cell(scene, y, x) {
                *cell = mark;
            }
        }
    }
}

fn cell(scene: &mut Scene, row: i32, column: i32) -> Option<&mut char> {
    scene.get_mut(usize::try_from(row).ok()?)?.get_mut(usize::try_from(column).ok()?)
}

#[derive(Serialize, Deserialize)]
struct Thing {
    x: f64,
    y: i32,
    kind: usize,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Dino {
    time: u64,
    /// How high the dino is.
    y: i32,
    /// Rows per step in hundredths.
    lift: i32,
    cacti: Vec<Thing>,
    clouds: Vec<Thing>,
    last_cactus: u64,
    score: u64,
    hit: bool,
}

impl Dino {
    fn add_cactus(&mut self) -> Result<(), String> {
        self.cacti.push(Thing { x: WIDTH as f64, y: 0, kind: random::below(CACTI.len())? });
        self.last_cactus = self.time;
        Ok(())
    }

    /// Columns per step.
    fn speed(&self) -> f64 {
        1.0 + (self.score as f64 - 10.0) * 0.002
    }

    /// The ground, the cacti and the clouds. The outer columns stay empty.
    fn scene(&self) -> Scene {
        let mut scene = vec![vec![' '; WIDTH]; HEIGHT];
        if let Some(ground) = scene.get_mut(GROUND as usize) {
            ground.fill('_');
        }
        for (things, shapes, row) in [(&self.cacti, &CACTI[..], GROUND - 3), (&self.clouds, &CLOUDS[..], 1)] {
            for thing in things {
                if let Some(lines) = shapes.get(thing.kind) {
                    paint(&mut scene, lines, row + thing.y, thing.x.floor() as i32);
                }
            }
        }
        for (y, row) in scene.iter_mut().enumerate() {
            let edge = if y == GROUND as usize { '_' } else { ' ' };
            for end in [0, WIDTH - 1] {
                if let Some(cell) = row.get_mut(end) {
                    *cell = edge;
                }
            }
        }
        scene
    }

    fn dino(&self) -> Vec<&'static str> {
        let [head, face, body @ ..] = BODY;
        let legs = if self.y > 0 { LEGS_IN_THE_AIR } else { LEGS[usize::from(self.time / 5 % 2 == 1)] };
        [head, if self.hit { HURT } else { face }].into_iter().chain(body).chain([legs]).collect()
    }

    fn crashes(&self) -> bool {
        let mut scene = self.scene();
        (self.row()..).zip(self.dino()).any(|(y, line)| {
            let marks = line.chars().enumerate().filter(|(_, mark)| *mark != ' ');
            let mut below = marks.filter_map(|(x, _)| cell(&mut scene, y, x as i32).copied());
            below.any(|mark| !matches!(mark, '_' | ' ' | '░'))
        })
    }

    fn row(&self) -> i32 {
        GROUND - BODY.len() as i32 - self.y
    }

    fn picture(&self) -> Vec<String> {
        let mut scene = self.scene();
        paint(&mut scene, &self.dino(), self.row(), 0);
        if self.hit {
            let (top, left) = ((HEIGHT - GAME_OVER.len()) / 2, (WIDTH - GAME_OVER[0].len()) / 2);
            for (row, line) in scene.iter_mut().skip(top).zip(GAME_OVER) {
                for (cell, mark) in row.iter_mut().skip(left).zip(line.chars()) {
                    *cell = mark;
                }
            }
        }
        let score = format!("SCORE: {}", self.score);
        paint(&mut scene, &[score.as_str()], 1, WIDTH as i32 - score.len() as i32);
        scene.iter().map(|row| row.iter().collect::<String>().trim_end().to_owned()).collect()
    }
}

const JUMP: Button = button("jump", "Jump");
const RESTART: Button = button("restart", "Restart");

impl Game for Dino {
    const TITLE: &'static str = "Chrome Dino";
    const FIRST: Phase = Phase::Playing;

    fn new() -> Result<Self, String> {
        Ok(Self::default())
    }

    fn tick(&mut self) -> Result<(), String> {
        if self.time.is_multiple_of(5) {
            self.score += 1;
        }
        // Rounded to whole rows, and never below the ground.
        self.y = (self.y * 100 + self.lift + 50).div_euclid(100).max(0);
        let waited = self.time - self.last_cactus.min(self.time);
        if self.time == 60 || self.time > 60 && (waited > 100 || waited > 40 && random::below(50)? == 0) {
            self.add_cactus()?;
        }
        if self.time.is_multiple_of(70) {
            self.clouds.push(Thing { x: WIDTH as f64, y: random::below(6)? as i32, kind: random::below(CLOUDS.len())? });
        }
        if self.y > 0 {
            self.lift -= 20;
        }
        let speed = self.speed();
        for (things, speed) in [(&mut self.cacti, speed), (&mut self.clouds, 0.5)] {
            things.iter_mut().for_each(|thing| thing.x -= speed);
            things.retain(|thing| thing.x > -20.0);
        }
        self.hit = self.crashes();
        self.time += 1;
        Ok(())
    }

    fn key(&mut self, key: &str) {
        if key == "jump" && self.y == 0 {
            self.lift = 225;
        }
    }

    fn over(&self) -> bool {
        self.hit
    }

    fn step(&self) -> u64 {
        25
    }

    fn score(&self) -> u64 {
        self.score
    }

    fn page(&self, _: Phase) -> String {
        play::code(&self.picture())
    }

    fn buttons(phase: Phase) -> Vec<&'static Button> {
        vec![if phase == Phase::Over { &RESTART } else { &JUMP }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jump_starts_on_the_ground_and_comes_back() {
        let mut game = Dino::default();
        game.key("jump");
        let heights: Vec<i32> = (0..30).map(|_| {
            game.tick().unwrap();
            // A second jump in the air has no effect.
            game.key(if game.y > 0 { "jump" } else { "" });
            game.y
        }).collect();
        assert_eq!(heights[..8], [2, 4, 6, 8, 9, 10, 11, 12]);
        assert_eq!(heights.iter().max(), Some(&13));
        assert!(heights[..20].iter().all(|height| *height > 0) && heights[29] == 0, "{heights:?}");
        game.key("jump");
        game.tick().unwrap();
        assert_eq!(game.y, 2);
    }

    #[test]
    fn without_a_jump_the_first_cactus_ends_the_run() {
        let mut game = Dino::default();
        for _ in 0..60 {
            game.tick().unwrap();
        }
        assert!(game.cacti.is_empty() && game.score == 12);
        game.tick().unwrap();
        assert_eq!(game.cacti.len(), 1);
        while !game.over() {
            game.tick().unwrap();
        }
        assert!((125..150).contains(&game.time), "{}", game.time);
        let page = game.page(Phase::Over);
        assert!(page.contains("G A M E  O V E R") && page.contains("██X█") && page.contains(&format!("SCORE: {}", game.score)), "{page}");
        game.again().unwrap();
        assert_eq!((game.time, game.score, game.over(), game.cacti.len()), (0, 0, false, 0));
    }

    #[test]
    fn jumps_at_the_right_time_carry_over_the_cacti() {
        let mut game = Dino::default();
        while game.time < 1500 && !game.over() {
            // The feet need the time of the way up, during which the cactus comes closer.
            let near = 13.0 + 4.0 * game.speed();
            if game.cacti.iter().any(|cactus| cactus.x > 6.0 && cactus.x < near) {
                game.key("jump");
            }
            game.tick().unwrap();
        }
        assert!(!game.over(), "{}", game.page(Phase::Over));
        assert!(game.score == 300 && game.speed() > 1.5);
    }

    #[test]
    fn cacti_keep_their_distance() {
        let mut game = Dino::default();
        let mut starts = vec![];
        for time in 0..3000 {
            game.tick().unwrap();
            if game.last_cactus == time && time > 0 {
                starts.push(time);
            }
        }
        assert_eq!(starts[0], 60);
        assert!(starts.windows(2).all(|pair| (41..=101).contains(&(pair[1] - pair[0]))), "{starts:?}");
        assert!(game.cacti.len() < 10 && game.clouds.len() < 5);
    }

    #[test]
    fn clouds_do_no_harm_and_every_picture_fits_the_page() {
        let mut game = Dino { clouds: vec![Thing { x: 3.0, y: 5, kind: 1 }], y: 6, ..Dino::default() };
        assert!(!game.crashes());
        game.cacti = vec![Thing { x: 5.0, y: 0, kind: 4 }];
        assert!(!game.crashes(), "The dino is above the cactus");
        game.y = 0;
        assert!(game.crashes());
        for y in [0, 13, 40] {
            game.y = y;
            game.hit = true;
            let picture = game.picture();
            assert!(picture.len() == HEIGHT && picture.iter().all(|line| line.chars().count() <= WIDTH), "{picture:#?}");
            assert_eq!(picture[GROUND as usize].chars().count(), WIDTH);
        }
        assert!(CACTI.iter().chain(&CLOUDS).all(|lines| lines.iter().all(|line| line.chars().count() <= 15)));
    }
}
