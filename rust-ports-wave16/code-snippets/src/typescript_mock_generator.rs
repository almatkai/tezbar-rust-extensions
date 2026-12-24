//! Typescript Mock Generator: sends interfaces to ts-faker and shows the mock data it returns.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{Body, Request},
};

const SERVICE: &str = "https://ts-faker.vercel.app/api/generateFakeData";
const HELP: &str = "The interfaces are sent to ts-faker.vercel.app. Types are not supported, only interfaces. \
Special field types: DataType.USER_NAME, DataType.FIRST_NAME, DataType.LAST_NAME, DataType.PRICE, DataType.DESCRIPTION.";
const LARGEST: u32 = 1000;

fn form(state: &mut Value, errors: [Option<&str>; 2]) -> Value {
    let mut view = View::default();
    let result = ui::text(state, "result").to_owned();
    let mut actions = vec![view.submit("Generate Mock Data", "generate", Value::Null)];
    if !result.is_empty() {
        actions.push(view.action("Copy Mock Data", "copy", Value::Null));
    }
    actions.push(view.submit("Reset Form", "reset", Value::Null));
    let field = |kind: &str, id: &str, title: &str, hint: &str, value: &str| {
        ui::node(kind, json!({"id": id, "title": title, "placeholder": hint, "value": value}), vec![])
    };
    let mut input = field("Form.TextArea", "input", "TypeScript Interfaces", "interface User {\n  id: number;\n  name: string;\n}", ui::text(&state["values"], "input"));
    let mut rows = field("Form.TextField", "rows", "Rows per Interface", "10", ui::text(&state["values"], "rows"));
    for (field, error) in [&mut input, &mut rows].into_iter().zip(errors) {
        if let Some(error) = error {
            field["props"]["error"] = json!(error);
        }
    }
    let mut fields = vec![input, rows, ui::node("Form.Description", json!({"title": "", "text": HELP}), vec![])];
    if !result.is_empty() {
        let note = if result.len() > shared::FIELD { "Only the start is shown. Copy Mock Data copies everything." } else { "Copy Mock Data copies this text." };
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(field("Form.TextArea", "result", "Mock Data", "", &shared::short(&result, shared::FIELD)));
        fields.push(ui::node("Form.Description", json!({"title": "", "text": note}), vec![]));
    }
    let root = ui::node("Form", json!({"navigationTitle": "Generate Mock", "actionIds": actions}), fields);
    shared::finish(view, state, "Generate Mock", root)
}

async fn generate(input: &str, rows: u32) -> Result<String, String> {
    let body = json!({"scale": rows.to_string(), "value": input, "numberMax": 1500}).to_string();
    let request = Request::new(reqwest::Method::POST, SERVICE).timeout(30);
    let reply = request.body(Body::Bytes(body.into_bytes(), "text/plain".into())).send().await?;
    let unreadable = "ts-faker could not read these interfaces. Check the input and use only interfaces.";
    if matches!(reply.status, 400 | 422 | 500) {
        return Err(unreadable.into());
    }
    let data = reply.success()?.json()?;
    if !data.as_array().is_some_and(|list| !list.is_empty()) {
        return Err(unreadable.into());
    }
    serde_json::to_string_pretty(&data).map_err(|_| "The mock data could not be read".into())
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let verb = ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default();
    shared::keep_values(state, &payload["formValues"], &["input", "rows"]);
    let (input, rows) = (ui::text(&state["values"], "input").to_owned(), ui::text(&state["values"], "rows").to_owned());
    match verb.as_str() {
        "copy" => return ui::copy_text(ctx, ui::text(state, "result"), "Copied to the clipboard").await,
        "reset" => {
            *state = json!({"values": {}});
            let mut reply = form(state, [None, None]);
            for (at, typed) in [&input, &rows].into_iter().enumerate() {
                shared::replace_typed(&mut reply["root"]["children"][at], typed);
            }
            return Ok(shared::with_notice(reply, "Form reset", true));
        }
        "generate" => {}
        _ => return Ok(form(state, [None, None])),
    }
    let wrong = match () {
        _ if input.trim().is_empty() => Some("Enter at least one interface"),
        _ if !input.contains("interface") => Some("Only interfaces are supported, and this text has none"),
        _ if input.len() > shared::FIELD => Some("This text is too long. The limit is 300 KB."),
        _ => None,
    };
    let count = rows.trim().parse().ok().filter(|count| (1..=LARGEST).contains(count));
    let (None, Some(count)) = (wrong, count) else {
        let why = if rows.trim().is_empty() { "Enter the number of rows" } else { "Enter a whole number from 1 to 1000" };
        return Ok(form(state, [wrong, count.is_none().then_some(why)]));
    };
    let result = generate(&input, count).await?;
    state["result"] = json!(result);
    let mut reply = form(state, [None, None]);
    // The mock data field is the fifth node; it takes the new text even after edits.
    let edited = ui::text(&payload["formValues"], "result").to_owned();
    shared::replace_typed(&mut reply["root"]["children"][4], &edited);
    Ok(shared::with_notice(reply, "Mock data generated", true))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"values": {}});
            Ok(form(state, [None, None]))
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}
