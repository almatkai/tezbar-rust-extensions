//! Work that goes on while the view waits, and after the command was closed.
use super::catalog::App;
use crate::kit::effect;
use serde_json::json;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the work changed on the screen.
#[derive(Clone, Default)]
pub struct Outcome {
    /// A new list. Without one the old list stays.
    pub apps: Option<Vec<App>>,
    pub error: Option<String>,
    pub notice: Option<(String, bool)>,
}

pub struct Job {
    /// How many applications are being uninstalled. Zero while the list is read.
    pub uninstalling: usize,
    outcome: Mutex<Option<Outcome>>,
    finished: AtomicBool,
    seen: AtomicBool,
}

impl Job {
    /// The result, once there is one. The job counts as seen from then on.
    pub fn result(&self) -> Option<Outcome> {
        if !self.finished.load(Ordering::SeqCst) {
            return None;
        }
        self.seen.store(true, Ordering::SeqCst);
        let stopped = Outcome { notice: Some(("The work stopped unexpectedly".into(), false)), ..Outcome::default() };
        Some(lock(&self.outcome).clone().unwrap_or(stopped))
    }

    /// Worth showing in a view that is opened now: it still runs, or nobody saw how an uninstall ended.
    fn open(&self) -> bool {
        !self.finished.load(Ordering::SeqCst) || (self.uninstalling > 0 && !self.seen.load(Ordering::SeqCst))
    }
}

static CURRENT: Mutex<Option<Arc<Job>>> = Mutex::new(None);

pub fn current() -> Option<Arc<Job>> {
    lock(&CURRENT).clone()
}

pub fn unfinished() -> Option<Arc<Job>> {
    current().filter(|job| job.open())
}

/// Starts work that runs to its end even when the command is closed, because an uninstall must
/// not lose its supervisor half-way. The app keeps this process until then.
pub async fn start(ctx: &ExtensionContext, uninstalling: usize, work: impl Future<Output = Outcome> + Send + 'static) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let job = Arc::new(Job { uninstalling, outcome: Mutex::new(None), finished: AtomicBool::new(false), seen: AtomicBool::new(false) });
    {
        let mut current = lock(&CURRENT);
        if current.as_ref().is_some_and(|job| !job.finished.load(Ordering::SeqCst)) {
            return Err("BC Uninstaller is still busy".into());
        }
        *current = Some(job.clone());
    }
    let key = format!("job-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    if let Err(reason) = effect(ctx, "host.background.retain", json!({"key": key, "durable": false})).await {
        *lock(&CURRENT) = None;
        return Err(reason);
    }
    let (host, running) = (ctx.host_client.clone(), job.clone());
    tokio::spawn(async move {
        // A task of its own, so that a panic in the work still releases the process.
        if let Ok(outcome) = tokio::spawn(work).await {
            *lock(&running.outcome) = Some(outcome);
        }
        running.finished.store(true, Ordering::SeqCst);
        let _ = host.call("host.background.release", json!({"key": key})).await;
    });
    watch(ctx, &job)
}

/// Redraws the open view until it has shown the end of the work. A refresh that meets a busy
/// session is dropped, hence the repetition.
pub fn watch(ctx: &ExtensionContext, job: &Arc<Job>) -> Result<(), String> {
    let (watcher, job) = (ctx.clone(), job.clone());
    ctx.spawn(async move {
        let (mut pause, mut after) = (100, 0);
        while after < 12 {
            tokio::time::sleep(Duration::from_millis(pause)).await;
            pause = (pause + 100).min(600);
            if job.finished.load(Ordering::SeqCst) {
                after += 1;
                if watcher.invalidate().is_err() || (after >= 2 && job.seen.load(Ordering::SeqCst)) {
                    return;
                }
            }
        }
    })
}
