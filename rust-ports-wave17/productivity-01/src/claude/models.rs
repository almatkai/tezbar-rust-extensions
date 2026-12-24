//! The user's models: a model of the service with instructions and limits of its own.
//!
//! A model is `{id, name, option, prompt, temperature, max_tokens, pinned, updated}`. The one with
//! the id "default" always exists; without a choice it uses the first model of the service.
use super::api;
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const STORE: &str = "models";
const MAX_MODELS: usize = 100;
const FIRST_PROMPT: &str = "You are a useful assistant";
/// Anthropic's prompt library as a table, kept by the author of the original extension.
const LIBRARY: &str = "https://gist.githubusercontent.com/florisdobber/35f702f0bab6816ac847b182be6f4903/raw/2f6a8296dc5818d76ed594b318e064f9983e0715/prompts.csv";

fn default_model() -> Value {
    json!({"id": "default", "name": "Default", "option": "", "prompt": FIRST_PROMPT, "temperature": "1", "max_tokens": "16000", "pinned": false})
}

/// All models: the default one, pinned ones, then the last changed ones.
pub async fn all(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "Your models could not be read")?;
    let mut models = kit::list(&store["items"]).to_vec();
    if !models.iter().any(|m| m["id"] == "default") {
        models.push(default_model());
    }
    models.sort_by_key(|m| (m["id"] != "default", m["pinned"] != true, std::cmp::Reverse(m["updated"].as_i64())));
    Ok(models)
}

/// The model with this id, or the default one when it was deleted.
pub fn find<'a>(models: &'a [Value], id: &str) -> &'a Value {
    models.iter().find(|m| m["id"] == id).or(models.first()).unwrap_or(&Value::Null)
}

