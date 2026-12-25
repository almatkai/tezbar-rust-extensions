//! Saved conversations, whose answers arrive in the background. Groq and OpenClaw bring their own
//! service call and their own screens.
//!
//! A conversation is `{id, title, model, pinned, created, updated, turns: [{id, asked, answer,
//! status, note, model, created}]}`. The newest one is first. All are bounded; see the constants.
use crate::{
    kit::{self, Panel},
    task::{Fault, Phase},
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, OnceLock,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::sync::Notify;

const MAX_CHATS: usize = 50;
const MAX_TURNS: usize = 200;
const MAX_BYTES: usize = 3_000_000;
pub const MAX_TEXT: usize = 100_000;
const MAX_ANSWER: usize = 400_000;
const CONTEXT_BYTES: usize = 400_000;
const UNREADABLE: &str = "The saved conversations are damaged or in use.";

// ---- An answer while it arrives

#[derive(Clone)]
pub struct Snapshot {
    pub text: String,
    pub phase: Phase,
    pub note: Option<String>,
}

/// One answer. The view reads it, the background task writes it.
pub struct Run {
    /// Conversation and turn.
    target: (String, String),
    now: Mutex<Snapshot>,
    stop: Notify,
}

impl Run {
    pub fn snapshot(&self) -> Snapshot {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn working(&self) -> bool {
        self.snapshot().phase == Phase::Working
    }

    fn set(&self, change: impl FnOnce(&mut Snapshot)) {
        change(&mut self.now.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn append(&self, text: &str) -> Result<(), Fault> {
        let mut size = 0;
        self.set(|now| {
            now.text.push_str(text);
            size = now.text.len();
        });
        if size > MAX_ANSWER { Err("The answer is longer than Tezbar shows. Ask for a shorter one.".into()) } else { Ok(()) }
    }

    /// Replaces the answer by a longer or corrected one.
    pub fn put(&self, text: String) -> Result<(), Fault> {
        let size = text.len();
        self.set(|now| now.text = text);
        if size > MAX_ANSWER { Err("The answer is longer than Tezbar shows. Ask for a shorter one.".into()) } else { Ok(()) }
    }

    pub fn note(&self, text: &str) {
        self.set(|now| now.note = Some(text.to_owned()));
    }

    /// Ends the request and waits until what arrived is saved.
    pub async fn stop(&self) {
        self.stop.notify_one();
        let limit = Instant::now() + Duration::from_secs(5);
        while self.working() && Instant::now() < limit {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// Everything a service needs to answer.
pub struct Question {
    /// The conversation.
    pub chat: String,
    pub model: String,
    /// Earlier turns: what the user asked, what the model answered.
    pub before: Vec<(String, String)>,
    pub text: String,
    pub preferences: Value,
}

pub type Job = Pin<Box<dyn Future<Output = Result<(), Fault>> + Send>>;
/// Adds the answer to the run, all at once or piece by piece.
pub type Service = fn(ExtensionContext, Arc<Run>, Question) -> Job;

fn sessions() -> MutexGuard<'static, HashMap<String, Arc<Run>>> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Run>>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

pub fn run(payload: &Value) -> Option<Arc<Run>> {
    sessions().get(ui::text(payload, "sessionId")).cloned()
}

fn forget(payload: &Value) {
    sessions().remove(ui::text(payload, "sessionId"));
}

pub fn working(payload: &Value) -> bool {
    run(payload).is_some_and(|r| r.working())
}

/// Starts an answer in the background and asks for a redraw when it is there.
fn start(ctx: &ExtensionContext, payload: &Value, target: (String, String), question: Question, service: Service) -> Result<(), String> {
    let now = Snapshot { text: String::new(), phase: Phase::Working, note: None };
    let run = Arc::new(Run { target, now: Mutex::new(now), stop: Notify::new() });
    let (own, session) = (run.clone(), ctx.clone());
    ctx.spawn(async move {
        let outcome = tokio::select! {
            biased;
            _ = own.stop.notified() => Ok(Phase::Stopped),
            result = service(session.clone(), own.clone(), question) => result.map(|()| Phase::Done),
        };
        let mut last = own.snapshot();
        last.phase = match outcome {
            Ok(Phase::Done) if last.text.trim().is_empty() => Phase::Failed("The model returned an empty answer. Try again or rephrase.".into()),
            Ok(phase) => phase,
            Err(fault) => Phase::Failed(fault),
        };
        let phase = last.phase.clone();
        let target = own.target.clone();
        let unsaved = change(&session, move |store| record(store, &target, &last)).await.is_err();
        own.set(|now| {
            now.phase = phase;
            if unsaved {
                now.note = Some("This answer could not be saved.".into());
            }
        });
        let _ = session.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = session.invalidate();
    })?;
    sessions().insert(ui::text(payload, "sessionId").to_owned(), run);
    Ok(())
}

/// The session ended. When an answer was still arriving, what is there is kept.
pub async fn dispose(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let ended = sessions().remove(ui::text(payload, "sessionId"));
    if let Some(run) = ended.filter(|r| r.working()) {
        let text = run.snapshot().text;
        let _ = change(ctx, move |store| {
            if let Some(turn) = turn_mut(store, &run.target) {
                turn["answer"] = json!(kit::clip(&text, MAX_TEXT));
                turn["status"] = json!("interrupted");
            }
        })
        .await;
    }
    Ok(sdk::unchanged())
}

// ---- Saved conversations

pub fn chats(store: &Value) -> &[Value] {
    kit::list(&store["chats"])
}

pub fn turns(chat: &Value) -> &[Value] {
    kit::list(&chat["turns"])
}

pub fn find<'a>(store: &'a Value, id: &str) -> Option<&'a Value> {
    chats(store).iter().find(|c| c["id"] == id)
}

pub fn find_mut<'a>(store: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    store["chats"].as_array_mut()?.iter_mut().find(|c| c["id"] == id)
}

fn turn_mut<'a>(store: &'a mut Value, target: &(String, String)) -> Option<&'a mut Value> {
    find_mut(store, &target.0)?["turns"].as_array_mut()?.iter_mut().find(|t| t["id"] == target.1.as_str())
}

pub async fn change<F>(ctx: &ExtensionContext, edit: F) -> CoreResult
where
    F: FnOnce(&mut Value) + Send + 'static,
{
    let saved = sdk::update_store(ctx, "chats", move |store| {
        edit(store);
        Ok(())
    });
    saved.await.map_err(|_| "The conversation could not be saved".into())
}

pub async fn load(ctx: &ExtensionContext) -> CoreResult {
    sdk::read_store(ctx, "chats").await.map_err(|_| UNREADABLE.into())
}

/// Loads the conversations when a command opens, and marks answers that a closed Tezbar left behind.
pub async fn open(ctx: &ExtensionContext) -> CoreResult {
    let active: HashSet<String> = sessions().values().filter(|r| r.working()).map(|r| r.target.1.clone()).collect();
    let store = load(ctx).await?;
    let lost = |turn: &Value| turn["status"] == "working" && !active.contains(ui::text(turn, "id"));
    if !chats(&store).iter().flat_map(turns).any(lost) {
        return Ok(store);
    }
    change(ctx, move |store| {
        for chat in store["chats"].as_array_mut().into_iter().flatten() {
            for turn in chat["turns"].as_array_mut().into_iter().flatten() {
                if turn["status"] == "working" && !active.contains(ui::text(turn, "id")) {
                    turn["status"] = json!("interrupted");
                }
            }
        }
    })
    .await
}

fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}", chrono::Utc::now().timestamp_micros(), NEXT.fetch_add(1, Ordering::Relaxed))
}

