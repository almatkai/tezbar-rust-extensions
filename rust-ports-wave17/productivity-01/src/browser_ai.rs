//! Browser AI Companion: takes the page in front of the browser and asks a model about it.
//!
//! Tezbar reads the address of the current tab and loads the page itself. When the address cannot be
//! read, or for another page, there is a form to type it.
mod page;

use crate::{
    compat::{self, Service},
    kit::{self, Panel},
    tab,
    task::{self, Fault, Page, Phase, Run},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const DEFAULT_MODEL: &str = "meta-llama/llama-3-8b-instruct:free";
/// OpenRouter no longer has the default model of the original extension (checked in December 2026).
/// This free one takes its place.
const FREE_MODEL: &str = "google/gemma-4-31b-it:free";
const NO_PROMPT: &str = "Write a custom prompt here.";
const TEMPERATURES: [&str; 4] = ["0.2", "0.6", "1.0", "1.5"];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "content" {
        return if op == "extension:run-command" { copy_page(ctx).await } else { Ok(sdk::unchanged()) };
    }
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Use a key of OpenRouter, Groq or Perplexity. Tezbar recognises the service by the start of the key.";
    if let Some(screen) = kit::missing(payload, state, "apikey", "API key", hint) {
        return Ok(screen);
    }
    // Drawing a form again could disturb what is typed.
    if state["writing"] == true && matches!(verb.as_str(), "draw" | "search" | "more") {
        return Ok(sdk::unchanged());
    }
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    let typed = |name: &str| kit::field(payload, &format!("{name}-{}", kit::size(&state["form"], 0))).trim().to_owned();
    match verb.as_str() {
        "start" => {
            if instructions(command, payload).is_none() {
                let mut view = View::default();
                let actions = vec![view.act("Open Settings", "settings", Value::Null), view.act("Try Again", "start", Value::Null)];
                return Ok(kit::message(view, state, "Write your prompt first", "Enter what the model should do with a page in the settings of this command.", actions));
            }
            match tab::current().await {
                Ok(url) => state["url"] = json!(url),
                Err(reason) => return Ok(address_form(state, &reason)),
            }
            send(ctx, command, payload, state)?;
        }
        "again" => send(ctx, command, payload, state)?,
        "address" => return Ok(address_form(state, "")),
        "address-send" => {
            let url = page::address(&typed("address"))?;
            if command == "youtube" {
                page::video_id(&url)?;
            }
            task::forget(payload);
            state["url"] = json!(url);
            send(ctx, command, payload, state)?;
        }
        "model" => return Ok(model_form(command, payload, state)),
        "model-send" => {
            let model = typed("model");
            if model.is_empty() {
                return Err("Enter the ID of a model".into());
            }
            state["model"] = json!(model);
            send(ctx, command, payload, state)?;
        }
        "heat" => {
            state["temperature"] = data;
            send(ctx, command, payload, state)?;
        }
        "copy-page" => {
            let page = task::run(payload).map(|r| r.snapshot().extra["page"].clone()).unwrap_or_default();
            return ui::copy_text(ctx, ui::text(&page, "text"), "Page content copied").await;
        }
        _ => {}
    }
    state["writing"] = json!(false);
    Ok(match task::run(payload) {
        Some(run) => screen(command, payload, state, &run),
        None => address_form(state, ""),
    })
}

async fn copy_page(ctx: &ExtensionContext) -> CoreResult {
    let url = tab::current().await?;
    let page = page::load(&url, false).await.map_err(|fault| fault.text)?;
    ui::checked(sdk::copy(ctx, &page.text).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(if page.cut { "Copied the first part of a very long page" } else { "Page content copied" }))
}

// ---- What is asked

/// The prompt of a command, or `None` when the user still has to write it.
fn instructions(command: &str, payload: &Value) -> Option<String> {
    let text = match command {
        "ask" => ui::text(&payload["argumentValues"], "query").trim().to_owned(),
        _ => kit::preference(payload, &format!("prompt_{command}")),
    };
    (!text.is_empty() && text != NO_PROMPT).then_some(text)
}

/// Name and address of the service that issued this key.
fn service(key: &str) -> (&'static str, &'static str) {
    if key.starts_with("gsk_") {
        ("Groq", "https://api.groq.com/openai/v1")
    } else if key.starts_with("pplx-") {
        ("Perplexity", "https://api.perplexity.ai")
    } else {
        ("OpenRouter", "https://openrouter.ai/api/v1")
    }
}

