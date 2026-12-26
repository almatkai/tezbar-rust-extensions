//! Sends the selected text to a model on OpenRouter: the answer is shown, or replaces the selection.
use crate::{
    kit::{self, Panel},
    task::{self, Fault, Page, Run},
};
use reqwest::header::HeaderValue;
use serde_json::{json, Value};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const COMPLETIONS: &str = "https://openrouter.ai/api/v1/chat/completions";
const GENERATION: &str = "https://openrouter.ai/api/v1/generation";
const DEFAULT_MODEL: &str = "google/gemini-3.5-flash-lite";
/// The default until version 0.1.0. OpenRouter no longer has it, and Google names the new default in its place.
const OLD_DEFAULT: &str = "google/gemini-2.5-flash";
const MAX_BODY: usize = 4 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

/// One request, as the settings of its command describe it.
struct Plan {
    key: String,
    model: String,
    sort: String,
    prompt: String,
}

impl Plan {
    fn of(command: &str, payload: &Value) -> Result<Self, String> {
        let command = command.replace('-', "_");
        // An override that is empty or "global" means the setting of the extension.
        let set = |name: &str| Some(kit::preference(payload, name)).filter(|v| !v.is_empty() && v != "global");
        let own = |name: &str| set(&format!("{name}_{command}")).or_else(|| set(name));
        Ok(Self {
            key: kit::key(payload, "apikey", "OpenRouter API key")?,
            model: own("model").filter(|model| model != OLD_DEFAULT).unwrap_or_else(|| DEFAULT_MODEL.into()),
            sort: own("provider_sort").unwrap_or_default(),
            prompt: set(&format!("prompt_{command}")).unwrap_or_default(),
        })
    }

