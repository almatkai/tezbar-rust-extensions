//! De-duplicate Text: keeps the first of each repeated line.
use crate::shared::{self, plural};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Unique {
    text: String,
    kept: usize,
    dropped: usize,
}

/// Lines are compared without the white space around them, and empty ones go.
fn unique_lines(input: &str) -> Unique {
    let mut seen = HashSet::new();
    let mut result = Unique { text: String::new(), kept: 0, dropped: 0 };
    for line in input.lines().map(|line| line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')) {
        if line.is_empty() {
            continue;
        }
        if seen.insert(line) {
            result.text.push_str(line);
            result.text.push('\n');
            result.kept += 1;
        } else {
            result.dropped += 1;
        }
    }
    result
}

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("De-duplicate and Copy", "copy", Value::Null)];
    let input = shared::field("Form.TextArea", "input", "Input", "", "Paste text with one entry per line");
    let note = shared::description("", "The first of each repeated line stays. Empty lines and spaces around a line are removed.");
    view.finish(state, "De-duplicate Text", ui::node("Form", json!({"actionIds": ids}), vec![input, note]))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => return Ok(form(state)),
        shared::ACTION => {}
        _ => return Ok(sdk::unchanged()),
    }
    if ui::route(state, payload).is_none() {
        return Ok(form(state));
    }
    let input = ui::text(&payload["formValues"], "input");
    if input.len() > shared::TEXT_LIMIT {
        return Err("The text is too long. The limit is 4 MB.".into());
    }
    let result = unique_lines(input);
    if result.kept == 0 {
        return Err("Enter some text first".into());
    }
    let repeated = match result.dropped {
        0 => "nothing was repeated".to_owned(),
        count => format!("{} removed", plural(count, "duplicate")),
    };
    ui::copy_text(ctx, &result.text, &format!("Copied {}, {repeated}", plural(result.kept, "line"))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_of_each_line_stays() {
        let result = unique_lines("  б \r\nа\n\nб\n👋\n\u{feff}а\t\nА\n");
        assert_eq!((result.text.as_str(), result.kept, result.dropped), ("б\nа\n👋\nА\n", 4, 2));
        assert_eq!(unique_lines(" \n\t\n").kept, 0);
    }
}
