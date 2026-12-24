//! The last step of every session call: makes notices and failures visible in the app.
//!
//! In an open view Tezbar beta.35 ignores the effects of an `unchanged` reply, replaces the text
//! of a failed call with a general one, shows only the message of a toast that also has a title,
//! and drops a notice that looks like the one before. Lanes pass each result through `settle`,
//! so an extension can simply return `ui::toast`, `ui::hud` or `Err`.
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tezbar_extension_sdk::CoreResult;

/// The session as it was before a call.
pub struct Before {
    state: Value,
    refresh: bool,
}

/// `None` when an error should stay an error: the app does show the reason a command could not
/// be opened.
pub fn before(op: &str, state: &Value) -> Option<Before> {
    let call = !matches!(op, "extension:run-command" | "extension:dispose-session");
    call.then(|| Before { state: state.clone(), refresh: op == "extension:refresh-session" })
}

pub fn settle(before: Option<Before>, state: &mut Value, result: CoreResult) -> CoreResult {
    let mut reply = match (result, before) {
        (Err(reason), Some(before)) => {
            // The view on screen stays, so its actions have to stay valid too.
            *state = before.state;
            crate::ui::toast(&reason, "", false)
        }
        (Ok(reply), Some(before)) => {
            if before.refresh && reply["mode"] == "view" {
                keep_actions(before.state, state);
            }
            reply
        }
        (result, None) => result?,
    };
    present(&mut reply);
    Ok(reply)
}

/// A click can cross with a refresh that gives the same actions new ids. The ids of the drawing
/// before stay valid for one more drawing, so that click still works.
fn keep_actions(mut before: Value, state: &mut Value) {
    let older = before["older"].take();
    let Some(actions) = state["actions"].as_object_mut() else { return };
    let mut kept = vec![];
    for (id, route) in before["actions"].as_object().into_iter().flatten() {
        let outdated = older.as_array().is_some_and(|ids| ids.iter().any(|known| known == id));
        if !outdated && !actions.contains_key(id) {
            actions.insert(id.clone(), route.clone());
            kept.push(json!(id));
        }
    }
    state["older"] = Value::Array(kept);
}

fn present(reply: &mut Value) {
    let Some(effects) = reply.get_mut("effects").and_then(Value::as_array_mut).filter(|e| !e.is_empty()) else {
        return;
    };
    for effect in effects.iter_mut().filter(|e| e["kind"] == "toast" || e["kind"] == "hud") {
        let (title, message) = (crate::ui::text(effect, "title").trim(), crate::ui::text(effect, "message").trim());
        let line = match (title, message) {
            (title, "") => title.to_owned(),
            ("", message) => message.to_owned(),
            (title, message) => format!("{}: {message}", title.trim_end_matches(['.', ':'])),
        };
        effect["title"] = json!(line);
        effect["message"] = json!("");
    }
    if reply["mode"] == "unchanged" {
        reply["mode"] = json!("no-view");
        reply["message"] = json!("");
    }
    reply["effectSequence"] = json!(sequence());
}

/// Grows with every notice, also after the extension was restarted within one app session.
fn sequence() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |t| t.as_millis() as u64);
    let next = |last: u64| Some(now.max(last + 1));
    let last = LAST.fetch_update(Ordering::Relaxed, Ordering::Relaxed, next).unwrap_or_default();
    now.max(last + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui;

    #[test]
    fn a_notice_becomes_visible() {
        let shown = |reply: Value| settle(None, &mut json!({}), Ok(reply)).unwrap();
        let first = shown(ui::toast("Not saved.", "The disk is full", false));
        assert_eq!((&first["mode"], &first["effects"][0]["title"]), (&json!("no-view"), &json!("Not saved: The disk is full")));
        assert_eq!(first["effects"][0]["style"], "failure");
        let second = shown(ui::hud("Copied"));
        assert!(second["effectSequence"].as_u64() > first["effectSequence"].as_u64());
        let mut view = json!({"ok": true, "mode": "view", "effects": [{"kind": "toast", "title": "Saved"}]});
        view = shown(view);
        assert_eq!((&view["mode"], &view["effects"][0]["title"]), (&json!("view"), &json!("Saved")));
    }

    #[test]
    fn a_click_survives_one_refresh() {
        let mut state = json!({"actions": {"a-1": 1}});
        for (id, expected) in [("a-2", json!({"a-1": 1, "a-2": 1})), ("a-3", json!({"a-2": 1, "a-3": 1}))] {
            let old = before("extension:refresh-session", &state);
            state["actions"] = json!({id: 1});
            settle(old, &mut state, Ok(json!({"ok": true, "mode": "view"}))).unwrap();
            assert_eq!(state["actions"], expected);
        }
        let old = before("extension:invoke-action", &state);
        state["actions"] = json!({"a-4": 1});
        settle(old, &mut state, Ok(json!({"ok": true, "mode": "view"}))).unwrap();
        assert_eq!(state["actions"], json!({"a-4": 1}));
    }

    #[test]
    fn other_replies_are_left_alone() {
        for reply in [json!(true), json!({"ok": true, "mode": "unchanged"}), json!({"ok": true, "mode": "view", "effects": []})] {
            assert_eq!(settle(None, &mut json!({}), Ok(reply.clone())).unwrap(), reply);
        }
    }

    #[test]
    fn a_failed_action_keeps_the_view_and_says_why() {
        let old = json!({"actions": {"a-1": {}}});
        let mut state = json!({"actions": {}});
        let kept = before("extension:invoke-action", &old);
        let reply = settle(kept, &mut state, Err("No network".into())).unwrap();
        assert_eq!((state, &reply["effects"][0]["title"]), (old.clone(), &json!("No network")));
        let kept = before("extension:run-command", &old);
        assert_eq!(settle(kept, &mut json!({}), Err("No key".into())), Err("No key".into()));
    }
}
