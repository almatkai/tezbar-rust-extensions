//! Groq: rewrites or explains the selected text, answers questions and keeps conversations.
use crate::{
    kit::{self, Panel},
    stream::{self, Service, Told},
    talk::{self, Ask, Job, Question},
    task::{self, Fault, Page, Run},
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const GROQ: Service = Service { name: "Groq", url: "https://api.groq.com/openai/v1/chat/completions", refusal };
const HINT: &str = "Create a key at console.groq.com/keys and paste it into the extension settings.";
const CONTEXT: usize = 12;
const TEMPERATURES: [&str; 8] = ["0.2", "0.4", "0.5", "0.7", "0.8", "0.9", "1.0", "1.2"];

struct Model {
    id: &'static str,
    name: &'static str,
    /// Dollars for a million tokens, in and out.
    price: (f64, f64),
}

const MODELS: [Model; 3] = [
    Model { id: "openai/gpt-oss-120b", name: "GPT OSS 120B", price: (0.33, 0.71) },
    Model { id: "openai/gpt-oss-20b", name: "GPT OSS 20B", price: (0.17, 0.36) },
    Model { id: "qwen/qwen3.8-27b", name: "Qwen 3.8 27B", price: (0.8, 4.0) },
];

/// What one command does with the text.
struct Task {
    title: &'static str,
    waiting: &'static str,
    prompt: &'static str,
    model: &'static str,
    temperature: f64,
}

fn job(command: &str) -> Task {
    let of = |title, waiting, prompt, model, temperature| Task { title, waiting, prompt, model, temperature };
    match command {
        "summarize" => of("Summarize", "Summarizing the text…", "prompt_summarize", "model_summarize", 0.4),
        "grammar" => of("Fix Grammar and Spelling", "Correcting the text…", "prompt_grammar", "model_grammar", 0.4),
        "shorter" => of("Make Shorter", "Shortening the text…", "prompt_shorter", "model_shorter", 0.4),
        "longer" => of("Make Longer", "Expanding the text…", "prompt_longer", "model_longer", 0.7),
        "improve" => of("Improve Text", "Improving the text…", "prompt_improve", "model_improve", 0.8),
        "casual" => of("Casual Tone", "Rewriting the text…", "prompt_casual", "model_casual", 0.7),
        "professional" => of("Professional Tone", "Rewriting the text…", "prompt_professional", "model_professional", 0.7),
        "synonyms" => of("Synonyms", "Looking for synonyms…", "prompt_synonyms", "model_synonyms", 0.4),
        "translate" => of("Translate", "Translating the text…", "prompt_translate", "model_translate", 0.01),
        "taskBreakdown" => of("Task Breakdown", "Splitting the task…", "prompt_task", "model_task", 0.5),
        "ask" => of("Ask AI", "Waiting for the answer…", "ask_sys_prompt", "model_ask", 0.7),
        "coding" => of("Coding Assistant", "Waiting for the answer…", "coding_sys_prompt", "model_coding", 0.4),
        _ => of("Custom Action", "Waiting for the answer…", "prompt_custom", "model_custom", 0.7),
    }
}

fn known(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.id == id)
}

/// The model of a command. "global" means the one for all commands. So does a model that Groq no
/// longer has: the default of the coding command is one. Only Qwen 3.6 has a named successor.
/// Source: https://console.groq.com/docs/deprecations
fn model(payload: &Value, own: &str) -> &'static str {
    let saved = |name: &&str| match kit::preference(payload, name).as_str() {
        "qwen/qwen3.6-27b" => known("qwen/qwen3.8-27b"),
        id => known(id),
    };
    [own, "model"].iter().find_map(saved).unwrap_or(&MODELS[0]).id
}

