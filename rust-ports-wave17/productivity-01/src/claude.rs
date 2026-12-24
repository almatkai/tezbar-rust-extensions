//! Claude: ask questions with your own API key, go on with saved conversations, keep good answers.
//!
//! A conversation is `{id, model, pinned, updated, turns: [{id, asked, answer, status, note,
//! created}]}`. The history and the saved answers hold copies of single turns, so that they stay
//! when a conversation is deleted. All lists have the newest entry first.
mod api;
mod models;

use crate::{
    kit::{self, Panel},
    task::{self, Phase, Snapshot},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const CONVERSATIONS: &str = "conversations";
const HISTORY: &str = "history";
const SAVED: &str = "saved";
const MAX_ITEMS: usize = 500;
const MAX_TURNS: usize = 200;
const MAX_BYTES: usize = 3_000_000;
const MAX_QUESTION: usize = 400_000;
const MAX_ROWS: usize = 100;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        let last = task::run(payload).map(|r| r.snapshot());
        task::forget(payload);
        if let Some(last) = last {
            // Whoever closes the command keeps what arrived so far.
            let _ = record(ctx, state, &last).await;
        }
        return Ok(sdk::unchanged());
    }
    if op != "extension:run-command" {
        if let Some(run) = task::run(payload).filter(|r| !r.working()) {
            record(ctx, state, &run.snapshot()).await?;
        }
    }
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "search" {
        let text = ui::text(payload, "searchText");
        if text.trim() != ui::text(state, "sent") {
            state["sent"] = json!("");
        }
        state["search"] = json!(kit::clip(text, MAX_QUESTION));
    }
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    match command {
        // Forms and the library filter by themselves.
        "model" if matches!(verb.as_str(), "search" | "more") => Ok(sdk::unchanged()),
        "model" if verb == "draw" && op == "extension:refresh-session" => Ok(sdk::unchanged()),
        "model" if verb == "library-again" => models::library_again(state).await,
        "model" => models::screen(ctx, &verb, &data, payload, state).await,
        "history" => answers(ctx, HISTORY, &verb, &data, state).await,
        "saved" => answers(ctx, SAVED, &verb, &data, state).await,
        "conversation" if state["asking"] != true && verb != "continue" => conversations(ctx, &verb, &data, state).await,
        _ => ask(ctx, command, &verb, &data, payload, state).await,
    }
}

// ---- Stores

async fn items(ctx: &ExtensionContext, name: &str) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, name).await.map_err(|_| "Your saved data could not be read")?;
    Ok(kit::list(&store["items"]).to_vec())
}

async fn change<F>(ctx: &ExtensionContext, name: &str, edit: F) -> Result<(), String>
where
    F: FnOnce(&mut Vec<Value>) + Send + 'static,
{
    let done = sdk::update_store(ctx, name, move |store| {
        let items = kit::entries(store, "items")?;
        edit(items);
        tidy(items);
        Ok(())
    });
    done.await.map(|_| ())
}

/// Drops the oldest entries beyond the limits; pinned ones go last. The first one stays, because
/// it is the one in use.
fn tidy(items: &mut Vec<Value>) {
    for turns in items.iter_mut().filter_map(|c| c.get_mut("turns")?.as_array_mut()) {
        let extra = turns.len().saturating_sub(MAX_TURNS);
        turns.drain(..extra);
    }
    let mut sizes: Vec<usize> = items.iter().map(|c| c.to_string().len()).collect();
    let mut total: usize = sizes.iter().sum();
    while items.len() > 1 && (items.len() > MAX_ITEMS || total > MAX_BYTES) {
        let plain = items.iter().rposition(|c| c["pinned"] != true).filter(|at| *at > 0);
        let at = plain.unwrap_or(items.len() - 1);
        items.remove(at);
        total -= sizes.remove(at);
    }
}

fn turns(conversation: &Value) -> &[Value] {
    kit::list(&conversation["turns"])
}