pub async fn screen(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let id = data.as_str().unwrap_or_default();
    match verb {
        "settings" => return kit::settings(ctx).await,
        "new" => return form(ctx, payload, state, default_model(), "").await,
        "edit" => {
            let models = all(ctx).await?;
            return form(ctx, payload, state, find(&models, id).clone(), id).await;
        }
        "save" => {
            let available = api::models(ctx, &key(payload), false).await.0;
            let model = submitted(payload, state, &available)?;
            save(ctx, id, model).await?;
            return Ok(kit::with_notice(list(ctx, state).await?, "Model saved"));
        }
        // The library keeps what is typed in the form.
        "library" => {
            state["draft"] = typed(payload, state);
            state["editing"] = json!(id);
            return library(state).await;
        }
        "use-prompt" | "to-form" => {
            let mut draft = state["draft"].clone();
            if let (Some(map), Some(prompt)) = (draft.as_object_mut(), data["prompt"].as_str()) {
                map.insert("prompt".into(), json!(prompt));
            }
            let editing = ui::text(state, "editing").to_owned();
            return form(ctx, payload, state, draft, &editing).await;
        }
        "pin" => {
            let id = id.to_owned();
            change(ctx, move |items| {
                if let Some(model) = items.iter_mut().find(|m| m["id"] == id.as_str()) {
                    let pinned = model["pinned"] == true;
                    if let Some(map) = model.as_object_mut() {
                        map.insert("pinned".into(), json!(!pinned));
                    }
                }
                Ok(())
            })
            .await?;
        }
        "remove" => {
            let models = all(ctx).await?;
            let name = ui::clean_line(ui::text(find(&models, id), "name"), 200);
            if !kit::confirm(ctx, &format!("Delete the model \"{name}\"?"), "Conversations that used it go on with the default model.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let id = id.to_owned();
            change(ctx, move |items| {
                items.retain(|m| m["id"] != id.as_str());
                Ok(())
            })
            .await?;
            return Ok(kit::with_notice(list(ctx, state).await?, "Model deleted"));
        }
        _ => {}
    }
    list(ctx, state).await
}

fn key(payload: &Value) -> String {
    kit::key(payload, "apiKey", "API key").unwrap_or_default()
}

async fn change<F>(ctx: &ExtensionContext, edit: F) -> Result<(), String>
where
    F: FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static,
{
    sdk::update_store(ctx, STORE, move |store| edit(kit::entries(store, "items")?)).await.map(|_| ())
}

async fn save(ctx: &ExtensionContext, id: &str, mut model: Value) -> Result<(), String> {
    let id = if id.is_empty() { kit::new_id() } else { id.to_owned() };
    model["id"] = json!(id);
    model["updated"] = json!(kit::now());
    change(ctx, move |items| {
        match items.iter().position(|m| m["id"] == id.as_str()) {
            Some(at) => items[at] = model,
            None if items.len() >= MAX_MODELS => return Err(format!("Tezbar keeps at most {MAX_MODELS} models. Delete some first.")),
            None => items.push(model),
        }
        Ok(())
    })
    .await
}

async fn list(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let models = all(ctx).await?;
    let mut view = View::default();
    let mut row = |model: &Value| {
        let id = ui::text(model, "id");
        let mut actions = vec![view.act("Edit Model", "edit", id), view.act("Create Model", "new", Value::Null)];
        if id != "default" {
            actions.push(view.act(if model["pinned"] == true { "Unpin Model" } else { "Pin Model" }, "pin", id));
            actions.push(view.act("Delete Model", "remove", id));
        }
        actions.push(view.act("Open Settings", "settings", Value::Null));
        let option = ui::text(model, "option");
        let option = if option.is_empty() { "The newest model" } else { option };
        let mut item = ui::list_item(id, &ui::clean_line(ui::text(model, "name"), 200), option, None, actions);
        let mut rows = vec![kit::label("List.Item.Detail", "Model", option)];
        if api::takes_temperature(option) {
            rows.push(kit::label("List.Item.Detail", "Temperature", ui::text(model, "temperature")));
        }
        rows.push(kit::label("List.Item.Detail", "Maximum Tokens", ui::text(model, "max_tokens")));
        kit::panel(&mut item, &kit::plain(&kit::clip(ui::text(model, "prompt"), 8000)), rows);
        item
    };
    let (mut pinned, mut others) = (vec![], vec![]);
    for model in &models {
        if model["pinned"] == true { pinned.push(row(model)) } else { others.push(row(model)) }
    }
    let sections = [("Pinned", pinned), ("Models", others)].into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows));
    let props = json!({"navigationTitle": "Models", "searchBarPlaceholder": "Search models", "isShowingDetail": true});
    Ok(kit::show(view, state, "Models", ui::node("List", props, sections.collect())))
}

const FIELDS: [&str; 5] = ["option", "name", "prompt", "temperature", "max_tokens"];

/// The values of the form as they are.
fn typed(payload: &Value, state: &Value) -> Value {
    let value = |name: &str| &payload["formValues"][format!("{name}-{}", kit::size(&state["form"], 0))];
    let mut model = json!({"pinned": value("pinned") == &json!(true) || value("pinned") == "true"});
    for name in FIELDS {
        model[name] = json!(value(name).as_str().unwrap_or_default());
    }
    model
}

fn submitted(payload: &Value, state: &Value, available: &[api::Model]) -> CoreResult {
    let mut model = typed(payload, state);
    let name = ui::clean_line(ui::text(&model, "name"), 200);
    if name.is_empty() {
        return Err("Give the model a name".into());
    }
    let prompt = ui::text(&model, "prompt").trim().to_owned();
    if prompt.len() > kit::MAX_TEXT {
        return Err("The prompt is too long".into());
    }
    let temperature = ui::text(&model, "temperature").trim().replace(',', ".");
    if !temperature.parse::<f64>().is_ok_and(|n| (0.0..=1.0).contains(&n)) {
        return Err("Temperature must be a number from 0 to 1".into());
    }
    let option = ui::text(&model, "option");
    let chosen = if option.is_empty() { available.first() } else { available.iter().find(|m| m.id == option) };
    let most = chosen.map_or(128_000, |m| m.writes);
    let tokens = ui::text(&model, "max_tokens").trim().parse::<u64>().ok().filter(|n| (1..=most).contains(n));
    let tokens = tokens.ok_or_else(|| format!("Maximum tokens must be a whole number from 1 to {}", kit::grouped(most)))?;
    model["name"] = json!(name);
    model["prompt"] = json!(prompt);
    model["temperature"] = json!(temperature);
    model["max_tokens"] = json!(tokens.to_string());
    Ok(model)
}

