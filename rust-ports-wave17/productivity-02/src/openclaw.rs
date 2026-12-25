//! OpenClaw: questions and conversations with the agents of a Gateway, and a look at what it does.
use crate::{
    gateway::{self, Access, Client, Edge, Mode, Trouble, Way},
    kit::{self, Panel},
    talk::{self, Ask, Job, Question},
    task::{self, Fault, Page, Phase, Run},
};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const INSTALL: &str = "https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/";
const REDRAW: Duration = Duration::from_millis(220);
/// How long the last overview is worth showing when the Gateway cannot be reached.
const OVERVIEW_AGE: i64 = 7 * 24 * 60 * 60 * 1000;
const MAX_ROWS: usize = 100;

/// Ready-made requests for a selected text: id, title, what the agent is told.
const REQUESTS: [(&str, &str, &str); 10] = [
    ("explain", "Explain", "Explain what this text means, in plain words and without assuming special knowledge."),
    ("summarize", "Summarize", "Give me the main points of this text in a few sentences."),
    ("fix-grammar", "Fix Spelling and Grammar", "Correct the spelling, grammar and punctuation of this text. Change nothing else and answer with the corrected text only."),
    ("improve", "Improve Writing", "Rewrite this text so that it is clearer and reads better. Keep its meaning, language and tone, and answer with the new text only."),
    ("simplify", "Simplify", "Rewrite this text with short sentences and common words, in the same language. Answer with the new text only."),
    ("expand", "Expand", "Make this text longer with useful detail that fits it, in the same language and tone. Answer with the new text only."),
    ("translate", "Translate to English", "Translate this text into natural English. Answer with the translation only."),
    ("code-explain", "Explain Code", "Say what this code does, step by step, and point out what is easy to miss."),
    ("code-review", "Review Code", "Review this code. List bugs, risks and useful improvements, the most important first."),
    ("bullet-points", "Turn Into Bullet Points", "Turn this text into a short list of bullet points in the same language. Answer with the list only."),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "open-webchat" if op != "extension:run-command" => Ok(sdk::unchanged()),
        "open-webchat" => {
            let target = gateway::target(&payload["preferences"]).await.map_err(|t| t.text)?;
            ui::open_url(ctx, &target.web()).await
        }
        "chat" => chat(ctx, op, payload, state).await,
        // A session of the overview was opened as a conversation.
        "control-center" if state["inside"] == true && op != "extension:run-command" => chat(ctx, op, payload, state).await,
        "ask" | "clipboard" | "selected-text" => question(ctx, command, op, payload, state).await,
        _ => monitor(ctx, command, op, payload, state).await,
    }
}

// ---- Work in the background

enum Work {
    /// A message for a new conversation, and its name.
    Ask { message: String, label: String },
    Status,
    Overview,
    Logs,
    History { chat: String },
}

/// Starts the work of this session. With `sign_in` the browser opens for Cloudflare Access first.
fn launch(ctx: &ExtensionContext, payload: &Value, state: &mut Value, work: Work, sign_in: bool) -> Result<(), String> {
    state["signing"] = json!(sign_in);
    let preferences = payload["preferences"].clone();
    task::start(ctx, payload, move |ctx, run| async move {
        let work = async {
            if sign_in {
                gateway::sign_in(&preferences).await?;
            }
            perform(&ctx, &run, &preferences, work).await
        };
        work.await.map_err(|trouble| {
            match &trouble.way {
                Way::Approve(id) => run.add("approve", gateway::approval(id)),
                Way::SignIn => run.add("way", "sign-in"),
                Way::Install => run.add("way", "install"),
                Way::Settings | Way::Retry => {}
            }
            trouble.into()
        })
    })
    .map(|_| ())
}

async fn perform(ctx: &ExtensionContext, run: &Run, preferences: &Value, work: Work) -> Result<(), Trouble> {
    match work {
        Work::Ask { message, label } => {
            let mut client = gateway::connect(ctx, preferences, Access::Normal).await?;
            let agent = client.agent().to_owned();
            let session = client.create_session(&label, &agent).await?;
            let redraw = Redraw::new(ctx);
            client.ask(&session, &agent, &message, &|text| { run.put(text)?; redraw.now(); Ok(()) }).await
        }
        Work::Status => {
            let target = gateway::target(preferences).await?;
            run.add("url", target.shown());
            run.add("mode", target.mode.label());
            run.add("access", match target.edge {
                Edge::Open => "",
                Edge::Browser => "Browser sign-in",
                Edge::Service { .. } => "Service token",
            });
            run.add("agent", target.agent);
            let client = gateway::connect(ctx, preferences, Access::Normal).await?;
            run.add("about", client.about());
            client.close().await;
            Ok(())
        }
        Work::Overview => {
            let address = gateway::target(preferences).await?.address();
            let mut client = gateway::connect(ctx, preferences, Access::Normal).await?;
            let overview = overview(&mut client).await?;
            client.close().await;
            run.add("overview", overview.clone());
            let saved = json!({"address": address, "at": chrono::Utc::now().timestamp_millis(), "overview": overview});
            // Without the copy only the next start is slower.
            let _ = sdk::update_store(ctx, "overview", move |store| { *store = saved; Ok(()) }).await;
            Ok(())
        }
        Work::Logs => {
            let mut client = gateway::connect(ctx, preferences, Access::Local).await?;
            let reply = client.request("logs.tail", json!({"limit": 80, "maxBytes": 256 * 1024})).await?;
            client.close().await;
            let lines = reply["lines"].as_array().ok_or("The Gateway sent logs Tezbar could not read.")?;
            let lines: Vec<String> = lines.iter().rev().take(80).filter_map(|l| l.as_str()).map(|l| ui::bounded(l, 8_000)).filter(|l| !l.trim().is_empty()).collect();
            run.add("logs", json!({"lines": lines, "cut": reply["truncated"] == true}));
            Ok(())
        }
        Work::History { chat } => history(ctx, preferences, &chat).await,
    }
}

/// Redraws while an answer grows, but not for every word.
struct Redraw {
    ctx: ExtensionContext,
    last: Mutex<Option<Instant>>,
}

impl Redraw {
    fn new(ctx: &ExtensionContext) -> Self {
        Redraw { ctx: ctx.clone(), last: Mutex::new(None) }
    }

    fn now(&self) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_none_or(|at| at.elapsed() >= REDRAW) {
            *last = Some(Instant::now());
            let _ = self.ctx.invalidate();
        }
    }
}

/// Actions that do the same on every screen. `None` when the verb is another one.
async fn shared(ctx: &ExtensionContext, payload: &Value, state: &Value, verb: &str) -> Result<Option<Value>, String> {
    Ok(Some(match verb {
        "settings" => kit::settings(ctx).await?,
        "install" => ui::open_url(ctx, INSTALL).await?,
        "approve" => {
            let now = task::run(payload).map(|r| r.snapshot().extra).unwrap_or_default();
            ui::copy_text(ctx, ui::text(&now, "approve"), "Command copied").await?
        }
        "web" => {
            let target = gateway::target(&payload["preferences"]).await.map_err(|t| t.text)?;
            ui::open_url(ctx, &target.web()).await?
        }
        "copy-url" => {
            let target = gateway::target(&payload["preferences"]).await.map_err(|t| t.text)?;
            ui::copy_text(ctx, &target.shown(), "Gateway URL copied").await?
        }
        "copy-all" => {
            let answer = task::run(payload).map(|r| r.snapshot().text).unwrap_or_default();
            let text = format!("{}\n\n{}", ui::text(state, "message"), answer.trim());
            ui::copy_text(ctx, &text, "Question and answer copied").await?
        }
        _ => return Ok(None),
    }))
}

