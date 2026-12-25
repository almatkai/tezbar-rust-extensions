//! Work that takes a while. It runs in the background, one task per open command, so that the view
//! answers at once, can stop it, and is drawn again when something arrives. From the accepted lane
//! `productivity-01`.
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, OnceLock,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::sync::Notify;

const MAX_ANSWER: usize = 400_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The settings are the way out.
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
    /// What else the task found out.
    pub extra: Value,
}

/// One task. The view reads it, the background writes it.
pub struct Run {
    now: Mutex<Snapshot>,
    stop: Notify,
    /// Its window closed while it was working, and nobody has dealt with what had arrived.
    cut: AtomicBool,
}

impl Run {
    pub fn snapshot(&self) -> Snapshot {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn working(&self) -> bool {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).phase == Phase::Working
    }

    pub fn change(&self, change: impl FnOnce(&mut Snapshot)) {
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

    pub fn add(&self, name: &str, value: impl Into<Value>) {
        self.change(|now| now.extra[name] = value.into());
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
}

/// When a window closes, its tasks are dropped before the extension hears of it. What has arrived
/// can still be kept then.
struct Ending(Arc<Run>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.change(|now| {
            if now.phase == Phase::Working {
                self.0.cut.store(true, Ordering::SeqCst);
                now.phase = Phase::Stopped;
            }
        });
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
/// nothing is done twice.
pub fn start<J, F>(ctx: &ExtensionContext, payload: &Value, job: J) -> Result<Arc<Run>, String>
where
    J: FnOnce(ExtensionContext, Arc<Run>) -> F,
    F: Future<Output = Result<(), Fault>> + Send + 'static,
{
    if let Some(run) = run(payload).filter(|r| r.working()) {
        return Ok(run);
    }
    forget(payload);
    let run = Arc::new(Run { now: Mutex::new(Snapshot { text: String::new(), phase: Phase::Working, extra: json!({}) }), stop: Notify::new(), cut: AtomicBool::new(false) });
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
