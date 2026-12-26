//! Donut: a turning ring made of characters.
//!
//! Every picture is worked out from the time since the start, so a slow computer skips pictures
//! instead of turning slower. The ring stops by itself after a while.
use crate::{
    clock::{self, now_ms},
    kit::{key, set},
};
use serde_json::{json, Value};
use std::f64::consts::TAU;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Donut";
const WIDTH: usize = 79;
const HEIGHT: usize = 22;
/// From dark to bright.
const SHADES: [char; 12] = ['.', ',', '-', '~', ':', ';', '=', '!', '*', '#', '$', '@'];
/// The time between two pictures.
const PACE: u64 = 100;
/// How long the ring turns.
const SPIN: u64 = 60_000;
/// Radius of the tube and of the ring, and the distance to the eye.
const TUBE: f64 = 1.0;
const RING: f64 = 2.0;
const DISTANCE: f64 = 5.0;

/// The ring after two turns: `tilt` around the horizontal axis and `roll` around the line of sight.
fn picture(tilt: f64, roll: f64) -> String {
    let mut canvas = [[(0.0_f64, ' '); WIDTH]; HEIGHT];
    let (sin_tilt, cos_tilt) = tilt.sin_cos();
    let (sin_roll, cos_roll) = roll.sin_cos();
    for around_tube in 0..90_u8 {
        let (up, out) = (TAU * f64::from(around_tube) / 90.0).sin_cos();
        for around_ring in 0..314_u16 {
            let (deep, side) = (TAU * f64::from(around_ring) / 314.0).sin_cos();
            let reach = RING + TUBE * out;
            // A point of the ring, tilted and then rolled; and the same for the direction it faces.
            let turned = |x: f64, y: f64, z: f64| {
                let (tilted, depth) = (z * cos_tilt - y * sin_tilt, z * sin_tilt + y * cos_tilt);
                (x * cos_roll - tilted * sin_roll, x * sin_roll + tilted * cos_roll, depth)
            };
            let (x, y, depth) = turned(side * reach, TUBE * up, deep * reach);
            let (_, facing_down, facing_away) = turned(side * out, up, deep * out);
            let near = 1.0 / (depth + DISTANCE);
            // A character is about twice as high as it is wide.
            let (column, row) = (40.0 + 30.0 * near * x, 12.0 + 15.0 * near * y);
            if column < 0.0 || row < 0.0 {
                continue;
            }
            let Some(spot) = canvas.get_mut(row as usize).and_then(|line| line.get_mut(column as usize)) else { continue };
            if near > spot.0 {
                // The light comes from above, behind the eye.
                let light = 8.0 * (-facing_down - facing_away);
                *spot = (near, SHADES[(light.max(0.0) as usize).min(SHADES.len() - 1)]);
            }
        }
    }
    let lines: Vec<String> = canvas.iter().map(|line| line.iter().map(|(_, shade)| *shade).collect::<String>().trim_end().to_owned()).collect();
    lines.join("\n")
}

/// The ring after some milliseconds.
fn after(time: u64) -> String {
    // One radian of tilt and 1.4 of roll in a second.
    let seconds = f64::from(u32::try_from(time.min(SPIN)).unwrap_or(0)) / 1000.0;
    picture(seconds, 1.4 * seconds)
}

fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let now = now_ms();
    let time = now.saturating_sub(state["start"].as_u64().unwrap_or(now));
    let turning = time < SPIN;
    if turning {
        clock::wake_at(ctx, state, now + PACE)?;
    } else {
        clock::stop(state);
        set(state, "start", Value::Null);
        set(state, "still", true);
    }
    // The id never changes, so a key press never meets an old one.
    let mut view = ui::View::default();
    view.actions.push(json!({"kind": "action", "id": "again", "title": if turning { "Start Over" } else { "Spin Again" }}));
    key(&mut view, "r");
    let markdown = format!("```\n{}\n```", after(time));
    Ok(sdk::view(TITLE, ui::node("Detail", json!({"markdown": markdown, "actionIds": ["again"]}), vec![]), view.actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => *state = json!({"start": now_ms()}),
        "extension:invoke-action" if ui::text(payload, "actionId") == "again" => {
            clock::stop(state);
            *state = json!({"start": now_ms()});
        }
        "extension:refresh-session" if state["still"] != true => {}
        "extension:dispose-session" => {
            clock::stop(state);
            return Ok(sdk::unchanged());
        }
        _ => return Ok(sdk::unchanged()),
    }
    show(ctx, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_fits_and_has_a_hole() {
        let flat = picture(0.0, 0.0);
        let lines: Vec<&str> = flat.split('\n').collect();
        assert_eq!(lines.len(), HEIGHT);
        assert!(lines.iter().all(|line| line.chars().count() <= WIDTH));
        // Seen from the front: tube, hole, tube.
        let middle: Vec<char> = lines[12].chars().collect();
        assert!(middle[40] == ' ' && middle[28] != ' ' && middle[52] != ' ', "{flat}");
        // Seen from the side the hole is hidden and the ring is lower than from the front.
        let side = picture(std::f64::consts::FRAC_PI_2, 0.0);
        let height = |drawn: &str| drawn.split('\n').filter(|line| !line.is_empty()).count();
        assert!(height(&side) < height(&flat), "{side}");
        assert!(side.split('\n').all(|line| !line.trim().contains(' ')), "{side}");
    }

    #[test]
    fn it_turns_and_then_rests() {
        assert_ne!(after(0), after(PACE));
        assert_eq!(after(SPIN), after(SPIN * 3));
        for time in (0..SPIN).step_by(1700) {
            let drawn = after(time);
            assert!(drawn.chars().all(|c| c == ' ' || c == '\n' || SHADES.contains(&c)));
            assert!(drawn.chars().filter(|c| SHADES.contains(c)).count() > 100, "{time}\n{drawn}");
        }
    }
}