    fn body(&self, text: &str, stream: bool) -> Value {
        let mut messages = vec![];
        if !self.prompt.is_empty() {
            messages.push(json!({"role": "system", "content": self.prompt}));
        }
        messages.push(json!({"role": "user", "content": text}));
        let mut body = json!({"model": self.model, "messages": messages, "stream": stream, "usage": {"include": true}});
        if !self.sort.is_empty() {
            body["provider"] = json!({"sort": self.sort});
        }
        body
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(command, "proofread-no-ui" | "execute") {
        return replace(ctx, command, payload).await;
    }
    let Some((verb, _)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Create a key at openrouter.ai/keys and paste it into the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "apikey", "OpenRouter API key", hint) {
        return Ok(screen);
    }
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    match verb.as_str() {
        "start" | "clipboard" => {
            let text = if verb == "start" { kit::selection(ctx, kit::MAX_TEXT).await } else { kit::clipboard(ctx, kit::MAX_TEXT).await };
            match text {
                Ok(text) => {
                    state["text"] = json!(text);
                    send(ctx, command, payload, state)?;
                }
                Err(reason) => return Ok(no_text(state, &reason)),
            }
        }
        "again" => {
            if let Some(last) = task::run(payload).filter(|r| !r.working()) {
                let cost = kit::number(&last.snapshot().extra["cost"]).unwrap_or(0.0);
                state["spent"] = json!(kit::number(&state["spent"]).unwrap_or(0.0) + cost);
            }
            send(ctx, command, payload, state)?;
        }
        _ => {}
    }
    let Some(run) = task::run(payload) else { return Ok(sdk::unchanged()) };
    let (title, waiting) = match command {
        "summarize" => ("Summarize", "Summarizing the selected text…"),
        "proofread" => ("Proofread", "Proofreading the selected text…"),
        _ => ("Custom Action", "Waiting for the model…"),
    };
    let shape = Page {
        title,
        waiting,
        failed: "OpenRouter did not answer",
        copy: "Copy Results",
        paste: "Paste Results",
        rows: facts(&run, state),
        ..Page::default()
    };
    Ok(task::page(state, &run, shape))
}

fn no_text(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Try Again", "start", Value::Null), view.act("Use Clipboard Text", "clipboard", Value::Null)];
    let body = format!("{reason} You can also copy the text and use it from the clipboard.");
    kit::message(view, state, "There is no text to work with", &body, actions)
}

/// What is known about the request, beside the answer.
fn facts(run: &Run, state: &Value) -> Vec<Value> {
    let extra = run.snapshot().extra;
    let number = |name: &str| kit::number(&extra[name]);
    let mut rows = vec![];
    let mut add = |title: &str, text: String| rows.push(kit::label("Detail", title, &text));
    add("Model", ui::text(&extra, "model").to_owned());
    let cost = number("cost");
    if let Some(cost) = cost {
        add("Request Cost", dollars(cost));
    }
    let before = kit::number(&state["spent"]).unwrap_or(0.0);
    if before > 0.0 {
        add("Total Cost", dollars(before + cost.unwrap_or(0.0)));
    }
    let provider = ui::text(&extra, "provider");
    if !provider.is_empty() {
        add("Provider", provider.to_owned());
    }
    if let Some(latency) = number("latency") {
        add("Latency", format!("{latency:.0} ms"));
    }
    if let Some(duration) = number("duration") {
        add("Duration", format!("{:.2} s", duration / 1000.0));
    }
    rows
}

/// Most requests cost a small part of a cent.
fn dollars(amount: f64) -> String {
    format!("${amount:.5}")
}

fn send(ctx: &ExtensionContext, command: &str, payload: &Value, state: &Value) -> Result<(), String> {
    let (plan, text) = (Plan::of(command, payload)?, ui::text(state, "text").to_owned());
    task::start(ctx, payload, move |ctx, run| answer(ctx, run, plan, text)).map(|_| ())
}

/// The commands without a view.
async fn replace(ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
    let plan = Plan::of(command, payload)?;
    let text = kit::selection(ctx, kit::MAX_TEXT).await?;
    let request = Request::post(COMPLETIONS, plan.body(&text, false)).bearer(&plan.key).timeout(150);
    let reply = request.send().await?;
    let body = reply.json().unwrap_or_default();
    if let Some(fault) = refusal(reply.status, &body, &plan) {
        return Err(fault.text);
    }
    let choice = &body["choices"][0];
    // Half an answer must not replace the text.
    if choice["finish_reason"] == "length" {
        return Err("The model stopped before the text was complete. Nothing was changed.".into());
    }
    let said = ui::text(&choice["message"], "content").trim();
    if said.is_empty() {
        return Err("OpenRouter returned no text. Nothing was changed.".into());
    }
    kit::paste(ctx, &kit::framed(&text, said)).await?;
    Ok(sdk::no_view("The answer replaced the selected text"))
}

/// Explains a refusal. A stream reports some with the status 200.
fn refusal(status: u16, body: &Value, plan: &Plan) -> Option<Fault> {
    let inner = [&body["error"], &body["choices"][0]["error"]].into_iter().find(|e| !e.is_null());
    if (200..300).contains(&status) && inner.is_none() {
        return None;
    }
    let code = inner.and_then(|e| kit::number(&e["code"])).map_or(status, |code| code as u16);
    let said = kit::said(&json!({"error": inner}), &plan.key);
    let model = &plan.model;
    Some(match code {
        401 => Fault::key("OpenRouter rejected the API key. Check it in the extension settings."),
        402 => "Your OpenRouter credits are used up. Add some at openrouter.ai/credits.".into(),
        400 | 404 if said.contains("not a valid model") || said.contains("No endpoints found") => {
            Fault::key(format!("OpenRouter has no model \"{}\". Check the model ID in the extension settings.", ui::clean_line(model, 100)))
        }
        405 => "The provider refused the request. Choose another provider sorting or another model.".into(),
        408 | 504 => "The model took too long to answer. Try again.".into(),
        429 => "OpenRouter or the provider is limiting requests for this model. Wait a moment and try again.".into(),
        _ if !said.is_empty() => format!("OpenRouter says: {said}").into(),
        500..=599 => format!("OpenRouter is having problems (HTTP {code}). Try again later.").into(),
        _ => format!("OpenRouter refused the request (HTTP {code}).").into(),
    })
}

/// The complete lines in a stream of bytes.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(bytes);
        let end = self.0.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let whole: Vec<u8> = self.0.drain(..end).collect();
        String::from_utf8_lossy(&whole).lines().map(str::to_owned).collect()
    }
}

/// What a stream has told so far.
#[derive(Default)]
struct Told {
    id: String,
    ended: bool,
    first: Option<Duration>,
}

