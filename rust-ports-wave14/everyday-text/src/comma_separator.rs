//! Comma Separator: joins the words of a text with a separator, optionally quoted.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SEPARATORS: [(&str, &str); 7] = [
    (",", "Comma (,)"),
    ("|", "Pipe (|)"),
    ("_", "Underscore (_)"),
    (";", "Semicolon (;)"),
    ("\t", "Tab"),
    (" ", "Space"),
    ("custom", "Custom"),
];
const QUOTES: [(&str, &str); 3] = [("none", "None"), ("single", "Single (')"), ("double", "Double (\")")];

fn join(values: &Value) -> Result<(String, usize), &'static str> {
    let text = ui::text(values, "inputText");
    if text.len() > shared::TEXT_LIMIT {
        return Err("The text is too long. The limit is 4 MB.");
    }
    let separator = match ui::text(values, "separator") {
        "custom" => Some(ui::text(values, "customSeparator"))
            .filter(|s| !s.trim().is_empty())
            .ok_or("Enter a custom separator")?,
        "" => ",",
        chosen => chosen,
    };
    let quote = match ui::text(values, "quoteType") {
        "single" => "'",
        "double" => "\"",
        _ => "",
    };
    let words: Vec<String> = text
        .split(shared::blank)
        .filter(|word| !word.is_empty())
        .map(|word| format!("{quote}{word}{quote}"))
        .collect();
    if words.is_empty() {
        return Err("Enter some text to convert");
    }
    Ok((words.join(separator), words.len()))
}

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let convert = view.submit("Convert Text", "convert", Value::Null);
    let mut input = shared::field("Form.TextArea", "inputText", "Text", "", "Words separated by spaces or line breaks");
    input["props"]["autoFocus"] = json!(true);
    let mut separator = shared::field("Form.Dropdown", "separator", "Separator", ",", "");
    separator["props"]["actionId"] = json!(view.callback("separator", Value::Null));
    separator["children"] = json!(shared::options("Form.Dropdown.Item", SEPARATORS.into_iter()));
    let mut fields = vec![input, separator];
    if state["custom"] == true {
        fields.push(shared::field("Form.TextField", "customSeparator", "Custom Separator", "", ":: or ->"));
    }
    let mut quotes = shared::field("Form.Dropdown", "quoteType", "Quotes", "none", "");
    quotes["children"] = json!(shared::options("Form.Dropdown.Item", QUOTES.into_iter()));
    fields.push(quotes);
    if let Some(result) = state["result"].as_str() {
        fields.push(shared::description("Result", result));
    }
    view.finish(state, "Comma Separator", ui::node("Form", json!({"actionIds": [convert]}), fields))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => return Ok(form(state)),
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let values = &payload["formValues"];
    match ui::route(state, payload).as_ref().map(|(verb, _)| verb.as_str()) {
        Some("separator") => state["custom"] = json!(values["value"] == "custom"),
        Some("convert") => {
            let (joined, count) = join(values)?;
            ui::checked(sdk::copy(ctx, &joined).await?, "Tezbar could not write to the clipboard")?;
            state["result"] = json!(shared::shorten(&joined, 2000));
            let notice = format!("Copied {}", shared::plural(count, "item"));
            return Ok(shared::with_notice(form(state), &notice, true));
        }
        _ => {}
    }
    Ok(form(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(text: &str, separator: &str, custom: &str, quote: &str) -> Result<(String, usize), &'static str> {
        join(&json!({"inputText": text, "separator": separator, "customSeparator": custom, "quoteType": quote}))
    }

    #[test]
    fn words_and_lines_are_joined() {
        assert_eq!(joined(" a\r\nb\t\tпривет 👋 \u{feff}", ",", "", "none"), Ok(("a,b,привет,👋".into(), 4)));
        assert_eq!(joined("a b", "\t", "", "single"), Ok(("'a'\t'b'".into(), 2)));
        assert_eq!(joined("a b", "custom", " -> ", "double"), Ok(("\"a\" -> \"b\"".into(), 2)));
    }

    #[test]
    fn missing_input_is_named() {
        assert_eq!(joined(" \n ", ",", "", ""), Err("Enter some text to convert"));
        assert_eq!(joined("a", "custom", " ", ""), Err("Enter a custom separator"));
        assert_eq!(join(&Value::Null), Err("Enter some text to convert"));
    }
}