/// The way out of the failure of a task: title and verb.
fn way(extra: &Value) -> Option<(&'static str, &'static str)> {
    match (extra["approve"].is_string(), ui::text(extra, "way")) {
        (true, _) => Some(("Copy Approval Command", "approve")),
        (_, "sign-in") => Some(("Sign In to Cloudflare Access", "sign-in")),
        (_, "install") => Some(("Install Cloudflared", "install")),
        _ => None,
    }
}

// ---- One question, one answer

async fn question(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if let Some(reply) = shared(ctx, payload, state, &verb).await? {
        return Ok(reply);
    }
    // The list of requests has no run yet; common() keeps it and a form as they are.
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    match verb.as_str() {
        "start" if command == "ask" => {
            let given = ui::text(&payload["argumentValues"], "question").trim().to_owned();
            if given.is_empty() {
                return form(command, state);
            }
            state["text"] = json!(given);
            send(ctx, payload, state, given, false)?;
        }
        "start" | "clipboard" => {
            let from_clipboard = command == "clipboard" || verb == "clipboard";
            let text = if from_clipboard { kit::clipboard(ctx, kit::MAX_TEXT).await } else { kit::selection(ctx, kit::MAX_TEXT).await };
            match text {
                Ok(text) => state["source"] = json!(text),
                Err(reason) if command == "clipboard" => {
                    let mut view = View::default();
                    let actions = vec![view.act("Try Again", "start", Value::Null)];
                    return Ok(kit::message(view, state, "There is no text to ask about", &reason, actions));
                }
                Err(reason) => return Ok(kit::no_text(state, &reason)),
            }
            return edit(command, state);
        }
        "edit" => {
            task::forget(payload);
            return edit(command, state);
        }
        "submit" if command == "ask" => {
            let text = task::typed(payload, "question", "Type a question first")?;
            state["text"] = json!(text);
            send(ctx, payload, state, text.trim().to_owned(), false)?;
        }
        "submit" => {
            let typed = kit::field(payload, "prompt").trim();
            if typed.len() > kit::MAX_TEXT {
                return Err("This question is too long. Shorten it and try again.".into());
            }
            state["text"] = json!(typed);
            let asked = if typed.is_empty() { "What is this?" } else { typed };
            let message = format!("{asked}\n\nText from the clipboard:\n\n{}", ui::text(state, "source"));
            send(ctx, payload, state, message, false)?;
        }
        "request" => {
            let found = REQUESTS.iter().find(|r| data == r.0).ok_or("This request does not exist")?;
            state["title"] = json!(found.1);
            let message = format!("{}\n\nText:\n\n{}", found.2, ui::text(state, "source"));
            send(ctx, payload, state, message, false)?;
        }
        "again" | "sign-in" => {
            let message = ui::text(state, "message").to_owned();
            send(ctx, payload, state, message, verb == "sign-in")?;
        }
        _ => {}
    }
    let Some(run) = task::run(payload) else { return Ok(sdk::unchanged()) };
    let selected = command == "selected-text";
    let title = match command {
        "ask" => "Ask OpenClaw".to_owned(),
        "clipboard" => "Ask About Clipboard".to_owned(),
        _ => ui::text(state, "title").to_owned(),
    };
    let shape = Page {
        title: &title,
        waiting: if state["signing"] == true { "Finish signing in to Cloudflare Access in your browser…" } else { "Waiting for the agent…" },
        failed: "OpenClaw did not answer",
        copy: if selected { "Copy Result" } else { "Copy Answer" },
        paste: if selected { "Paste Result" } else { "Paste Answer" },
        edit: if selected { "Choose Another Request" } else { "Edit Question" },
        other: way(&run.snapshot().extra),
        more: vec![("Copy Question and Answer", "copy-all")],
        ..Page::default()
    };
    Ok(task::page(state, &run, shape))
}

fn send(ctx: &ExtensionContext, payload: &Value, state: &mut Value, message: String, sign_in: bool) -> Result<(), String> {
    let label = kit::clip(&ui::clean_line(&message, 400), 80);
    state["message"] = json!(message);
    launch(ctx, payload, state, Work::Ask { message, label }, sign_in)
}

fn edit(command: &str, state: &mut Value) -> CoreResult {
    if command == "selected-text" { Ok(requests(state)) } else { form(command, state) }
}

fn form(command: &str, state: &mut Value) -> CoreResult {
    if command == "ask" {
        let field = json!({"id": "question", "title": "Question", "placeholder": "Ask your agent anything"});
        return task::ask_form(state, "Ask OpenClaw", "Ask OpenClaw", field, vec![]);
    }
    let start = kit::clip(ui::text(state, "source").trim(), 1_500);
    let shown = ui::node("Form.Description", json!({"title": "Clipboard", "text": start}), vec![]);
    let field = json!({"id": "prompt", "title": "Question", "placeholder": "What is this?", "optional": true});
    task::ask_form(state, "Ask About Clipboard", "Ask OpenClaw", field, vec![shown])
}

fn requests(state: &mut Value) -> Value {
    let mut view = View::default();
    let settings = view.act("Open Settings", "settings", Value::Null);
    let source = kit::plain(&kit::clip(ui::text(state, "source"), 4_000));
    let rows = REQUESTS.iter().map(|(id, title, prompt)| {
        let actions = vec![view.act(title, "request", *id), settings.clone()];
        let mut row = ui::list_item(id, title, "", None, actions);
        kit::panel(&mut row, &format!("{}\n\n---\n\n{source}", ui::escape_markdown(prompt)), vec![]);
        row
    });
    let rows = rows.collect();
    let props = json!({"navigationTitle": "Process Selected Text", "searchBarPlaceholder": "Search requests", "isShowingDetail": true});
    kit::show(view, state, "Process Selected Text", ui::node("List", props, rows))
}

// ---- Screens about the Gateway: status, overview, logs