impl Told {
    /// Takes in one event of the stream.
    fn event(&mut self, run: &Run, event: &Value, since: Instant) -> Result<(), Fault> {
        if self.id.is_empty() {
            self.id = ui::clean_line(ui::text(event, "id"), 200);
        }
        if let Some(provider) = event["provider"].as_str() {
            run.add("provider", ui::clean_line(provider, 100));
        }
        if let Some(cost) = kit::number(&event["usage"]["cost"]) {
            run.add("cost", cost);
        }
        let choice = &event["choices"][0];
        let text = ui::text(&choice["delta"], "content");
        if !text.is_empty() {
            self.first.get_or_insert_with(|| since.elapsed());
            run.append(text)?;
        }
        match choice["finish_reason"].as_str() {
            None | Some("") => {}
            Some("length") => {
                self.ended = true;
                run.add("note", "The model reached its length limit, so the answer may be cut off.");
            }
            Some("content_filter") => {
                self.ended = true;
                run.add("note", "The provider withheld a part of the answer because of its content rules.");
            }
            Some(_) => self.ended = true,
        }
        Ok(())
    }
}

async fn answer(ctx: ExtensionContext, run: Arc<Run>, plan: Plan, text: String) -> Result<(), Fault> {
    run.add("model", ui::clean_line(&plan.model, 200));
    let since = Instant::now();
    let mut response = connect(&plan, &text).await?;
    let status = response.status().as_u16();
    let streamed = response.headers().get("content-type").and_then(|t| t.to_str().ok()).is_some_and(|t| t.contains("event-stream"));
    if status != 200 || !streamed {
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while the answer arrived.")? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BODY {
                return Err("OpenRouter sent more than Tezbar accepts at once.".into());
            }
        }
        let body = serde_json::from_slice(&bytes).unwrap_or_default();
        return Err(refusal(status, &body, &plan).unwrap_or_else(|| "OpenRouter sent an answer Tezbar could not read.".into()));
    }
    let (mut lines, mut told) = (Lines::default(), Told::default());
    let (mut dirty, mut drawn) = (false, None::<Instant>);
    loop {
        let wait = drawn.map_or(Duration::ZERO, |at| REDRAW.saturating_sub(at.elapsed()));
        let chunk = tokio::select! {
            chunk = response.chunk() => chunk,
            _ = tokio::time::sleep(wait), if dirty => {
                (dirty, drawn) = (false, Some(Instant::now()));
                let _ = ctx.invalidate();
                continue;
            }
        };
        // The last line may lack its end.
        let (ready, over) = match chunk {
            Ok(Some(bytes)) => (lines.push(&bytes), false),
            Ok(None) | Err(_) => (lines.push(b"\n"), true),
        };
        if lines.0.len() > MAX_BODY {
            return Err("OpenRouter sent more than Tezbar accepts at once.".into());
        }
        // Lines that start with ":" only keep the connection open.
        for data in ready.iter().filter_map(|line| line.trim().strip_prefix("data:")).map(str::trim) {
            if data == "[DONE]" {
                told.ended = true;
                continue;
            }
            // Half an event at a cut is reported by the missing end.
            let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
            if let Some(fault) = refusal(200, &event, &plan) {
                return Err(fault);
            }
            told.event(&run, &event, since)?;
            dirty = true;
        }
        if over {
            break;
        }
    }
    if !told.ended {
        return Err("The connection ended before the answer was complete.".into());
    }
    if run.snapshot().text.trim().is_empty() {
        return Err("The model returned an empty answer. Try again or choose another model.".into());
    }
    if let Some(first) = told.first {
        run.add("latency", first.as_millis() as u64);
    }
    run.add("duration", since.elapsed().as_millis() as u64);
    run.finish();
    let _ = ctx.invalidate();
    details(&run, &plan, &told.id).await;
    Ok(())
}

/// OpenRouter knows the exact cost a moment after the answer. The answer stays without it, too.
async fn details(run: &Run, plan: &Plan, id: &str) {
    if id.is_empty() {
        return;
    }
    for wait in [1000, 2000, 4000] {
        tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 20 } else { wait })).await;
        let request = Request::get(format!("{GENERATION}?id={}", sdk::encode_component(id))).bearer(&plan.key);
        let Ok(reply) = request.json().await else { continue };
        let data = &reply["data"];
        for (name, value) in [("cost", &data["total_cost"]), ("latency", &data["latency"]), ("duration", &data["generation_time"])] {
            if let Some(number) = kit::number(value).filter(|n| *n >= 0.0) {
                run.add(name, number);
            }
        }
        if let Some(provider) = data["provider_name"].as_str() {
            run.add("provider", ui::clean_line(provider, 100));
        }
        return;
    }
}

