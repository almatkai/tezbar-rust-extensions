//! An answer that takes a while. It arrives in the background, one per open command, so that the
//! view answers at once, can stop it, and is drawn again when something arrives. From the accepted
//! lane `productivity-13`.
use crate::kit::{self, Fault};
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::Notify;

pub const MAX_ANSWER: usize = 300_000;

#[derive(Clone, Debug, PartialEq)]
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
}

/// The view reads it, the background writes it.
pub struct Run {
    now: Mutex<Snapshot>,
    stop: Notify,
    /// Its window closed while it was working, and nobody has dealt with what had arrived.
    cut: AtomicBool,
    /// What was asked.
    pub question: Value,
}

impl Run {
    pub fn snapshot(&self) -> Snapshot {
        kit::lock(&self.now).clone()
    }

    pub fn working(&self) -> bool {
        kit::lock(&self.now).phase == Phase::Working
    }

    pub fn append(&self, text: &str) -> Result<(), Fault> {
        let mut now = kit::lock(&self.now);
        now.text.push_str(text);
        if now.text.len() > MAX_ANSWER { Err("The answer is longer than Tezbar shows. Ask for a shorter one.".into()) } else { Ok(()) }
    }

    /// Ends the task and waits until it is over. Whether there was something to end: also true, once,
    /// for a task that was cut off because its window closed.
    pub async fn stop(&self) -> bool {
        let open = self.working() || self.cut.load(Ordering::SeqCst);
        if open {
            self.stop.notify_one();
            let limit = Instant::now() + Duration::from_secs(5);
            while self.working() && Instant::now() < limit {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            self.cut.store(false, Ordering::SeqCst);
        }
        open
    }

    fn end(&self, phase: Phase) -> bool {
        let mut now = kit::lock(&self.now);
        let open = now.phase == Phase::Working;
        if open {
            now.phase = phase;
        }
        open
    }
}

/// When a window closes, its tasks are dropped before the extension hears of it. What has arrived
/// can still be kept then.
struct Ending(Arc<Run>);

impl Drop for Ending {
    fn drop(&mut self) {
        if self.0.end(Phase::Stopped) {
            self.0.cut.store(true, Ordering::SeqCst);
        }
    }
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Run>>>> = LazyLock::new(Mutex::default);

pub fn run(payload: &Value) -> Option<Arc<Run>> {
    kit::lock(&SESSIONS).get(kit::text(payload, "sessionId")).cloned()
}

/// Drops the task of this session.
pub fn forget(payload: &Value) {
    kit::lock(&SESSIONS).remove(kit::text(payload, "sessionId"));
}

/// Starts a task for this session. The one before must be over.
pub fn start<J, F>(ctx: &ExtensionContext, payload: &Value, question: Value, job: J) -> Result<(), Fault>
where
    J: FnOnce(ExtensionContext, Arc<Run>) -> F,
    F: Future<Output = Result<(), Fault>> + Send + 'static,
{
    let now = Mutex::new(Snapshot { text: String::new(), phase: Phase::Working });
    let run = Arc::new(Run { now, stop: Notify::new(), cut: AtomicBool::new(false), question });
    let (own, session) = (run.clone(), ctx.clone());
    let work = job(ctx.clone(), run.clone());
    let ending = Ending(run.clone());
    ctx.spawn(async move {
        let _ending = ending;
        let phase = tokio::select! {
            biased;
            _ = own.stop.notified() => Phase::Stopped,
            result = work => result.map_or_else(Phase::Failed, |()| Phase::Done),
        };
        own.end(phase);
        let _ = session.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = session.invalidate();
    })?;
    kit::lock(&SESSIONS).insert(kit::text(payload, "sessionId").to_owned(), run);
    Ok(())
}