async fn monitor(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if let Some(reply) = shared(ctx, payload, state, &verb).await? {
        return Ok(reply);
    }
    let work = || match command {
        "status" => Work::Status,
        "control-center" => Work::Overview,
        _ => Work::Logs,
    };
    let mut notice = None;
    match verb.as_str() {
        "start" => {
            if command == "control-center" {
                state["last"] = json!({"overview": remembered(ctx, payload).await});
            }
            launch(ctx, payload, state, work(), false)?;
        }
        "refresh" | "again" | "sign-in" => {
            keep_last(payload, state);
            launch(ctx, payload, state, work(), verb == "sign-in")?;
        }
        "stop" => {
            task::common(ctx, payload, "stop").await?;
        }
        "scope" => state["scope"] = json!(kit::field(payload, "value")),
        "copy-text" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        "continue" => {
            let id = talk::adopt(ctx, ui::text(&data, "title"), ui::text(&data, "session"), ui::text(&data, "agent")).await?;
            keep_last(payload, state);
            state["inside"] = json!(true);
            enter(ctx, payload, state, &id).await?;
            return conversation(ctx, payload, state).await;
        }
        "restart" | "cleanup" => match maintain(ctx, payload, verb == "restart").await? {
            None => return Ok(sdk::unchanged()),
            Some(done) => {
                notice = Some(done);
                if verb == "cleanup" {
                    keep_last(payload, state);
                    launch(ctx, payload, state, work(), false)?;
                }
            }
        },
        "draw" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let Some(run) = task::run(payload) else { return Ok(sdk::unchanged()) };
    let reply = match command {
        "status" => status_view(state, &run),
        "control-center" => overview_view(state, &run),
        _ => logs_view(state, &run),
    };
    Ok(match notice {
        Some(text) => kit::with_notice(reply, text, true),
        None => reply,
    })
}

/// Keeps what is on the screen while something newer is on its way.
fn keep_last(payload: &Value, state: &mut Value) {
    if let Some(now) = task::run(payload).map(|r| r.snapshot()).filter(|now| now.phase == Phase::Done) {
        state["last"] = now.extra;
    }
}

/// The overview of the last visit, if it is about the same Gateway and not too old.
async fn remembered(ctx: &ExtensionContext, payload: &Value) -> Value {
    let (Ok(saved), Ok(target)) = (sdk::read_store(ctx, "overview").await, gateway::target(&payload["preferences"]).await) else { return Value::Null };
    let age = chrono::Utc::now().timestamp_millis().checked_sub(saved["at"].as_i64().unwrap_or_default());
    let usable = saved["address"] == target.address() && age.is_some_and(|age| (0..OVERVIEW_AGE).contains(&age));
    if usable { saved["overview"].clone() } else { Value::Null }
}

/// What a task found: the new data, or the last one while there is none.
fn found(state: &Value, run: &Run, name: &str) -> (Phase, Value, Value) {
    let now = run.snapshot();
    let data = if now.extra[name].is_null() { state["last"][name].clone() } else { now.extra[name].clone() };
    (now.phase, now.extra, data)
}

/// The usual actions of a screen about the Gateway. The most useful one comes first.
fn tools(view: &mut View, phase: &Phase, extra: &Value) -> Vec<String> {
    let mut actions = vec![];
    match phase {
        Phase::Working => actions.push(view.act("Stop", "stop", Value::Null)),
        Phase::Failed(fault) => {
            actions.extend(way(extra).map(|(title, verb)| view.act(title, verb, Value::Null)));
            if fault.key {
                actions.push(view.act("Open Settings", "settings", Value::Null));
            }
        }
        _ => {}
    }
    if *phase != Phase::Working {
        actions.push(view.act("Refresh", "refresh", Value::Null));
    }
    let settings = view.act("Open Settings", "settings", Value::Null);
    if !actions.contains(&settings) {
        actions.push(settings);
    }
    actions
}

fn waiting(state: &Value) -> &'static str {
    if state["signing"] == true { "Finish signing in to Cloudflare Access in your browser…" } else { "Connecting to the Gateway…" }
}

/// Why there is nothing to show.
fn reason(phase: &Phase, state: &Value) -> (String, String) {
    match phase {
        Phase::Failed(fault) => ("The Gateway is not available".into(), fault.text.clone()),
        Phase::Stopped => ("Stopped".into(), "Refresh to connect again.".into()),
        _ => (waiting(state).into(), String::new()),
    }
}

fn status_view(state: &mut Value, run: &Run) -> Value {
    let (phase, extra, about) = found(state, run, "about");
    let mut view = View::default();
    let mut actions = tools(&mut view, &phase, &extra);
    let mut rows = vec![];
    let mut add = |title: &str, text: String| {
        if !text.is_empty() {
            rows.push(kit::label("Detail", title, &text));
        }
    };
    add("Connection", ui::text(&extra, "mode").to_owned());
    add("Gateway", ui::text(&extra, "url").to_owned());
    add("Cloudflare Access", ui::text(&extra, "access").to_owned());
    add("Agent", ui::text(&extra, "agent").to_owned());
    if !ui::text(&extra, "url").is_empty() {
        actions.push(view.act("Copy Gateway URL", "copy-url", Value::Null));
        actions.push(view.act("Open Control UI", "web", Value::Null));
    }
    let markdown = if phase == Phase::Done {
        add("OpenClaw", ui::text(&about, "version").to_owned());
        add("Protocol", about["protocol"].as_u64().map(|n| n.to_string()).unwrap_or_default());
        add("Connected Clients", about["clients"].as_u64().map(|n| n.to_string()).unwrap_or_default());
        add("Answer Time", about["latency"].as_u64().map(|n| format!("{n} ms")).unwrap_or_default());
        if about["healthy"] == true {
            "# Connected\n\nThe Gateway is running and reports no problem.".to_owned()
        } else {
            "# Connected\n\nThe Gateway answers, but does not report that it is healthy.".to_owned()
        }
    } else {
        let (title, text) = reason(&phase, state);
        format!("# {}\n\n{}", ui::escape_markdown(&title), ui::escape_markdown(&text))
    };
    let props = json!({"navigationTitle": "Gateway Status", "isLoading": phase == Phase::Working, "markdown": markdown, "actionIds": actions});
    let mut root = ui::node("Detail", props, vec![]);
    if !rows.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    }
    kit::show(view, state, "Gateway Status", root)
}

// ---- The overview

/// The first of these fields that says something, as one line.
fn first(value: &Value, names: &[&str]) -> String {
    let line = |name: &&str| {
        let found = &value[*name];
        let text = found.as_str().map(str::to_owned).or_else(|| found.is_number().then(|| found.to_string()))?;
        Some(ui::clean_line(&text, 2_000)).filter(|t| !t.is_empty())
    };
    kit::clip(&names.iter().find_map(line).unwrap_or_default(), 300)
}

/// A moment in milliseconds, seconds or as ISO text.
fn moment(value: &Value) -> i64 {
    match value.as_i64() {
        Some(n) if (1..100_000_000_000).contains(&n) => n.saturating_mul(1000),
        Some(n) => n.max(0),
        None => value.as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map_or(0, |t| t.timestamp_millis()),
    }
}

fn last_of(value: &Value, names: &[&str]) -> i64 {
    names.iter().map(|name| moment(&value[*name])).find(|at| *at > 0).unwrap_or_default()
}

/// One row, as it is drawn and remembered. Facts without a value are left out.
struct Entry<'a> {
    scope: &'a str,
    id: String,
    title: String,
    status: String,
    at: i64,
    facts: Vec<(&'a str, String)>,
    text: String,
}

impl Entry<'_> {
    fn value(self) -> Value {
        let facts: Vec<Value> = self.facts.into_iter().filter(|(_, text)| !text.is_empty()).map(|(name, text)| json!([name, text])).collect();
        let title = if self.title.is_empty() { self.id.clone() } else { self.title };
        json!({"scope": self.scope, "id": self.id, "title": title, "status": self.status, "at": self.at, "facts": facts, "text": self.text})
    }
}

fn long(value: &Value, names: &[&str]) -> String {
    names.iter().map(|name| ui::bounded(ui::text(value, name), 4_000)).find(|t| !t.trim().is_empty()).unwrap_or_default()
}

fn count(value: &Value) -> String {
    kit::number(value).filter(|n| *n > 0.0).map(|n| format!("{n:.0}")).unwrap_or_default()
}

fn money(value: &Value) -> String {
    kit::number(value).filter(|n| *n > 0.0).map(|n| format!("${n:.4}")).unwrap_or_default()
}

