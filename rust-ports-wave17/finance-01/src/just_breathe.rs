//! Square breathing: in, hold, out, hold, four seconds each. A dot walks around a drawn square,
//! one side per phase.
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SIDE: usize = 4;
const PHASES: [&str; 4] = ["Breathe in", "Hold", "Breathe out", "Hold"];
/// Columns and rows of the drawing. Letters are about twice as high as wide.
const WIDTH: usize = 33;
const HEIGHT: usize = 13;

const GUIDE: &str = "Follow the dot: one side of the square is four seconds. Go on for about five minutes, for example after a long day or before a difficult conversation. Stop if you feel dizzy.";

/// Where the dot is after `step` seconds: up the left side, along the top, down and back.
fn corner(step: usize) -> (usize, usize) {
    let (right, bottom) = (WIDTH - 1, HEIGHT - 1);
    let along = step % SIDE;
    let (x, y) = (right * along / SIDE, bottom * along / SIDE);
    match step / SIDE % PHASES.len() {
        0 => (0, bottom - y),
        1 => (x, 0),
        2 => (right, y),
        _ => (right - x, bottom),
    }
}

fn frame(second: usize) -> String {
    let step = second % (SIDE * PHASES.len());
    let mut rows = vec![vec![' '; WIDTH]; HEIGHT];
    for (y, row) in rows.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            let (side, edge) = (x == 0 || x == WIDTH - 1, y == 0 || y == HEIGHT - 1);
            *cell = match (side, edge) {
                (true, true) => '+',
                (true, false) => '|',
                (false, true) => '-',
                _ => ' ',
            };
        }
    }
    let mut write = |y: usize, text: &str| {
        let left = (WIDTH - text.len().min(WIDTH)) / 2;
        for (offset, letter) in text.chars().enumerate() {
            if let Some(cell) = rows.get_mut(y).and_then(|row| row.get_mut(left + offset)) {
                *cell = letter;
            }
        }
    };
    write(HEIGHT / 2 - 1, PHASES[step / SIDE]);
    write(HEIGHT / 2 + 1, &(SIDE - step % SIDE).to_string());
    let (x, y) = corner(step);
    if let Some(cell) = rows.get_mut(y).and_then(|row| row.get_mut(x)) {
        *cell = '●';
    }
    rows.into_iter().map(|row| row.into_iter().collect::<String>()).collect::<Vec<_>>().join("\n")
}

pub async fn handle(_ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, state: &mut Value) -> CoreResult {
    let now = Utc::now().timestamp_millis();
    match op {
        "extension:run-command" => *state = json!({"began": now}),
        "extension:refresh-session" => {}
        _ => return Ok(sdk::unchanged()),
    }
    // The clock decides, so a late refresh does not slow the breathing down.
    let elapsed = now.saturating_sub(state["began"].as_i64().unwrap_or(now)).max(0) / 1000;
    let second = usize::try_from(elapsed).unwrap_or(0);
    let markdown = format!("```\n{}\n```\n\n{GUIDE}", frame(second));
    let root = ui::node("Detail", json!({"markdown": markdown}), vec![]);
    Ok(ui::View::default().finish(state, "Square Breathing", root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dot_walks_around_the_square() {
        assert_eq!([0, 4, 8, 12].map(corner), [(0, HEIGHT - 1), (0, 0), (WIDTH - 1, 0), (WIDTH - 1, HEIGHT - 1)]);
        let frames: std::collections::HashSet<String> = (0..16).map(frame).collect();
        assert_eq!(frames.len(), 16);
        assert_eq!((frame(16), frame(35)), (frame(0), frame(3)));
        for (second, words) in [(0, "Breathe in"), (5, "Hold"), (11, "Breathe out"), (15, "Hold")] {
            let drawing = frame(second);
            assert!(drawing.contains(words) && drawing.matches('●').count() == 1);
            assert!(drawing.lines().count() == HEIGHT && drawing.lines().all(|l| l.chars().count() == WIDTH));
        }
        assert!(frame(0).contains(" 4 ") && frame(3).contains(" 1 "));
    }
}
