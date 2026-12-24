//! Reading Time: how long the text on the clipboard takes to read.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const USUAL_SPEED: u32 = 200;
const PREVIEW: usize = 3000;

fn speed(preference: &Value) -> u32 {
    let typed = preference.as_str().and_then(|text| text.trim().parse::<f64>().ok());
    match typed.map(f64::round) {
        Some(words) if (1.0..=1_000_000.0).contains(&words) => words as u32,
        _ => USUAL_SPEED,
    }
}

fn estimate(words: usize, speed: u32) -> String {
    let seconds = (words as u64 * 60).div_ceil(u64::from(speed.max(1)));
    match (seconds / 60, seconds % 60) {
        (0, seconds) => format!("{seconds} sec read"),
        (minutes, 0) => format!("{minutes} min read"),
        (minutes, seconds) => format!("{minutes} min {seconds} sec read"),
    }
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let speed = speed(&payload["preferences"]["readingSpeed"]);
    let (text, status) = match shared::clipboard_text(ctx).await {
        Ok(text) if text.trim_matches(shared::blank).is_empty() => (String::new(), "There is no text on the clipboard".into()),
        Ok(text) => (text, String::new()),
        Err(reason) => (String::new(), format!("The clipboard could not be read: {reason}")),
    };
    let text = text.trim_matches(shared::blank);
    let words = text.split(shared::blank).filter(|word| !word.is_empty()).count();
    let time = estimate(words, speed);
    let mut view = ui::View::default();
    let mut actions = vec![];
    let markdown = if status.is_empty() {
        actions.push(view.action("Copy Reading Time", "copy", time.as_str()));
        actions.push(view.action("Copy Word Count", "copy", words.to_string()));
        let preview = ui::escape_markdown(&shared::shorten(text, PREVIEW)).replace('\n', "  \n");
        format!("# {time}\n\n**{}** at {speed} words per minute\n\n---\n\n{preview}", shared::plural(words, "word"))
    } else {
        format!("# Nothing to read\n\n{}\n\nCopy some text, then choose Refresh.", ui::escape_markdown(&status))
    };
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if status.is_empty() {
        let label = |title: &str, text: String| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]);
        let characters = text.chars().count().to_string();
        let rows = vec![
            label("Reading Time", time),
            label("Words", words.to_string()),
            label("Characters", characters),
            label("Speed", format!("{speed} words per minute")),
        ];
        root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    }
    view.finish(state, "Reading Time", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(ctx, payload, state).await),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                let text = data.as_str().unwrap_or_default();
                ui::copy_text(ctx, text, &format!("Copied {text}")).await
            }
            _ => Ok(show(ctx, payload, state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_rounded_up_to_seconds() {
        for (words, speed, expected) in [
            (0, 200, "0 sec read"),
            (1, 200, "1 sec read"),
            (199, 200, "1 min read"),
            (200, 200, "1 min read"),
            (201, 200, "1 min 1 sec read"),
            (400, 200, "2 min read"),
            (100, 300, "20 sec read"),
        ] {
            assert_eq!(estimate(words, speed), expected);
        }
        estimate(usize::MAX / 100, 1);
    }

    #[test]
    fn odd_speeds_fall_back() {
        for (raw, expected) in [("250", 250), ("249.6", 250), (" 90 ", 90), ("", 200), ("fast", 200), ("-5", 200), ("0", 200), ("inf", 200), ("1e99", 200)] {
            assert_eq!(speed(&json!(raw)), expected, "{raw}");
        }
        assert_eq!(speed(&Value::Null), 200);
    }
}