fn refusal(status: u16, body: &Value) -> Option<Fault> {
    let code = ui::text(&body["error"], "code");
    if status == 404 || matches!(code, "model_not_found" | "model_decommissioned") {
        return Some("Groq no longer offers this model. Change \"Model\" in the extension settings.".into());
    }
    None
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "aiChat" {
        return chat(ctx, op, payload, state).await;
    }
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    if let Some(screen) = kit::missing(payload, state, "apikey", "Groq API key", HINT) {
        return Ok(screen);
    }
    // A list of choices stays while the answer below it changes.
    if state["choosing"] == true && op != "extension:invoke-action" {
        return Ok(sdk::unchanged());
    }
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    state["choosing"] = json!(false);
    let asks = matches!(command, "ask" | "coding");
    match verb.as_str() {
        "start" if asks => {
            state["text"] = json!(ui::text(&payload["argumentValues"], "query"));
            state["selected"] = json!(kit::selection(ctx, kit::MAX_TEXT).await.unwrap_or_default());
            state["use"] = json!(!ui::text(state, "selected").is_empty());
            return Ok(form(command, payload, state));
        }
        "edit" => {
            task::forget(payload);
            return Ok(form(command, payload, state));
        }
        "submit" => {
            submitted(command, payload, state)?;
            send(ctx, command, payload, state)?;
        }
        "start" | "clipboard" => {
            let text = if verb == "start" { kit::selection(ctx, kit::MAX_TEXT).await } else { kit::clipboard(ctx, kit::MAX_TEXT).await };
            match text {
                Ok(text) => {
                    state["selected"] = json!(text);
                    state["use"] = json!(true);
                    send(ctx, command, payload, state)?;
                }
                Err(reason) => return Ok(kit::no_text(state, &reason)),
            }
        }
        "again" => send(ctx, command, payload, state)?,
        "models" | "temperatures" => return Ok(choices(command, payload, state, &verb)),
        "model" | "temperature" => {
            state[&verb] = data;
            send(ctx, command, payload, state)?;
        }
        _ => {}
    }
    let Some(run) = task::run(payload) else { return Ok(sdk::unchanged()) };
    let spec = job(command);
    let rows = if payload["preferences"]["showMetadata"] == false { vec![] } else { facts(&run) };
    let shape = Page {
        title: spec.title,
        waiting: spec.waiting,
        failed: "Groq did not answer",
        copy: "Copy Answer",
        paste: "Paste Answer",
        edit: if asks { "Edit Question" } else { "" },
        more: vec![("Answer With Another Model", "models"), ("Change Temperature", "temperatures")],
        rows,
        ..Page::default()
    };
    Ok(task::page(state, &run, shape))
}

// ---- A question about the selected text

fn form(command: &str, payload: &Value, state: &mut Value) -> Value {
    let spec = job(command);
    let mut view = View::default();
    let actions = vec![view.send("Ask Groq", "submit"), view.act("Open Settings", "settings", Value::Null)];
    let field = |kind: &str, props: Value| ui::node(&format!("Form.{kind}"), props, vec![]);
    let usual = kit::preference(payload, &format!("{command}_default_question"));
    let selected = ui::text(state, "selected");
    let mut fields = vec![field("TextArea", json!({
        "id": "question", "title": "Question", "defaultValue": ui::text(state, "text"),
        "placeholder": if selected.is_empty() { "Ask anything" } else { usual.as_str() },
    }))];
    if selected.is_empty() {
        fields.push(field("Description", json!({"title": "Context", "text": "No text is selected."})));
    } else {
        fields.push(field("Checkbox", json!({"id": "use_selected_text", "title": "Context", "label": "Use selected text", "defaultValue": state["use"] == true})));
        let start = kit::clip(&ui::clean_line(selected, 1000), 200);
        fields.push(field("Description", json!({"title": "Selected Text", "text": start})));
    }
    let chosen = state["model"].as_str().and_then(known).map_or_else(|| model(payload, spec.model), |m| m.id);
    let options = MODELS.iter().map(|m| ui::node("Form.Dropdown.Item", json!({"value": m.id, "title": m.name}), vec![])).collect();
    fields.push(ui::node("Form.Dropdown", json!({"id": "selectedModel", "title": "Model", "defaultValue": chosen}), options));
    let root = ui::node("Form", json!({"navigationTitle": spec.title, "actionIds": actions}), fields);
    kit::show(view, state, spec.title, root)
}

