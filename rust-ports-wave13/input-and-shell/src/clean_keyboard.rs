//! Clean Keyboard: ignores the keyboard for a chosen time. Windows only.
//!
//! The keyboard is locked only while the screen with the Unlock button is on show, so the mouse
//! can always end it. See `guard` for what else ends a lock.
#[cfg(feature = "fixture-network")]
mod fake;
mod guard;
#[cfg(all(windows, not(feature = "fixture-network")))]
mod hook;

#[cfg(feature = "fixture-network")]
use fake as keyboard;
#[cfg(all(windows, not(feature = "fixture-network")))]
use hook as keyboard;
#[cfg(all(not(windows), not(feature = "fixture-network")))]
mod keyboard {
    pub fn hold(_: &std::sync::Arc<super::guard::Lock>, ready: &super::guard::Ready) {
        let _ = ready.send(Err("Locking the keyboard works on Windows only".into()));
    }
    pub fn last_resort() {}
}

use crate::lease;
use guard::{Ending, Limits, Lock};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Seconds, as stored by the preference; 0 is "until unlocked".
const DURATIONS: &[(u64, &str)] = &[
    (15, "15 seconds"),
    (30, "30 seconds"),
    (60, "1 minute"),
    (120, "2 minutes"),
    (300, "5 minutes"),
    (3_600, "1 hour"),
    (86_400, "24 hours"),
    (0, "Until I unlock it"),
];

fn chosen(preference: &str) -> Option<u64> {
    let seconds = preference.parse().ok()?;
    DURATIONS.iter().any(|(known, _)| *known == seconds).then_some(seconds)
}

fn remaining(time: Duration) -> String {
    let total = time.as_secs_f64().ceil() as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds} s"),
        (0, _) => format!("{minutes} min {seconds} s"),
        _ => format!("{hours} h {minutes} min"),
    }
}

/// The lock that this session started and that is still on.
fn mine(state: &Value) -> Option<Arc<Lock>> {
    guard::current().filter(|lock| state["locked"] == true && !lock.over())
}

fn durations(state: &mut Value, notice: Option<&str>) -> Value {
    state["locked"] = json!(false);
    let mut view = ui::View::default();
    let rows = DURATIONS
        .iter()
        .map(|(seconds, title)| {
            let note = if *seconds == 0 { "24 hours at most" } else { "" };
            let actions = vec![view.action("Lock Keyboard", "lock", *seconds)];
            ui::list_item(&format!("for-{seconds}"), title, note, None, actions)
        })
        .collect();
    let root = ui::node(
        "List",
        json!({"navigationTitle": "Clean Keyboard", "searchBarPlaceholder": "Lock the keyboard for"}),
        vec![ui::section("Lock the keyboard for", rows)],
    );
    let mut reply = view.finish(state, "Lock Keyboard", root);
    reply["refreshMs"] = Value::Null;
    if let Some(notice) = notice {
        reply["effects"] = json!([{"kind": "hud", "title": notice}]);
    }
    reply
}

fn locked(state: &mut Value, lock: &Lock) -> Value {
    lock.screen_is_there();
    let mut view = ui::View::default();
    let actions = [view.action("Unlock Keyboard", "unlock", Value::Null)];
    let back = view.callback("unlock", Value::Null);
    let markdown = format!(
        "# Keyboard locked\n\nIt unlocks by itself in **{}**.\n\n\
         To unlock it now, click **Unlock Keyboard** below or press **Ctrl+U**. \
         Closing or hiding this window also unlocks it. Ctrl+Alt+Del always works.\n",
        remaining(lock.left()),
    );
    let root = ui::node(
        "Detail",
        json!({"markdown": markdown, "actionIds": actions, "backActionId": back}),
        vec![],
    );
    let mut reply = view.finish(state, "Keyboard Locked", root);
    // Also the sign of life that the lock depends on.
    reply["refreshMs"] = json!(1000);
    reply
}

async fn keep_window(on: bool) -> Result<(), String> {
    let reply = lease::root()?.host("host.window.suppressBlur", json!({"suppress": on})).await?;
    ui::checked(reply, "Tezbar could not keep its window open").map(|_| ())
}

async fn lock(state: &mut Value, seconds: u64) -> CoreResult {
    if guard::current().is_some_and(|lock| !lock.free()) {
        return Err("The keyboard is already locked".into());
    }
    // Without the window there is no Unlock button for the mouse, so this comes first.
    keep_window(true).await.map_err(|reason| format!("The keyboard was not locked. {reason}"))?;
    let limits = Limits::lasting((seconds > 0).then_some(seconds));
    let engaged =
        tokio::task::spawn_blocking(move || guard::engage(limits, keyboard::hold, keyboard::last_resort)).await;
    let engaged = engaged.unwrap_or_else(|_| Err("The keyboard could not be locked".into()));
    let lock = match engaged {
        Ok(lock) => lock,
        Err(reason) => {
            let _ = keep_window(false).await;
            return Err(reason);
        }
    };
    let watched = lock.clone();
    let watching = lease::root()?.spawn(async move {
        while !watched.free() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = keep_window(false).await;
    });
    if let Err(reason) = watching {
        lock.end(Ending::Requested);
        return Err(reason);
    }
    state["locked"] = json!(true);
    Ok(locked(state, &lock))
}

fn after(state: &mut Value) -> Value {
    let was_locked = state["locked"] == true;
    let ending = guard::current().and_then(|lock| lock.ending());
    let notice = match ending.filter(|_| was_locked) {
        None => None,
        Some(Ending::ScreenGone) => Some("Keyboard unlocked, because this window was hidden"),
        Some(Ending::Failure) => Some("Keyboard unlocked, because the lock stopped working"),
        Some(_) => Some("Keyboard unlocked"),
    };
    durations(state, notice)
}

pub async fn handle(
    _ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => match chosen(ui::text(&payload["preferences"], "defaultDuration")) {
            Some(seconds) => lock(state, seconds).await,
            None => Ok(durations(state, None)),
        },
        "extension:refresh-session" => Ok(match mine(state) {
            Some(lock) => crate::refreshed(state, |state| locked(state, &lock)),
            None if state["locked"] == true => after(state),
            None => sdk::unchanged(),
        }),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, seconds)) if verb == "lock" => lock(state, seconds.as_u64().unwrap_or(15)).await,
            Some((verb, _)) if verb == "unlock" => {
                if let Some(lock) = mine(state) {
                    lock.end(Ending::Requested);
                }
                Ok(after(state))
            }
            _ => Ok(match mine(state) {
                Some(lock) => locked(state, &lock),
                None => after(state),
            }),
        },
        "extension:dispose-session" => {
            if state["locked"] == true {
                release_now();
            }
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

/// Also called when the process is about to end.
pub fn release_now() {
    if let Some(lock) = guard::current() {
        lock.end(Ending::Requested);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_durations_lock_at_once() {
        assert_eq!(chosen("always-ask"), None);
        assert_eq!(chosen(""), None);
        assert_eq!(chosen("7"), None);
        assert_eq!(chosen("0"), Some(0));
        assert_eq!(chosen("86400"), Some(86_400));
    }

    #[test]
    fn the_time_left_is_readable() {
        assert_eq!(remaining(Duration::from_millis(14_200)), "15 s");
        assert_eq!(remaining(Duration::from_secs(300)), "5 min 0 s");
        assert_eq!(remaining(Duration::from_secs(86_400)), "24 h 0 min");
        assert_eq!(remaining(Duration::ZERO), "0 s");
    }
}