fn title(text: &str) -> String {
    let line = ui::clean_line(text, 1000);
    let short: String = line.chars().take(50).collect();
    if short.len() < line.len() { format!("{}…", short.trim_end()) } else { short }
}

/// Puts a turn at the end of its conversation, which becomes the first one. A turn that is
/// asked again replaces the old one.
fn add_turn(store: &mut Value, target: &(String, String), model: &str, turn: Value) {
    if !store["chats"].is_array() {
        store["chats"] = json!([]);
    }
    let now = chrono::Utc::now().timestamp_millis();
    let Some(all) = store["chats"].as_array_mut() else { return };
    let mut chat = match all.iter().position(|c| c["id"] == target.0.as_str()) {
        Some(at) => all.remove(at),
        None => json!({"id": target.0, "title": title(ui::text(&turn, "asked")), "model": model, "pinned": false, "created": now, "turns": []}),
    };
    chat["updated"] = json!(now);
    if let Some(turns) = chat["turns"].as_array_mut() {
        turns.retain(|t| t["id"] != turn["id"]);
        turns.push(turn);
    }
    all.insert(0, chat);
    tidy(all);
}

/// Drops the oldest turns and conversations beyond the limits. Pinned ones go last, the first
/// one stays: it is the one being used.
fn tidy(all: &mut Vec<Value>) {
    for turns in all.iter_mut().filter_map(|c| c["turns"].as_array_mut()) {
        let extra = turns.len().saturating_sub(MAX_TURNS);
        turns.drain(..extra);
    }
    let mut sizes: Vec<usize> = all.iter().map(|c| c.to_string().len()).collect();
    while all.len() > 1 && (all.len() > MAX_CHATS || sizes.iter().sum::<usize>() > MAX_BYTES) {
        let plain = all.iter().rposition(|c| c["pinned"] != true).filter(|at| *at > 0);
        let at = plain.unwrap_or(all.len() - 1);
        all.remove(at);
        sizes.remove(at);
    }
    // One huge conversation: give up its oldest turns.
    if let ([chat], [size]) = (all.as_mut_slice(), sizes.as_mut_slice()) {
        if let Some(turns) = chat["turns"].as_array_mut() {
            while *size > MAX_BYTES && turns.len() > 1 {
                *size -= turns.remove(0).to_string().len();
            }
        }
    }
}