fn submitted(command: &str, payload: &Value, state: &mut Value) -> Result<(), String> {
    let question = kit::field(payload, "question").trim();
    let ticked = &payload["formValues"]["use_selected_text"];
    let with_text = !ui::text(state, "selected").is_empty() && ticked.as_bool().unwrap_or(state["use"] == true);
    if question.is_empty() && !with_text {
        return Err("Type a question first".into());
    }
    if question.len() > kit::MAX_TEXT {
        return Err("This question is too long. Shorten it and try again.".into());
    }
    state["text"] = json!(question);
    state["use"] = json!(with_text);
    state["usual"] = json!(kit::preference(payload, &format!("{command}_default_question")));
    if let Some(model) = known(kit::field(payload, "selectedModel")) {
        state["model"] = json!(model.id);
    }
    Ok(())
}

// ---- The answer

/// The message for the model: the question, then the text it is about.
fn message(state: &Value) -> String {
    let typed = ui::text(state, "text");
    let question = if typed.is_empty() { ui::text(state, "usual") } else { typed };
    match (state["use"] == true, question.is_empty()) {
        (true, true) => format!("selected_text:\n{}", ui::text(state, "selected")),
        (true, false) => format!("{question}\n\nselected_text:\n{}", ui::text(state, "selected")),
        (false, _) => question.to_owned(),
    }
}

fn send(ctx: &ExtensionContext, command: &str, payload: &Value, state: &Value) -> Result<(), String> {
    let spec = job(command);
    let key = kit::key(payload, "apikey", "Groq API key")?;
    let model = state["model"].as_str().and_then(known).map_or_else(|| model(payload, spec.model), |m| m.id);
    let temperature = kit::number(&state["temperature"]).unwrap_or(spec.temperature);
    let stream = payload["preferences"]["enableStreaming"] != false;
    let mut messages = vec![];
    let prompt = kit::preference(payload, spec.prompt);
    if !prompt.is_empty() {
        messages.push(json!({"role": "system", "content": prompt}));
    }
    messages.push(json!({"role": "user", "content": message(state)}));
    let body = json!({"model": model, "messages": messages, "temperature": temperature, "stream": stream});
    task::start(ctx, payload, move |ctx, run| async move {
        run.add("model", model);
        run.add("temperature", temperature);
        let since = Instant::now();
        let told = stream::answer(&ctx, &GROQ, &key, &body, &|text| run.append(text)).await?;
        run.add("seconds", since.elapsed().as_secs_f64());
        run.add("usage", told.usage);
        if told.cut {
            run.add("note", "The model reached its length limit, so the answer may be cut off.");
        }
        Ok(())
    })
    .map(|_| ())
}

fn cost(model: &str, usage: &Value) -> Option<f64> {
    let (input, output) = known(model)?.price;
    let tokens = |name: &str| kit::number(&usage[name]).filter(|n| *n >= 0.0);
    Some((tokens("prompt_tokens")? * input + tokens("completion_tokens")? * output) / 1_000_000.0)
}

/// What is known about the request, beside the answer.
fn facts(run: &Run) -> Vec<Value> {
    let extra = run.snapshot().extra;
    let (id, usage) = (ui::text(&extra, "model"), &extra["usage"]);
    let mut rows = vec![];
    let mut add = |title: &str, text: String| rows.push(kit::label("Detail", title, &text));
    add("Model", known(id).map_or(id, |model| model.name).to_owned());
    if let Some(temperature) = kit::number(&extra["temperature"]) {
        add("Temperature", temperature.to_string());
    }
    for (title, name) in [("Question Tokens", "prompt_tokens"), ("Answer Tokens", "completion_tokens")] {
        if let Some(count) = usage[name].as_u64() {
            add(title, count.to_string());
        }
    }
    if let Some(cost) = cost(id, usage) {
        add("Cost", format!("${cost:.6}"));
    }
    if let Some(seconds) = kit::number(&extra["seconds"]) {
        add("Time", format!("{seconds:.1} s"));
    }
    rows
}

