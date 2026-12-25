//! Long work in the background: one job per open command, with progress and cancel.
use crate::kit::{self, View};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::watch;

/// How a job ended well. `path` is a file that can be shown.
#[derive(Clone)]
pub struct Done {
    pub message: String,
    pub path: Option<String>,
}

#[derive(Clone)]
enum Status {
    Running(u8),
    Done(Done),
    Failed(String),
    Cancelled,
}

struct Inner {
    title: String,
    status: Mutex<Status>,
    cancel: watch::Sender<bool>,
}

/// What the work itself gets, to report how far it is.
#[derive(Clone)]
pub struct Job {
    inner: Arc<Inner>,
    ctx: ExtensionContext,
}

impl Job {
    /// `fraction` from 0 to 1. The view is redrawn when the whole percentage changes.
    pub fn progress(&self, fraction: f64) {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
        let mut status = lock(&self.inner.status);
        if matches!(*status, Status::Running(now) if now != percent) {
            *status = Status::Running(percent);
            drop(status);
            let _ = self.ctx.invalidate();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn jobs() -> MutexGuard<'static, HashMap<String, Arc<Inner>>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Arc<Inner>>>> = OnceLock::new();
    lock(JOBS.get_or_init(Mutex::default))
}

/// Starts `work`. Only one job runs at a time in an open command; closing the command ends it.
pub fn start<F, Fut>(ctx: &ExtensionContext, session: &str, title: &str, work: F) -> Result<(), String>
where
    F: FnOnce(Job) -> Fut,
    Fut: Future<Output = Result<Done, String>> + Send + 'static,
{
    if running(session) {
        return Err("Something is already running here. Wait for it, or cancel it first.".into());
    }
    let (cancel, mut stop) = watch::channel(false);
    let inner = Arc::new(Inner { title: title.into(), status: Mutex::new(Status::Running(0)), cancel });
    let job = Job { inner: inner.clone(), ctx: ctx.clone() };
    let task = work(job.clone());
    ctx.spawn(async move {
        // Dropping the work stops its programs and removes its unfinished files.
        let end = tokio::select! {
            result = task => match result {
                Ok(done) => Status::Done(done),
                Err(reason) => Status::Failed(reason),
            },
            _ = stop.wait_for(|stop| *stop) => Status::Cancelled,
        };
        *lock(&job.inner.status) = end;
        let _ = job.ctx.invalidate();
    })?;
    jobs().insert(session.into(), inner);
    Ok(())
}

pub fn running(session: &str) -> bool {
    jobs().get(session).is_some_and(|job| matches!(*lock(&job.status), Status::Running(_)))
}

pub fn finished(session: &str) -> bool {
    jobs().get(session).is_some_and(|job| matches!(*lock(&job.status), Status::Done(_)))
}

pub fn cancel(session: &str) {
    if let Some(job) = jobs().get(session) {
        job.cancel.send_replace(true);
    }
}

pub fn forget(session: &str) {
    jobs().remove(session);
}

/// The section that shows the job of this command, if there is one.
pub fn section(session: &str, view: &mut View, detail: bool) -> Option<Value> {
    let job = jobs().get(session).cloned()?;
    let status = lock(&job.status).clone();
    let (note, icon, mut actions, path) = match status {
        Status::Running(percent) => (format!("{percent}%"), "raycast-clock", vec![view.action("Cancel", "cancel-job", Value::Null)], None),
        Status::Done(done) => (done.message, "raycast-checkmark", vec![], done.path),
        Status::Failed(reason) => (reason, "raycast-warning", vec![], None),
        Status::Cancelled => ("Cancelled".into(), "raycast-xmark", vec![], None),
    };
    if let Some(path) = &path {
        actions.push(view.action("Show Result in Folder", "reveal", json!(path)));
        actions.push(kit::copy(view, "Copy Result Path", path, "Path Copied"));
    }
    actions.push(kit::refresh(view));
    let mut row = kit::row("job", &job.title, if detail { "" } else { &note }, icon, &[], actions);
    if detail {
        let mut rows = vec![("Status".to_owned(), note)];
        rows.extend(path.map(|path| ("File".to_owned(), path)));
        kit::aside(&mut row, "", &rows);
    }
    Some(tezbar_port_kit::ui::section("Task", vec![row]))
}