fn task_row(task: &Value) -> Value {
    let session = first(task, &["childSessionKey", "sessionKey"]);
    let changes = &task["diffStat"];
    let files = count(&changes["files"]);
    let or_zero = |name: &str| changes[name].as_u64().unwrap_or_default();
    let mut row = Entry {
        scope: "tasks",
        id: first(task, &["id"]),
        title: first(task, &["title", "kind"]),
        status: first(task, &["status"]),
        at: last_of(task, &["updatedAt"]),
        facts: vec![
            ("Agent", first(task, &["agentId"])),
            ("Runtime", first(task, &["runtime"])),
            ("Last Tool", first(task, &["lastToolName"])),
            ("Tool Calls", count(&task["toolUseCount"])),
            ("Changed Files", if files.is_empty() { files } else { format!("{files} (+{} −{})", or_zero("added"), or_zero("removed")) }),
            ("Session", session.clone()),
            ("Task ID", first(task, &["id"])),
        ],
        text: [long(task, &["error"]), long(task, &["progressSummary", "lastActivity", "terminalSummary"])].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n"),
    }
    .value();
    row["session"] = json!(session);
    row["agent"] = json!(first(task, &["agentId"]));
    row["copy"] = json!(["Copy Task ID", first(task, &["id"])]);
    row
}

fn session_row(session: &Value) -> Value {
    let key = ui::bounded(ui::text(session, "key"), 512);
    let model = [first(session, &["activeModelProvider", "modelProvider"]), first(session, &["activeModel", "model"])];
    let mut row = Entry {
        scope: "sessions",
        id: key.clone(),
        title: first(session, &["displayName", "label", "derivedTitle", "autoLabel", "key"]),
        status: if session["unread"] == true { "Unread".into() } else if session["pinned"] == true { "Pinned".into() } else { first(session, &["status"]) },
        at: last_of(session, &["lastInteractionAt", "lastActivityAt", "updatedAt"]),
        facts: vec![
            ("Agent", first(session, &["agentId"])),
            ("Model", model.into_iter().filter(|m| !m.is_empty()).collect::<Vec<_>>().join(" / ")),
            ("Channel", first(session, &["channel"])),
            ("Kind", first(session, &["kind"])),
            ("Permissions", first(session, &["permissionMode"])),
            ("Tokens", count(&session["totalTokens"])),
            ("Estimated Cost", money(&session["estimatedCostUsd"])),
            ("Session", key.clone()),
        ],
        text: long(session, &["lastMessagePreview"]),
    }
    .value();
    row["agent"] = json!(first(session, &["agentId"]));
    row["copy"] = json!(["Copy Session Key", key]);
    row["session"] = json!(key);
    row
}