fn record(store: &mut Value, target: &(String, String), last: &Snapshot) {
    let Some(turn) = turn_mut(store, target) else { return };
    let (status, note) = match &last.phase {
        Phase::Stopped => ("stopped", last.note.clone()),
        Phase::Failed(fault) => ("failed", Some(fault.text.clone())),
        Phase::Working | Phase::Done => ("done", last.note.clone()),
    };
    turn["answer"] = json!(kit::clip(&last.text, MAX_TEXT));
    turn["status"] = json!(status);
    turn["note"] = json!(note);
}

/// Adds an empty conversation with a name of its own.
pub async fn create(ctx: &ExtensionContext, name: &str) -> Result<String, String> {
    if name.is_empty() {
        return Err("Type a name first".into());
    }
    if chats(&load(ctx).await?).iter().any(|c| c["title"] == name) {
        return Err("There is already a chat with this name".into());
    }
    insert(ctx, json!({"title": name})).await
}

async fn insert(ctx: &ExtensionContext, mut chat: Value) -> Result<String, String> {
    let (id, now) = (new_id(), chrono::Utc::now().timestamp_millis());
    for (name, value) in [("id", json!(id)), ("model", json!("")), ("pinned", json!(false)), ("created", json!(now)), ("updated", json!(now)), ("turns", json!([]))] {
        chat[name] = value;
    }
    let own = id.clone();
    change(ctx, move |store| {
        if !store["chats"].is_array() {
            store["chats"] = json!([]);
        }
        if let Some(all) = store["chats"].as_array_mut() {
            all.insert(0, chat);
            tidy(all);
        }
        store["current"] = json!(own);
    })
    .await?;
    Ok(id)
}

