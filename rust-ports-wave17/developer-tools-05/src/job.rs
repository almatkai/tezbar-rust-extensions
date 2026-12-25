//! One long change at a time, such as installing a program.
//!
//! It goes on when the command is closed, because stopping an installer half-way leaves a mess.
//! An open view follows it; when nobody is looking, a notification tells how it ended.
use crate::kit::{self, lock};
use crate::process::Tail;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::sync::Notify;

pub struct Job {
    title: String,
    /// What the running program printed last.
    pub tail: Tail,
    step: Mutex<String>,
    outcome: Mutex<Option<Result<String, String>>>,
    stop: Notify,
    finished: AtomicBool,
    seen: AtomicBool,
}

static CURRENT: Mutex<Option<Arc<Job>>> = Mutex::new(None);

impl Job {
    /// Tells which part of the work is running.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn step(&self, text: String) {
        *lock(&self.step) = text;
    }

    fn finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }
}

pub fn running() -> bool {
    lock(&CURRENT).as_ref().is_some_and(|job| !job.finished())
}

/// Starts the work. `Ok` of the work is its result for a person, `Err` the reason it failed.
pub async fn start<F>(ctx: &ExtensionContext, title: &str, work: impl FnOnce(Arc<Job>) -> F) -> Result<(), String>
where
    F: Future<Output = Result<String, String>> + Send + 'static,
{
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let job = Arc::new(Job {
        title: title.to_owned(),
        tail: Tail::default(),
        step: Mutex::default(),
        outcome: Mutex::new(None),
        stop: Notify::new(),
        finished: AtomicBool::new(false),
        seen: AtomicBool::new(false),
    });
    {
        let mut current = lock(&CURRENT);
        if let Some(busy) = current.as_ref().filter(|job| !job.finished()) {
            return Err(format!("{} is not finished yet", busy.title));
        }
        *current = Some(job.clone());
    }
    let key = format!("work-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    if let Err(reason) = kit::effect(ctx, "host.background.retain", json!({"key": key, "durable": false})).await {
        *lock(&CURRENT) = None;
        return Err(reason);
    }
    let (work, host) = (work(job.clone()), ctx.host_client.clone());
    tokio::spawn(async move {
        // A task of its own, so that a panic in the work still releases the process.
        let mut task = tokio::spawn(work);
        let result = tokio::select! {
            done = &mut task => done.unwrap_or_else(|_| Err("The work stopped unexpectedly".into())),
            () = job.stop.notified() => {
                task.abort();
                let _ = task.await;
                Err("Cancelled".into())
            }
        };
        let (title, body) = match &result {
            Ok(text) => (job.title.clone(), text.clone()),
            Err(reason) => (format!("{} failed", job.title), reason.clone()),
        };
        *lock(&job.outcome) = Some(result);
        job.finished.store(true, Ordering::SeqCst);
        // An open view shows the end within moments.
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if job.seen.load(Ordering::SeqCst) {
                break;
            }
        }
        if !job.seen.load(Ordering::SeqCst) {
            let _ = host.call("host.notifications.show", json!({"id": key, "title": title, "body": body})).await;
        }
        let _ = host.call("host.background.release", json!({"key": key})).await;
    });
    Ok(())
}

/// Opens the screen of the running or last job, and keeps it fresh until it has shown the end. A
/// refresh that meets a busy session is dropped by the SDK, hence the repetition.
pub fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let job = lock(&CURRENT).clone().ok_or("Nothing is running")?;
    let (watcher, watched) = (ctx.clone(), job.clone());
    ctx.spawn(async move {
        let (mut pause, mut after) = (100, 0);
        while after < 12 && !(after >= 2 && watched.seen.load(Ordering::SeqCst)) {
            tokio::time::sleep(Duration::from_millis(pause)).await;
            pause = (pause + 100).min(600);
            after += usize::from(watched.finished());
            if watcher.invalidate().is_err() {
                return;
            }
        }
    })?;
    if let Some(state) = state.as_object_mut() {
        state.insert("screen".into(), json!("job"));
        state.insert("told".into(), json!(false));
    }
    Ok(draw(&job, state))
}

/// The answer to a refresh while that screen is open.
pub fn refresh(state: &mut Value) -> CoreResult {
    let job = lock(&CURRENT).clone();
    Ok(job.filter(|_| state["told"] != true).map_or_else(sdk::unchanged, |job| draw(&job, state)))
}

/// Asks, then stops the work. The program and everything it started end.
pub async fn cancel(ctx: &ExtensionContext, state: &mut Value, detail: &str) -> CoreResult {
    let job = lock(&CURRENT).clone().ok_or("Nothing is running")?;
    if job.finished() || !kit::confirm(ctx, "Cancel the running change?", detail, "Cancel It").await? {
        return Ok(draw(&job, state));
    }
    job.stop.notify_one();
    show(ctx, state)
}

fn draw(job: &Job, state: &mut Value) -> Value {
    let over = job.finished();
    job.seen.fetch_or(over, Ordering::SeqCst);
    let outcome = lock(&job.outcome).clone();
    let title = ui::escape_markdown(&job.title);
    let head = match &outcome {
        None => format!("# {title}…\n\n{}\n\nThis goes on when you close the command.", ui::escape_markdown(&lock(&job.step))),
        Some(Ok(text)) => format!("# {title}\n\n{}", ui::escape_markdown(text)),
        Some(Err(reason)) => format!("# {title} failed\n\n{}", ui::escape_markdown(reason)),
    };
    let said = job.tail.text();
    let lines: Vec<&str> = said.lines().filter(|l| l.chars().any(char::is_alphanumeric)).collect();
    let said = lines.get(lines.len().saturating_sub(100)..).unwrap_or_default().join("\n");
    let text = if said.is_empty() { head } else { format!("{head}\n\n{}", kit::fence(&said)) };
    let mut view = View::default();
    let mut actions = vec![view.action(if over { "Back to List" } else { "Leave It Running" }, "reload", Value::Null)];
    if !over {
        actions.push(view.action("Cancel", "cancel-job", Value::Null));
    }
    let mut root = kit::detail(&text, &actions);
    kit::set(&mut root, "isLoading", !over);
    let reply = view.finish(state, &job.title, root);
    if let Some(state) = state.as_object_mut() {
        state.insert("told".into(), json!(over));
    }
    match outcome {
        Some(Ok(_)) => kit::with_notice(reply, &format!("{}: done", job.title), true),
        Some(Err(_)) => kit::with_notice(reply, &format!("{} failed", job.title), false),
        None => reply,
    }
}
