//! A summary in the making. It runs in the background, one per open command, so that the view can
//! show how far it is and stop it.
use crate::kit::Fault;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::Notify;

const LONGEST: usize = 300_000;

#[derive(Clone, Copy, PartialEq)]
pub enum Phase {
    Working,
    Done,
    Stopped,
    Failed,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Working => "working",
            Phase::Done => "done",
            Phase::Stopped => "stopped",
            Phase::Failed => "failed",
        }
    }
}

struct Now {
    phase: Phase,
    /// What happens at the moment.
    step: String,
    text: String,
    note: String,
    fault: Option<Fault>,
}

pub struct Run {
    now: Mutex<Now>,
    stop: Notify,
}

impl Run {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn json(&self) -> Value {
        let now = self.now();
        let fault = now.fault.as_ref().map(|fault| json!({"title": fault.title, "message": fault.message, "settings": fault.settings, "links": fault.links}));
        json!({"phase": now.phase.name(), "step": now.step, "text": now.text.trim(), "note": now.note, "fault": fault})
    }

    pub fn step(&self, ctx: &ExtensionContext, step: String) {
        self.now().step = step;
        let _ = ctx.invalidate();
    }

    /// A remark that stays below the summary.
    pub fn note(&self, note: &str) {
        self.now().note = note.to_owned();
    }

    pub fn add(&self, text: &str) -> Result<(), Fault> {
        let mut now = self.now();
        now.text.push_str(text);
        if now.text.len() > LONGEST { Err(Fault::titled("Summary Too Long", "The model wrote more than fits here.")) } else { Ok(()) }
    }

    /// Ends the work and waits until it is over.
    pub async fn stop(&self) {
        self.stop.notify_one();
        let limit = Instant::now() + Duration::from_secs(5);
        while self.now().phase == Phase::Working && Instant::now() < limit {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn sessions() -> MutexGuard<'static, HashMap<String, Arc<Run>>> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Run>>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn of(session: &str) -> Option<Arc<Run>> {
    sessions().get(session).cloned()
}

/// Drops the work of this session and ends it if it still goes on.
pub fn forget(session: &str) {
    if let Some(run) = sessions().remove(session) {
        run.stop.notify_one();
    }
}

pub fn start<F>(ctx: &ExtensionContext, session: &str, job: impl FnOnce(Arc<Run>) -> F) -> Result<(), String>
where
    F: Future<Output = Result<(), Fault>> + Send + 'static,
{
    forget(session);
    let now = Now { phase: Phase::Working, step: String::new(), text: String::new(), note: String::new(), fault: None };
    let run = Arc::new(Run { now: Mutex::new(now), stop: Notify::new() });
    let (own, view) = (run.clone(), ctx.clone());
    let work = job(run.clone());
    ctx.spawn(async move {
        let result = tokio::select! {
            biased;
            _ = own.stop.notified() => None,
            result = work => Some(result),
        };
        {
            let mut now = own.now();
            now.phase = match &result {
                None => Phase::Stopped,
                Some(Ok(())) => Phase::Done,
                Some(Err(_)) => Phase::Failed,
            };
            now.fault = result.and_then(Result::err);
        }
        let _ = view.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = view.invalidate();
    })?;
    sessions().insert(session.to_owned(), run);
    Ok(())
}