/// Writes what became of the answer that this session was waiting for.
async fn record(ctx: &ExtensionContext, state: &mut Value, last: &Snapshot) -> Result<(), String> {
    let (chat, turn) = (ui::text(&state["pending"], "chat").to_owned(), ui::text(&state["pending"], "turn").to_owned());
    if turn.is_empty() {
        return Ok(());
    }
    let note = ui::text(&last.extra, "note").to_owned();
    let (status, note) = match &last.phase {
        Phase::Done => ("done", note),
        Phase::Stopped => ("stopped", "You stopped this answer.".into()),
        Phase::Working => ("stopped", "This answer was interrupted.".into()),
        Phase::Failed(fault) => ("failed", fault.text.clone()),
    };
    let answer = last.text.trim().to_owned();
    let model = ui::text(&last.extra, "model").to_owned();
    let done = json!({"answer": answer, "status": status, "note": note, "by": model});
    let (own, asked) = (done.clone(), ui::text(&state["pending"], "asked").to_owned());
    let id = turn.clone();
    change(ctx, CONVERSATIONS, move |all| {
        let found = all.iter_mut().find(|c| c["id"] == chat.as_str()).and_then(|c| c.get_mut("turns")?.as_array_mut());
        let turn = found.and_then(|turns| turns.iter_mut().find(|t| t["id"] == turn.as_str())).and_then(Value::as_object_mut);
        if let (Some(turn), Some(done)) = (turn, done.as_object()) {
            turn.extend(done.clone());
        }
    })
    .await?;
    if !answer.is_empty() {
        let entry = json!({"id": id, "asked": asked, "answer": own["answer"], "created": kit::now()});
        change(ctx, HISTORY, move |all| {
            all.retain(|e| e["id"] != entry["id"]);
            all.insert(0, entry);
        })
        .await?;
    }
    state["pending"] = Value::Null;
    Ok(())
}

// ---- Asking

/// The text of the search bar, unless it was sent already: the app cannot empty the search bar.
fn draft(state: &Value) -> &str {
    let text = ui::text(state, "search").trim();
    if text == ui::text(state, "sent") { "" } else { text }
}

async fn ask(ctx: &ExtensionContext, command: &str, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let hint = "Create a key at platform.claude.com/settings/keys and paste it into the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "apiKey", "Anthropic API key", hint) {
        return Ok(screen);
    }
    let id = data.as_str().unwrap_or_default();
    // Drawing a form again could disturb what is typed.
    let writing = state["writing"] == true;
    if writing && matches!(verb, "draw" | "search" | "more") {
        return Ok(sdk::unchanged());
    }
    match verb {
        "start" => {
            let on = |name: &str| payload["preferences"][name] == true;
            let chosen = if on("isAutoLoad") { kit::selection(ctx).await } else { None };
            if chosen.is_some() || on("isAutoFullInput") {
                return compose(ctx, state, &chosen.unwrap_or_default()).await;
            }
        }
        "continue" => {
            let model = items(ctx, CONVERSATIONS).await?.iter().find(|c| c["id"] == id).map(|c| c["model"].clone());
            state["asking"] = json!(true);
            state["chat"] = json!(id);
            state["model"] = model.unwrap_or_default();
            // The words in the search bar were meant for the list.
            state["sent"] = json!(ui::text(state, "search").trim());
        }
        "leave" => {
            // An answer that still arrives is kept as far as it came.
            if let Some(run) = task::run(payload) {
                run.stop().await;
                record(ctx, state, &run.snapshot()).await?;
                task::forget(payload);
            }
            state["asking"] = json!(false);
            return conversations(ctx, "draw", &Value::Null, state).await;
        }
        "model" => state["model"] = json!(kit::field(payload, "value")),
        "send" => {
            let text = draft(state).to_owned();
            if text.is_empty() {
                // A second press on Enter while the first question is being answered.
                if task::run(payload).is_some_and(|r| r.working()) {
                    return Ok(sdk::unchanged());
                }
                return compose(ctx, state, "").await;
            }
            post(ctx, payload, state, &text, None).await?;
            state["sent"] = json!(text);
        }
        "compose" => {
            let text = draft(state).to_owned();
            return compose(ctx, state, &text).await;
        }
        "compose-send" => {
            let field = |name: &str| kit::field(payload, &format!("{name}-{}", kit::size(&state["form"], 0))).to_owned();
            let (text, model) = (field("question"), field("model"));
            state["model"] = json!(model);
            post(ctx, payload, state, &text, None).await?;
            state["writing"] = json!(false);
            state["sent"] = json!(ui::text(state, "search").trim());
        }
        "compose-back" => state["writing"] = json!(false),
        "again" => {
            let turn = turn(ctx, state, id).await?;
            post(ctx, payload, state, ui::text(&turn, "asked"), Some(id)).await?;
        }
        "stop" => {
            if let Some(run) = task::run(payload) {
                run.stop().await;
                record(ctx, state, &run.snapshot()).await?;
            }
        }
        "new" => {
            if task::run(payload).is_some_and(|r| r.working()) {
                return Err("An answer is still arriving. Wait, or stop it first.".into());
            }
            if let Some(run) = task::run(payload) {
                record(ctx, state, &run.snapshot()).await?;
            }
            task::forget(payload);
            state["chat"] = json!("");
            state["sent"] = json!(ui::text(state, "search").trim());
        }
        "copy" => return ui::copy_text(ctx, ui::text(&turn(ctx, state, id).await?, "answer"), "Answer copied").await,
        "copy-question" => return ui::copy_text(ctx, ui::text(&turn(ctx, state, id).await?, "asked"), "Question copied").await,
        "save" => return keep(ctx, turn(ctx, state, id).await?).await,
        _ => {}
    }
    talk(ctx, command, payload, state).await
}