/// A list of models or temperatures for the same text.
fn choices(command: &str, payload: &Value, state: &mut Value, verb: &str) -> Value {
    let spec = job(command);
    let mut view = View::default();
    let back = view.hook("draw", Value::Null);
    let (title, rows) = if verb == "models" {
        let now = state["model"].as_str().and_then(known).map_or_else(|| model(payload, spec.model), |m| m.id);
        let row = |m: &Model| {
            let action = view.act("Answer With This Model", "model", m.id);
            let mut row = ui::list_item(m.id, m.name, "", None, vec![action]);
            let price = format!("${} in, ${} out per million tokens", m.price.0, m.price.1);
            kit::accessories(&mut row, &[if m.id == now { "Current" } else { "" }, &price]);
            row
        };
        ("Models", MODELS.iter().map(row).collect())
    } else {
        let now = kit::number(&state["temperature"]).unwrap_or(spec.temperature);
        let row = |text: &&str| {
            let action = view.act("Answer With This Temperature", "temperature", *text);
            let current = kit::number(&json!(text)).is_some_and(|n| (n - now).abs() < 0.001);
            ui::list_item(text, text, "", current.then_some("Current"), vec![action])
        };
        ("Temperatures", TEMPERATURES.iter().map(row).collect())
    };
    state["choosing"] = json!(true);
    let props = json!({"navigationTitle": title, "searchBarPlaceholder": format!("Search {}", title.to_lowercase()), "backActionId": back});
    kit::show(view, state, title, ui::node("List", props, vec![ui::section(title, rows)]))
}

// ---- Conversations

