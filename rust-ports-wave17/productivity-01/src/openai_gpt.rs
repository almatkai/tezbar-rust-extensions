//! OpenAI GPT: a form with a prompt and the settings of the model. The answer can be continued:
//! it goes back into the form behind the prompt.
use crate::{
    compat::{self, Service},
    kit::{self, Panel},
    task::{self, Fault, Page, Phase, Run},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const OPENAI: &str = "https://api.openai.com/v1";
const EXAMPLES_PAGE: &str = "https://platform.openai.com/examples";
const TITLE: &str = "Query OpenAI GPT";
const MOST_TOKENS: u64 = 128_000;

/// Every model of the original extension was switched off in 2026. These are what OpenAI offers in
/// December 2026; the last four end on 14 January 2027, but are the last ones with a temperature.
/// Source: https://developers.openai.com/api/docs/deprecations
const MODELS: [(&str, &str); 8] = [
    ("gpt-6-luna", "GPT-6 Luna"),
    ("gpt-6.1-terra", "GPT-6.1 Terra"),
    ("gpt-6.2-sol", "GPT-6.2 Sol"),
    ("gpt-6.3-astra", "GPT-6.3 Astra"),
    ("gpt-4.1", "GPT-4.1 (until January 2027)"),
    ("gpt-4.1-mini", "GPT-4.1 mini (until January 2027)"),
    ("gpt-4o", "GPT-4o (until January 2027)"),
    ("gpt-4o-mini", "GPT-4o mini (until January 2027)"),
];

/// Title, prompt, temperature and most tokens.
const EXAMPLES: [(&str, &str, &str, &str); 8] = [
    ("Fix Grammar", "Correct the grammar and spelling. Keep the meaning.\n\nThem was going at the shop when rain have started.", "0", "100"),
    ("Explain to a Child", "Explain this so that an eight-year-old understands it:\n\nPlants turn light, water and carbon dioxide into sugar and oxygen.", "0.7", "200"),
    ("Write a Shell Command", "Write one shell command for this task, and nothing else.\n\nTask: list the five largest files in this folder\nCommand:", "0", "100"),
    ("Answer a Question", "Answer in one sentence. Say \"I don't know\" when you are not sure.\n\nQ: How many moons does Mars have?\nA:", "0", "100"),
    ("Translate", "Translate into French, Spanish and Japanese:\n\nWhere can I leave my bicycle?", "0.3", "150"),
    ("Turn Text into a Table", "Make a table with the columns Name, City and Age.\n\nMira is 31 and lives in Oslo. Tom, 45, is from Quito.", "0", "150"),
    ("Sort into Groups", "Give each item one group: food, tool or animal.\n\nhammer, otter, bread, saw, plum", "0", "100"),
    ("Chat", "You are a friendly helper who gives short answers.\n\nHuman: Hello! What can you help me with today?\nAI:", "0.9", "150"),
];

/// Form field, title, first value and the range of its number.
const NUMBERS: [(&str, &str, &str, f64, f64); 5] = [
    ("temperature", "Temperature", "0.7", 0.0, 1.0),
    ("maxTokens", "Maximum Tokens", "256", 1.0, MOST_TOKENS as f64),
    ("topP", "Top P", "1", 0.0, 1.0),
    ("frequencyPenalty", "Frequency Penalty", "0", -2.0, 2.0),
    ("presencePenalty", "Presence Penalty", "0", -2.0, 2.0),
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Create a key at platform.openai.com/api-keys and paste it into the settings of this command.";
    if let Some(screen) = kit::missing(payload, state, "openAiApiKey", "OpenAI API key", hint) {
        return Ok(screen);
    }
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    match verb.as_str() {
        "start" => {
            state["values"] = first_values();
            return Ok(form(state));
        }
        "submit" => {
            let values = submitted(payload, state);
            let request = Request::of(&values, payload)?;
            state["values"] = values;
            send(ctx, payload, request)?;
        }
        "again" => send(ctx, payload, Request::of(&state["values"], payload)?)?,
        "example" => {
            if let Some((_, prompt, temperature, tokens)) = data.as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| EXAMPLES.get(i)) {
                let mut values = first_values();
                values["prompt"] = json!(prompt);
                values["temperature"] = json!(temperature);
                values["maxTokens"] = json!(tokens);
                state["values"] = values;
            }
            return Ok(form(state));
        }
        "examples-page" => return ui::open_url(ctx, EXAMPLES_PAGE).await,
        "edit" => {
            let answer = task::run(payload).map(|r| r.snapshot()).filter(|s| s.phase != Phase::Working).map(|s| s.text).unwrap_or_default();
            task::forget(payload);
            if !answer.trim().is_empty() {
                let prompt = ui::text(&state["values"], "prompt").trim_end().to_owned();
                if let Some(values) = state["values"].as_object_mut() {
                    values.insert("prompt".into(), json!(format!("{prompt}\n\n{}\n\n", answer.trim())));
                }
            }
            return Ok(form(state));
        }
        _ => {}
    }
    let Some(run) = task::run(payload) else { return Ok(form(state)) };
    let page = Page {
        title: TITLE,
        waiting: "Waiting for the model…",
        failed: "OpenAI did not answer",
        copy: "Copy Answer",
        edit: "Continue in the Prompt",
        rows: facts(&run),
        ..Page::default()
    };
    Ok(task::page(state, &run, page))
}

