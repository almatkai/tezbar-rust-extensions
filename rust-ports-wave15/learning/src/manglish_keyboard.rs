//! Manglish Keyboard: Malayalam typed in Latin letters, written in Malayalam script.
use crate::{google_input::{self, Word}, shared::{self, array, list, ACT, RUN, SEARCH}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "manglish";
const REMEMBERED: usize = 20;

async fn convert(text: &str) -> Result<String, String> {
    let words: Vec<_> = text.split_whitespace().map(Word::new).collect();
    if words.len() > google_input::WORDS {
        return Err(format!("Type at most {} words at once", google_input::WORDS));
    }
    let cores: Vec<_> = words.iter().map(|word| word.core).collect();
    let found = google_input::suggestions("ml", &cores).await?;
    Ok(words.iter().zip(&found).map(|(word, found)| word.with(&found[0])).collect::<Vec<_>>().join(" "))
}

async fn remember(ctx: &ExtensionContext, input: &str, output: &str) -> Result<(), String> {
    let item = json!({"input": input, "output": output, "time": shared::now()});
    shared::change(ctx, STORE, move |data| {
        let history = array(data, "history");
        history.retain(|old| old["input"] != item["input"]);
        history.insert(0, item);
        history.truncate(REMEMBERED);
        Ok(())
    })
    .await
}

async fn typing_view(state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let row = if query.is_empty() {
        ui::empty("List.EmptyView", "Start typing in Manglish", "For example: namaskaram", &[])
    } else {
        match convert(&query).await {
            Ok(output) => {
                let pair = json!({"input": query, "output": output});
                let actions = vec![
                    view.action("Copy Malayalam", "copy", pair.clone()),
                    view.action("Paste to Active App", "paste", pair.clone()),
                    view.action("Copy Both", "both", pair),
                ];
                shared::shortcut(&mut view, &actions[1], true, "v");
                shared::shortcut(&mut view, &actions[2], true, "c");
                ui::list_item("result", &output, &query, None, actions)
            }
            Err(error) => {
                let retry = view.action("Refresh", "refresh", Value::Null);
                ui::empty("List.EmptyView", "Transliteration failed", &error, &[retry])
            }
        }
    };
    let root = shared::search_list(&query, "Type Malayalam in Latin letters", vec![row]);
    Ok(shared::finish(view, state, "Type in Manglish", root))
}

async fn history_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    let mut view = View::default();
    let rows = list(&data["history"]).iter().enumerate().map(|(index, item)| {
        let pair = json!({"input": item["input"], "output": item["output"]});
        let actions = vec![
            view.action("Copy Malayalam", "copy-old", pair.clone()),
            view.action("Copy Both", "both-old", pair),
            view.action("Clear All History", "clear", Value::Null),
        ];
        shared::shortcut(&mut view, &actions[1], true, "c");
        shared::shortcut(&mut view, &actions[2], true, "backspace");
        let time = shared::local_time(item["time"].as_i64().unwrap_or(0), "%Y-%m-%d %H:%M");
        ui::list_item(&format!("item-{index}"), ui::text(item, "output"), ui::text(item, "input"), Some(&time), actions)
    });
    let mut rows: Vec<_> = rows.collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No history yet", "Texts you copy or paste with Type in Manglish appear here.", &[]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search the history"}), rows);
    Ok(shared::finish(view, state, "Manglish History", root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        SEARCH if command == "history" => return Ok(sdk::unchanged()),
        RUN | SEARCH => {
            if op == SEARCH {
                tokio::time::sleep(shared::TYPING_PAUSE).await;
            }
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 4000));
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let (input, output) = (ui::text(&data, "input"), ui::text(&data, "output"));
            if matches!(verb.as_str(), "copy" | "paste" | "both") {
                remember(ctx, input, output).await?;
            }
            match verb.as_str() {
                "copy" | "copy-old" => return ui::copy_text(ctx, output, "Malayalam copied").await,
                "both" | "both-old" => return ui::copy_text(ctx, &format!("{input} = {output}"), "Both copied").await,
                "paste" => return shared::paste(ctx, output).await,
                "clear" => {
                    let message = "All remembered texts are deleted for good.";
                    if !shared::confirm(ctx, "Clear the Manglish history?", message, "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    shared::change(ctx, STORE, |data| {
                        data["history"] = json!([]);
                        Ok(())
                    })
                    .await?;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    if command == "history" {
        return history_view(ctx, state).await;
    }
    typing_view(state).await
}
