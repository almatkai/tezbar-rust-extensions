//! Array This: a list of values becomes a quoted array.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const QUOTES: &[(&str, &str)] = &[("single", "Single"), ("double", "Double")];
const SEPARATORS: &[(&str, &str)] = &[("\n", "Line Break"), (",", "Comma"), (";", "Semicolon"), (" ", "Space")];
/// Choices that the next start remembers.
const SAVED: [&str; 4] = ["quoteStyle", "separator", "clipboard", "brackeys"];

fn defaults() -> Value {
    json!({"input": "", "output": "", "quoteStyle": "single", "separator": "\n", "clipboard": false, "brackeys": false})
}

fn convert(values: &Value) -> String {
    let quote = if ui::text(values, "quoteStyle") == "double" { '"' } else { '\'' };
    let separator = Some(ui::text(values, "separator")).filter(|s| !s.is_empty()).unwrap_or("\n");
    let quoted = |item: &str| {
        let safe = item.replace('\\', "\\\\").replace(quote, &format!("\\{quote}"));
        format!("{quote}{safe}{quote}")
    };
    let items = ui::text(values, "input").split(separator).map(str::trim).filter(|item| !item.is_empty());
    let list = items.map(quoted).collect::<Vec<_>>().join(", ");
    if values["brackeys"] == true && !list.is_empty() { format!("[{list}]") } else { list }
}

fn form(state: &mut Value, error: Option<&str>) -> Value {
    let values = state["values"].clone();
    let mut view = View::default();
    let mut actions = vec![view.submit("Create Array", "convert", Value::Null)];
    if !ui::text(&values, "output").is_empty() {
        actions.push(view.submit("Copy Output", "copy", Value::Null));
    }
    let field = |kind: &str, id: &str, mut props: Value, rows: &[(&str, &str)]| {
        props["id"] = json!(id);
        props["value"] = values[id].clone();
        ui::node(kind, props, shared::options("Form.Dropdown.Item", rows))
    };
    let mut input = json!({"title": "Input", "placeholder": "One value per line, or another separator chosen below"});
    if let Some(error) = error {
        input["error"] = json!(error);
    }
    let fields = vec![
        field("Form.TextArea", "input", input, &[]),
        field("Form.TextArea", "output", json!({"title": "Output", "placeholder": "The array appears here"}), &[]),
        field("Form.Dropdown", "quoteStyle", json!({"title": "Quote"}), QUOTES),
        field("Form.Dropdown", "separator", json!({"title": "Separator"}), SEPARATORS),
        field("Form.Checkbox", "clipboard", json!({"title": "Clipboard", "label": "Copy the result"}), &[]),
        field("Form.Checkbox", "brackeys", json!({"title": "Brackets", "label": "Wrap the result in [ ]"}), &[]),
    ];
    let root = ui::node("Form", json!({"navigationTitle": "Array This", "actionIds": actions}), fields);
    shared::finish(view, state, "Array This", root)
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let verb = ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default();
    shared::keep_values(state, &payload["formValues"], &["input", "output", "quoteStyle", "separator", "clipboard", "brackeys"]);
    match verb.as_str() {
        "copy" => ui::copy_text(ctx, ui::text(&state["values"], "output"), "Copied to the clipboard").await,
        "convert" => {
            let output = convert(&state["values"]);
            if output.is_empty() {
                return Ok(form(state, Some("Enter at least one value")));
            }
            if output.len() > shared::FIELD {
                return Ok(form(state, Some("This list is too long. The result can have 300 KB.")));
            }
            let edited = ui::text(&state["values"], "output").to_owned();
            state["values"]["output"] = json!(output);
            let chosen = state["values"].clone();
            let saved = sdk::update_store(ctx, "choices", move |store| {
                for id in SAVED {
                    store[id] = chosen[id].clone();
                }
                Ok(())
            });
            // The choices are only a convenience; the array is there either way.
            let _ = saved.await;
            let (done, copied) = if state["values"]["clipboard"] == true {
                match shared::copy(ctx, &output).await {
                    Ok(()) => ("Copied to the clipboard".to_owned(), true),
                    Err(error) => (error, false),
                }
            } else {
                ("Array created".to_owned(), true)
            };
            let mut reply = form(state, None);
            shared::replace_typed(&mut reply["root"]["children"][1], &edited);
            Ok(shared::with_notice(reply, &done, copied))
        }
        _ => Ok(form(state, None)),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let mut values = defaults();
            let saved = sdk::read_store(ctx, "choices").await.unwrap_or_default();
            for id in SAVED {
                let known = match id {
                    "quoteStyle" => QUOTES.iter().any(|(value, _)| saved[id] == *value),
                    "separator" => SEPARATORS.iter().any(|(value, _)| saved[id] == *value),
                    _ => saved[id].is_boolean(),
                };
                if known {
                    values[id] = saved[id].clone();
                }
            }
            *state = json!({"values": values});
            Ok(form(state, None))
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_split_and_quoted() {
        let run = |input: &str, separator: &str, quote: &str, brackets: bool| {
            convert(&json!({"input": input, "separator": separator, "quoteStyle": quote, "brackeys": brackets}))
        };
        assert_eq!(run("один\r\n\n 👋 \nb", "\n", "single", false), "'один', '👋', 'b'");
        assert_eq!(run("a, b,,c", ",", "double", true), r#"["a", "b", "c"]"#);
        assert_eq!(run("a  b", " ", "single", true), "['a', 'b']");
        assert_eq!(run("it's;C:\\x", ";", "single", false), r"'it\'s', 'C:\\x'");
        assert_eq!(run("it's", ";", "double", false), "\"it's\"");
        assert_eq!(run(" , ", ",", "single", true), "");
    }
}
