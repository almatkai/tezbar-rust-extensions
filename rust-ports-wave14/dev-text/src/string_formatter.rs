//! String Formatter: splits a list, wraps every element and joins it again, live in one form.
use crate::shared;
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const SHOWN: usize = 20_000;
const SEPARATORS: &[(&str, &str)] = &[
    ("", "Auto Detect"),
    (",", "Comma (,)"),
    (";", "Semicolon (;)"),
    (" ", "Space ( )"),
    ("|", "Pipe (|)"),
    ("\t", "Tab (\\t)"),
    ("\n", "Newline (\\n)"),
];
const DECORATORS: &[(&str, &str)] = &[
    ("'", "Single Quote (')"),
    ("\"", "Double Quote (\")"),
    ("`", "Backtick (`)"),
    ("[]", "Square Brackets []"),
    ("()", "Parentheses ()"),
    ("{}", "Curly Braces {}"),
    ("", "No Decorator"),
];
const FIELDS: [&str; 6] = ["inputString", "removeChars", "separator", "decorator", "outputSeparator", "removeDuplicates"];

fn defaults() -> Value {
    json!({"inputString": "", "removeChars": "", "separator": "", "decorator": "'", "outputSeparator": ",", "removeDuplicates": true})
}

fn detect(text: &str) -> &'static str {
    [",", ";", "|", " ", "\t", "\n"].into_iter().find(|mark| text.contains(mark)).unwrap_or_default()
}

/// The formatted list, and the separator that was found if none was chosen.
fn format(values: &Value) -> (String, &'static str) {
    let field = |name| ui::text(values, name);
    let (mut text, unwanted) = (field("inputString").to_owned(), field("removeChars"));
    if !unwanted.trim().is_empty() {
        text.retain(|c| !unwanted.contains(c));
    }
    if text.trim().is_empty() {
        return (String::new(), "");
    }
    let found = if field("separator").is_empty() { detect(&text) } else { "" };
    let separator = if found.is_empty() { field("separator") } else { found };
    let parts: Vec<&str> = if separator.is_empty() { vec![&text] } else { text.split(separator).collect() };
    let mut seen = HashSet::new();
    let (open, close) = match field("decorator") {
        pair @ ("[]" | "()" | "{}") => pair.split_at(1),
        mark => (mark, mark),
    };
    let parts: Vec<String> = parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty() && (values["removeDuplicates"] != true || seen.insert(*part)))
        .map(|part| format!("{open}{part}{close}"))
        .collect();
    (parts.join(field("outputSeparator")), found)
}

/// `fill` writes the fields. Without it the app keeps what the user has typed meanwhile.
fn form(state: &mut Value, fill: bool) -> Value {
    let values = state["values"].clone();
    let (result, found) = format(&values);
    let mut view = View::default();
    let actions = [shared::fixed(&mut view, "copy", "Copy Result"), shared::fixed(&mut view, "reset", "Reset")];
    let mut field = |kind: &str, id: &str, mut props: Value, children: Vec<Value>| {
        props["id"] = json!(id);
        props["actionId"] = json!(shared::fixed(&mut view, id, ""));
        if fill {
            props["value"] = values[id].clone();
        }
        ui::node(kind, props, children)
    };
    let choice = |rows| shared::options("Form.Dropdown.Item", rows);
    let mut fields = vec![
        field("Form.TextArea", "inputString", json!({"title": "Input String", "placeholder": "A list to format, such as a,b,c"}), vec![]),
        field("Form.TextField", "removeChars", json!({"title": "Remove Characters", "placeholder": "Characters to drop, such as ()[]"}), vec![]),
        field("Form.Dropdown", "separator", json!({"title": "Input Separator"}), choice(SEPARATORS)),
    ];
    if let Some((_, name)) = SEPARATORS.iter().skip(1).find(|(mark, _)| *mark == found) {
        fields.push(ui::node("Form.Description", json!({"title": "Detected", "text": name}), vec![]));
    }
    fields.extend([
        ui::node("Form.Separator", json!({}), vec![]),
        field("Form.Dropdown", "decorator", json!({"title": "Decorator"}), choice(DECORATORS)),
        field("Form.Dropdown", "outputSeparator", json!({"title": "Output Separator"}), choice(&SEPARATORS[1..])),
        field("Form.Checkbox", "removeDuplicates", json!({"title": "Deduplication", "label": "Remove Duplicates"}), vec![]),
    ]);
    let preview = match result.len() {
        0 => "The formatted list appears here".to_owned(),
        1..=SHOWN => result,
        size => format!("{}\n\nOnly the start is shown. Copy Result copies all {} KB.", shared::head(&result, SHOWN), size / 1024),
    };
    fields.push(ui::node("Form.Description", json!({"title": "Preview Result", "text": preview}), vec![]));
    let root = ui::node("Form", json!({"navigationTitle": "Format String", "actionIds": actions}), fields);
    shared::finish(view, state, "Format String", root)
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let verb = ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default();
    let sent = &payload["formValues"];
    if FIELDS.contains(&verb.as_str()) {
        if sent["value"].is_string() || sent["value"].is_boolean() {
            state["values"][&verb] = sent["value"].clone();
        }
        return Ok(form(state, false));
    }
    for id in FIELDS.iter().filter(|id| !sent[**id].is_null()) {
        state["values"][*id] = sent[*id].clone();
    }
    match verb.as_str() {
        "reset" => {
            state["values"] = defaults();
            Ok(form(state, true))
        }
        "copy" => {
            let (result, _) = format(&state["values"]);
            if result.is_empty() {
                return Err("There is nothing to copy yet. Enter a list first.".into());
            }
            ui::copy_text(ctx, &result, "Copied to the clipboard").await
        }
        _ => Ok(form(state, false)),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"values": defaults()});
            Ok(form(state, true))
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &str, change: Value) -> String {
        let mut values = defaults();
        values["inputString"] = json!(input);
        for (key, value) in change.as_object().unwrap() {
            values[key] = value.clone();
        }
        format(&values).0
    }

    #[test]
    fn lists_are_split_wrapped_and_joined() {
        assert_eq!(run("a, b,,a", json!({})), "'a','b'");
        assert_eq!(run("a, b,,a", json!({"removeDuplicates": false, "decorator": "[]", "outputSeparator": "\n"})), "[a]\n[b]\n[a]");
        assert_eq!(run("(имя);[👋]", json!({"removeChars": "()[]", "decorator": "\""})), "\"имя\",\"👋\"");
        assert_eq!(run("a b|c", json!({"separator": "|", "decorator": ""})), "a b,c");
        assert_eq!(run("one", json!({"decorator": "{}"})), "{one}");
        assert_eq!(run(" ,, ", json!({})), "");
        assert_eq!(run("()", json!({"removeChars": "()"})), "");
    }

    #[test]
    fn separators_are_found_in_a_fixed_order() {
        for (text, mark) in [("a b,c", ","), ("a;b|c", ";"), ("a|b c", "|"), ("a b\tc", " "), ("a\tb\nc", "\t"), ("a\nb", "\n"), ("ab", "")] {
            assert_eq!(detect(text), mark, "{text:?}");
        }
    }
}