//! UniTex: shows LaTeX math as Unicode text while it is typed.
mod latex;

use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MAX_INPUT: usize = 40_000;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"input": ""});
            return Ok(form(state));
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let verb = ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default();
    let values = &payload["formValues"];
    // The live field sends `value`, the actions send the field by its name.
    let typed = if verb == "typed" { values["value"].as_str() } else { values["input"].as_str() };
    if let Some(text) = typed {
        if text.len() > MAX_INPUT {
            return Err("This text is too long to convert at once".into());
        }
        state["input"] = json!(text);
    }
    let input = ui::text(state, "input");
    match verb.as_str() {
        "copy" | "copy-input" if input.trim().is_empty() => Err("Type some LaTeX first".into()),
        "copy" => ui::copy_text(ctx, &latex::convert(input), "Copied").await,
        "copy-input" => ui::copy_text(ctx, input, "Input copied").await,
        _ => Ok(form(state)),
    }
}

fn form(state: &mut Value) -> Value {
    let input = ui::text(state, "input").to_owned();
    let mut view = View::default();
    let actions = vec![view.send("Copy Text", "copy", Value::Null), view.send("Copy Input Text", "copy-input", Value::Null)];
    let mut field = kit::input("Form.TextArea", "input", "LaTeX", &input, "e^{i\\pi} + 1 = 0");
    field["props"]["actionId"] = json!(view.hook("typed", Value::Null));
    let result = if input.trim().is_empty() { "The Unicode text appears here".to_owned() } else { latex::convert(&input) };
    let root = ui::node("Form", json!({"navigationTitle": "UniTex", "actionIds": actions}), vec![field, kit::hint("Result", &result)]);
    kit::show(view, state, "UniTex", root)
}