/// The conversation for a session that the service keeps. There is a new one if none has it yet.
pub async fn adopt(ctx: &ExtensionContext, name: &str, session: &str, agent: &str) -> Result<String, String> {
    let store = load(ctx).await?;
    if let Some(chat) = chats(&store).iter().find(|c| c["session"] == session && c["agent"] == agent) {
        return Ok(ui::text(chat, "id").to_owned());
    }
    insert(ctx, json!({"title": title(name), "session": session, "agent": agent})).await
}

pub async fn remove_turn(ctx: &ExtensionContext, payload: &Value, chat: &str, turn: &str) -> CoreResult {
    if let Some(run) = run(payload).filter(|r| r.target.1 == turn) {
        run.stop().await;
        forget(payload);
    }
    let (chat, turn) = (chat.to_owned(), turn.to_owned());
    change(ctx, move |store| {
        if let Some(turns) = find_mut(store, &chat).and_then(|c| c["turns"].as_array_mut()) {
            turns.retain(|t| t["id"] != turn.as_str());
        }
    })
    .await
}

pub async fn remove(ctx: &ExtensionContext, payload: &Value, id: &str) -> CoreResult {
    if let Some(run) = run(payload).filter(|r| r.target.0 == id) {
        run.stop().await;
        forget(payload);
    }
    let id = id.to_owned();
    change(ctx, move |store| {
        if let Some(all) = store["chats"].as_array_mut() {
            all.retain(|c| c["id"] != id.as_str());
        }
        if store["current"] == id.as_str() {
            store["current"] = json!("");
        }
    })
    .await
}

/// The latest turns that have an answer, oldest first.
fn context(turns: &[Value], count: usize) -> Vec<(String, String)> {
    let mut used = 0;
    let mut found: Vec<(String, String)> = turns
        .iter()
        .rev()
        .map(|t| (ui::text(t, "asked"), ui::text(t, "answer")))
        .filter(|(asked, answer)| !asked.trim().is_empty() && !answer.trim().is_empty())
        .take(count)
        .take_while(|(asked, answer)| {
            used += asked.len() + answer.len();
            used <= CONTEXT_BYTES
        })
        .map(|(asked, answer)| (asked.to_owned(), answer.to_owned()))
        .collect();
    found.reverse();
    found
}

/// A message for a conversation.
pub struct Ask<'a> {
    /// Empty for a new conversation.
    pub chat: &'a str,
    pub text: &'a str,
    /// The turn to ask again.
    pub again: Option<&'a str>,
    pub model: &'a str,
    /// How many earlier turns go along.
    pub context: usize,
}

/// Saves the message, starts the answer and returns the conversation.
pub async fn post(ctx: &ExtensionContext, payload: &Value, ask: Ask<'_>, service: Service) -> Result<String, String> {
    let text = ask.text.trim().to_owned();
    if text.is_empty() {
        return Err("Type a message first".into());
    }
    if text.len() > MAX_TEXT {
        return Err("This message is too long. Shorten it to about 100,000 characters.".into());
    }
    if working(payload) {
        return Err("An answer is still arriving. Wait, or stop it first.".into());
    }
    if !ask.chat.is_empty() && find(&load(ctx).await?, ask.chat).is_none() {
        return Err("This conversation no longer exists".into());
    }
    let or_new = |id: &str| if id.is_empty() { new_id() } else { id.to_owned() };
    let target = (or_new(ask.chat), or_new(ask.again.unwrap_or_default()));
    let now = chrono::Utc::now().timestamp_millis();
    let turn = json!({"id": target.1, "asked": text, "answer": "", "status": "working", "model": ask.model, "created": now});
    let (own, model) = (target.clone(), ask.model.to_owned());
    let store = change(ctx, move |store| {
        add_turn(store, &own, &model, turn);
        store["current"] = json!(own.0);
    })
    .await?;
    let earlier = find(&store, &target.0).map(turns).and_then(<[Value]>::split_last).map(|(_, earlier)| earlier).unwrap_or_default();
    let question = Question { chat: target.0.clone(), model: ask.model.to_owned(), before: context(earlier, ask.context), text, preferences: payload["preferences"].clone() };
    let chat = target.0.clone();
    start(ctx, payload, target, question, service)?;
    Ok(chat)
}