async fn connect(plan: &Plan, text: &str) -> Result<reqwest::Response, Fault> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(120))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or("Could not start the HTTP client.")?;
    let mut key = HeaderValue::from_str(&format!("Bearer {}", plan.key)).map_err(|_| Fault::key("The API key contains characters a key cannot have."))?;
    key.set_sensitive(true);
    client.post(address(COMPLETIONS)).header("Authorization", key).json(&plan.body(text, true)).send().await.map_err(|error| {
        if error.is_timeout() {
            "OpenRouter took too long to answer. Try again.".into()
        } else {
            "Could not reach OpenRouter. Check your connection.".into()
        }
    })
}

/// Tests only: the same rerouting as `web::Request`, which cannot stream.
#[cfg(feature = "fixture-network")]
fn address(url: &str) -> String {
    match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) if origin.starts_with("http://127.0.0.1:") => format!("{origin}/{}", url.trim_start_matches("https://")),
        _ => url.to_owned(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: &str) -> &str {
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(command: &str, more: Value) -> Plan {
        let mut preferences = json!({"apikey": "k-1", "model": "a/b", "provider_sort": "global"});
        for (name, value) in more.as_object().unwrap() {
            preferences[name] = value.clone();
        }
        Plan::of(command, &json!({"preferences": preferences})).unwrap()
    }

    #[test]
    fn a_command_can_override_the_extension() {
        let own = plan("proofread-no-ui", json!({"model_proofread_no_ui": "c/d", "provider_sort_proofread_no_ui": "price", "prompt_proofread_no_ui": "Fix"}));
        let body = own.body("текст", true);
        assert_eq!((&body["model"], &body["provider"]["sort"], &body["messages"][0]["content"]), (&json!("c/d"), &json!("price"), &json!("Fix")));
        let global = plan("execute", json!({"model_execute": "global", "provider_sort_execute": "global", "provider_sort": "latency"}));
        let body = global.body("a", false);
        assert_eq!((&body["model"], &body["provider"]["sort"], body["messages"].as_array().map(Vec::len)), (&json!("a/b"), &json!("latency"), Some(1)));
        assert_eq!(plan("custom", json!({"model": ""})).body("a", true)["model"], DEFAULT_MODEL);
        assert_eq!(plan("custom", json!({"model_custom": "google/gemini-2.5-flash"})).body("a", true)["model"], "google/gemini-3.5-flash-lite");
        assert!(plan("custom", json!({})).body("a", true)["provider"].is_null());
    }

    #[test]
    fn refusals_say_what_to_do() {
        let plan = plan("custom", json!({}));
        let of = |status: u16, body: Value| refusal(status, &body, &plan);
        assert_eq!(of(200, json!({"choices": []})), None);
        assert!(of(401, json!({})).unwrap().key);
        assert!(of(200, json!({"error": {"code": 402, "message": "x"}})).unwrap().text.contains("credits"));
        assert!(of(404, json!({"error": {"code": 404, "message": "No endpoints found for a/b."}})).unwrap().text.contains("\"a/b\""));
        assert!(of(400, json!({"error": {"message": "k-1 is bad"}})).unwrap().text.contains("[hidden] is bad"));
        assert!(of(200, json!({"choices": [{"error": {"code": 502, "message": "Upstream"}}]})).unwrap().text.contains("Upstream"));
        assert!(of(503, json!(null)).unwrap().text.contains("503"));
    }

    #[test]
    fn lines_survive_any_border() {
        let wire = "data: Привет\r\n\r\ndata: 👋\n";
        for size in 1..9 {
            let mut lines = Lines::default();
            let got: Vec<String> = wire.as_bytes().chunks(size).flat_map(|c| lines.push(c)).filter(|l| !l.is_empty()).collect();
            assert_eq!(got, ["data: Привет", "data: 👋"], "pieces of {size}");
        }
    }

    #[test]
    fn small_amounts_are_dollars() {
        assert_eq!(dollars(0.000_123), "$0.00012");
        assert_eq!(dollars(1.5), "$1.50000");
    }
}