/// Every form has new field ids, because the app keeps what is typed by id.
async fn form(ctx: &ExtensionContext, payload: &Value, state: &mut Value, model: Value, id: &str) -> CoreResult {
    let key = key(payload);
    let (available, trouble) = if key.is_empty() {
        (vec![], Some("Add your Anthropic API key in the extension settings to see all models.".into()))
    } else {
        api::models(ctx, &key, false).await
    };
    let number = kit::size(&state["form"], 0) + 1;
    state["form"] = json!(number);
    let field = |name: &str| format!("{name}-{number}");
    let title = if id.is_empty() { "Create Model" } else { "Edit Model" };
    let mut view = View::default();
    let actions = vec![view.send("Save Model", "save", id), view.send("Use a Library Prompt", "library", id)];
    let back = view.hook("back", Value::Null);
    let option = ui::text(&model, "option");
    let mut options = vec![(String::new(), "The newest model".to_owned())];
    options.extend(available.iter().map(|m| (m.id.clone(), format!("{} ({}, up to {} tokens)", m.name, m.id, kit::grouped(m.writes)))));
    if !options.iter().any(|(known, _)| known == option) {
        options.push((option.into(), option.into()));
    }
    let name = if id.is_empty() && model["name"] == "Default" { "" } else { ui::text(&model, "name") };
    let mut fields = vec![
        kit::choice(&field("option"), "Model", option, &options),
        kit::input("Form.TextField", &field("name"), "Name", name, "Name your model"),
        kit::input("Form.TextArea", &field("prompt"), "Prompt", ui::text(&model, "prompt"), "How Claude should answer"),
        kit::input("Form.TextField", &field("temperature"), "Temperature", ui::text(&model, "temperature"), "0 to 1"),
        kit::input("Form.TextField", &field("max_tokens"), "Maximum Tokens", ui::text(&model, "max_tokens"), "The longest answer"),
    ];
    if id != "default" {
        let pinned = json!({"id": field("pinned"), "label": "Pin this model", "defaultValue": model["pinned"] == true});
        fields.push(ui::node("Form.Checkbox", pinned, vec![]));
    }
    fields.push(kit::hint("", "Claude 4.7 and later choose their own temperature. Their thinking counts as tokens, so allow a few thousand."));
    if let Some(fault) = trouble {
        fields.push(kit::hint("Models could not be loaded", &fault.text));
    }
    let root = ui::node("Form", json!({"navigationTitle": title, "actionIds": actions, "backActionId": back}), fields);
    Ok(kit::show(view, state, title, root))
}

// ---- The prompt library