// ---- What the screens have in common

/// Remembers the text of the search bar. The app cannot empty it, so a sent text stays there and
/// is not a new message until it changes.
pub fn typed(state: &mut Value, payload: &Value) {
    let text = ui::text(payload, "searchText");
    if text.trim() != ui::text(state, "sent") {
        state["sent"] = json!("");
    }
    state["search"] = json!(kit::clip(text, MAX_TEXT));
}

/// The text of the search bar, unless it was used already.
pub fn draft(state: &Value) -> Option<String> {
    let text = ui::text(state, "search").trim();
    (!text.is_empty() && text != ui::text(state, "sent")).then(|| text.to_owned())
}

pub fn use_draft(state: &mut Value) {
    state["sent"] = json!(ui::text(state, "search").trim());
}

/// A form for a longer message. Each one has a new field id: the app keeps typed text by id.
pub fn compose(state: &mut Value, label: &str, chat: &str) -> Value {
    let number = kit::size(&state["form"], 0) + 1;
    state["form"] = json!(number);
    state["screen"] = json!("compose");
    let mut view = View::default();
    let send = view.send_with(label, "compose-send", chat);
    let back = view.hook("compose-back", Value::Null);
    let field = json!({"id": format!("message-{number}"), "title": "Message", "placeholder": "Write your message"});
    let props = json!({"navigationTitle": "New Message", "actionIds": [send], "backActionId": back});
    let root = ui::node("Form", props, vec![ui::node("Form.TextArea", field, vec![])]);
    kit::show(view, state, "New Message", root)
}

pub fn composed(payload: &Value, state: &Value) -> String {
    kit::field(payload, &format!("message-{}", state["form"])).trim().to_owned()
}

/// Says why an answer that is on screen is not complete.
fn footnote(phase: &Phase, note: Option<&str>) -> String {
    let reason = match phase {
        Phase::Failed(fault) => Some(fault.text.clone()),
        Phase::Stopped => Some("You stopped this answer.".to_owned()),
        Phase::Working | Phase::Done => None,
    };
    let lines = reason.into_iter().chain(note.map(str::to_owned));
    lines.map(|line| format!("\n\n---\n\n{}", ui::escape_markdown(&line))).collect()
}

/// How a turn looks now.
pub struct Shown {
    pub text: String,
    pub busy: bool,
    /// Asking again is the likely next step.
    pub incomplete: bool,
    pub markdown: String,
}

