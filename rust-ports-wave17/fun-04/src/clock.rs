//! Asks the app for a new picture at a chosen moment. The app then calls the extension with
//! `extension:refresh-session`, and the extension works out from the time what is to be seen.
use crate::kit::set;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, OnceLock, PoisonError,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;

/// Milliseconds on a clock that never jumps, counted from the first use in this process.
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The alarms that still count.
static ALARMS: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

fn alarms() -> MutexGuard<'static, BTreeSet<u64>> {
    ALARMS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Replaces the alarm of this session with one for `moment`, given on the clock of `now_ms`.
pub fn wake_at(ctx: &ExtensionContext, state: &mut Value, moment: u64) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    stop(state);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    alarms().insert(id);
    let session = ctx.clone();
    let started = ctx.spawn(async move {
        // One millisecond more, so that the moment is over when the picture is made.
        tokio::time::sleep(Duration::from_millis(moment.saturating_sub(now_ms()) + 1)).await;
        if alarms().remove(&id) {
            // The app is gone when this fails, and then nobody waits for a picture.
            let _ = session.invalidate();
        }
    });
    if started.is_err() {
        alarms().remove(&id);
        return started;
    }
    set(state, "alarm", id);
    Ok(())
}

pub fn stop(state: &mut Value) {
    if let Some(id) = state["alarm"].as_u64() {
        alarms().remove(&id);
    }
    set(state, "alarm", Value::Null);
}