fn facts(run: &Run) -> Vec<Value> {
    let extra = run.snapshot().extra;
    let mut rows = vec![kit::label("Detail", "Model", ui::text(&extra, "model"))];
    let counts = [("Prompt Tokens", "prompt_tokens"), ("Answer Tokens", "completion_tokens"), ("Total Tokens", "total_tokens")];
    for (title, name) in counts {
        if let Some(count) = extra["usage"][name].as_u64() {
            rows.push(kit::label("Detail", title, &kit::grouped(count)));
        }
    }
    rows
}

// ---- The form

fn first_values() -> Value {
    let mut values = json!({"prompt": "", "model": MODELS[0].0, "other": ""});
    for (id, _, first, ..) in NUMBERS {
        values[id] = json!(first);
    }
    values
}

/// The app keeps what is typed by the id of a field, so a form with new values has new ids.
fn field_id(state: &Value, name: &str) -> String {
    format!("{name}-{}", kit::size(&state["form"], 0))
}

fn submitted(payload: &Value, state: &Value) -> Value {
    let mut values = first_values();
    for name in ["prompt", "model", "other"].into_iter().chain(NUMBERS.iter().map(|n| n.0)) {
        if let Some(text) = payload["formValues"][field_id(state, name)].as_str() {
            values[name] = json!(text);
        }
    }
    values
}

fn form(state: &mut Value) -> Value {
    state["form"] = json!(kit::size(&state["form"], 0) + 1);
    let mut view = View::default();
    let mut actions = vec![view.send("Send Prompt", "submit", Value::Null)];
    for (i, (title, ..)) in EXAMPLES.iter().enumerate() {
        actions.push(view.act(&format!("Example: {title}"), "example", i));
    }
    actions.push(view.act("Open More Examples", "examples-page", Value::Null));
    actions.push(view.act("Change API Key", "settings", Value::Null));
    let value = |name: &str| ui::text(&state["values"], name);
    let models: Vec<(String, String)> = MODELS.iter().map(|(id, title)| ((*id).into(), (*title).into())).collect();
    let mut fields = vec![
        kit::input("Form.TextArea", &field_id(state, "prompt"), "Prompt", value("prompt"), "Write your prompt, or choose an example"),
        kit::choice(&field_id(state, "model"), "Model", value("model"), &models),
        kit::input("Form.TextField", &field_id(state, "other"), "Other Model ID", value("other"), "Optional: used instead of the model above"),
    ];
    for (id, title, first, low, high) in NUMBERS {
        fields.push(kit::input("Form.TextField", &field_id(state, id), title, value(id), &format!("{low} to {high}, for example {first}")));
    }
    fields.push(kit::hint("", "GPT-5 and later models ignore temperature, top P and the penalties."));
    let root = ui::node("Form", json!({"navigationTitle": TITLE, "actionIds": actions}), fields);
    kit::show(view, state, TITLE, root)
}

// ---- The request

struct Request {
    key: String,
    base: String,
    model: String,
    body: Value,
}

/// Models that think first. They accept no temperature.
fn reasons(model: &str) -> bool {
    let name = model.rsplit('/').next().unwrap_or(model);
    ["gpt-5", "gpt-6", "o1", "o3", "o4"].iter().any(|start| name.starts_with(start))
}