fn model(command: &str, payload: &Value, state: &Value) -> String {
    let own = ui::text(state, "model").to_owned();
    let choices = [own, kit::preference(payload, &format!("model_{command}")), kit::preference(payload, "model")];
    let chosen = choices.into_iter().find(|m| !m.is_empty() && m != "global").unwrap_or_else(|| DEFAULT_MODEL.into());
    let openrouter = service(&kit::preference(payload, "apikey")).0 == "OpenRouter";
    if openrouter && chosen == DEFAULT_MODEL { FREE_MODEL.into() } else { chosen }
}

fn temperature<'a>(command: &str, state: &'a Value) -> &'a str {
    match ui::text(state, "temperature") {
        "" if command == "custom" => "1.0",
        "" => "0.5",
        chosen => chosen,
    }
}

struct Question {
    command: String,
    url: String,
    /// The page, when it was loaded before.
    page: Option<Value>,
    key: String,
    prompt: String,
    model: String,
    temperature: f64,
    stream: bool,
}

fn send(ctx: &ExtensionContext, command: &str, payload: &Value, state: &Value) -> Result<(), String> {
    let known = task::run(payload).map(|r| r.snapshot().extra["page"].clone()).filter(Value::is_object);
    let question = Question {
        command: command.to_owned(),
        url: ui::text(state, "url").to_owned(),
        page: known,
        key: kit::key(payload, "apikey", "API key")?,
        prompt: instructions(command, payload).ok_or("Enter a question")?,
        model: model(command, payload, state),
        temperature: temperature(command, state).parse().unwrap_or(0.5),
        stream: payload["preferences"]["enableStreaming"] != false,
    };
    task::start(ctx, payload, move |ctx, run| answer(ctx, run, question)).map(|_| ())
}

async fn answer(ctx: ExtensionContext, run: Arc<Run>, question: Question) -> Result<(), Fault> {
    let page = match question.page {
        Some(page) => page,
        None => {
            let page = if question.command == "youtube" { page::transcript(&question.url).await? } else { page::load(&question.url, question.command == "inspect").await? };
            json!({"title": page.title, "text": kit::clip(&page.text, kit::MAX_TEXT), "cut": page.cut || page.text.len() > kit::MAX_TEXT})
        }
    };
    let mut body = json!({
        "model": question.model,
        "temperature": question.temperature,
        "stream": question.stream,
        "messages": [{"role": "system", "content": question.prompt}, {"role": "user", "content": page["text"]}],
    });
    let cut = page["cut"] == true;
    run.add("page", page);
    let _ = ctx.invalidate();
    let (name, base) = service(&question.key);
    if question.stream && name != "Perplexity" {
        body["stream_options"] = json!({"include_usage": true});
    }
    let told = compat::ask(&ctx, &Service { name, base, key: &question.key }, &body, |text| run.append(text)).await?;
    run.add("usage", told.usage.clone());
    let cut = if cut { "The page is very long, so the model read only its first part." } else { "" };
    run.add("note", [told.note(), cut].join(" ").trim());
    Ok(())
}

// ---- Screens

fn title(command: &str) -> &'static str {
    match command {
        "ask" => "Ask Website",
        "inspect" => "Inspect Website",
        "youtube" => "Summarize YouTube Video",
        _ => "Custom Action",
    }
}

fn screen(command: &str, payload: &Value, state: &mut Value, run: &Run) -> Value {
    let now = run.snapshot();
    let loaded = now.extra["page"].is_object();
    let heat = temperature(command, state).to_owned();
    let mut rows = vec![];
    if loaded {
        rows.push(kit::label("Detail", "Page", ui::text(&now.extra["page"], "title")));
    }
    rows.push(kit::label("Detail", "Address", &ui::clean_line(ui::text(state, "url"), 300)));
    rows.push(kit::label("Detail", "Model", &ui::clean_line(&model(command, payload, state), 200)));
    rows.push(kit::label("Detail", "Temperature", &heat));
    for (title, name) in [("Prompt Tokens", "prompt_tokens"), ("Answer Tokens", "completion_tokens"), ("Total Tokens", "total_tokens")] {
        if let Some(count) = now.extra["usage"][name].as_u64() {
            rows.push(kit::label("Detail", title, &kit::grouped(count)));
        }
    }
    let shape = Page {
        title: title(command),
        waiting: if loaded { "Waiting for the model…" } else { "Loading the page…" },
        failed: if loaded { "The model did not answer" } else { "The page could not be read" },
        copy: "Copy Answer",
        paste: "Paste Answer",
        rows,
        other: Some(if loaded { ("Use Another Model", "model") } else { ("Enter Another Address", "address") }),
        more: vec![("Copy Page Content", "copy-page"), ("Use Another Model", "model"), ("Enter Another Address", "address")],
        ..Page::default()
    };
    let mut reply = task::page(state, run, shape);
    if now.phase == Phase::Done {
        add_temperatures(&mut reply, state, &heat);
    }
    reply
}

