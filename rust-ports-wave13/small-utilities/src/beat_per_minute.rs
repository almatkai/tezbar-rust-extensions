//! BPM Calculator: every Enter is a beat; the tempo is the average since the first one.
use crate::clock;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tempo {
    first: i64,
    last: i64,
    beats: i64,
}

impl Tempo {
    fn load(state: &Value) -> Self {
        let field = |name: &str| state["tempo"][name].as_i64().unwrap_or_default();
        Self { first: field("first"), last: field("last"), beats: field("beats") }
    }

    fn save(self, state: &mut Value) {
        state["tempo"] = json!({"first": self.first, "last": self.last, "beats": self.beats});
    }

    /// Counts a beat. One that comes after the measuring window opens a new measurement.
    fn beat(self, now: i64, window_ms: i64) -> Self {
        if self.beats == 0 || now.saturating_sub(self.first) > window_ms {
            return Self { first: now, last: now, beats: 1 };
        }
        Self { last: now, beats: self.beats + 1, ..self }
    }

    fn bpm(self) -> Option<f64> {
        let elapsed = self.last.saturating_sub(self.first);
        (self.beats > 1 && elapsed > 0).then(|| (self.beats - 1) as f64 * 60_000.0 / elapsed as f64)
    }
}

fn window_ms(preferences: &Value) -> i64 {
    ui::text(preferences, "seconds")
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|seconds| *seconds > 0)
        .unwrap_or(8)
        .saturating_mul(1000)
}

fn render(state: &mut Value) -> Value {
    let tempo = Tempo::load(state);
    let mut view = ui::View::default();
    // Fixed ids: a fast tapper's next Enter leaves before the reply to the last one arrives,
    // and a beat with an outdated id would be lost.
    let mut add = |id: &str, title: &str| {
        view.actions.push(json!({"kind": "action", "id": id, "title": title}));
        view.routes.insert(id.into(), json!({"verb": id, "data": null}));
    };
    add("beat", "Beat");
    if tempo.beats > 0 {
        add("reset", "Reset");
    }
    let mut markdown = match tempo.bpm() {
        Some(bpm) => {
            add("copy", "Copy BPM");
            format!(
                "# {bpm:.0} BPM\n\nHalf time {:.0}, double time {:.0}\n\n{} beats in {:.1} s",
                bpm / 2.0,
                bpm * 2.0,
                tempo.beats,
                (tempo.last - tempo.first) as f64 / 1000.0,
            )
        }
        None if tempo.beats > 0 => "# Keep going\n\nPress Enter on the next beat.".into(),
        None => "# Ready\n\nPress Enter on every beat of the song.".into(),
    };
    add("settings", "Open Settings");
    markdown.push_str(match (tempo.beats, tempo.beats % 2) {
        (0, _) => "\n\n`○──●──○`",
        (_, 0) => "\n\n`○─────●`",
        _ => "\n\n`●─────○`",
    });
    let ids: Vec<_> = view.actions.iter().map(|action| action["id"].clone()).collect();
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    let mut reply = view.finish(state, "BPM Calculator", root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => Ok(render(state)),
        "extension:invoke-action" => {
            match ui::route(state, payload).as_ref().map(|(verb, _)| verb.as_str()) {
                Some("beat") => Tempo::load(state)
                    .beat(clock::millis(), window_ms(&payload["preferences"]))
                    .save(state),
                Some("reset") => Tempo::default().save(state),
                Some("copy") => {
                    if let Some(bpm) = Tempo::load(state).bpm() {
                        let text = format!("{bpm:.0}");
                        return ui::copy_text(ctx, &text, &format!("Copied {text} BPM")).await;
                    }
                }
                Some("settings") => return crate::open_settings(ctx).await,
                _ => {}
            }
            Ok(render(state))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap(times: &[i64], window: i64) -> Tempo {
        times.iter().fold(Tempo::default(), |tempo, now| tempo.beat(*now, window))
    }

    #[test]
    fn tempo_is_the_average_over_the_intervals() {
        assert_eq!(tap(&[1000], 8000).bpm(), None);
        assert_eq!(tap(&[1000, 1500], 8000).bpm(), Some(120.0));
        assert_eq!(tap(&[0, 400, 1000, 1500], 8000).bpm(), Some(120.0));
        assert_eq!(tap(&[5, 5], 8000).bpm(), None, "two beats in the same instant");
    }

    #[test]
    fn a_beat_after_the_window_starts_over() {
        assert_eq!(tap(&[0, 1000, 2000], 2000).beats, 3);
        assert_eq!(tap(&[0, 1000, 2001], 2000), Tempo { first: 2001, last: 2001, beats: 1 });
        assert_eq!(tap(&[0, 60_000], window_ms(&json!({"seconds": "9999999"}))).beats, 2);
    }

    #[test]
    fn a_bad_preference_falls_back_to_the_default() {
        for bad in [json!({}), json!({"seconds": ""}), json!({"seconds": "-1"}), json!({"seconds": "восемь"})] {
            assert_eq!(window_ms(&bad), 8000);
        }
        assert_eq!(window_ms(&json!({"seconds": "2"})), 2000);
        window_ms(&json!({"seconds": "9223372036854775807"}));
    }
}