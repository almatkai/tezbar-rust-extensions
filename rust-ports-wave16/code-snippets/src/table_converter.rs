//! Table Converter: Markdown, JSON, CSV, HTML and tab-separated tables, converted while typing.
mod table;

use crate::shared;
use serde_json::{json, Value};
use table::Format;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const INPUTS: &[(&str, &str)] = &[
    ("auto", "Auto Detect"),
    ("markdown", "Markdown"),
    ("html", "HTML"),
    ("json", "JSON"),
    ("csv", "CSV"),
    ("xls", "Excel (Tab)"),
    ("smart", "Smart Text"),
];
const TARGETS: &[(&str, &str)] = &[("markdown", "Markdown"), ("csv", "CSV"), ("json", "JSON"), ("html", "HTML"), ("xls", "Excel (Tab)")];
const FIELDS: [&str; 5] = ["input", "inputFormat", "targetFormat", "header", "trim"];

fn source(values: &Value) -> Format {
    let detected = || Format::detect(ui::text(values, "input"));
    Format::from_id(ui::text(values, "inputFormat")).unwrap_or_else(detected)
}

/// The converted text; empty for an empty input.
fn convert(values: &Value) -> Result<String, String> {
    let input = ui::text(values, "input");
    if input.trim().is_empty() {
        return Ok(String::new());
    }
    if input.len() > shared::FIELD {
        return Err("This text is too long. The limit is 300 KB.".into());
    }
    let tables = table::read(input, source(values), values["header"] != false, values["trim"] != false)?;
    Ok(table::write(&tables, Format::from_id(ui::text(values, "targetFormat")).unwrap_or(Format::Markdown)))
}

/// Until the user picks a target, a Markdown table becomes CSV and everything else Markdown.
fn choose_target(state: &mut Value) {
    if state["picked"] != true {
        let target = if source(&state["values"]) == Format::Markdown { "csv" } else { "markdown" };
        state["values"]["targetFormat"] = json!(target);
    }
}

/// `fill` writes the input. Without it the app keeps what the user has typed meanwhile.
fn form(state: &mut Value, fill: bool) -> Value {
    let values = state["values"].clone();
    let mut view = View::default();
    let actions = [shared::fixed(&mut view, "copy", "Copy Output"), shared::fixed(&mut view, "paste", "Paste to App")];
    let mut field = |kind: &str, id: &str, mut props: Value, rows: &[(&str, &str)]| {
        props["id"] = json!(id);
        props["actionId"] = json!(shared::fixed(&mut view, id, ""));
        if fill || id != "input" {
            props["value"] = values[id].clone();
        }
        ui::node(kind, props, shared::options("Form.Dropdown.Item", rows))
    };
    let mut fields = vec![
        field("Form.TextArea", "input", json!({"title": "Input", "placeholder": "Paste or type a table"}), &[]),
        field("Form.Dropdown", "inputFormat", json!({"title": "Input Format"}), INPUTS),
        field("Form.Dropdown", "targetFormat", json!({"title": "Target Format"}), TARGETS),
        field("Form.Checkbox", "header", json!({"title": "Header", "label": "First row is the header"}), &[]),
        field("Form.Checkbox", "trim", json!({"title": "Blanks", "label": "Trim whitespace"}), &[]),
    ];
    let note = |title: &str, text: &str| ui::node("Form.Description", json!({"title": title, "text": text}), vec![]);
    if values["inputFormat"] == "auto" && !ui::text(&values, "input").trim().is_empty() {
        let found = source(&values);
        let name = INPUTS.iter().find(|(id, _)| Format::from_id(id) == Some(found)).map_or("", |(_, name)| name);
        fields.insert(2, note("Detected", name));
    }
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    let (output, error) = match convert(&values) {
        Ok(output) => (output, None),
        Err(error) => (String::new(), Some(error)),
    };
    if let Some(error) = &error {
        fields.push(note("Not Converted", error));
    } else if output.len() > shared::FIELD {
        fields.push(note("Output", "The result is too long to show. Copy Output copies all of it."));
    } else {
        state["shown"] = json!(output);
        // Its own callback makes the app show each new result; edits come back with the actions.
        fields.push(field("Form.TextArea", "output", json!({"title": "Output", "placeholder": "The converted table appears here"}), &[]));
        if let Some(field) = fields.last_mut() {
            field["props"]["value"] = json!(output);
        }
    }
    let root = ui::node("Form", json!({"navigationTitle": "Table Converter", "actionIds": actions}), fields);
    shared::finish(view, state, "Table Converter", root)
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let verb = ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default();
    let sent = &payload["formValues"];
    match verb.as_str() {
        "output" => return Ok(sdk::unchanged()),
        "copy" | "paste" => {
            shared::keep_values(state, sent, &FIELDS);
            let edited = sent["output"].as_str().filter(|text| state["shown"].as_str().is_some_and(|shown| shown != *text));
            let output = match edited {
                Some(text) => text.to_owned(),
                None => convert(&state["values"])?,
            };
            if output.is_empty() {
                return Err("There is no output yet. Enter a table first.".into());
            }
            if verb == "paste" {
                return shared::paste(ctx, &output).await;
            }
            return ui::copy_text(ctx, &output, "Copied to the clipboard").await;
        }
        _ => {}
    }
    if FIELDS.contains(&verb.as_str()) && (sent["value"].is_string() || sent["value"].is_boolean()) {
        state["values"][&verb] = sent["value"].clone();
        if verb == "targetFormat" {
            state["picked"] = json!(true);
        } else {
            choose_target(state);
        }
    }
    Ok(form(state, false))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let copied = shared::clipboard(ctx).await.unwrap_or_default();
            let long = copied.len() > shared::FIELD;
            let input = if long { "" } else { copied.as_str() };
            *state = json!({"values": {"input": input, "inputFormat": "auto", "targetFormat": "markdown", "header": true, "trim": true}});
            choose_target(state);
            let reply = form(state, true);
            Ok(if long { shared::with_notice(reply, "The clipboard text is too long. The limit is 300 KB.", false) } else { reply })
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}