async fn turn(ctx: &ExtensionContext, state: &Value, id: &str) -> CoreResult {
    let all = items(ctx, CONVERSATIONS).await?;
    let found = all.iter().filter(|c| c["id"] == ui::text(state, "chat")).flat_map(turns).find(|t| t["id"] == id);
    found.cloned().ok_or_else(|| "This answer no longer exists".into())
}

/// Adds an answer to the saved ones, once.
async fn keep(ctx: &ExtensionContext, turn: Value) -> CoreResult {
    let entry = json!({"id": turn["id"], "asked": turn["asked"], "answer": turn["answer"], "created": kit::now()});
    change(ctx, SAVED, move |all| {
        all.retain(|e| e["id"] != entry["id"]);
        all.insert(0, entry);
    })
    .await?;
    Ok(ui::hud("Answer saved"))
}

/// Saves the question in its conversation and starts the answer. `again` replaces an old turn and
/// leaves out what came after it.
async fn post(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str, again: Option<&str>) -> Result<(), String> {
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Err("Type a question first".into());
    }
    if text.len() > MAX_QUESTION {
        return Err("This question is too long. Shorten it and try again.".into());
    }
    if task::run(payload).is_some_and(|r| r.working()) {
        return Err("An answer is still arriving. Wait, or stop it first.".into());
    }
    // An answer that ended a moment ago is not written down yet.
    if let Some(run) = task::run(payload) {
        record(ctx, state, &run.snapshot()).await?;
    }
    let key = kit::key(payload, "apiKey", "Anthropic API key")?;
    let own = models::all(ctx).await?;
    let model = models::find(&own, ui::text(state, "model")).clone();
    let chat = Some(ui::text(state, "chat")).filter(|id| !id.is_empty()).map_or_else(kit::new_id, str::to_owned);
    let known = items(ctx, CONVERSATIONS).await?;
    let earlier = known.iter().find(|c| c["id"] == chat.as_str()).map(turns).unwrap_or_default();
    let earlier = &earlier[..again.and_then(|id| earlier.iter().position(|t| t["id"] == id)).unwrap_or(earlier.len())];
    let pair = |t: &Value| (ui::text(t, "asked").to_owned(), ui::text(t, "answer").to_owned());
    let before = earlier.iter().map(pair).filter(|(_, answer)| !answer.trim().is_empty()).collect();
    let id = again.map_or_else(kit::new_id, str::to_owned);
    let turn = json!({"id": id, "asked": text, "answer": "", "status": "working", "note": "", "created": kit::now()});
    let (target, model_id, last) = (chat.clone(), model["id"].clone(), id.clone());
    change(ctx, CONVERSATIONS, move |all| {
        let mut conversation = match all.iter().position(|c| c["id"] == target.as_str()) {
            Some(at) => all.remove(at),
            None => json!({"id": target, "pinned": false}),
        };
        let mut list = turns(&conversation).to_vec();
        if let Some(at) = list.iter().position(|t| t["id"] == last.as_str()) {
            list.truncate(at);
        }
        list.push(turn);
        if let Some(map) = conversation.as_object_mut() {
            map.insert("turns".into(), json!(list));
            map.insert("model".into(), model_id);
            map.insert("updated".into(), json!(kit::now()));
        }
        all.insert(0, conversation);
    })
    .await?;
    state["chat"] = json!(chat);
    state["pending"] = json!({"chat": chat, "turn": id, "asked": text});
    let question = api::Question { key, model, before, text, stream: payload["preferences"]["useStream"] != false };
    task::start(ctx, payload, move |ctx, run| api::answer(ctx, run, question)).map(|_| ())
}