fn agent_row(agent: &Value, usual: &str) -> Value {
    let id = first(agent, &["id"]);
    let name = Some(first(&agent["identity"], &["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| first(agent, &["name", "id"]));
    let emoji = first(&agent["identity"], &["emoji"]);
    Entry {
        scope: "agents",
        title: format!("{emoji} {name}").trim().to_owned(),
        status: if !usual.is_empty() && id == usual { "Default".into() } else { String::new() },
        at: 0,
        facts: vec![
            ("Model", first(&agent["model"], &["primary"])),
            ("Runtime", first(&agent["agentRuntime"], &["id"])),
            ("Permissions", first(agent, &["defaultPermissionMode"])),
            ("Agent ID", id.clone()),
        ],
        text: String::new(),
        id,
    }
    .value()
}

fn node_row(node: &Value) -> Value {
    let id = first(node, &["nodeId", "id"]);
    let abilities: Vec<&str> = [&node["commands"], &node["caps"]].into_iter().flat_map(kit::list).filter_map(Value::as_str).take(100).collect();
    Entry {
        scope: "system",
        title: first(node, &["displayName", "name", "hostname", "nodeId", "id"]),
        status: if node["connected"] == true { "Connected".into() } else { "Offline".into() },
        at: last_of(node, &["lastSeenAtMs", "lastSeenAt"]),
        facts: vec![
            ("Type", "Device".into()),
            ("Platform", first(node, &["platform", "deviceFamily"])),
            ("Version", first(node, &["version", "clientVersion"])),
            ("Can Do", kit::clip(&ui::clean_line(&abilities.join(", "), 1_000), 300)),
            ("Device ID", id.clone()),
        ],
        text: String::new(),
        id: format!("node-{id}"),
    }
    .value()
}

fn channel_rows(channels: &Value) -> Vec<Value> {
    let accounts = channels["channelAccounts"].as_object();
    let mut names: Vec<&str> = kit::list(&channels["channelOrder"]).iter().filter_map(Value::as_str).collect();
    names.extend(accounts.into_iter().flatten().map(|(name, _)| name.as_str()).filter(|n| !kit::list(&channels["channelOrder"]).iter().any(|o| o == n)));
    let row = |channel: &str, account: &Value| {
        let id = first(account, &["accountId"]);
        let label = Some(first(&channels["channelLabels"], &[channel])).filter(|l| !l.is_empty()).unwrap_or_else(|| ui::clean_line(channel, 300));
        let status = match (account["connected"].as_bool(), account["running"].as_bool(), account["configured"].as_bool()) {
            (Some(true), ..) => "Connected",
            (None, Some(true), _) => "Running",
            (_, _, Some(false)) => "Not Set Up",
            _ => "Offline",
        };
        Entry {
            scope: "system",
            title: label,
            status: status.into(),
            at: last_of(account, &["lastRunActivityAt", "lastTransportActivityAt", "lastConnectedAt"]),
            facts: vec![("Type", "Channel".into()), ("Account", first(account, &["name", "accountId"])), ("Active Runs", count(&account["activeRuns"]))],
            text: long(account, &["lastError"]),
            id: format!("channel-{}-{id}", ui::clean_line(channel, 100)),
        }
        .value()
    };
    names.iter().flat_map(|name| kit::list(&channels["channelAccounts"][*name]).iter().map(|account| row(name, account))).collect()
}

fn usage_row(usage: &Value) -> Value {
    let totals = if usage["totals"].is_object() { &usage["totals"] } else { usage };
    let either = |names: &[&str]| names.iter().map(|n| &totals[*n]).find(|v| kit::number(v).is_some()).cloned().unwrap_or_default();
    let (cost, tokens) = (money(&either(&["totalCost", "totalCostUsd", "cost"])), count(&either(&["totalTokens", "tokens"])));
    let days = if usage["daily"].as_array().is_some_and(|d| !d.is_empty()) { json!(kit::list(&usage["daily"]).len()) } else { usage["days"].clone() };
    let period = [first(usage, &["startDate", "start"]), first(usage, &["endDate", "end"])];
    Entry {
        scope: "overview",
        id: "usage".into(),
        title: "Usage".into(),
        status: if cost.is_empty() { "No Cost".into() } else { cost.clone() },
        at: 0,
        facts: vec![
            ("Cost", cost),
            ("Tokens", tokens),
            ("Question Tokens", count(&either(&["inputTokens", "input"]))),
            ("Answer Tokens", count(&either(&["outputTokens", "output"]))),
            ("Days", count(&days)),
            ("Period", period.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" – ")),
        ],
        text: String::new(),
    }
    .value()
}

/// Everything the overview shows. What the Gateway does not tell is named as an issue.
async fn overview(client: &mut Client) -> Result<Value, Trouble> {
    let agent = client.agent().to_owned();
    let calls = vec![
        ("tasks.list", json!({"limit": 30, "sortBy": "updatedAt"})),
        ("sessions.list", json!({
            "limit": 30, "archived": false, "configuredAgentsOnly": true, "includeDerivedTitles": true,
            "includeLastMessage": true, "ownerFirst": true, "sortBy": "lastInteractionAt",
        })),
        ("agents.list", json!({})),
        ("node.list", json!({})),
        ("channels.status", json!({"probe": false})),
        ("usage.cost", json!({"agentId": agent})),
    ];
    let answers = client.batch(calls).await?;
    let names = ["Tasks", "Sessions", "Agents", "Devices", "Channels", "Usage"];
    let issues: Vec<Value> = names.iter().zip(&answers).filter_map(|(name, a)| Some(json!([name, a.as_ref().err()?.text]))).collect();
    let mut parts = answers.into_iter().map(Result::unwrap_or_default);
    let mut next = || parts.next().unwrap_or_default();
    let (tasks, sessions, agents, nodes, channels, usage) = (next(), next(), next(), next(), next(), next());
    let about = client.about();
    let gateway = Entry {
        scope: "overview",
        id: "gateway".into(),
        title: "Gateway".into(),
        status: if about["healthy"] == true { "Healthy".into() } else { "Needs Attention".into() },
        at: 0,
        facts: vec![
            ("OpenClaw", first(&about, &["version"])),
            ("Answer Time", format!("{} ms", about["latency"])),
            ("Connected Clients", first(&about, &["clients"])),
            ("Tasks", kit::list(&tasks["tasks"]).len().to_string()),
            ("Sessions", Some(first(&sessions, &["totalCount"])).filter(|n| !n.is_empty()).unwrap_or_else(|| kit::list(&sessions["sessions"]).len().to_string())),
            ("Agents", kit::list(&agents["agents"]).len().to_string()),
        ],
        text: String::new(),
    };
    let mut rows = vec![gateway.value()];
    if usage.is_object() {
        rows.push(usage_row(&usage));
    }
    let usual = first(&agents, &["defaultId"]);
    let nodes = if nodes.is_array() { &nodes } else { &nodes["nodes"] };
    rows.extend(kit::list(&tasks["tasks"]).iter().take(MAX_ROWS).map(task_row));
    rows.extend(kit::list(&sessions["sessions"]).iter().take(MAX_ROWS).map(session_row));
    rows.extend(kit::list(&agents["agents"]).iter().take(MAX_ROWS).map(|a| agent_row(a, &usual)));
    rows.extend(kit::list(nodes).iter().take(MAX_ROWS).map(node_row));
    rows.extend(channel_rows(&channels).into_iter().take(MAX_ROWS));
    Ok(json!({"rows": rows, "issues": issues, "at": chrono::Utc::now().timestamp_millis()}))
}

const SCOPES: [(&str, &str); 6] =
    [("all", "Everything"), ("overview", "Overview"), ("tasks", "Tasks"), ("sessions", "Sessions"), ("agents", "Agents"), ("system", "Devices and Channels")];

fn overview_view(state: &mut Value, run: &Run) -> Value {
    let (phase, extra, data) = found(state, run, "overview");
    let mut view = View::default();
    let base = tools(&mut view, &phase, &extra);
    let web = view.act("Open Control UI", "web", Value::Null);
    let copy_url = view.act("Copy Gateway URL", "copy-url", Value::Null);
    let scope = SCOPES.iter().map(|s| s.0).find(|s| state["scope"] == *s).unwrap_or("all");
    let mut sections = vec![];

    let mut issues = vec![];
    if let (Phase::Failed(fault), false) = (&phase, data.is_null()) {
        let at = kit::local_time(&data["at"]).unwrap_or_default();
        issues.push(("Could not refresh".to_owned(), format!("{}\n\nThis is what the Gateway told on {at}.", fault.text)));
    }
    issues.extend(kit::list(&data["issues"]).iter().map(|i| (format!("{} could not be loaded", i[0].as_str().unwrap_or_default()), i[1].as_str().unwrap_or_default().to_owned())));
    let shown: Vec<Value> = issues.iter().enumerate().map(|(at, (title, text))| {
        let mut row = ui::list_item(&format!("issue-{at}"), title, "", None, base.clone());
        kit::panel(&mut row, &ui::escape_markdown(text), vec![]);
        row
    }).collect();
    if !shown.is_empty() {
        sections.push(ui::section("Notes", shown));
    }

    let mut ids = std::collections::HashSet::new();
    for (name, title) in SCOPES.iter().skip(1).filter(|s| scope == "all" || scope == s.0) {
        let mut rows = vec![];
        for entry in kit::list(&data["rows"]).iter().filter(|r| r["scope"] == *name) {
            let id = format!("{name}-{}", ui::text(entry, "id"));
            if !ids.insert(id.clone()) {
                continue;
            }
            let mut actions = vec![];
            if !ui::text(entry, "session").is_empty() {
                let to = json!({"session": entry["session"], "agent": entry["agent"], "title": entry["title"]});
                actions.push(view.button("action", "Continue Session", "continue", to));
            }
            if let (Some(title), Some(text)) = (entry["copy"][0].as_str(), entry["copy"][1].as_str()) {
                actions.push(view.act(title, "copy-text", text));
            }
            actions.extend(base.iter().cloned());
            actions.extend([web.clone(), copy_url.clone()]);
            let mut row = ui::list_item(&id, ui::text(entry, "title"), "", None, actions);
            let time = kit::local_time(&entry["at"]).unwrap_or_default();
            kit::accessories(&mut row, &[ui::text(entry, "status"), &time]);
            let facts = kit::list(&entry["facts"]).iter();
            row["props"]["keywords"] = json!(facts.clone().filter_map(|f| f[1].as_str()).collect::<Vec<_>>());
            let facts = facts.map(|f| kit::label("List.Item.Detail", f[0].as_str().unwrap_or_default(), f[1].as_str().unwrap_or_default()));
            kit::panel(&mut row, &kit::plain(ui::text(entry, "text")), facts.collect());
            rows.push(row);
        }
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }

    let any = !sections.is_empty();
    if !any {
        let (title, text) = if data.is_null() { reason(&phase, state) } else { ("Nothing here".into(), "The Gateway has nothing of this kind right now.".into()) };
        sections.push(ui::empty("List.EmptyView", &title, &text, &base));
    }
    let mut props = json!({"navigationTitle": "OpenClaw Control Center", "searchBarPlaceholder": "Search tasks, sessions, agents and more", "isLoading": phase == Phase::Working, "isShowingDetail": any, "actionIds": base});
    if !data.is_null() {
        let hook = view.hook("scope", Value::Null);
        let options = SCOPES.iter().map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
        props["searchBarAccessory"] = ui::node("List.Dropdown", json!({"tooltip": "What to show", "value": scope, "actionId": hook}), options);
    }
    kit::show(view, state, "OpenClaw Control Center", ui::node("List", props, sections))
}

// ---- Logs and maintenance of the Gateway on this computer

/// Level, time and message of a record. OpenClaw writes one JSON object for each.
fn record(line: &str) -> (String, i64, String) {
    let value: Value = serde_json::from_str(line).unwrap_or_default();
    if !value.is_object() {
        return (String::new(), 0, ui::clean_line(line, 1_000));
    }
    let level = Some(first(&value, &["level", "logLevelName"])).filter(|l| !l.is_empty()).unwrap_or_else(|| first(&value["_meta"], &["logLevelName"]));
    let at = Some(last_of(&value, &["time", "ts", "timestamp"])).filter(|at| *at > 0).unwrap_or_else(|| moment(&value["_meta"]["date"]));
    let text = first(&value, &["message", "msg", "2", "1", "0"]);
    (level, at, if text.is_empty() { ui::clean_line(line, 1_000) } else { text })
}

fn logs_view(state: &mut Value, run: &Run) -> Value {
    let (phase, extra, data) = found(state, run, "logs");
    let mut view = View::default();
    let mut base = tools(&mut view, &phase, &extra);
    if phase == Phase::Done {
        base.push(view.act("Request Gateway Restart…", "restart", Value::Null));
        base.push(view.act("Run Session Cleanup…", "cleanup", Value::Null));
    }
    let mut rows: Vec<Value> = kit::list(&data["lines"]).iter().filter_map(Value::as_str).enumerate().map(|(at, line)| {
        let actions = std::iter::once(view.act("Copy Log Record", "copy-text", line)).chain(base.iter().cloned()).collect();
        let (level, time, text) = record(line);
        let mut row = ui::list_item(&format!("record-{at}"), &kit::clip(&text, 200), "", None, actions);
        kit::accessories(&mut row, &[&level, &kit::local_time(&json!(time)).unwrap_or_default()]);
        kit::panel(&mut row, &kit::plain(line), vec![]);
        row
    }).collect();
    let any = !rows.is_empty();
    if let (Phase::Failed(fault), true) = (&phase, any) {
        let mut row = ui::list_item("issue", "Could not refresh", "", None, base.clone());
        kit::panel(&mut row, &ui::escape_markdown(&fault.text), vec![]);
        rows.insert(0, row);
    }
    if !any {
        let (title, text) = if phase == Phase::Done { ("No log records".into(), "The Gateway has written nothing yet.".into()) } else { reason(&phase, state) };
        rows.push(ui::empty("List.EmptyView", &title, &text, &base));
    }
    let title = if data["cut"] == true { "Latest Records (shortened)" } else { "Latest Records" };
    let children = if any { vec![ui::section(title, rows)] } else { rows };
    let props = json!({"navigationTitle": "Local OpenClaw Gateway", "searchBarPlaceholder": "Search the log", "isLoading": phase == Phase::Working, "isShowingDetail": any, "actionIds": base});
    kit::show(view, state, "Local OpenClaw Gateway", ui::node("List", props, children))
}

/// Restarts the local Gateway or tidies up its sessions, after a confirmation. `None` when the user
/// did not want it.
async fn maintain(ctx: &ExtensionContext, payload: &Value, restart: bool) -> Result<Option<&'static str>, String> {
    let target = gateway::target(&payload["preferences"]).await.map_err(|t| t.text)?;
    if target.mode != Mode::Local {
        return Err("Maintenance works with a Gateway on this computer only".into());
    }
    let agreed = if restart {
        kit::confirm(ctx, "Restart the OpenClaw Gateway?", "Agents that are working now can be interrupted, and all apps lose their connection for a moment.", "Restart").await?
    } else {
        let body = format!("OpenClaw removes old and broken session records of the agent “{}” by its own rules. This cannot be undone.", ui::clean_line(&target.agent, 100));
        kit::confirm(ctx, "Clean up the sessions?", &body, "Clean Up").await?
    };
    if !agreed {
        return Ok(None);
    }
    let work = async {
        let mut client = gateway::connect(ctx, &payload["preferences"], Access::Maintenance).await?;
        if restart {
            if client.supports("gateway.restart.preflight") {
                client.request("gateway.restart.preflight", json!({})).await?;
            }
            client.request("gateway.restart.request", json!({"reason": "Requested in Tezbar"})).await?;
        } else {
            client.request("sessions.cleanup", json!({"agent": target.agent, "allAgents": false})).await?;
        }
        client.close().await;
        Ok::<_, Trouble>(())
    };
    work.await.map_err(|trouble| trouble.text)?;
    Ok(Some(if restart { "The Gateway was asked to restart" } else { "The sessions were cleaned up" }))
}

// ---- Conversations

/// Opens a conversation and asks the Gateway for what was said in it elsewhere.
async fn enter(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: &str) -> Result<(), String> {
    state["chat"] = json!(id);
    state["screen"] = json!("chat");
    // What was typed to find the conversation is not a message.
    talk::use_draft(state);
    task::forget(payload);
    let has_session = !id.is_empty() && talk::find(&talk::load(ctx).await?, id).is_some_and(|c| !ui::text(c, "session").is_empty());
    if has_session && !talk::working(payload) {
        launch(ctx, payload, state, Work::History { chat: id.to_owned() }, false)?;
    }
    Ok(())
}

/// The turns of a conversation as the Gateway knows it.
fn past(messages: &[Value]) -> Vec<Value> {
    let mut turns: Vec<Value> = vec![];
    for (at, entry) in messages.iter().enumerate() {
        let message = if entry["message"].is_object() { &entry["message"] } else { entry };
        let text = kit::clip(gateway::words(message).trim(), talk::MAX_TEXT);
        if text.is_empty() {
            continue;
        }
        let created = last_of(message, &["timestamp", "createdAt", "createdAtMs", "ts"]);
        let turn = |asked: &str, answer: &str| json!({"id": format!("past-{at}"), "asked": asked, "answer": answer, "status": "done", "created": created});
        match (ui::text(message, "role"), turns.last_mut()) {
            ("user", _) => turns.push(turn(&text, "")),
            // An agent often answers in several messages.
            ("assistant", Some(last)) => {
                let before = ui::text(last, "answer").to_owned();
                last["answer"] = json!(if before.is_empty() { text } else { kit::clip(&format!("{before}\n\n{text}"), talk::MAX_TEXT) });
            }
            ("assistant", None) => turns.push(turn("", &text)),
            _ => {}
        }
    }
    let extra = turns.len().saturating_sub(100);
    turns.split_off(extra)
}

async fn history(ctx: &ExtensionContext, preferences: &Value, id: &str) -> Result<(), Trouble> {
    let store = talk::load(ctx).await?;
    let Some(chat) = talk::find(&store, id) else { return Ok(()) };
    let (session, agent, updated) = (ui::text(chat, "session"), ui::text(chat, "agent"), chat["updated"].clone());
    let mut client = gateway::connect(ctx, preferences, Access::Normal).await?;
    let agent = if agent.is_empty() { client.agent().to_owned() } else { agent.to_owned() };
    let reply = client.request("chat.history", json!({"sessionKey": session, "agentId": agent, "limit": 1000, "maxChars": 500_000})).await?;
    client.close().await;
    let turns = past(kit::list(&reply["messages"]));
    if turns.is_empty() {
        return Ok(());
    }
    let id = id.to_owned();
    talk::change(ctx, move |store| {
        // A message that was sent in the meantime is newer than this.
        if let Some(chat) = talk::find_mut(store, &id).filter(|c| c["updated"] == updated && !talk::turns(c).iter().any(|t| t["status"] == "working")) {
            chat["turns"] = json!(turns);
        }
    })
    .await?;
    Ok(())
}

fn service(ctx: ExtensionContext, run: Arc<talk::Run>, question: Question) -> Job {
    Box::pin(async move {
        let answer = async {
            let store = talk::load(&ctx).await?;
            let chat = talk::find(&store, &question.chat).cloned().unwrap_or_default();
            let mut client = gateway::connect(&ctx, &question.preferences, Access::Normal).await?;
            let agent = Some(ui::text(&chat, "agent")).filter(|a| !a.is_empty()).unwrap_or(client.agent()).to_owned();
            let mut session = ui::text(&chat, "session").to_owned();
            if session.is_empty() {
                session = client.create_session(ui::text(&chat, "title"), &agent).await?;
                let (key, own, id) = (session.clone(), agent.clone(), question.chat.clone());
                talk::change(&ctx, move |store| {
                    if let Some(chat) = talk::find_mut(store, &id) {
                        chat["session"] = json!(key);
                        chat["agent"] = json!(own);
                    }
                })
                .await?;
            }
            let redraw = Redraw::new(&ctx);
            client.ask(&session, &agent, &question.text, &|text| { run.put(text)?; redraw.now(); Ok(()) }).await
        };
        answer.await.map_err(|trouble: Trouble| Fault::from(trouble))
    })
}

async fn chat(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:dispose-session" => {
            task::forget(payload);
            return talk::dispose(ctx, payload).await;
        }
        "extension:run-command" => {
            task::forget(payload);
            *state = json!({});
        }
        "extension:load-more" => return Ok(sdk::unchanged()),
        "extension:search-text-changed" => talk::typed(state, payload),
        // A form that is being filled in stays.
        "extension:refresh-session" if state["screen"] == "compose" => return Ok(sdk::unchanged()),
        _ => {}
    }
    let (verb, data) = match op {
        "extension:run-command" => ("start".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => Default::default(),
    };
    if let Some(reply) = shared(ctx, payload, state, &verb).await? {
        return Ok(reply);
    }
    let own = ui::text(state, "chat").to_owned();
    let given = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "start" => {
            talk::open(ctx).await?;
        }
        "open" => enter(ctx, payload, state, given).await?,
        "list" => {
            // An answer that is still arriving goes on; it is saved when it is complete.
            task::forget(payload);
            if state["inside"] == true {
                state["inside"] = json!(false);
                state["screen"] = Value::Null;
                launch(ctx, payload, state, Work::Overview, false)?;
                let Some(run) = task::run(payload) else { return Ok(sdk::unchanged()) };
                return Ok(overview_view(state, &run));
            }
            state["screen"] = Value::Null;
            talk::use_draft(state);
            state["search"] = json!("");
        }
        "send" => match talk::draft(state) {
            Some(text) => {
                post(ctx, payload, state, &text).await?;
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
            post(ctx, payload, state, &text).await?;
            state["screen"] = json!("chat");
        }
        "compose-back" => state["screen"] = json!("chat"),
        "again" => {
            let store = talk::load(ctx).await?;
            let asked = talk::find(&store, &own).and_then(|c| talk::turns(c).iter().find(|t| t["id"] == given));
            if let Some(asked) = asked.map(|t| ui::text(t, "asked").to_owned()) {
                post(ctx, payload, state, &asked).await?;
            }
        }
        "stop" => {
            if let Some(run) = talk::run(payload) {
                run.stop().await;
            }
        }
        "reload" | "sign-in" => {
            if talk::working(payload) {
                return Err("An answer is still arriving. Wait, or stop it first.".into());
            }
            task::forget(payload);
            launch(ctx, payload, state, Work::History { chat: own }, verb == "sign-in")?;
        }
        "copy" | "copy-asked" | "copy-session" | "copy-chat" => {
            let store = talk::load(ctx).await?;
            let chat = talk::find(&store, &own).ok_or("This conversation no longer exists")?;
            let turn = talk::turns(chat).iter().find(|t| t["id"] == given).unwrap_or(&Value::Null);
            let (text, done) = match verb.as_str() {
                "copy" => (ui::text(turn, "answer").to_owned(), "Answer copied"),
                "copy-asked" => (ui::text(turn, "asked").to_owned(), "Message copied"),
                "copy-session" => (ui::text(chat, "session").to_owned(), "Session key copied"),
                _ => (transcript(chat), "Conversation copied"),
            };
            return ui::copy_text(ctx, text.trim(), done).await;
        }
        "remove" => {
            if !kit::confirm(ctx, "Remove this conversation?", "It disappears from this list. The Gateway keeps its session.", "Remove").await? {
                return Ok(sdk::unchanged());
            }
            talk::remove(ctx, payload, given).await?;
            state["screen"] = Value::Null;
            return Ok(kit::with_notice(chats_view(ctx, payload, state).await?, "Conversation removed", true));
        }
        _ => {}
    }
    if state["screen"].is_string() { conversation(ctx, payload, state).await } else { chats_view(ctx, payload, state).await }
}

