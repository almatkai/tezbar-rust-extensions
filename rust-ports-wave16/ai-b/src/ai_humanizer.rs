//! Rewrites text with the Rephrasy service so that it reads like a person wrote it.
use crate::{
    kit,
    task::{self, Fault, Page, Run},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "https://v1-humanizer.rephrasy.ai/api";
const MODELS: [(&str, &str); 2] = [("undetectable", "Undetectable"), ("SEO Model", "SEO")];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, _)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Create an API key in your account on rephrasy.ai and paste it into the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "apiKey", "Rephrasy API key", hint) {
        return Ok(screen);
    }
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    match verb.as_str() {
        "edit" => task::forget(payload),
        "submit" => {
            let text = task::typed(payload, "originalText", "Paste the text to humanize first")?;
            let model = MODELS.iter().find(|(value, _)| *value == kit::field(payload, "model")).unwrap_or(&MODELS[0]).0;
            state["text"] = json!(text);
            state["model"] = json!(model);
            send(ctx, payload, state)?;
        }
        "again" => send(ctx, payload, state)?,
        _ => {}
    }
    let Some(run) = task::run(payload) else { return form(state) };
    let model = MODELS.iter().find(|(value, _)| state["model"] == *value).map_or("", |(_, title)| title);
    let shape = Page {
        title: "Humanized Text",
        waiting: "Rephrasy is rewriting your text…",
        failed: "The text could not be humanized",
        copy: "Copy Humanized Text",
        paste: "Paste Humanized Text",
        edit: "Edit Original Text",
        plain: true,
        rows: vec![kit::label("Detail", "Model", model)],
        ..Page::default()
    };
    Ok(task::page(state, &run, shape))
}

fn form(state: &mut Value) -> CoreResult {
    let items = MODELS.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
    let chosen = state["model"].as_str().unwrap_or(MODELS[0].0);
    let model = ui::node("Form.Dropdown", json!({"id": "model", "title": "Model", "defaultValue": chosen}), items);
    let field = json!({"id": "originalText", "title": "Original Text", "placeholder": "Paste the text to rewrite"});
    task::ask_form(state, "AI Humanizer", "Humanize", field, vec![model])
}

fn send(ctx: &ExtensionContext, payload: &Value, state: &Value) -> Result<(), String> {
    let key = kit::key(payload, "apiKey", "Rephrasy API key")?;
    let body = json!({"text": state["text"], "model": state["model"]});
    task::start(ctx, payload, move |_, run| humanize(run, key, body)).map(|_| ())
}

async fn humanize(run: Arc<Run>, key: String, body: Value) -> Result<(), Fault> {
    let reply = Request::post(SERVICE, body).bearer(&key).timeout(120).send().await?;
    if reply.status == 401 {
        return Err(Fault::key("Rephrasy rejected the API key. Check it in the extension settings."));
    }
    let answer = kit::read(reply, &key)?;
    let text = ui::text(&answer, "output").trim();
    if text.is_empty() {
        let said = kit::said(&answer, &key);
        return Err(if said.is_empty() { "Rephrasy returned no text. Try again.".into() } else { format!("Rephrasy says: {said}").into() });
    }
    run.append(text)
}