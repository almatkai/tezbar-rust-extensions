//! Ugly Face: draws a random face on this computer, and copies or saves it.
//!
//! The drawing (the shapes of the face, the eyes, the hair and the mouth, and how they are put
//! together) is a translation to Rust of "Ugly Avatar" by Xuan Tang (txstc55),
//! https://github.com/txstc55/ugly-avatar at 220838e89c6e537c1b49337149ea273483f1f313, licensed under
//! CC BY-NC 4.0, https://creativecommons.org/licenses/by-nc/4.0/. Changes: other language, one source
//! of random numbers, and rounding errors under a square root count as zero.
use crate::kit::{self, array, field, form, text, After, App, Call, Fact, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use resvg::{tiny_skia, usvg};
use serde_json::{json, Value};
use std::{f64::consts::PI, fmt::Write, path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const MAX_SIDE: u32 = 2048;
/// As base64 this has to fit into the text of a Detail.
const PREVIEW_BYTES: usize = 280_000;
const PREVIEW_SIDE: u32 = 900;
const FACE_SCALE: f64 = 1.8;

type Color = (&'static str, [u8; 3]);

const HAIR: [Color; 20] = [
    ("Black", [0, 0, 0]),
    ("Dark Brown", [44, 34, 43]),
    ("Medium Brown", [80, 68, 68]),
    ("Light Brown", [167, 133, 106]),
    ("Blond", [220, 208, 186]),
    ("Platinum Blond", [233, 236, 239]),
    ("Red", [165, 42, 42]),
    ("Auburn", [145, 85, 61]),
    ("Grey", [128, 128, 128]),
    ("Fire", [185, 55, 55]),
    ("Pastel Pink", [255, 192, 203]),
    ("Bright Pink", [255, 105, 180]),
    ("Lavender", [230, 230, 250]),
    ("Turquoise", [64, 224, 208]),
    ("Bright Blue", [0, 191, 255]),
    ("Deep Purple", [148, 0, 211]),
    ("Lime Green", [50, 205, 50]),
    ("Vivid Orange", [255, 165, 0]),
    ("Crimson Red", [220, 20, 60]),
    ("Silver", [192, 192, 192]),
];
const BACKGROUND: [Color; 20] = [
    ("Soft Beige", [245, 245, 220]),
    ("Pale Blue", [176, 224, 230]),
    ("Light Grey", [211, 211, 211]),
    ("Pastel Green", [152, 251, 152]),
    ("Cream", [255, 253, 208]),
    ("Muted Lavender", [230, 230, 250]),
    ("Dusty Rose", [188, 143, 143]),
    ("Sky Blue", [135, 206, 235]),
    ("Mint Cream", [245, 255, 250]),
    ("Wheat", [245, 222, 179]),
    ("Dark Slate Gray", [47, 79, 79]),
    ("Dark Slate Blue", [72, 61, 139]),
    ("Dark Brown", [60, 20, 20]),
    ("Midnight Blue", [25, 25, 112]),
    ("Dark Red", [139, 0, 0]),
    ("Olive Drab", [85, 107, 47]),
    ("Purple", [128, 0, 128]),
    ("Dark Green", [0, 100, 0]),
    ("Dark Blue", [0, 0, 139]),
    ("Dim Gray", [105, 105, 105]),
];

fn css(color: Color) -> String {
    let (_, [red, green, blue]) = color;
    format!("rgb({red}, {green}, {blue})")
}

/// Random numbers (splitmix64), so that a face can be drawn again in a test.
struct Dice(u64);

impl Dice {
    /// From 0 to 1, without 1.
    fn roll(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        self.roll() * (high - low) + low
    }

    fn whole(&mut self, low: f64, high: f64) -> i64 {
        self.between(low, high).floor() as i64
    }

    fn sign(&mut self) -> f64 {
        if self.roll() > 0.5 { 1.0 } else { -1.0 }
    }

    fn pick(&mut self, colors: &[Color]) -> Color {
        colors[(self.roll() * colors.len() as f64) as usize]
    }
}

type Point = [f64; 2];

fn mix(a: Point, b: Point, share: f64) -> Point {
    [a[0] * (1.0 - share) + b[0] * share, a[1] * (1.0 - share) + b[1] * share]
}

/// The four quarters of an outline: which way x and y point, and whether the angle grows.
const QUARTERS: [(f64, f64, bool); 4] = [(1.0, 1.0, true), (-1.0, 1.0, false), (-1.0, -1.0, true), (1.0, -1.0, false)];

/// Points around the origin, with a trembling angle. `at` gives the point of an angle.
fn around(dice: &mut Dice, count: usize, tremble: f64, mut at: impl FnMut(&mut Dice, f64, f64, f64) -> Point) -> Vec<Point> {
    let mut points = Vec::with_capacity(count * 4);
    for (x, y, grows) in QUARTERS {
        for step in 0..count {
            let step = if grows { step } else { count - step };
            let shake = PI / tremble / count as f64;
            let angle = PI / 2.0 / count as f64 * step as f64 + dice.between(-shake, shake);
            points.push(at(dice, angle, x, y));
        }
    }
    points
}

/// An egg: x²/a² · (1 + ky) + y²/b² = 1.
fn egg(dice: &mut Dice, a: f64, b: f64, k: f64, count: usize) -> Vec<Point> {
    around(dice, count, 1.1, |dice, angle, right, up| {
        let y = up * angle.sin() * b;
        let x = ((1.0 - (y * y) / (b * b)) / (1.0 + k * y) * a * a).max(0.0).sqrt();
        [right * x + dice.between(-a / 200.0, a / 200.0), y]
    })
}

fn rectangle(dice: &mut Dice, a: f64, b: f64, count: usize) -> Vec<Point> {
    around(dice, count, 11.0, |_, angle, right, up| {
        let angle = angle.clamp(0.0, PI / 2.0);
        let slope = angle.tan();
        let [x, y] = if (angle - PI / 2.0).abs() < 0.0001 {
            [0.0, b]
        } else if slope * a < b {
            [a, slope * a]
        } else {
            [b / slope, b]
        };
        [right * x, up * y]
    })
}

struct Outline {
    points: Vec<Point>,
    width: f64,
    height: f64,
}

fn outline(dice: &mut Dice) -> Outline {
    let count = 100;
    let (x0, y0) = (dice.between(50.0, 100.0), dice.between(70.0, 100.0));
    let (y1, x1) = (dice.between(50.0, 80.0), dice.between(70.0, 100.0));
    let k0 = dice.between(0.001, 0.005) * dice.sign();
    let k1 = dice.between(0.001, 0.005) * dice.sign();
    let move0 = [dice.between(-5.0, 5.0), dice.between(-15.0, 15.0)];
    let (down1, right1) = (dice.between(-5.0, 5.0), dice.between(-5.0, 25.0));
    let (egg0, egg1) = (dice.roll() > 0.1, dice.roll() > 0.3);
    let first = if egg0 { egg(dice, x0, y0, k0, count) } else { rectangle(dice, x0, y0, count) };
    let second = if egg1 { egg(dice, x1, y1, k1, count) } else { rectangle(dice, x1, y1, count) };
    let all = first.len();
    // The second shape lies on its side.
    let join = |at: usize| {
        let turned = second[(at + all / 4) % all];
        [(first[at][0] + move0[0]) * 0.7 + (turned[1] + down1) * 0.3, (first[at][1] + move0[1]) * 0.7 - (turned[0] + right1) * 0.3]
    };
    let mut points: Vec<Point> = (0..all).map(join).collect();
    let middle = [0, 1].map(|side| points.iter().map(|point| point[side]).sum::<f64>() / all as f64);
    for point in &mut points {
        *point = [point[0] - middle[0], point[1] - middle[1]];
    }
    let (width, height) = (points[0][0] - points[all / 2][0], points[all / 4][1] - points[all * 3 / 4][1]);
    // The first points again, to close the shape.
    points.extend_from_within(..2);
    Outline { points, width, height }
}

fn cubic([a, b, c, d]: [Point; 4], t: f64) -> Point {
    let s = 1.0 - t;
    [0, 1].map(|side| s.powi(3) * a[side] + 3.0 * s.powi(2) * t * b[side] + 3.0 * s * t.powi(2) * c[side] + t.powi(3) * d[side])
}

/// The numbers that make an eye. The right eye gets the ones of the left eye, each changed a little.
struct EyeForm {
    upper: f64,
    ends: [f64; 4],
    upper_x: [f64; 2],
    upper_y: [f64; 2],
    lower_x: [f64; 2],
    lower_y: [f64; 2],
    left0: f64,
    right0: f64,
    right1: f64,
}

fn eye_forms(dice: &mut Dice, width: f64) -> [EyeForm; 2] {
    let upper = dice.roll() * width / 1.2;
    let lower = dice.roll() * width / 1.2;
    let ends = [(); 4].map(|()| dice.roll() * 0.4 - 0.2);
    let rise = [dice.roll(), dice.roll()];
    let wide = (width / 2.0 + ends[1] * width / 16.0) - (-width / 2.0 + ends[0] * width / 16.0);
    let upper_x = [(); 2].map(|()| dice.between(-wide / 10.0, wide / 2.3));
    let upper_y = rise.map(|rise| rise * upper);
    let lower_x = upper_x.map(|x| dice.between(x, wide / 2.1));
    let lower_y = upper_y.map(|y| dice.between(-y + 5.0, lower));
    let meet = [(); 4].map(|()| dice.roll());
    let left = EyeForm { upper, ends, upper_x, upper_y, lower_x, lower_y, left0: meet[0], right0: meet[1], right1: meet[3] };
    let mut change = |value: f64| value + dice.between(-value / 2.0, value / 2.0);
    let upper = change(upper);
    // The original changes these too and does not use them, but they take their dice.
    change(lower);
    let ends = ends.map(&mut change);
    let _ = rise.map(&mut change);
    change(wide);
    let (upper_x, upper_y) = (upper_x.map(&mut change), upper_y.map(&mut change));
    let (lower_x, lower_y) = (lower_x.map(&mut change), lower_y.map(&mut change));
    let meet = meet.map(&mut change);
    [left, EyeForm { upper, ends, upper_x, upper_y, lower_x, lower_y, left0: meet[0], right0: meet[1], right1: meet[3] }]
}

struct Eye {
    upper: Vec<Point>,
    lower: Vec<Point>,
}

/// One lid: a curve that runs into two others at its ends.
fn lid(curve: [Point; 4], left: Point, right: Point) -> Vec<Point> {
    let [a, b, c, d] = curve;
    let line = |points: [Point; 4]| (0..100).map(|at| cubic(points, f64::from(at) / 100.0)).collect::<Vec<_>>();
    let (mut points, first, last) = (line(curve), line([left, a, b, c]), line([b, c, d, right]));
    for at in 0..75 {
        let weight = ((75.0 - at as f64) / 75.0).powi(2);
        points[at] = mix(points[at], first[at + 25], weight);
        points[at + 25] = mix(last[at], points[at + 25], weight);
    }
    points
}

fn eye(form: &EyeForm, width: f64) -> Eye {
    let start = [-width / 2.0 + form.ends[0] * width / 16.0, form.ends[2] * form.upper / 16.0];
    let end = [width / 2.0 + form.ends[1] * width / 16.0, form.ends[3] * form.upper / 16.0];
    let (up1, up2) = ([start[0] + form.upper_x[0], start[1] + form.upper_y[0]], [end[0] - form.upper_x[1], end[1] + form.upper_y[1]]);
    let (low1, low2) = ([start[0] + form.lower_x[0], start[1] - form.lower_y[0]], [end[0] - form.lower_x[1], end[1] - form.lower_y[1]]);
    let mut upper = lid([start, up1, up2, end], mix(start, low1, form.left0), mix(end, low2, form.right0));
    let mut lower = lid([start, low1, low2, end], mix(start, up1, form.left0), mix(end, up2, form.right1));
    let middle = mix(upper[50], lower[50], 0.5);
    for point in upper.iter_mut().chain(&mut lower) {
        *point = [point[0] - middle[0], middle[1] - point[1]];
    }
    Eye { upper, lower }
}

fn both_eyes(dice: &mut Dice, width: f64) -> (Eye, Eye) {
    let [left, right] = eye_forms(dice, width).map(|form| eye(&form, width));
    let mirrored = |points: Vec<Point>| points.into_iter().map(|[x, y]| [-x, y]).collect();
    (Eye { upper: mirrored(left.upper), lower: mirrored(left.lower) }, right)
}

/// `count + 1` points of the curve that all `points` steer.
fn curve(points: &[Point], count: usize) -> Vec<Point> {
    let last = points.len() - 1;
    let mut weights = vec![1.0f64];
    for at in 0..last {
        weights.push(weights[at] * (last - at) as f64 / (at + 1) as f64);
    }
    let one = |step: usize| {
        let t = step as f64 / count as f64;
        let mut sum = [0.0, 0.0];
        for (at, point) in points.iter().enumerate() {
            let share = weights[at] * (1.0 - t).powi((last - at) as i32) * t.powi(at as i32);
            sum = [sum[0] + share * point[0], sum[1] + share * point[1]];
        }
        sum
    };
    (0..=count).map(one).collect()
}

type Lines = Vec<Vec<Point>>;

/// A point of the outline, counted backwards from its end.
fn behind(face: &[Point], at: i64) -> Point {
    face[(-at).rem_euclid(face.len() as i64) as usize]
}

fn combed(dice: &mut Dice, face: &[Point], lines: usize) -> Lines {
    let one = |_| {
        let count = 20 + dice.whole(-5.0, 5.0);
        let from = dice.whole(30.0, 140.0);
        let first = curve(&(0..count).map(|at| behind(face, at + from)).collect::<Vec<_>>(), count as usize);
        let from = dice.whole(30.0, 140.0);
        let second = curve(&(0..count).map(|at| behind(face, from - at)).collect::<Vec<_>>(), count as usize);
        (0..count as usize).map(|at| mix(second[at], first[at], (at as f64 * (1.0 / count as f64)).powi(2))).collect()
    };
    (0..lines).map(one).collect()
}

fn tangled(dice: &mut Dice, face: &[Point], lines: usize) -> Lines {
    let one = |_| {
        let count = 20 + dice.whole(-5.0, 5.0);
        let points: Vec<_> = (0..=count).map(|_| behind(face, dice.whole(20.0, 160.0))).collect();
        curve(&points, count as usize)
    };
    (0..lines).map(one).collect()
}

/// Where hairs begin, in the order of the original, which sorts these numbers as texts.
fn roots(dice: &mut Dice, lines: usize) -> Vec<i64> {
    let mut roots: Vec<_> = (0..lines).map(|_| dice.whole(10.0, 180.0)).collect();
    roots.sort_by_cached_key(i64::to_string);
    roots
}

fn standing(dice: &mut Dice, face: &[Point], lines: usize) -> Lines {
    let mut all: Lines = vec![];
    for root in roots(dice, lines) {
        let count = 20 + dice.whole(-5.0, 5.0);
        let lower = dice.between(0.8, 1.4);
        let way = if dice.roll() > 0.5 { 1 } else { -1 };
        let mut points = vec![];
        for at in 0..count {
            let power = dice.between(0.1, 3.0);
            let portion = (1.0 - (at as f64 / count as f64).powf(power)) * (1.0 - lower) + lower;
            points.push(behind(face, way * at + root).map(|side| side * portion));
        }
        let mut hair = curve(&points, count as usize);
        if dice.roll() > 0.7 {
            hair.reverse();
        }
        let Some(before) = all.last_mut() else {
            all.push(hair);
            continue;
        };
        let (end, start) = (before[before.len() - 1], hair[0]);
        let near = (start[0] - end[0]).hypot(start[1] - end[1]) < 100.0;
        if dice.roll() > 0.5 && near {
            before.extend(hair);
        } else {
            all.push(hair);
        }
    }
    all
}

fn parted(dice: &mut Dice, face: &[Point], lines: usize) -> Lines {
    let roots = roots(dice, lines);
    let split = dice.whole(0.0, 200.0);
    let one = |root: i64| {
        let count = 30 + dice.whole(-8.0, 8.0);
        let mut lower = dice.between(1.0, 2.3);
        if dice.roll() > 0.9 {
            lower = dice.between(0.0, 1.0);
        }
        let way = if root > split { 1 } else { -1 };
        let mut points = vec![];
        for at in 0..count {
            let power = dice.between(0.1, 3.0);
            let portion = (1.0 - (at as f64 / count as f64).powf(power)) * (1.0 - lower) + lower;
            let [x, y] = behind(face, way * at * 2 + root);
            points.push([x * portion, y]);
        }
        curve(&points, count as usize)
    };
    roots.into_iter().map(one).collect()
}

/// A mouth between two corners, open or as a crescent. `lowest` limits how low the corners are.
fn smile(dice: &mut Dice, height: f64, width: f64, lowest: f64, small: bool) -> Vec<Point> {
    let (right_y, left_y) = (dice.between(height / 7.0, height / lowest), dice.between(height / 7.0, height / lowest));
    let right_x = dice.between(width / 10.0, width / 2.0);
    let left_x = -right_x + dice.between(-width / 20.0, width / 20.0);
    let (right, left) = ([right_x, right_y], [left_x, left_y]);
    let first = [dice.between(0.0, right_x), dice.between(left_y + 5.0, height / 1.5)];
    let second = [dice.between(left_x, 0.0), dice.between(left_y + 5.0, height / 1.5)];
    let line = |points: [Point; 4]| (0..100).map(|at| cubic(points, f64::from(at) * 0.01)).collect::<Vec<_>>();
    let mut points = line([left, second, first, right]);
    let middle = [(right[0] + left[0]) / 2.0, points[25][1] / 2.0 + points[75][1] / 2.0];
    if dice.roll() > 0.5 {
        points.extend(line([right, first, second, left]));
    } else {
        let portion = dice.between(0.0, 0.8);
        for at in 0..100 {
            let [x, y] = mix(points[99], points[0], at as f64 / 100.0);
            points.push([x, y * (1.0 - portion) + points[99 - at][1] * portion]);
        }
    }
    if small {
        // Turned upside down and made smaller.
        for point in &mut points {
            *point = [(point[0] - middle[0]) * 0.6 + middle[0], -(point[1] - middle[1]) * 0.6 + middle[1] * 0.8];
        }
    }
    points
}

fn round_mouth(dice: &mut Dice, height: f64, width: f64) -> Vec<Point> {
    let middle = [dice.between(-width / 8.0, width / 8.0), dice.between(height / 4.0, height / 2.5)];
    let (a, b) = (dice.between(width / 4.0, width / 10.0), dice.between(height / 10.0, height / 20.0));
    let points = egg(dice, a, b, 0.001, 50);
    let (sin, cos) = dice.between(-PI / 9.5, PI / 9.5).sin_cos();
    points.into_iter().map(|[x, y]| [x * cos - y * sin + middle[0], x * sin + y * cos + middle[1]]).collect()
}

fn joined<'a>(points: impl IntoIterator<Item = &'a Point>) -> String {
    let mut text = String::new();
    for [x, y] in points {
        let comma = if text.is_empty() { "" } else { "," };
        let _ = write!(text, "{comma}{x},{y}");
    }
    text
}

/// The parts of an eye that a pupil shows through.
fn opening(eye: &Eye) -> String {
    joined(eye.upper[10..90].iter().chain(eye.lower[10..90].iter().rev()))
}

fn circles(dice: &mut Dice, out: &mut String, center: Point, least: f64, spread: f64, clip: &str) {
    for _ in 0..10 {
        let (r, x, y) = (dice.roll() * 2.0 + least, center[0] + dice.roll() * spread - spread / 2.0, center[1] + dice.roll() * spread - spread / 2.0);
        let _ = write!(out, r#"<circle r="{r}" cx="{x}" cy="{y}" stroke="black" fill="none" stroke-width="1.0" filter="url(#fuzzy)"{clip}></circle>"#);
    }
}

fn lids(out: &mut String, side: &str, eye: &Eye, widths: [f64; 2]) {
    for (name, points, width) in [("Upper", &eye.upper, widths[0]), ("Lower", &eye.lower, widths[1])] {
        let _ = write!(
            out,
            r#"<polyline id="{side}{name}" points="{}" fill="none" stroke="black" stroke-width="{}" stroke-linejoin="round" filter="url(#fuzzy)"></polyline>"#,
            joined(points),
            width / FACE_SCALE
        );
    }
}

/// The whole picture. `None` for a color means a random one.
fn face(dice: &mut Dice, hair: Option<Color>, background: Option<Color>, (width, height): (u32, u32)) -> String {
    let background = css(background.unwrap_or_else(|| dice.pick(&BACKGROUND)));
    let mut middle_stop = 50.0;
    let hair = match hair {
        Some(color) => css(color),
        None if dice.roll() > 0.1 => css(dice.pick(&HAIR[..10])),
        None => {
            middle_stop = dice.between(0.0, 100.0);
            "url(#rainbowGradient)".into()
        }
    };
    let Outline { points, width: wide, height: high } = outline(dice);
    let (left, right) = both_eyes(dice, wide / 2.0);
    let apart = dice.between(wide / 4.5, wide / 4.0);
    let above = dice.between(high / 8.0, high / 6.0);
    let left_at = [dice.between(-wide / 20.0, wide / 10.0), dice.between(-high / 50.0, high / 50.0)];
    let right_at = [dice.between(-wide / 20.0, wide / 10.0), dice.between(-high / 50.0, high / 50.0)];
    // The original asks for a number here that it does not use.
    dice.roll();
    let [left0, right0, left1, right1] = [(); 4].map(|()| dice.whole(10.0, 90.0) as usize);
    let (left_share, right_share) = (dice.between(0.2, 0.8), dice.between(0.2, 0.8));
    let left_pupil = mix(left.lower[left1], left.upper[left0], left_share);
    let right_pupil = mix(right.lower[right1], right.upper[right0], right_share);

    let lines = [(); 4].map(|()| dice.whole(0.0, 50.0) as usize);
    let round = &points[..points.len() - 2];
    let mut hairs: Lines = vec![];
    if dice.roll() > 0.3 {
        hairs.extend(combed(dice, round, lines[0] + 10));
    }
    if dice.roll() > 0.3 {
        hairs.extend(tangled(dice, round, (lines[1] as f64 / 1.5 + 10.0).ceil() as usize));
    }
    if dice.roll() > 0.5 {
        hairs.extend(standing(dice, round, lines[2] * 3 + 10));
    }
    if dice.roll() > 0.5 {
        hairs.extend(parted(dice, round, lines[3] * 3 + 10));
    }
    let nose = [dice.between(wide / 18.0, wide / 12.0), dice.between(0.0, high / 5.0)];
    let nose_left = [dice.between(-wide / 18.0, -wide / 12.0), nose[1] + dice.between(-high / 30.0, high / 20.0)];
    let mouth = match (dice.roll() * 3.0) as u8 {
        0 => smile(dice, high, wide, 3.5, false),
        1 => smile(dice, high, wide, 4.0, true),
        _ => round_mouth(dice, high, wide),
    };

    let mut out = String::with_capacity(400_000);
    let _ = write!(out, r#"<svg viewBox="-100 -100 200 200" xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" id="face-svg"><defs>"#);
    let _ = write!(out, r#"<clipPath id="leftEyeClipPath"><polyline points="{}"></polyline></clipPath>"#, opening(&left));
    let _ = write!(out, r#"<clipPath id="rightEyeClipPath"><polyline points="{}"></polyline></clipPath>"#, opening(&right));
    out.push_str(r#"<filter id="fuzzy"><feTurbulence id="turbulence" baseFrequency="0.05" numOctaves="3" type="noise" result="noise"></feTurbulence><feDisplacementMap in="SourceGraphic" in2="noise" scale="2"></feDisplacementMap></filter>"#);
    out.push_str(r#"<linearGradient id="rainbowGradient" x1="0%" y1="0%" x2="100%" y2="0%">"#);
    for (offset, colors) in [(0.0, &HAIR[..10]), (middle_stop, &HAIR[..]), (100.0, &HAIR[..])] {
        let _ = write!(out, r#"<stop offset="{offset}%" style="stop-color:{};stop-opacity:1"></stop>"#, css(dice.pick(colors)));
    }
    let _ = write!(
        out,
        r##"</linearGradient></defs><title>That's an ugly face</title><desc>CREATED BY XUAN TANG, MORE INFO AT TXSTC55.GITHUB.IO</desc><rect x="-100" y="-100" width="100%" height="100%" fill="{background}"></rect><polyline id="faceContour" points="{}" fill="#ffc9a9" stroke="black" stroke-width="{}" stroke-linejoin="round" filter="url(#fuzzy)"></polyline>"##,
        joined(&points),
        3.0 / FACE_SCALE
    );
    let places = [
        format!("translate({} {})", apart + right_at[0], -(above + right_at[1])),
        format!("translate({} {})", -(apart + left_at[0]), -(above + left_at[1])),
    ];
    for (side, eye, place) in [("right", &right, &places[0]), ("left", &left, &places[1])] {
        let _ = write!(
            out,
            r#"<g transform="{place}"><polyline id="{side}Countour" points="{}" fill="white" stroke="white" stroke-width="0" stroke-linejoin="round" filter="url(#fuzzy)"></polyline></g>"#,
            opening(eye)
        );
    }
    let _ = write!(out, r#"<g transform="{}">"#, places[0]);
    lids(&mut out, "right", &right, [3.0, 4.0]);
    circles(dice, &mut out, right_pupil, 3.0, 5.0, r#" clip-path="url(#rightEyeClipPath)""#);
    let _ = write!(out, r#"</g><g transform="{}">"#, places[1]);
    lids(&mut out, "left", &left, [4.0, 4.0]);
    circles(dice, &mut out, left_pupil, 3.0, 5.0, r#" clip-path="url(#leftEyeClipPath)""#);
    out.push_str(r#"</g><g id="hairs">"#);
    for line in &hairs {
        let _ = write!(out, r#"<polyline points="{}" fill="none" stroke="{hair}" stroke-width="2" stroke-linejoin="round" filter="url(#fuzzy)"></polyline>"#, joined(line));
    }
    out.push_str("</g>");
    if dice.roll() > 0.5 {
        // Both nostrils of the original are in the same place.
        for (open, close) in [(r#"<g id="pointNose"><g id="rightNose">"#, "</g>"), (r#"<g id="leftNose">"#, "</g></g>")] {
            out.push_str(open);
            circles(dice, &mut out, nose, 1.0, 4.0, "");
            out.push_str(close);
        }
    } else {
        let _ = write!(
            out,
            r#"<g id="lineNose"><path d="M {} {}, Q{} {},{} {}" fill="none" stroke="black" stroke-width="3" stroke-linejoin="round" filter="url(#fuzzy)"></path></g>"#,
            nose[0],
            nose[1],
            nose_left[0],
            nose_left[1] * 1.5,
            (nose[0] + nose_left[0]) / 2.0,
            -above * 0.2
        );
    }
    let _ = write!(
        out,
        r#"<g id="mouth"><polyline points="{}" fill="rgb(215,127,140)" stroke="black" stroke-width="3" stroke-linejoin="round" filter="url(#fuzzy)"></polyline></g></svg>"#,
        joined(&mouth)
    );
    out
}

fn raster(svg: &str) -> Result<tiny_skia::Pixmap, String> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).map_err(|_| "The face could not be drawn")?;
    let size = tree.size().to_int_size();
    let mut canvas = tiny_skia::Pixmap::new(size.width(), size.height()).ok_or("The picture is too large")?;
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut canvas.as_mut());
    Ok(canvas)
}

fn encoded(picture: &tiny_skia::Pixmap) -> Result<Vec<u8>, String> {
    picture.encode_png().map_err(|_| "The picture could not be written".to_owned())
}

/// The picture for the window. Its text in the page has a limit, so a large one is made smaller.
fn preview(picture: &tiny_skia::Pixmap, png: &[u8]) -> Result<Vec<u8>, String> {
    let side = picture.width().max(picture.height());
    let mut scale = (PREVIEW_SIDE as f32 / side as f32).min(1.0);
    let mut small = png.to_vec();
    if scale == 1.0 && small.len() <= PREVIEW_BYTES {
        return Ok(small);
    }
    for _ in 0..12 {
        let sides = [picture.width(), picture.height()].map(|side| ((side as f32 * scale) as u32).max(1));
        let mut canvas = tiny_skia::Pixmap::new(sides[0], sides[1]).ok_or("The picture has no size")?;
        let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
        canvas.draw_pixmap(0, 0, picture.as_ref(), &paint, tiny_skia::Transform::from_scale(scale, scale), None);
        small = encoded(&canvas)?;
        if small.len() <= PREVIEW_BYTES {
            break;
        }
        scale *= 0.7;
    }
    Ok(small)
}

struct Drawn {
    svg: String,
    png: Vec<u8>,
    preview: Vec<u8>,
}

/// Draws in a thread of its own, so that a very large face does not hold up anything else.
async fn drawn(hair: Option<Color>, background: Option<Color>, size: (u32, u32)) -> Result<Drawn, Fault> {
    let seed = u64::from_le_bytes(kit::random()?);
    let (tell, told) = tokio::sync::oneshot::channel();
    let work = move || {
        let svg = face(&mut Dice(seed), hair, background, size);
        let picture = raster(&svg)?;
        let png = encoded(&picture)?;
        Ok::<_, String>(Drawn { preview: preview(&picture, &png)?, svg, png })
    };
    let thread = std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn(move || tell.send(work()));
    thread.map_err(|_| "The face could not be drawn")?;
    match tokio::time::timeout(Duration::from_secs(150), told).await {
        Ok(Ok(result)) => Ok(result?),
        Ok(Err(_)) => Err("The face could not be drawn".into()),
        Err(_) => Err(Fault::titled("This Takes Too Long", "Choose a smaller size, then try again.")),
    }
}

fn downloads(ctx: &ExtensionContext) -> Option<PathBuf> {
    if cfg!(feature = "fixture-network") { Some(ctx.paths.data_dir.join("Downloads")) } else { dirs::download_dir() }
}

/// Copies a drawn file to Downloads, under the first free name.
fn saved(from: PathBuf, folder: PathBuf, ending: &str) -> Result<String, String> {
    let problem = |_| "The Downloads folder could not be written to".to_owned();
    let data = std::fs::read(from).map_err(|_| "The picture is gone. Press Regenerate.")?;
    std::fs::create_dir_all(&folder).map_err(problem)?;
    for number in 0..10_000 {
        let name = if number == 0 { format!("face.{ending}") } else { format!("face_{number}.{ending}") };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(folder.join(&name)) {
            Ok(mut file) => return std::io::Write::write_all(&mut file, &data).map(|()| name).map_err(problem),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(problem(error)),
        }
    }
    Err("There are too many faces in Downloads already".into())
}

fn chosen(colors: &[Color], index: &Value) -> Option<Color> {
    colors.get(index.as_u64()? as usize).copied()
}

fn side(raw: &str) -> Result<u32, String> {
    let number = raw.trim().parse::<u32>().map_err(|_| "Must be a number")?;
    if (1..=MAX_SIDE).contains(&number) { Ok(number) } else { Err(format!("Must be between 1 and {MAX_SIDE}")) }
}

struct UglyFace;

impl App for UglyFace {
    fn home(&self, _call: Call) -> Value {
        json!({"page": "face"})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        // A color that was chosen is for the next face, as in the original.
        if screen["page"] != "face" || screen["kept"].take() == true {
            return Ok(());
        }
        let size = sdk::read_store(call.ctx, "size").await?;
        let of = |name: &str| size[name].as_u64().filter(|side| (1..=MAX_SIDE.into()).contains(side)).unwrap_or(500) as u32;
        let size = (of("w"), of("h"));
        let face = drawn(chosen(&HAIR, &screen["hair"]), chosen(&BACKGROUND, &screen["background"]), size).await?;
        let folder = call.ctx.paths.data_dir.clone();
        screen["picture"] = json!(STANDARD.encode(&face.preview));
        screen["size"] = json!([size.0, size.1]);
        kit::blocking(move || {
            let write = || {
                std::fs::create_dir_all(&folder)?;
                std::fs::write(folder.join("face.svg"), &face.svg)?;
                std::fs::write(folder.join("face.png"), &face.png)
            };
            write().map_err(|_: std::io::Error| "The picture could not be kept".to_owned())
        })
        .await?;
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        let size = &screen["size"];
        match text(screen, "page") {
            "size" => {
                let submit = view.submit("Save", "resize", Value::Null);
                let extra = |index: usize| (json!(size[index].as_u64().unwrap_or(500).to_string()), json!({"placeholder": format!("1 to {MAX_SIDE}")}));
                let ((wide, note), (high, same)) = (extra(0), extra(1));
                Page::new("Change Image Size", form(vec![field("TextField", "w", "Width", screen, wide, note), field("TextField", "h", "Height", screen, high, same)], vec![submit]))
            }
            of @ ("hair" | "background") => {
                let colors = if of == "hair" { &HAIR } else { &BACKGROUND };
                let mut rows = vec![];
                for (index, (name, [red, green, blue])) in colors.iter().enumerate() {
                    let on = screen["chosen"] == index;
                    let row = Row {
                        id: &index.to_string(),
                        title: name,
                        icon: kit::icon("●", &format!("#{red:02x}{green:02x}{blue:02x}")),
                        accessories: vec![kit::note(if on { "✓ Selected" } else { "" })],
                        actions: vec![view.action(if on { "Use a Random Color" } else { "Use This Color" }, "color", json!(if on { Value::Null } else { json!(index) }))],
                        ..Default::default()
                    };
                    rows.push(row.build());
                }
                let title = if of == "hair" { "Hair Color" } else { "Background Color" };
                Page::new(title, kit::list(rows, json!({"filtering": true, "searchBarPlaceholder": "Search colors"})))
            }
            _ => {
                let name = |colors: &[Color], index: &Value| chosen(colors, index).map_or("Random", |color| color.0);
                let mut actions = vec![
                    view.action("Regenerate", "refresh", Value::Null),
                    view.action("Edit Size", "push", json!({"page": "size", "size": size})),
                    view.action("Choose Hair Color", "push", json!({"page": "hair", "chosen": screen["hair"]})),
                    view.action("Choose Background Color", "push", json!({"page": "background", "chosen": screen["background"]})),
                ];
                for (title, verb, data, keys) in [("Copy PNG", "copy-face", "", "cmd+shift+c"), ("Download PNG", "download", "png", "cmd+shift+p"), ("Download SVG", "download", "svg", "cmd+shift+d")] {
                    actions.push(view.action(title, verb, data));
                    kit::shortcut(view, keys);
                }
                let facts = vec![
                    Fact::label("Size", array(size).iter().map(Value::to_string).collect::<Vec<_>>().join("x")),
                    Fact::label("Hair Color", name(&HAIR, &screen["hair"])),
                    Fact::label("Background Color", name(&BACKGROUND, &screen["background"])),
                ];
                Page::new("Ugly Face", kit::detail(&format!("![Face](data:image/png;base64,{})", text(screen, "picture")), facts, actions))
            }
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let folder = &call.ctx.paths.data_dir;
        match verb {
            "resize" => {
                let sides = ["w", "h"].map(|name| (name, side(call.field(name))));
                if let [(_, Ok(w)), (_, Ok(h))] = sides {
                    sdk::update_store(call.ctx, "size", move |store| {
                        *store = json!({"w": w, "h": h});
                        Ok(())
                    })
                    .await?;
                    return Ok(After::Return(Value::Null));
                }
                let errors: Vec<_> = sides.into_iter().filter_map(|(name, side)| Some((name, side.err()?))).collect();
                Err(kit::invalid(call, screen, &["w", "h"], &errors))
            }
            "color" => Ok(After::Return(json!({text(screen, "page"): data, "kept": true}))),
            "copy-face" => {
                kit::copy_picture(call.ctx, &folder.join("face.png")).await?;
                Ok(After::Hud("Copied to Clipboard"))
            }
            "download" => {
                let ending = if data == "svg" { "svg" } else { "png" };
                let to = downloads(call.ctx).ok_or("The Downloads folder was not found")?;
                let from = folder.join(format!("face.{ending}"));
                let name = kit::blocking(move || saved(from, to, ending)).await.map_err(|error| Fault::titled("Failed to Download Image", error))?;
                Ok(After::Said(format!("Image downloaded as {name}")))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&UglyFace, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many numbers are in the picture of each seed, and their sum, each number times its place
    /// (counted from 1 to 97 again and again). Made with the code of the original and the same dice.
    const ORIGINAL: [(usize, f64); 40] = [
        (16282, -14948796.1729),
        (13295, -3494941.1771),
        (17923, -16440060.5469),
        (4925, -524303.3493),
        (9889, -7649252.2989),
        (7327, -4394573.0821),
        (3508, 647192.3633),
        (9841, -3209011.1024),
        (4892, -676994.3341),
        (14313, -7897788.4662),
        (4684, -265162.4142),
        (7401, -6023412.3462),
        (9054, -6433072.1248),
        (7863, -4522275.6638),
        (12341, -5132285.4013),
        (14001, -10374104.8312),
        (10021, -8345792.5708),
        (10910, -4478664.2985),
        (7485, -4058076.0114),
        (10747, -7051879.6078),
        (5896, -649995.2571),
        (11306, -11781556.0855),
        (16040, -22627162.8564),
        (11089, -8716003.2405),
        (17243, -15475393.0871),
        (21407, -28561446.5128),
        (7101, -4496578.3549),
        (5263, -1743805.4093),
        (4803, -1490008.3621),
        (7226, -3942352.6585),
        (7147, -1125014.3864),
        (11149, -7227527.9405),
        (14599, -9150332.4159),
        (3435, 457143.5725),
        (8328, -4724087.8776),
        (9959, -6356252.8213),
        (7255, -604819.4311),
        (8980, -6557737.8711),
        (17214, -8255706.0878),
        (6276, -2357081.4029),
    ];

    fn numbers(text: &str) -> Vec<f64> {
        let bytes = text.as_bytes();
        let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
        let (mut all, mut at) = (vec![], 0);
        while at < bytes.len() {
            if !digit(at) {
                at += 1;
                continue;
            }
            let start = if at > 0 && bytes[at - 1] == b'-' { at - 1 } else { at };
            while digit(at) || bytes.get(at) == Some(&b'.') && digit(at + 1) {
                at += 1;
            }
            all.push(text[start..at].parse().unwrap());
        }
        all
    }

    #[test]
    fn faces_are_those_of_the_original() {
        for (seed, (count, sum)) in (1..).zip(ORIGINAL) {
            let svg = face(&mut Dice(seed), None, None, (500, 500));
            let numbers = numbers(&svg);
            let found: f64 = numbers.iter().enumerate().map(|(at, value)| value * (at % 97 + 1) as f64).sum();
            assert_eq!(numbers.len(), count, "face {seed}");
            assert!((found - sum).abs() < 0.01, "face {seed}: {found} instead of {sum}");
            assert!(!svg.contains("NaN"));
        }
    }

    #[test]
    fn a_face_becomes_a_picture() {
        let svg = face(&mut Dice(7), Some(HAIR[17]), Some(BACKGROUND[0]), (300, 200));
        assert!(svg.contains("stroke=\"rgb(255, 165, 0)\"") && svg.contains("XUAN TANG"));
        let picture = raster(&svg).unwrap();
        let at = |x: u32, y: u32| picture.pixel(x, y).map(|color| [color.red(), color.green(), color.blue(), color.alpha()]).unwrap();
        // The square drawing is in the middle of a wide picture.
        assert_eq!((picture.width(), picture.height(), at(2, 2)[3], at(55, 2)), (300, 200, 0, [245, 245, 220, 255]));
        let skin = (0..300 * 200).filter(|index| at(index % 300, index / 300) == [255, 201, 169, 255]).count();
        assert!(skin > 1000, "{skin}");
        let png = encoded(&picture).unwrap();
        assert_eq!(preview(&picture, &png).unwrap(), png);
        let mut noise = tiny_skia::Pixmap::new(1500, 700).unwrap();
        let mut dice = Dice(1);
        noise.data_mut().as_chunks_mut::<4>().0.iter_mut().for_each(|pixel| *pixel = [(dice.roll() * 255.0) as u8, (dice.roll() * 255.0) as u8, 9, 255]);
        let small = preview(&noise, &encoded(&noise).unwrap()).unwrap();
        assert!(small.len() <= PREVIEW_BYTES && small.starts_with(b"\x89PNG"));
    }

    #[test]
    fn sizes_and_names_are_checked() {
        assert_eq!((side(" 500 "), side("2048")), (Ok(500), Ok(2048)));
        for bad in ["", "a", "0", "-5", "2049", "1.5"] {
            assert!(side(bad).is_err(), "{bad}");
        }
        let folder = tempfile::tempdir().unwrap();
        let (from, to) = (folder.path().join("a"), folder.path().join("Downloads"));
        std::fs::write(&from, "x").unwrap();
        assert_eq!(saved(from.clone(), to.clone(), "png").as_deref(), Ok("face.png"));
        assert_eq!(saved(from, to.clone(), "png").as_deref(), Ok("face_1.png"));
        assert_eq!(std::fs::read_to_string(to.join("face_1.png")).unwrap(), "x");
        assert!(saved(folder.path().join("none"), to, "png").is_err());
    }
}
