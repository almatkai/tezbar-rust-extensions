//! Requests that take a while: one per open command, in the background, so that the page answers
//! at once and the user can cancel.
use crate::kit::Fault;
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::Notify;

type Outcome = Result<Value, Fault>;

#[derive(Default)]
struct Job {
    done: Mutex<Option<Outcome>>,
    stop: Notify,
}

fn jobs() -> MutexGuard<'static, HashMap<String, Arc<Job>>> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Job>>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether something is running, or finished and not collected yet.
pub fn busy(session: &str) -> bool {
    jobs().contains_key(session)
}

/// Starts `work`. While something is running a second start is ignored, so that nothing is sent twice.
pub fn start(ctx: &ExtensionContext, session: &str, work: impl Future<Output = Outcome> + Send + 'static) -> Result<(), String> {
    if busy(session) {
        return Ok(());
    }
    let job = Arc::new(Job::default());
    jobs().insert(session.to_owned(), job.clone());
    let own = ctx.clone();
    let started = ctx.spawn(async move {
        let outcome = tokio::select! {
            biased;
            _ = job.stop.notified() => return,
            outcome = work => outcome,
        };
        *job.done.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
        let _ = own.invalidate();
        // An update that met a running action was skipped, so ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = own.invalidate();
    });
    if started.is_err() {
        jobs().remove(session);
    }
    started
}

/// The result, once.
pub fn collect(session: &str) -> Option<Outcome> {
    let mut all = jobs();
    let outcome = all.get(session)?.done.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    all.remove(session);
    Some(outcome)
}

/// Ends the work and forgets its result.
pub fn stop(session: &str) {
    if let Some(job) = jobs().remove(session) {
        job.stop.notify_one();
    }
}