fn model_options(own: &[Value]) -> Vec<(String, String)> {
    own.iter().map(|m| (ui::text(m, "id").to_owned(), ui::clean_line(ui::text(m, "name"), 200))).collect()
}

/// A form for a long question. The app keeps what is typed by the id of a field.
async fn compose(ctx: &ExtensionContext, state: &mut Value, text: &str) -> CoreResult {
    let number = kit::size(&state["form"], 0) + 1;
    state["form"] = json!(number);
    state["writing"] = json!(true);
    let own = models::all(ctx).await?;
    let chosen = ui::text(models::find(&own, ui::text(state, "model")), "id").to_owned();
    let mut view = View::default();
    let send = view.send("Get Answer", "compose-send", Value::Null);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let back = view.hook("compose-back", Value::Null);
    let fields = vec![
        kit::input("Form.TextArea", &format!("question-{number}"), "Question", text, "Ask Claude anything"),
        kit::choice(&format!("model-{number}"), "Model", &chosen, &model_options(&own)),
    ];
    let props = json!({"navigationTitle": "Ask Claude", "actionIds": [send, settings], "backActionId": back});
    Ok(kit::show(view, state, "Ask Claude", ui::node("Form", props, fields)))
}

/// How a turn looks now.
fn shown(turn: &Value, live: Option<&Snapshot>, bytes: usize) -> String {
    let text = live.map_or(ui::text(turn, "answer"), |now| now.text.trim());
    let working = live.is_some();
    // Only this session knows of an answer that still arrives.
    let lost = !working && turn["status"] == "working";
    let note = if lost { "This answer was interrupted." } else { ui::text(turn, "note") };
    let asked = kit::plain(&kit::clip(ui::text(turn, "asked"), 4000));
    let quoted: Vec<String> = asked.lines().map(|line| format!("> {line}")).collect();
    let answer = match (text.is_empty(), working) {
        (true, true) => "Waiting for Claude…".to_owned(),
        (true, false) => String::new(),
        _ => kit::answer_markdown(&kit::clip(text, bytes)),
    };
    let below = if note.is_empty() || working { String::new() } else { format!("\n\n---\n\n{}", ui::escape_markdown(note)) };
    format!("{}\n\n{answer}{below}", quoted.join("\n"))
}

