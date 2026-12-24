//! Obscurify.ai: the models of the service with their context windows and prices.
use crate::shared::{self, ACT, RUN};
use chrono::{Local, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const API: &str = "https://obscurify.ai/v1";
const PRICES: &str = "https://obscurify.ai/model_cards";
const ACCOUNT: &str = "https://obscurify.ai/account";
const STORE: &str = "models";
const TITLE: &str = "Show Models";
/// The service lists about 300; this only bounds a broken answer.
const MOST: usize = 1000;

/// "DeepSeek: DeepSeek V4" is shown without the maker, which the id already names.
fn name(model: &Value) -> String {
    let name = ui::clean_line(ui::text(model, "name"), 200);
    let short = name.split_once(": ").filter(|(maker, _)| !maker.is_empty()).map(|(_, rest)| rest.trim());
    match short.unwrap_or(&name) {
        "" => ui::clean_line(ui::text(model, "id"), 200),
        name => name.to_owned(),
    }
}

/// A price per token as dollars per million tokens.
fn dollars(per_token: f64) -> String {
    let price = per_token * 1e6;
    if price < 1.0 { format!("${price:.3}") } else { format!("${price:.2}") }
}

fn price(model: &Value) -> Option<String> {
    let of = |key: &str| model["pricing"][key].as_f64().filter(|p| p.is_finite() && *p >= 0.0);
    let (input, output) = (of("prompt")?, of("completion")?);
    Some(format!("{} in, {} out", dollars(input), dollars(output)))
}

fn context(model: &Value) -> Option<String> {
    let tokens = model["context_length"].as_f64().filter(|n| *n >= 1.0)?;
    Some(if tokens < 1000.0 { format!("{tokens:.0} tokens") } else { format!("{:.0}K tokens", tokens / 1000.0) })
}

/// The chat models of an answer, reduced to what is shown.
fn models(answer: &Value) -> Result<Vec<Value>, String> {
    let list = answer["data"].as_array().ok_or("Obscurify.ai answered in an unknown form")?;
    let models: Vec<Value> = list
        .iter()
        // Decision models only answer yes or no questions and cannot chat.
        .filter(|model| model["decisions"] != true && !ui::text(model, "id").trim().is_empty())
        .take(MOST)
        .map(|model| {
            json!({
                "id": ui::clean_line(ui::text(model, "id"), 200),
                "name": name(model),
                "tools": model["tools"] == true,
                "context": context(model),
                "price": price(model),
            })
        })
        .collect();
    if models.is_empty() {
        return Err("Obscurify.ai lists no chat models at the moment".into());
    }
    Ok(models)
}

/// Loads the list and keeps a copy for times without a connection.
async fn load(ctx: &ExtensionContext, key: &str) -> Result<Vec<Value>, String> {
    let answer = web::Request::get(format!("{API}/models")).bearer(key).timeout(15).json().await?;
    let models = models(&answer)?;
    let copy = json!({"models": models, "at": Utc::now().timestamp()});
    let _ = sdk::update_store(ctx, STORE, move |store| {
        *store = copy;
        Ok(())
    })
    .await;
    Ok(models)
}

fn row(view: &mut View, model: &Value, common: &[String]) -> Value {
    let id = ui::text(model, "id");
    let mut actions = vec![view.action("Copy Model ID", "copy", id)];
    actions.extend_from_slice(common);
    let mut row = ui::list_item(id, ui::text(model, "name"), id, None, actions);
    let tools = (model["tools"] == true).then_some("Tools");
    let notes = [tools, model["context"].as_str(), model["price"].as_str()];
    row["props"]["accessories"] = notes.into_iter().flatten().map(|text| json!({"text": text})).collect();
    row
}

fn setup(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.action("Open Settings", "settings", Value::Null), view.action("Get an API Key", "open", ACCOUNT)];
    let text = "# Set your API key\n\nCopy the key that starts with `sk-obs1_` from your Obscurify.ai account and paste it into **API Key** in the extension settings.";
    view.finish(state, TITLE, ui::node("Detail", json!({"markdown": text, "actionIds": actions}), vec![]))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let key = shared::preference(payload, "apiKey");
    if key.is_empty() {
        return setup(state);
    }
    let (models, problem, at) = match load(ctx, key).await {
        Ok(models) => (models, None, None),
        Err(problem) => {
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            let models = saved["models"].as_array().cloned().unwrap_or_default();
            (models, Some(problem), saved["at"].as_i64())
        }
    };
    let mut view = View::default();
    let refresh = view.action("Refresh Models", "refresh", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    if models.is_empty() {
        let problem = problem.unwrap_or_default();
        let empty = ui::empty("List.EmptyView", "Could not load the models", &problem, &[refresh, settings]);
        return view.finish(state, TITLE, ui::node("List", json!({}), vec![empty]));
    }
    let common = [
        refresh,
        view.action("Open Model Prices", "open", PRICES),
        view.action("Copy API Address", "copy", API),
        settings,
    ];
    let rows = models.iter().map(|model| row(&mut view, model, &common)).collect();
    let title = match at.and_then(|at| Local.timestamp_opt(at, 0).single()) {
        Some(at) if problem.is_some() => format!("{} models, saved {}", models.len(), at.format("%b %-d, %H:%M")),
        _ => format!("{} models, prices per million tokens", models.len()),
    };
    let props = json!({"searchBarPlaceholder": "Search models by name or ID"});
    let reply = view.finish(state, TITLE, ui::node("List", props, vec![ui::section(&title, rows)]));
    match problem {
        Some(problem) => shared::with_notice(reply, &format!("Showing the saved list. {problem}"), false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "refresh-models" {
        if op != RUN {
            return Ok(sdk::unchanged());
        }
        let key = shared::preference(payload, "apiKey");
        if key.is_empty() {
            return Err("Set your Obscurify.ai API Key in the extension settings first".into());
        }
        let models = load(ctx, key).await?;
        return Ok(sdk::no_view(&format!("Obscurify.ai: {} models available", models.len())));
    }
    match op {
        RUN => Ok(show(ctx, payload, state).await),
        ACT => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
            Some((verb, data)) if verb == "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
            Some((verb, _)) if verb == "settings" => shared::open_settings(ctx).await,
            _ => Ok(show(ctx, payload, state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_reduced_to_what_is_shown() {
        let list = models(&json!({"data": [
            {"id": "a/b", "name": "Maker: Model B", "context_length": 1048576, "tools": true, "pricing": {"prompt": 1.2e-7, "completion": 2.5e-6}},
            {"id": "yes/no", "decisions": true},
            {"id": "c", "name": null, "context_length": null, "pricing": {"prompt": 0}},
            {"id": " "}, {}, 7
        ]}))
        .unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], json!({"id": "a/b", "name": "Model B", "tools": true, "context": "1049K tokens", "price": "$0.120 in, $2.50 out"}));
        assert_eq!(list[1], json!({"id": "c", "name": "c", "tools": false, "context": null, "price": null}));
    }

    #[test]
    fn a_changed_answer_is_an_error() {
        for bad in [json!([]), json!({"data": "x"}), json!({"data": []})] {
            assert!(models(&bad).is_err());
        }
    }
}
