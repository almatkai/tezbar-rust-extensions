//! FRC Programming: the WPILib class indexes, the status light page and a unit converter.
mod convert;
mod docs;

use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const LIGHTS: &str = "https://docs.wpilib.org/en/stable/docs/hardware/hardware-basics/status-lights-ref.html";

/// The search text of each command survives closing it.
async fn recall(ctx: &ExtensionContext, command: &str) -> String {
    let store = sdk::read_store(ctx, "searches").await.unwrap_or_default();
    ui::text(&store, command).to_owned()
}

async fn remember(ctx: &ExtensionContext, command: &str, text: &str) {
    let (command, text) = (command.to_owned(), json!(text));
    // Losing the last search is harmless.
    let _ = sdk::update_store(ctx, "searches", move |store| {
        store[command] = text;
        Ok(())
    })
    .await;
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "status-light-reference" {
        if op != shared::RUN {
            return Ok(sdk::unchanged());
        }
        ui::open_url(ctx, LIGHTS).await?;
        return Ok(sdk::no_view("Opened the status light reference"));
    }
    let mut action = None;
    match op {
        shared::RUN => state["query"] = json!(recall(ctx, command).await),
        shared::SEARCH => {
            let text = shared::typed(payload);
            if state["class"].is_null() {
                remember(ctx, command, &text).await;
                state["query"] = json!(text);
            } else {
                state["memberQuery"] = json!(text);
            }
        }
        shared::ACTION => {
            action = ui::route(state, payload);
            if let Some((verb, data)) = &action {
                if let Some(done) = shared::common(ctx, verb, data).await {
                    return done;
                }
                if verb == "search" {
                    remember(ctx, command, data.as_str().unwrap_or_default()).await;
                    state["query"] = data.clone();
                }
            }
        }
        _ => {}
    }
    match command {
        "wpilib-java-documentation" => docs::handle(ctx, docs::Language::Java, action, state).await,
        "wpilib-cpp-documentation" => docs::handle(ctx, docs::Language::Cpp, action, state).await,
        "frc-unit-converter" => Ok(converter(state)),
        _ => Err("Unknown command".into()),
    }
}

fn converter(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let mut rows = vec![];
    for kind in convert::Kind::ALL {
        let (markdown, answer) = match convert::convert(kind, &query) {
            Ok(result) => (result.markdown(), Some(result.answer())),
            Err(reason) => (format!("# {}\n\n{}\n\n{}", kind.title(), ui::escape_markdown(&reason), kind.syntax()), None),
        };
        let mut ids = vec![];
        if let Some(answer) = &answer {
            ids.push(shared::copy(&mut view, "Copy Answer", answer, "Answer copied"));
            ids.push(view.action("Put Answer in Search Bar", "search", answer.as_str()));
        }
        let mut row = shared::row(kind.title(), kind.title(), answer.as_deref().unwrap_or_default(), "Calculator", ids);
        row["children"] = json!([shared::item_detail(&markdown, vec![])]);
        rows.push((answer.is_none(), row));
    }
    // The converter that understands the text comes first.
    rows.sort_by_key(|(empty, _)| *empty);
    let mut rows: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
    let mut help = shared::row("Help", "Help", "", "QuestionMark", vec![]);
    help["children"] = json!([shared::item_detail(&convert::help(), vec![])]);
    rows.push(help);
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "isShowingDetail": true, "searchText": query,
        "searchBarPlaceholder": "Type a value and two units, such as 5400 rpm to m/s",
    });
    shared::finish(view, state, "FRC Unit Converter", ui::node("List", props, rows))
}