impl Request {
    fn of(values: &Value, payload: &Value) -> Result<Self, String> {
        let prompt = ui::text(values, "prompt");
        if prompt.trim().is_empty() {
            return Err("Write a prompt first".into());
        }
        if prompt.len() > kit::MAX_TEXT {
            return Err("This prompt is too long. Shorten it and try again.".into());
        }
        let other = ui::text(values, "other").trim();
        let model = if other.is_empty() { ui::text(values, "model") } else { other };
        let mut numbers = [0.0; NUMBERS.len()];
        for (slot, (id, title, _, low, high)) in numbers.iter_mut().zip(NUMBERS) {
            let typed = ui::text(values, id).trim().replace(',', ".");
            let number = typed.parse::<f64>().ok().filter(|n| (low..=high).contains(n));
            *slot = number.filter(|n| id != "maxTokens" || n.fract() == 0.0).ok_or_else(|| {
                let kind = if id == "maxTokens" { "a whole number" } else { "a number" };
                format!("{title} must be {kind} from {low} to {high}")
            })?;
        }
        let [temperature, tokens, top_p, frequency, presence] = numbers;
        let base = kit::preference(payload, "openAiBasePath");
        let base = if base.is_empty() { OPENAI.to_owned() } else { base };
        let own = base.trim_end_matches('/') == OPENAI;
        let mut body = json!({"model": model, "messages": [{"role": "user", "content": prompt}], "stream": true});
        // The numbers were checked above, so this one is a whole number that fits.
        body[if own { "max_completion_tokens" } else { "max_tokens" }] = json!(tokens as u64);
        if own {
            body["stream_options"] = json!({"include_usage": true});
        }
        if !reasons(model) {
            body["temperature"] = json!(temperature);
            body["top_p"] = json!(top_p);
            body["frequency_penalty"] = json!(frequency);
            body["presence_penalty"] = json!(presence);
        } else if own {
            // Thinking counts as answer tokens, and the form allows only a few by default.
            body["reasoning_effort"] = json!(if model == "gpt-6-luna" { "none" } else { "low" });
        }
        Ok(Self { key: kit::key(payload, "openAiApiKey", "OpenAI API key")?, model: model.to_owned(), base, body })
    }
}

fn send(ctx: &ExtensionContext, payload: &Value, request: Request) -> Result<(), String> {
    task::start(ctx, payload, move |ctx, run| answer(ctx, run, request)).map(|_| ())
}

async fn answer(ctx: ExtensionContext, run: Arc<Run>, request: Request) -> Result<(), Fault> {
    run.add("model", ui::clean_line(&request.model, 200));
    let service = Service { name: "OpenAI", base: &request.base, key: &request.key };
    let told = compat::ask(&ctx, &service, &request.body, |text| run.append(text)).await?;
    if !told.model.is_empty() {
        run.add("model", told.model.as_str());
    }
    run.add("usage", told.usage.clone());
    run.add("note", if told.cut { "The answer reached Maximum Tokens, so it may be cut off. Continue in the prompt, or allow more." } else { told.note() });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(changes: &[(&str, &str)], base: &str) -> Result<Request, String> {
        let mut values = first_values();
        values["prompt"] = json!("Привет");
        for (name, value) in changes {
            values[*name] = json!(value);
        }
        Request::of(&values, &json!({"preferences": {"openAiApiKey": "k-1", "openAiBasePath": base}}))
    }

    #[test]
    fn requests_fit_the_model() {
        let new = request(&[], "").unwrap().body;
        assert_eq!((&new["model"], &new["max_completion_tokens"], &new["reasoning_effort"]), (&json!("gpt-6-luna"), &json!(256), &json!("none")));
        assert!(new["temperature"].is_null() && new["top_p"].is_null());
        let old = request(&[("model", "gpt-4.1"), ("temperature", "0,3"), ("presencePenalty", "-2")], "").unwrap().body;
        assert_eq!((&old["temperature"], &old["presence_penalty"], &old["reasoning_effort"]), (&json!(0.3), &json!(-2.0), &Value::Null));
        let own = request(&[("other", " local/llama ")], "http://localhost:1234/v1").unwrap();
        assert_eq!((own.base.as_str(), &own.body["model"], &own.body["max_tokens"]), ("http://localhost:1234/v1", &json!("local/llama"), &json!(256)));
        assert!(own.body["stream_options"].is_null());
    }

    #[test]
    fn wrong_values_are_explained_before_anything_is_sent() {
        for (name, value, words) in [
            ("prompt", " ", "Write a prompt"),
            ("temperature", "1.5", "Temperature must be a number from 0 to 1"),
            ("temperature", "NaN", "Temperature"),
            ("maxTokens", "12.5", "whole number"),
            ("maxTokens", "0", "Maximum Tokens"),
            ("maxTokens", "1e99", "Maximum Tokens"),
            ("frequencyPenalty", "-3", "Frequency Penalty"),
            ("topP", "", "Top P"),
        ] {
            let error = request(&[(name, value)], "").err().unwrap_or_default();
            assert!(error.contains(words), "{name}={value}: {error}");
        }
    }

    #[test]
    fn examples_are_valid_requests() {
        for (title, prompt, temperature, tokens) in EXAMPLES {
            assert!(request(&[("prompt", prompt), ("temperature", temperature), ("maxTokens", tokens)], "").is_ok(), "{title}");
        }
    }
}