pub fn shown(turn: &Value, run: Option<&Arc<Run>>, bytes: usize) -> Shown {
    let live = run.filter(|r| turn["id"] == r.target.1.as_str()).map(|r| r.snapshot());
    let (text, busy, incomplete, below) = match live {
        Some(now) => {
            let below = footnote(&now.phase, now.note.as_deref());
            (now.text, now.phase == Phase::Working, matches!(now.phase, Phase::Stopped | Phase::Failed(_)), below)
        }
        None => {
            let (status, note) = (ui::text(turn, "status"), turn["note"].as_str());
            let below = match status {
                "stopped" => footnote(&Phase::Stopped, note),
                "interrupted" => footnote(&Phase::Done, Some("This answer was interrupted.")),
                _ => footnote(&Phase::Done, note),
            };
            (ui::text(turn, "answer").to_owned(), status == "working", matches!(status, "stopped" | "interrupted" | "failed"), below)
        }
    };
    let answer = match (text.trim().is_empty(), busy) {
        (true, true) => "Waiting for the answer…".to_owned(),
        (true, false) => "No answer.".to_owned(),
        _ => kit::answer_markdown(&kit::clip(&text, bytes)),
    };
    let asked = ui::escape_markdown(&kit::clip(ui::text(turn, "asked"), 2000)).replace('\n', "\n> ");
    // The service can begin a conversation itself.
    let question = if asked.trim().is_empty() { String::new() } else { format!("> {asked}\n\n") };
    Shown { markdown: format!("{question}{answer}{below}"), text, busy, incomplete }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(id: usize, asked: &str, answer: &str) -> Value {
        json!({"id": id.to_string(), "asked": asked, "answer": answer, "status": "done"})
    }

    fn target(chat: usize, turn: usize) -> (String, String) {
        (chat.to_string(), turn.to_string())
    }

    #[test]
    fn storage_is_bounded_and_pinned_conversations_go_last() {
        let mut store = json!({});
        add_turn(&mut store, &target(0, 0), "m", turn(0, "pinned", "b"));
        store["chats"][0]["pinned"] = json!(true);
        for i in 1..MAX_CHATS + 10 {
            add_turn(&mut store, &target(i, 0), "m", turn(0, "a", "b"));
        }
        assert_eq!(chats(&store).len(), MAX_CHATS);
        assert!(find(&store, "0").is_some() && find(&store, "1").is_none());
        for i in 0..MAX_TURNS + 20 {
            // The last ones are too much together.
            let size = if i < MAX_TURNS - 20 { 1 } else { 49_000 };
            add_turn(&mut store, &target(0, i), "m", turn(i, "a", &"я".repeat(size)));
        }
        let kept = turns(&chats(&store)[0]);
        assert_eq!((chats(&store).len(), &kept.last().unwrap()["id"]), (1, &json!((MAX_TURNS + 19).to_string())));
        assert!(store.to_string().len() < MAX_BYTES + 60_000);
    }

    #[test]
    fn asking_again_replaces_a_turn_and_brings_the_conversation_forward() {
        let mut store = json!({});
        for (chat, id) in [(1, 1), (1, 2), (2, 3), (1, 2)] {
            add_turn(&mut store, &target(chat, id), "m", turn(id, "Привет", ""));
        }
        assert_eq!(chats(&store)[0]["id"], "1");
        assert_eq!(turns(&chats(&store)[0]).len(), 2);
        let last = Snapshot { text: "Hi".into(), phase: Phase::Failed("Broken".into()), note: None };
        record(&mut store, &target(1, 2), &last);
        let shown = shown(&turns(&chats(&store)[0])[1], None, 1000);
        assert!(shown.incomplete && shown.markdown.contains("Hi") && shown.markdown.contains("Broken"), "{}", shown.markdown);
    }

    #[test]
    fn context_keeps_order_and_skips_turns_without_an_answer() {
        let list = [turn(1, "a", "1"), turn(2, "b", ""), turn(3, "c", "3")];
        assert_eq!(context(&list, 25), [("a".into(), "1".into()), ("c".into(), "3".into())]);
        assert_eq!(context(&list, 1), [("c".into(), "3".into())]);
        let big: Vec<Value> = (0..10).map(|i| turn(i, "a", &"x".repeat(100_000))).collect();
        assert_eq!(context(&big, 25).len(), 3);
    }

    #[test]
    fn a_sent_text_is_not_a_new_message_until_it_changes() {
        let mut state = json!({});
        typed(&mut state, &json!({"searchText": " Привет "}));
        assert_eq!(draft(&state).as_deref(), Some("Привет"));
        use_draft(&mut state);
        typed(&mut state, &json!({"searchText": "Привет"}));
        assert_eq!(draft(&state), None);
        typed(&mut state, &json!({"searchText": "Привет!"}));
        assert_eq!(draft(&state).as_deref(), Some("Привет!"));
    }

    #[test]
    fn titles_are_cut_between_characters() {
        assert_eq!(title(&"👋".repeat(60)), format!("{}…", "👋".repeat(50)));
        assert_eq!(title(" a\nb "), "a b");
    }
}
