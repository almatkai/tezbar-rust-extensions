//! Requests that take a while. They run in the background, one per open command, so that the view
//! answers at once, can stop them, and is drawn again when something arrives.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::sync::Notify;

const MAX_ANSWER: usize = 400_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The key was rejected, so the settings are the way out.
    pub key: bool,
    pub text: String,
}

impl Fault {
    pub fn key(text: impl Into<String>) -> Self {
        Fault { key: true, text: text.into() }
    }
}

impl From<String> for Fault {
    fn from(text: String) -> Self {
        Fault { key: false, text }
    }
}

impl From<&str> for Fault {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Working,
    Done,
    Stopped,
    Failed(Fault),
}

#[derive(Clone)]
pub struct Snapshot {
    pub text: String,
    pub phase: Phase,
    /// What else the task found out. `note` is a line below the answer.
    pub extra: Value,
}

/// One task. The view reads it, the background writes it.
pub struct Run {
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

    fn change(&self, change: impl FnOnce(&mut Snapshot)) {
        change(&mut self.now.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn append(&self, text: &str) -> Result<(), Fault> {
        let mut size = 0;
        self.change(|now| {
            now.text.push_str(text);
            size = now.text.len();
        });
        if size > MAX_ANSWER { Err("The answer is longer than Tezbar shows. Ask for a shorter one.".into()) } else { Ok(()) }
    }

    /// Replaces the answer by a longer or corrected one.
    pub fn put(&self, text: String) -> Result<(), Fault> {
        let size = text.len();
        self.change(|now| now.text = text);
        if size > MAX_ANSWER { Err("The answer is longer than Tezbar shows. Ask for a shorter one.".into()) } else { Ok(()) }
    }

    pub fn add(&self, name: &str, value: impl Into<Value>) {
        self.change(|now| now.extra[name] = value.into());
    }

    /// The answer is complete. The task may go on to look up details about it.
    pub fn finish(&self) {
        self.change(|now| now.phase = Phase::Done);
    }

    /// Ends the task and waits until it is over.
    async fn stop(&self) {
        self.stop.notify_one();
        let limit = Instant::now() + Duration::from_secs(5);
        while self.working() && Instant::now() < limit {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn sessions() -> MutexGuard<'static, HashMap<String, Arc<Run>>> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Run>>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

pub fn run(payload: &Value) -> Option<Arc<Run>> {
    sessions().get(ui::text(payload, "sessionId")).cloned()
}

/// Drops the task of this session and ends it if it is still running.
pub fn forget(payload: &Value) {
    if let Some(run) = sessions().remove(ui::text(payload, "sessionId")) {
        run.stop.notify_one();
    }
}

/// Starts a task for this session. A second press while one is running changes nothing, so that
/// nothing is sent twice.
pub fn start<J, F>(ctx: &ExtensionContext, payload: &Value, job: J) -> Result<Arc<Run>, String>
where
    J: FnOnce(ExtensionContext, Arc<Run>) -> F,
    F: Future<Output = Result<(), Fault>> + Send + 'static,
{
    if let Some(run) = run(payload).filter(|r| r.working()) {
        return Ok(run);
    }
    forget(payload);
    let run = Arc::new(Run { now: Mutex::new(Snapshot { text: String::new(), phase: Phase::Working, extra: json!({}) }), stop: Notify::new() });
    let (own, session) = (run.clone(), ctx.clone());
    let work = job(ctx.clone(), run.clone());
    ctx.spawn(async move {
        let phase = tokio::select! {
            biased;
            _ = own.stop.notified() => Phase::Stopped,
            result = work => result.map_or_else(Phase::Failed, |()| Phase::Done),
        };
        own.change(|now| {
            if now.phase == Phase::Working {
                now.phase = phase;
            }
        });
        let _ = session.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = session.invalidate();
    })?;
    sessions().insert(ui::text(payload, "sessionId").to_owned(), run.clone());
    Ok(run)
}

/// What a call asks for: "start", "refresh", "search", "more", the verb of an action, or "draw" to
/// show the current screen again. `None` when there is nothing to answer.
pub fn step(op: &str, payload: &Value, state: &mut Value) -> Option<(String, Value)> {
    let verb = match op {
        "extension:run-command" => {
            forget(payload);
            *state = json!({});
            "start"
        }
        "extension:dispose-session" => {
            forget(payload);
            return None;
        }
        "extension:invoke-action" => return Some(ui::route(state, payload).unwrap_or(("draw".into(), Value::Null))),
        "extension:refresh-session" => "draw",
        "extension:search-text-changed" => "search",
        "extension:load-more" => "more",
        _ => return None,
    };
    Some((verb.to_owned(), Value::Null))
}

/// The actions that every answer has. `None` when the screen has to be drawn.
pub async fn common(ctx: &ExtensionContext, payload: &Value, verb: &str) -> Result<Option<Value>, String> {
    let text = || run(payload).map(|r| r.snapshot().text.trim().to_owned()).unwrap_or_default();
    match verb {
        "settings" => kit::settings(ctx).await.map(Some),
        "copy" => ui::copy_text(ctx, &text(), "Copied").await.map(Some),
        "paste" => {
            kit::paste(ctx, &text()).await?;
            Ok(Some(ui::hud("Pasted")))
        }
        "stop" => {
            if let Some(run) = run(payload) {
                run.stop().await;
            }
            Ok(None)
        }
        // A form has nothing to update by itself, and drawing it could disturb what is typed.
        "draw" | "search" | "more" if run(payload).is_none() => Ok(Some(sdk::unchanged())),
        "search" | "more" => Ok(Some(sdk::unchanged())),
        _ => Ok(None),
    }
}

/// How an answer is shown.
#[derive(Default)]
pub struct Page<'a> {
    pub title: &'a str,
    pub waiting: &'a str,
    pub failed: &'a str,
    pub copy: &'a str,
    /// Empty when the answer cannot be pasted.
    pub paste: &'a str,
    /// The way back to the form, which has the verb "edit". Empty when there is none.
    pub edit: &'a str,
    /// The answer is text, not Markdown.
    pub plain: bool,
    /// The extension has no settings that could help.
    pub no_settings: bool,
    pub rows: Vec<Value>,
    /// Another way when it failed: title and verb.
    pub other: Option<(&'a str, &'a str)>,
    /// Further actions for an answer: title and verb.
    pub more: Vec<(&'a str, &'a str)>,
}

pub fn page(state: &mut Value, run: &Run, page: Page<'_>) -> Value {
    let now = run.snapshot();
    let (working, any) = (now.phase == Phase::Working, !now.text.trim().is_empty());
    let mut view = View::default();
    let mut actions = vec![];
    if working {
        actions.push(view.act("Stop", "stop", Value::Null));
    }
    if let Phase::Failed(fault) = &now.phase {
        if fault.key {
            actions.push(view.act("Open Settings", "settings", Value::Null));
        }
        actions.push(view.act("Try Again", "again", Value::Null));
        actions.extend(page.other.map(|(title, verb)| view.act(title, verb, Value::Null)));
    }
    if !working && any {
        actions.push(view.act(page.copy, "copy", Value::Null));
        if !page.paste.is_empty() {
            actions.push(view.act(page.paste, "paste", Value::Null));
        }
        actions.extend(page.more.iter().map(|(title, verb)| view.act(title, verb, Value::Null)));
    }
    let mut props = json!({"navigationTitle": page.title, "isLoading": working});
    if !page.edit.is_empty() {
        actions.push(view.act(page.edit, "edit", Value::Null));
        props["backActionId"] = json!(view.hook("edit", Value::Null));
    }
    if !working {
        actions.push(view.act("Try Again", "again", Value::Null));
        if !page.no_settings {
            actions.push(view.act("Open Settings", "settings", Value::Null));
        }
        // An action can be offered at two places; the first one counts.
        let mut seen = vec![];
        actions.retain(|id| !seen.contains(id) && { seen.push(id.clone()); true });
    }
    let shown = if page.plain { kit::plain(&now.text) } else { kit::answer_markdown(&now.text) };
    let markdown = match (&now.phase, any) {
        (Phase::Failed(fault), false) => format!("# {}\n\n{}", ui::escape_markdown(page.failed), ui::escape_markdown(&fault.text)),
        (Phase::Stopped, false) => "Stopped before there was an answer.".into(),
        (_, false) => ui::escape_markdown(page.waiting),
        (phase, true) => {
            let reason = match phase {
                Phase::Failed(fault) => fault.text.as_str(),
                Phase::Stopped => "You stopped this answer.",
                Phase::Working | Phase::Done => "",
            };
            let below = [reason, ui::text(&now.extra, "note")].map(|line| if line.is_empty() { String::new() } else { format!("\n\n---\n\n{}", ui::escape_markdown(line)) });
            format!("{shown}{}", below.concat())
        }
    };
    props["markdown"] = json!(markdown);
    props["actionIds"] = json!(actions);
    let mut root = ui::node("Detail", props, vec![]);
    if !page.rows.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), page.rows);
    }
    kit::show(view, state, page.title, root)
}

/// The text of a form field, checked before anything is sent.
pub fn typed(payload: &Value, name: &str, empty: &str) -> Result<String, String> {
    let text = kit::field(payload, name);
    if text.trim().is_empty() {
        return Err(empty.into());
    }
    if text.len() > kit::MAX_TEXT {
        return Err("This text is too long. Shorten it and try again.".into());
    }
    Ok(text.to_owned())
}

/// A form with one text field, which keeps what was sent before. Two marks in `field` are not for the
/// app: `line` for a field of one line, and `noSettings` for an extension without settings.
pub fn ask_form(state: &mut Value, title: &str, submit: &str, mut field: Value, others: Vec<Value>) -> CoreResult {
    let mut view = View::default();
    let send = view.send(submit, "submit");
    let mut actions = vec![send];
    if field["noSettings"] != true {
        actions.push(view.act("Open Settings", "settings", Value::Null));
    }
    field["defaultValue"] = json!(ui::text(state, "text"));
    field["required"] = json!(true);
    let kind = if field["line"] == true { "Form.TextField" } else { "Form.TextArea" };
    if let Some(props) = field.as_object_mut() {
        props.remove("line");
        props.remove("noSettings");
    }
    let fields = std::iter::once(ui::node(kind, field, vec![])).chain(others).collect();
    let root = ui::node("Form", json!({"navigationTitle": title, "actionIds": actions}), fields);
    Ok(kit::show(view, state, title, root))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_of(text: &str, phase: Phase) -> Run {
        Run { now: Mutex::new(Snapshot { text: text.into(), phase, extra: json!({"note": "a note"}) }), stop: Notify::new() }
    }

    fn titles(run: &Run) -> (Vec<String>, String) {
        let shape = Page { title: "T", waiting: "Wait", failed: "No", copy: "Copy It", paste: "Paste It", edit: "Edit", ..Page::default() };
        let reply = page(&mut json!({}), run, shape);
        let titles = reply["root"]["props"]["actionIds"].as_array().unwrap().iter();
        let title = |id: &Value| reply["actions"].as_array().unwrap().iter().find(|a| a["id"] == *id).unwrap()["title"].as_str().unwrap().to_owned();
        (titles.map(title).collect(), reply["root"]["props"]["markdown"].as_str().unwrap().to_owned())
    }

    #[test]
    fn the_first_action_fits_the_state() {
        assert_eq!(titles(&run_of("", Phase::Working)).0, ["Stop", "Edit"]);
        assert_eq!(titles(&run_of("Hi", Phase::Done)).0, ["Copy It", "Paste It", "Edit", "Try Again", "Open Settings"]);
        assert_eq!(titles(&run_of("", Phase::Failed(Fault::key("bad")))).0, ["Open Settings", "Try Again", "Edit"]);
        assert_eq!(titles(&run_of("", Phase::Failed("bad".into()))).0, ["Try Again", "Edit", "Open Settings"]);
    }

    #[test]
    fn an_incomplete_answer_says_so() {
        let (_, shown) = titles(&run_of("Part", Phase::Failed("Cut off".into())));
        assert!(shown.starts_with("Part") && shown.contains("Cut off") && shown.ends_with("a note"), "{shown}");
        assert!(titles(&run_of("Part", Phase::Stopped)).1.contains("You stopped"));
        assert_eq!(titles(&run_of("", Phase::Working)).1, "Wait");
    }
}