async fn post(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str) -> Result<(), String> {
    let chat = ui::text(state, "chat").to_owned();
    // The Gateway knows what was said before.
    let ask = Ask { chat: &chat, text, again: None, model: "", context: 0 };
    let id = talk::post(ctx, payload, ask, service).await?;
    task::forget(payload);
    state["chat"] = json!(id);
    Ok(())
}

fn transcript(chat: &Value) -> String {
    let said = |who: &str, text: &str| if text.trim().is_empty() { None } else { Some(format!("{who}:\n{}", text.trim())) };
    let parts = talk::turns(chat).iter().flat_map(|turn| [said("You", ui::text(turn, "asked")), said("OpenClaw", ui::text(turn, "answer"))]);
    parts.flatten().collect::<Vec<_>>().join("\n\n")
}

async fn chats_view(ctx: &ExtensionContext, _payload: &Value, state: &mut Value) -> CoreResult {
    let store = talk::load(ctx).await?;
    let mut view = View::default();
    let wanted = ui::text(state, "search").trim().to_lowercase();
    let settings = view.act("Open Settings", "settings", Value::Null);
    let web = view.act("Open Control UI", "web", Value::Null);
    let start = vec![view.act("Start Conversation", "open", ""), web.clone(), settings.clone()];
    let mut fresh = ui::list_item("new", "New Conversation", "", None, start.clone());
    kit::panel(&mut fresh, "Begins a new session with your OpenClaw agent.", vec![]);
    let rows: Vec<Value> = talk::chats(&store)
        .iter()
        .filter(|c| wanted.is_empty() || ui::text(c, "title").to_lowercase().contains(&wanted))
        .map(|chat| {
            let id = ui::text(chat, "id");
            let actions = vec![view.act("Open Conversation", "open", id), start[0].clone(), web.clone(), settings.clone(), view.act("Remove Conversation…", "remove", id)];
            let mut row = ui::list_item(id, ui::text(chat, "title"), "", None, actions);
            kit::accessories(&mut row, &[&kit::local_time(&chat["updated"]).unwrap_or_default()]);
            let last = talk::turns(chat).last().map(|t| talk::shown(t, None, 4_000).markdown).unwrap_or_default();
            kit::panel(&mut row, &last, vec![]);
            row
        })
        .collect();
    let mut children = vec![];
    if wanted.is_empty() {
        children.push(fresh);
    }
    if !rows.is_empty() {
        children.push(ui::section("Conversations", rows));
    }
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No conversation found", "No title contains this text.", &start));
    }
    let props = json!({"navigationTitle": "Chat with OpenClaw", "searchBarPlaceholder": "Search conversations", "__hasServerSearch": true, "filtering": false, "isShowingDetail": true});
    Ok(kit::show(view, state, "Chat with OpenClaw", ui::node("List", props, children)))
}