async fn talk(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let own = models::all(ctx).await?;
    let all = items(ctx, CONVERSATIONS).await?;
    let current = all.iter().find(|c| c["id"] == ui::text(state, "chat"));
    let list = current.map(turns).unwrap_or_default();
    // An answer that ended during this call is recorded by the next one; until then it is still live.
    let live = task::run(payload).map(|r| r.snapshot()).filter(|_| !ui::text(&state["pending"], "turn").is_empty());
    let typing = !draft(state).is_empty();
    let mut view = View::default();
    let options = model_options(&own);
    let chosen = ui::text(models::find(&own, ui::text(state, "model")), "id").to_owned();
    let mut dropdown = view.dropdown("Model", &chosen, "model", options.iter().map(|(id, name)| (id.as_str(), name.as_str())));
    // The view is drawn again while an answer arrives, and a choice must still find its target.
    dropdown["props"]["actionId"] = json!(view.hook("model", Value::Null));
    let send = view.act("Get Answer", "send", Value::Null);
    let longer = view.act("Write a Longer Question", "compose", Value::Null);
    let shown_turns = list.len().min(MAX_ROWS);
    let room = 1_200_000 / shown_turns.max(1);
    let mut rows = vec![];
    for (number, turn) in list.iter().enumerate().rev().take(MAX_ROWS) {
        let id = ui::text(turn, "id");
        let now = live.as_ref().filter(|_| state["pending"]["turn"] == id);
        let (busy, any) = (now.is_some(), !ui::text(turn, "answer").is_empty());
        let mut actions = vec![];
        if typing {
            actions.push(send.clone());
        }
        if busy {
            actions.push(view.act("Stop", "stop", Value::Null));
        } else {
            let again = view.act("Ask Again", "again", id);
            if turn["status"] != "done" {
                actions.push(again.clone());
            }
            if any {
                actions.push(view.act("Copy Answer", "copy", id));
                actions.push(view.act("Save Answer", "save", id));
            }
            // Only the last question: asking an earlier one again would drop what followed.
            if turn["status"] == "done" && number + 1 == list.len() {
                actions.push(again);
            }
        }
        actions.push(view.act("Copy Question", "copy-question", id));
        actions.push(longer.clone());
        actions.push(view.act("Start New Conversation", "new", Value::Null));
        actions.push(view.act("Open Settings", "settings", Value::Null));
        // Asking again from the middle would lose later turns.
        if number + 1 != list.len() {
            let again = view.hook("again", id);
            actions.retain(|a| *a != again);
        }
        let mut row = ui::list_item(id, &ui::clean_line(ui::text(turn, "asked"), 300), "", None, actions);
        let status = if busy { "Answering" } else if turn["status"] == "done" { "" } else { "Incomplete" };
        kit::accessories(&mut row, &[status, &format!("#{}", number + 1)]);
        kit::panel(&mut row, &shown(turn, now, room), vec![]);
        rows.push(row);
    }
    let children = if rows.is_empty() {
        let actions = vec![send, longer, view.act("Open Settings", "settings", Value::Null)];
        vec![ui::empty("List.EmptyView", "Ask Claude anything", "Type a question and press Enter", &actions)]
    } else {
        vec![ui::section("Results", rows)]
    };
    let mut props = json!({
        "navigationTitle": "Ask Claude",
        "searchBarPlaceholder": if list.is_empty() { "Ask a question" } else { "Ask another question" },
        "searchBarAccessory": dropdown,
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": !list.is_empty(),
        "isLoading": live.is_some(),
    });
    if command == "conversation" {
        props["backActionId"] = json!(view.hook("leave", Value::Null));
    }
    Ok(kit::show(view, state, "Ask Claude", ui::node("List", props, children)))
}

// ---- Lists of what is kept

/// Whether every typed word is in one of the questions or answers.
fn matches(entries: &[Value], search: &str) -> bool {
    let words: Vec<String> = search.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let texts: Vec<String> = if words.is_empty() { vec![] } else { entries.iter().map(|t| format!("{} {}", ui::text(t, "asked"), ui::text(t, "answer")).to_lowercase()).collect() };
    words.iter().all(|word| texts.iter().any(|text| text.contains(word.as_str())))
}

fn searchable(title: &str, placeholder: &str, sections: Vec<Value>, detail: bool, nothing: (&str, &str)) -> Value {
    let props = json!({"navigationTitle": title, "searchBarPlaceholder": placeholder, "__hasServerSearch": true, "filtering": false, "isShowingDetail": detail && !sections.is_empty()});
    let children = if sections.is_empty() { vec![ui::empty("List.EmptyView", nothing.0, nothing.1, &[])] } else { sections };
    ui::node("List", props, children)
}