async fn library(state: &mut Value) -> CoreResult {
    let reply = Request::get(LIBRARY).send().await.and_then(|r| r.success());
    let prompts = reply.map(|r| prompts(&r.text())).and_then(|p| if p.is_empty() { Err("The prompt library is empty or has changed".into()) } else { Ok(p) });
    let mut view = View::default();
    let back = view.hook("to-form", Value::Null);
    let mut props = json!({"navigationTitle": "Prompt Library", "backActionId": back, "searchBarPlaceholder": "Search prompts"});
    let rows = match prompts {
        Ok(prompts) => {
            props["isShowingDetail"] = json!(true);
            let row = |(i, (name, prompt)): (usize, (String, String))| {
                let choose = view.act("Use This Prompt", "use-prompt", json!({"prompt": prompt}));
                let mut item = ui::list_item(&format!("prompt-{i}"), &name, "", None, vec![choose]);
                kit::panel(&mut item, &kit::plain(&kit::clip(&prompt, 6000)), vec![]);
                item
            };
            prompts.into_iter().enumerate().map(row).collect()
        }
        Err(reason) => {
            let actions = vec![view.act("Try Again", "library-again", Value::Null), view.act("Back to the Form", "to-form", Value::Null)];
            props["actionIds"] = json!(actions);
            vec![ui::empty("List.EmptyView", "The prompt library could not be loaded", &reason, &actions)]
        }
    };
    Ok(kit::show(view, state, "Prompt Library", ui::node("List", props, rows)))
}

/// Loads the library again; the typed form is kept already.
pub async fn library_again(state: &mut Value) -> CoreResult {
    library(state).await
}

/// Name and prompt of every row of the table.
fn prompts(csv: &str) -> Vec<(String, String)> {
    let mut rows = table(csv).into_iter();
    let head = rows.next().unwrap_or_default();
    let column = |wanted: &str| head.iter().position(|name| name.trim().trim_start_matches('\u{feff}').eq_ignore_ascii_case(wanted));
    let (Some(name), Some(prompt)) = (column("name"), column("prompt")) else { return vec![] };
    let found = rows.filter_map(|row| Some((ui::clean_line(row.get(name)?, 200), row.get(prompt)?.trim().to_owned())));
    found.filter(|(name, prompt)| !name.is_empty() && !prompt.is_empty() && prompt.len() <= 20_000).take(100).collect()
}

/// The cells of a CSV text. Quoted cells may hold commas, line breaks and doubled quotes.
fn table(csv: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted) = (vec![], vec![], String::new(), false);
    let mut chars = csv.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_table_is_read() {
        let csv = "\u{feff}id,name,prompt\r\n1,\"A, B\",\"Say \"\"hi\"\"\nand Привет\"\r\n2,,x\n3,C,Do it";
        assert_eq!(prompts(csv), [("A, B".into(), "Say \"hi\"\nand Привет".into()), ("C".into(), "Do it".into())]);
        assert!(prompts("<html>").is_empty() && prompts("").is_empty() && prompts("name,prompt\n\"open").is_empty());
    }

    #[test]
    fn wrong_values_are_explained() {
        let available = [api::Model { id: "m".into(), name: "M".into(), reads: 10, writes: 5000 }];
        let send = |name: &str, temperature: &str, tokens: &str| {
            let values = json!({"option-1": "m", "name-1": name, "prompt-1": " p ", "temperature-1": temperature, "max_tokens-1": tokens, "pinned-1": true});
            submitted(&json!({"formValues": values}), &json!({"form": 1}), &available)
        };
        let good = send(" Имя ", "0,5", "5000").unwrap();
        assert_eq!((&good["name"], &good["temperature"], &good["max_tokens"], &good["pinned"], &good["prompt"]), (&json!("Имя"), &json!("0.5"), &json!("5000"), &json!(true), &json!("p")));
        assert!(send("", "1", "1").unwrap_err().contains("name"));
        for bad in ["", "1.1", "-1", "NaN", "x"] {
            assert!(send("a", bad, "1").unwrap_err().contains("Temperature"), "{bad}");
        }
        for bad in ["", "0", "5001", "1.5", "-1"] {
            assert!(send("a", "1", bad).unwrap_err().contains("from 1 to 5,000"), "{bad}");
        }
    }

    #[test]
    fn a_deleted_model_falls_back_to_the_first() {
        let models = [default_model(), json!({"id": "x"})];
        assert_eq!((&find(&models, "x")["id"], &find(&models, "gone")["id"]), (&json!("x"), &json!("default")));
        assert!(find(&[], "x").is_null());
    }
}