/// "Try Again" with another temperature.
fn add_temperatures(reply: &mut Value, state: &mut Value, now: &str) {
    let mut view = View::default();
    let ids: Vec<String> = TEMPERATURES.iter().filter(|t| **t != now).map(|t| view.act(&format!("Try Again with Temperature {t}"), "heat", *t)).collect();
    if let Some(actions) = reply["actions"].as_array_mut() {
        actions.extend(view.actions);
    }
    if let Some(shown) = reply["root"]["props"]["actionIds"].as_array_mut() {
        shown.extend(ids.into_iter().map(Value::String));
    }
    if let Some(routes) = state["actions"].as_object_mut() {
        routes.extend(view.routes);
    }
}

/// The app keeps what is typed by the id of a field, so every form has new ids.
fn next_form(state: &mut Value) -> usize {
    let number = kit::size(&state["form"], 0) + 1;
    state["form"] = json!(number);
    state["writing"] = json!(true);
    number
}

fn address_form(state: &mut Value, reason: &str) -> Value {
    let number = next_form(state);
    let mut view = View::default();
    let actions = vec![view.send("Continue", "address-send", Value::Null), view.act("Use the Current Tab", "start", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    let mut fields = vec![kit::input("Form.TextField", &format!("address-{number}"), "Page Address", ui::text(state, "url"), "https://example.com")];
    if !reason.is_empty() {
        fields.push(kit::hint("Current tab", reason));
    }
    let root = ui::node("Form", json!({"navigationTitle": "Choose a Page", "actionIds": actions}), fields);
    kit::show(view, state, "Choose a Page", root)
}

fn model_form(command: &str, payload: &Value, state: &mut Value) -> Value {
    let number = next_form(state);
    let mut view = View::default();
    let actions = vec![view.send("Ask This Model", "model-send", Value::Null)];
    let back = view.hook("back", Value::Null);
    let fields = vec![
        kit::input("Form.TextField", &format!("model-{number}"), "Model ID", &model(command, payload, state), "For example a model of OpenRouter"),
        kit::hint("", "This choice counts until you close the command. The extension settings hold your usual model."),
    ];
    let root = ui::node("Form", json!({"navigationTitle": "Use Another Model", "actionIds": actions, "backActionId": back}), fields);
    kit::show(view, state, "Use Another Model", root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_decides_the_service() {
        for (key, name) in [("gsk_1", "Groq"), ("pplx-1", "Perplexity"), ("sk-or-v1-1", "OpenRouter"), ("", "OpenRouter")] {
            assert_eq!(service(key).0, name);
        }
    }

    #[test]
    fn the_nearest_choice_of_a_model_counts() {
        let of = |key: &str, own: &str, command: &str, global: &str| {
            let payload = json!({"preferences": {"apikey": key, "model_ask": command, "model": global}});
            model("ask", &payload, &json!({"model": own}))
        };
        assert_eq!(of("gsk_1", "a", "b", "c"), "a");
        assert_eq!(of("gsk_1", "", "b", "c"), "b");
        assert_eq!(of("gsk_1", "", "global", "c"), "c");
        assert_eq!(of("gsk_1", "", "", DEFAULT_MODEL), DEFAULT_MODEL);
        assert_eq!(of("sk-or-1", "", "global", DEFAULT_MODEL), FREE_MODEL);
    }

    #[test]
    fn the_sample_prompt_is_no_prompt() {
        let of = |text: &str| instructions("custom", &json!({"preferences": {"prompt_custom": text}}));
        assert_eq!((of(NO_PROMPT), of(" "), of(" Переведи ")), (None, None, Some("Переведи".into())));
        assert_eq!((temperature("custom", &json!({})), temperature("ask", &json!({})), temperature("ask", &json!({"temperature": "0.2"}))), ("1.0", "0.5", "0.2"));
    }
}