/// The confirmed removal of one entry, or of all when `id` is empty.
async fn remove(ctx: &ExtensionContext, store: &str, id: &str, what: &str) -> Result<bool, String> {
    let (title, button) = if id.is_empty() { (format!("Delete all {what}s?"), "Delete All") } else { (format!("Delete this {what}?"), "Delete") };
    if !kit::confirm(ctx, &title, "This cannot be undone.", button).await? {
        return Ok(false);
    }
    let id = id.to_owned();
    change(ctx, store, move |all| all.retain(|e| !id.is_empty() && e["id"] != id.as_str())).await?;
    Ok(true)
}

async fn conversations(ctx: &ExtensionContext, verb: &str, data: &Value, state: &mut Value) -> CoreResult {
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb {
        "pin" => {
            change(ctx, CONVERSATIONS, move |all| {
                if let Some(map) = all.iter_mut().find(|c| c["id"] == id.as_str()).and_then(Value::as_object_mut) {
                    let pinned = map.get("pinned") == Some(&json!(true));
                    map.insert("pinned".into(), json!(!pinned));
                }
            })
            .await?;
        }
        "remove" | "clear" if !remove(ctx, CONVERSATIONS, &id, "conversation").await? => return Ok(sdk::unchanged()),
        _ => {}
    }
    let mut all = items(ctx, CONVERSATIONS).await?;
    all.sort_by_key(|c| std::cmp::Reverse(c["updated"].as_i64()));
    let mut view = View::default();
    let (mut pinned, mut recent) = (vec![], vec![]);
    for conversation in all.iter().filter(|c| !turns(c).is_empty() && matches(turns(c), ui::text(state, "search"))).take(MAX_ROWS) {
        let id = ui::text(conversation, "id");
        let pin = conversation["pinned"] == true;
        let actions = vec![
            view.act("Continue Conversation", "continue", id),
            view.act(if pin { "Unpin Conversation" } else { "Pin Conversation" }, "pin", id),
            view.act("Delete Conversation", "remove", id),
            view.act("Delete All Conversations", "clear", Value::Null),
        ];
        let list = turns(conversation);
        let last = list.last().map(|t| ui::text(t, "asked")).unwrap_or_default();
        let mut row = ui::list_item(id, &ui::clean_line(last, 300), "", None, actions);
        kit::accessories(&mut row, &[&kit::plural(list.len(), "question"), &kit::local_time(&conversation["updated"])]);
        if pin { pinned.push(row) } else { recent.push(row) }
    }
    let sections = [("Pinned", pinned), ("Recent", recent)].into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows));
    let nothing = if all.is_empty() { ("No conversations yet", "Your conversations with Claude appear here") } else { ("Nothing found", "Try another word") };
    let root = searchable("Conversations", "Search conversations", sections.collect(), false, nothing);
    Ok(kit::show(view, state, "Conversations", root))
}