async fn chat(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:dispose-session" => return talk::dispose(ctx, payload).await,
        "extension:run-command" => *state = json!({}),
        "extension:load-more" => return Ok(sdk::unchanged()),
        "extension:search-text-changed" => talk::typed(state, payload),
        // A form that is being filled in stays.
        "extension:refresh-session" if state["screen"].is_string() => return Ok(sdk::unchanged()),
        _ => {}
    }
    let (verb, data) = match op {
        "extension:run-command" => ("start".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => Default::default(),
    };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    if let Some(screen) = kit::missing(payload, state, "apikey", "Groq API key", HINT) {
        return Ok(screen);
    }
    let own = ui::text(state, "chat").to_owned();
    let turn = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "start" => state["chat"] = talk::open(ctx).await?["current"].clone(),
        "send" => match talk::draft(state) {
            Some(text) => {
                post(ctx, payload, state, &text, None).await?;
                talk::use_draft(state);
            }
            // A second press on Enter while the first message is being answered.
            None if talk::working(payload) => {}
            None => return Ok(talk::compose(state, "Send Message", &own)),
        },
        "compose" => return Ok(talk::compose(state, "Send Message", &own)),
        "compose-send" => {
            let text = talk::composed(payload, state);
            // On a failure the typed text stays on the screen.
            post(ctx, payload, state, &text, None).await?;
        }
        "again" => {
            let store = talk::load(ctx).await?;
            let asked = talk::find(&store, &own).and_then(|c| talk::turns(c).iter().find(|t| t["id"] == turn));
            if let Some(asked) = asked.map(|t| ui::text(t, "asked").to_owned()) {
                post(ctx, payload, state, &asked, Some(turn)).await?;
            }
        }
        "stop" => {
            if let Some(run) = talk::run(payload) {
                run.stop().await;
            }
        }
        "create" => return Ok(create_form(state)),
        "create-send" => {
            let name = ui::clean_line(kit::field(payload, "chatName"), 200);
            state["chat"] = json!(talk::create(ctx, &name).await?);
        }
        "choose" => choose(ctx, state, kit::field(payload, "value")).await?,
        "next" | "previous" => {
            let store = talk::load(ctx).await?;
            let all = talk::chats(&store);
            let at = all.iter().position(|c| c["id"] == own.as_str());
            let to = if verb == "next" { at.map_or(Some(0), |at| at.checked_add(1)) } else { at.and_then(|at| at.checked_sub(1)) };
            let Some(id) = to.and_then(|to| all.get(to)).map(|c| ui::text(c, "id").to_owned()) else {
                return Err(if verb == "next" { "This is the last chat" } else { "This is the first chat" }.into());
            };
            choose(ctx, state, &id).await?;
        }
        "copy" => {
            let store = talk::load(ctx).await?;
            let found = talk::find(&store, &own).and_then(|c| talk::turns(c).iter().find(|t| t["id"] == turn));
            return ui::copy_text(ctx, found.map(|t| ui::text(t, "answer")).unwrap_or_default().trim(), "Answer copied").await;
        }
        "delete-turn" => {
            if !kit::confirm(ctx, "Delete this message?", "The question and its answer are deleted from this computer.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            talk::remove_turn(ctx, payload, &own, turn).await?;
            state["screen"] = Value::Null;
            return Ok(kit::with_notice(chat_view(ctx, payload, state).await?, "Message deleted", true));
        }
        "delete" => {
            if !kit::confirm(ctx, "Delete this conversation?", "All of its messages are deleted from this computer.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let store = talk::remove(ctx, payload, &own).await?;
            let next = talk::chats(&store).first().map(|c| ui::text(c, "id").to_owned()).unwrap_or_default();
            choose(ctx, state, &next).await?;
            return Ok(kit::with_notice(chat_view(ctx, payload, state).await?, "Conversation deleted", true));
        }
        _ => {}
    }
    state["screen"] = Value::Null;
    chat_view(ctx, payload, state).await
}

async fn post(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str, again: Option<&str>) -> Result<(), String> {
    let chat = ui::text(state, "chat").to_owned();
    let ask = Ask { chat: &chat, text, again, model: model(payload, "model_chat"), context: CONTEXT };
    state["chat"] = json!(talk::post(ctx, payload, ask, service).await?);
    Ok(())
}

async fn choose(ctx: &ExtensionContext, state: &mut Value, id: &str) -> Result<(), String> {
    state["chat"] = json!(id);
    let id = id.to_owned();
    talk::change(ctx, move |store| store["current"] = json!(id)).await.map(|_| ())
}

fn create_form(state: &mut Value) -> Value {
    state["screen"] = json!("create");
    let mut view = View::default();
    let (create, back) = (view.send("Create Chat", "create-send"), view.hook("back", Value::Null));
    let field = json!({"id": "chatName", "title": "Name", "placeholder": "What is it about?", "required": true, "info": "Groq is sent the earlier messages of the same chat only."});
    let props = json!({"navigationTitle": "New Chat", "actionIds": [create], "backActionId": back});
    kit::show(view, state, "New Chat", ui::node("Form", props, vec![ui::node("Form.TextField", field, vec![])]))
}

async fn chat_view(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let store = talk::load(ctx).await?;
    let run = talk::run(payload);
    let busy = talk::working(payload);
    let chat = talk::find(&store, ui::text(state, "chat"));
    let id = chat.map(|c| ui::text(c, "id")).unwrap_or_default();
    let mut view = View::default();
    let send = view.act("Send Message", "send", Value::Null);
    let mut shared = vec![view.act("Write a Longer Message", "compose", Value::Null), view.act("Create Chat", "create", Value::Null)];
    if talk::chats(&store).len() > 1 {
        shared.push(view.act("Next Chat", "next", Value::Null));
        shared.push(view.act("Previous Chat", "previous", Value::Null));
    }
    if chat.is_some() {
        shared.push(view.act("Delete Conversation", "delete", Value::Null));
    }
    shared.push(view.act("Open Settings", "settings", Value::Null));

    let turns = chat.map(talk::turns).unwrap_or_default();
    let rows: Vec<Value> = turns
        .iter()
        .rev()
        .take(100)
        .map(|turn| {
            let own = ui::text(turn, "id");
            let shown = talk::shown(turn, run.as_ref(), 20_000);
            let mut actions = vec![send.clone()];
            if shown.busy {
                actions.push(view.act("Stop", "stop", Value::Null));
            } else if shown.incomplete {
                actions.push(view.act("Ask Again", "again", own));
            }
            if !shown.busy && !shown.text.trim().is_empty() {
                actions.push(view.act("Copy Answer", "copy", own));
            }
            actions.extend(shared.iter().cloned());
            actions.push(view.act("Delete Message", "delete-turn", own));
            let mut row = ui::list_item(own, &kit::clip(&ui::clean_line(ui::text(turn, "asked"), 1000), 200), "", None, actions);
            let status = if shown.busy { "Answering" } else if shown.incomplete { "Incomplete" } else { "" };
            let time = kit::local_time(&turn["created"]).unwrap_or_default();
            kit::accessories(&mut row, &[status, &time]);
            let model = ui::text(turn, "model");
            let name = known(model).map_or(model, |m| m.name);
            kit::panel(&mut row, &shown.markdown, vec![kit::label("List.Item.Detail", "Model", name)]);
            row
        })
        .collect();
    let any = !rows.is_empty();
    let children = if any {
        rows
    } else {
        let actions: Vec<String> = std::iter::once(send).chain(shared).collect();
        vec![ui::empty("List.EmptyView", "Ask Groq something", "Type a message in the search bar and press Enter.", &actions)]
    };
    let options = talk::chats(&store).iter().map(|c| (ui::text(c, "id"), ui::text(c, "title")));
    let mut props = json!({
        "navigationTitle": "AI Chat",
        "searchBarPlaceholder": "Ask Groq",
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": any,
        "isLoading": busy,
    });
    if chat.is_some() {
        let hook = view.hook("choose", Value::Null);
        let items = options.map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
        props["searchBarAccessory"] = ui::node("List.Dropdown", json!({"tooltip": "Your chats", "value": id, "actionId": hook}), items);
    }
    Ok(kit::show(view, state, "AI Chat", ui::node("List", props, children)))
}

fn service(ctx: ExtensionContext, run: Arc<talk::Run>, question: Question) -> Job {
    Box::pin(async move {
        let mut messages = vec![json!({"role": "system", "content": format!(
            "You are a helpful assistant. Answer clearly, correctly and briefly. Today is {}.",
            chrono::Local::now().format("%A, %-d %B %Y")
        )})];
        for (asked, answered) in &question.before {
            messages.push(json!({"role": "user", "content": asked}));
            messages.push(json!({"role": "assistant", "content": answered}));
        }
        messages.push(json!({"role": "user", "content": question.text}));
        let stream = question.preferences["enableStreaming"] != false;
        let body = json!({"model": question.model, "messages": messages, "stream": stream});
        let key = ui::text(&question.preferences, "apikey").trim();
        let Told { cut, .. } = stream::answer(&ctx, &GROQ, key, &body, &|text| run.append(text)).await?;
        if cut {
            run.note("The model reached its length limit, so the answer may be cut off.");
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_that_is_gone_means_the_global_one() {
        let of = |own: &str, all: &str| model(&json!({"preferences": {"model_coding": own, "model": all}}), "model_coding");
        assert_eq!(of("codellama-70b-instruct", "qwen/qwen3.8-27b"), "qwen/qwen3.8-27b");
        assert_eq!(of("global", "openai/gpt-oss-20b"), "openai/gpt-oss-20b");
        assert_eq!(of("qwen/qwen3.6-27b", "openai/gpt-oss-20b"), "qwen/qwen3.8-27b");
        assert_eq!(of("global", "qwen/qwen3.6-27b"), "qwen/qwen3.8-27b");
        assert_eq!(of("", "old"), "openai/gpt-oss-120b");
    }

    #[test]
    fn the_message_names_the_selected_text() {
        let state = json!({"text": "Что это?", "selected": "код", "use": true, "usual": "Explain"});
        assert_eq!(message(&state), "Что это?\n\nselected_text:\nкод");
        assert_eq!(message(&json!({"selected": "код", "use": true, "usual": "Explain"})), "Explain\n\nselected_text:\nкод");
        assert_eq!(message(&json!({"selected": "код", "use": true})), "selected_text:\nкод");
        assert_eq!(message(&json!({"text": "Hi", "selected": "код", "use": false})), "Hi");
    }

    #[test]
    fn costs_follow_the_price_list() {
        let usage = json!({"prompt_tokens": 1_000_000, "completion_tokens": 500_000});
        for (model, dollars) in [("openai/gpt-oss-120b", 0.685), ("openai/gpt-oss-20b", 0.35), ("qwen/qwen3.8-27b", 2.8)] {
            assert!((cost(model, &usage).unwrap() - dollars).abs() < 1e-9, "{model}");
        }
        assert_eq!(cost("openai/gpt-oss-120b", &json!({"prompt_tokens": -5})), None);
        assert_eq!(cost("other", &usage), None);
    }
}