async fn conversation(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let store = talk::load(ctx).await?;
    let (run, busy) = (talk::run(payload), talk::working(payload));
    let loading = task::run(payload).map(|r| r.snapshot());
    let chat = talk::find(&store, ui::text(state, "chat"));
    let mut view = View::default();
    let send = view.act("Send Message", "send", Value::Null);
    let back = view.hook("list", Value::Null);
    let mut shared = vec![view.act("Write a Longer Message", "compose", Value::Null)];
    let turns = chat.map(talk::turns).unwrap_or_default();
    if !turns.is_empty() {
        shared.push(view.act("Copy Full Conversation", "copy-chat", Value::Null));
    }
    if chat.is_some_and(|c| !ui::text(c, "session").is_empty()) {
        shared.push(view.act("Copy Session Key", "copy-session", Value::Null));
        shared.push(view.act("Reload Conversation", "reload", Value::Null));
    }
    shared.push(view.act("Open Control UI", "web", Value::Null));
    shared.push(view.act("Open Settings", "settings", Value::Null));

    let mut rows = vec![];
    let mut failure = None;
    if let Some((Phase::Failed(fault), extra)) = loading.as_ref().map(|l| (&l.phase, &l.extra)) {
        let mut actions: Vec<String> = way(extra).map(|(title, verb)| view.act(title, verb, Value::Null)).into_iter().collect();
        actions.push(view.act("Reload Conversation", "reload", Value::Null));
        actions.push(send.clone());
        actions.extend(shared.iter().filter(|id| !actions.contains(id)).cloned().collect::<Vec<_>>());
        failure = Some((fault.text.clone(), actions));
    }
    for turn in turns.iter().rev().take(100) {
        let own = ui::text(turn, "id");
        let shown = talk::shown(turn, run.as_ref(), 16_000);
        let mut actions = vec![send.clone()];
        if shown.busy {
            actions.push(view.act("Stop", "stop", Value::Null));
        } else if shown.incomplete {
            actions.push(view.act("Ask Again", "again", own));
        }
        if !shown.busy && !shown.text.trim().is_empty() {
            actions.push(view.act("Copy Answer", "copy", own));
        }
        let asked = ui::text(turn, "asked");
        if !asked.is_empty() {
            actions.push(view.act("Copy Message", "copy-asked", own));
        }
        actions.extend(shared.iter().cloned());
        let title = if asked.trim().is_empty() { &shown.text } else { asked };
        let mut row = ui::list_item(own, &kit::clip(&ui::clean_line(title, 1_000), 200), "", None, actions);
        let status = if shown.busy { "Answering" } else if shown.incomplete { "Incomplete" } else { "" };
        kit::accessories(&mut row, &[status, &kit::local_time(&turn["created"]).unwrap_or_default()]);
        kit::panel(&mut row, &shown.markdown, vec![]);
        rows.push(row);
    }
    let any = !rows.is_empty();
    let loads = loading.is_some_and(|l| l.phase == Phase::Working);
    match failure {
        Some((text, actions)) if any => {
            let mut row = ui::list_item("issue", "Could not load newer messages", "", None, actions);
            kit::panel(&mut row, &ui::escape_markdown(&text), vec![]);
            rows.push(row);
        }
        Some((text, actions)) => rows.push(ui::empty("List.EmptyView", "The conversation could not be loaded", &text, &actions)),
        None if !any => {
            let actions: Vec<String> = std::iter::once(send).chain(shared).collect();
            let (title, text) = if loads { (waiting(state), "") } else { ("Say something to your agent", "Type a message in the search bar and press Enter.") };
            rows.push(ui::empty("List.EmptyView", title, text, &actions));
        }
        None => {}
    }
    let title = chat.map(|c| ui::text(c, "title")).filter(|t| !t.is_empty()).unwrap_or("New Conversation").to_owned();
    let props = json!({
        "navigationTitle": title,
        "searchBarPlaceholder": "Message your agent",
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": any,
        "isLoading": busy || loads,
        "backActionId": back,
    });
    Ok(kit::show(view, state, &title, ui::node("List", props, rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moments_come_in_three_shapes() {
        assert_eq!(moment(&json!(1_700_000_000)), 1_700_000_000_000);
        assert_eq!(moment(&json!(1_700_000_000_000_i64)), 1_700_000_000_000);
        assert_eq!(moment(&json!("2023-11-14T22:13:20Z")), 1_700_000_000_000);
        assert_eq!([moment(&json!("soon")), moment(&json!(-5)), moment(&Value::Null)], [0, 0, 0]);
    }

    #[test]
    fn a_past_conversation_becomes_turns() {
        let messages = [
            json!({"role": "assistant", "content": "Hello"}),
            json!({"message": {"role": "user", "content": [{"type": "text", "text": "Привет"}], "timestamp": 1_700_000_000_000_i64}}),
            json!({"role": "toolResult", "content": "secret"}),
            json!({"role": "assistant", "content": [{"text": "One"}]}),
            json!({"role": "assistant", "content": ""}),
            json!({"role": "assistant", "content": "Two"}),
        ];
        let turns = past(&messages);
        assert_eq!(turns.len(), 2);
        assert_eq!((&turns[0]["asked"], &turns[0]["answer"]), (&json!(""), &json!("Hello")));
        assert_eq!((&turns[1]["asked"], &turns[1]["answer"], &turns[1]["created"]), (&json!("Привет"), &json!("One\n\nTwo"), &json!(1_700_000_000_000_i64)));
        assert!(past(&[json!(5), Value::Null]).is_empty());
        let many: Vec<Value> = (0..300).map(|n| json!({"role": "user", "content": n.to_string()})).collect();
        assert_eq!((past(&many).len(), &past(&many)[99]["asked"]), (100, &json!("299")));
    }

    #[test]
    fn log_records_are_read_or_shown_as_they_are() {
        assert_eq!(record(r#"{"time":"2023-11-14T22:13:20Z","level":"warn","message":"слишком\tдолго"}"#), ("warn".into(), 1_700_000_000_000, "слишком долго".into()));
        assert_eq!(record(r#"{"0":"gateway","1":"ready","_meta":{"logLevelName":"INFO","date":"2023-11-14T22:13:20Z"}}"#), ("INFO".into(), 1_700_000_000_000, "ready".into()));
        assert_eq!(record("plain text"), (String::new(), 0, "plain text".into()));
    }

    #[test]
    fn rows_survive_odd_data() {
        for odd in [Value::Null, json!([]), json!({"id": 5, "title": {}, "diffStat": 3, "identity": "x"})] {
            for row in [task_row(&odd), session_row(&odd), agent_row(&odd, ""), node_row(&odd), usage_row(&odd)] {
                assert!(row["title"].is_string());
            }
            assert!(channel_rows(&odd).is_empty());
        }
        let row = task_row(&json!({"id": "t", "title": "Fix", "status": "running", "diffStat": {"files": 2, "added": 5, "removed": 1}, "childSessionKey": "agent:main:1"}));
        assert_eq!(row["session"], "agent:main:1");
        assert!(row["facts"].to_string().contains("2 (+5 −1)"), "{row}");
        let rows = channel_rows(&json!({"channelOrder": ["telegram"], "channelLabels": {"telegram": "Telegram"}, "channelAccounts": {
            "slack": [{"accountId": "b", "configured": false}], "telegram": [{"accountId": "a", "connected": true}]}}));
        assert_eq!([&rows[0]["title"], &rows[0]["status"], &rows[1]["title"], &rows[1]["status"]], ["Telegram", "Connected", "slack", "Not Set Up"]);
        let usage = usage_row(&json!({"totals": {"totalCost": 1.5, "totalTokens": 1000}, "daily": [1, 2]}));
        assert_eq!(usage["status"], "$1.5000");
    }
}