/// The history, or the saved answers.
async fn answers(ctx: &ExtensionContext, store: &str, verb: &str, data: &Value, state: &mut Value) -> CoreResult {
    let id = data.as_str().unwrap_or_default();
    let what = if store == SAVED { "saved answer" } else { "answer" };
    let all = items(ctx, store).await?;
    let find = || all.iter().find(|e| e["id"] == id).ok_or_else(|| "This answer no longer exists".to_owned());
    match verb {
        "copy" => return ui::copy_text(ctx, ui::text(find()?, "answer"), "Answer copied").await,
        "copy-question" => return ui::copy_text(ctx, ui::text(find()?, "asked"), "Question copied").await,
        "save" => return keep(ctx, find()?.clone()).await,
        "remove" | "clear" if !remove(ctx, store, id, what).await? => return Ok(sdk::unchanged()),
        _ => {}
    }
    let all = items(ctx, store).await?;
    let search = ui::text(state, "search").to_owned();
    let found: Vec<&Value> = all.iter().filter(|e| matches(std::slice::from_ref(*e), &search)).take(MAX_ROWS).collect();
    let room = 1_200_000 / found.len().max(1);
    let mut view = View::default();
    let row = |entry: &&Value| {
        let id = ui::text(entry, "id");
        let mut actions = vec![view.act("Copy Answer", "copy", id), view.act("Copy Question", "copy-question", id)];
        if store == HISTORY {
            actions.push(view.act("Save Answer", "save", id));
        }
        actions.push(view.act(if store == SAVED { "Unsave Answer" } else { "Delete Answer" }, "remove", id));
        actions.push(view.act("Delete All", "clear", Value::Null));
        let mut row = ui::list_item(id, &ui::clean_line(ui::text(entry, "asked"), 300), "", None, actions);
        kit::accessories(&mut row, &[&kit::local_time(&entry["created"])]);
        kit::panel(&mut row, &shown(entry, None, room), vec![]);
        row
    };
    let rows: Vec<Value> = found.iter().map(row).collect();
    let (title, placeholder, none) = match store {
        SAVED => ("Saved Answers", "Search saved answers", ("No saved answers yet", "Choose Save Answer on an answer of Claude")),
        _ => ("History", "Search answers", ("No answers yet", "What Claude answered appears here")),
    };
    let nothing = if all.is_empty() { none } else { ("Nothing found", "Try another word") };
    let sections = if rows.is_empty() { vec![] } else { vec![ui::section(title, rows)] };
    let root = searchable(title, placeholder, sections, true, nothing);
    Ok(kit::show(view, state, title, root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_is_bounded_and_pinned_conversations_go_last() {
        let one = |id: usize, size: usize| json!({"id": id, "pinned": id == 900, "turns": [{"answer": "я".repeat(size)}]});
        let mut all: Vec<Value> = (0..=900).map(|id| one(id, 1)).collect();
        tidy(&mut all);
        assert_eq!((all.len(), &all[0]["id"], &all[MAX_ITEMS - 1]["id"]), (MAX_ITEMS, &json!(0), &json!(900)));
        let mut all: Vec<Value> = (0..5).map(|id| one(id, 500_000)).collect();
        tidy(&mut all);
        assert_eq!(all.len(), 2);
        let mut all = vec![json!({"turns": vec![json!({}); MAX_TURNS + 5]}), json!("damaged")];
        tidy(&mut all);
        assert_eq!(turns(&all[0]).len(), MAX_TURNS);
    }

    #[test]
    fn a_sent_question_is_not_sent_again() {
        let mut state = json!({"search": " Привет "});
        assert_eq!(draft(&state), "Привет");
        state["sent"] = json!("Привет");
        assert_eq!(draft(&state), "");
    }

    #[test]
    fn search_looks_at_questions_and_answers() {
        let list = [json!({"asked": "Чай", "answer": "Green tea"}), json!({"asked": "Кофе", "answer": ""})];
        for (words, found) in [("", true), ("ЧАЙ", true), ("tea кофе", true), ("milk", false)] {
            assert_eq!(matches(&list, words), found, "{words}");
        }
    }

    #[test]
    fn a_turn_says_what_became_of_it() {
        let turn = |status: &str, note: &str| json!({"asked": "a*b\nc", "answer": "Hi ![x](https://a.b)", "status": status, "note": note});
        let done = shown(&turn("done", ""), None, 1000);
        assert!(done.starts_with("> a\\*b") && done.contains("> c") && done.contains("Hi !\\[x]") && !done.contains("---"), "{done}");
        assert!(shown(&turn("working", ""), None, 1000).contains("interrupted"));
        assert!(shown(&turn("failed", "No credit"), None, 1000).ends_with("No credit"));
        let live = Snapshot { text: String::new(), phase: Phase::Working, extra: Value::Null };
        assert!(shown(&turn("working", ""), Some(&live), 1000).contains("Waiting"));
    }
}
