//! `serve` for extensions written before it was known how Tezbar shows notices in an open view.
//!
//! There Tezbar ignores the effects of an `unchanged` reply, replaces the reason of a failed call
//! with "Extension request failed", shows only the message of a toast that also has a title, and
//! drops a notice that looks like the one before. `serve` rewrites each reply so that the person
//! sees the notice, or the reason of a failure while the view stays usable.
//!
//! Debug builds pass replies on untouched: the protocol tests check what an extension itself says.
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{BoxFuture, CommandConcurrency, CoreResult, Extension, ExtensionContext};

pub async fn serve<E: Extension>(extension: E) -> Result<(), String> {
    tezbar_extension_sdk::serve(Visible(extension)).await
}

struct Visible<E>(E);

impl<E: Extension> Extension for Visible<E> {
    fn id(&self) -> &'static str {
        self.0.id()
    }
    fn version(&self) -> &'static str {
        self.0.version()
    }
    fn concurrency(&self, command: &str) -> CommandConcurrency {
        self.0.concurrency(command)
    }
    fn commands(&self) -> &'static [&'static str] {
        self.0.commands()
    }
    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        if cfg!(debug_assertions) {
            return self.0.handle(ctx, command, operation, payload, state);
        }
        Box::pin(async move {
            // The app does show the reason why a command could not be opened.
            let open = !matches!(operation, "extension:run-command" | "extension:dispose-session");
            let before = open.then(|| state.clone());
            let result = self.0.handle(ctx, command, operation, payload, state).await;
            settle(before, state, result)
        })
    }
    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        self.0.initialize(ctx)
    }
    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        self.0.background_activate(ctx, params)
    }
    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        self.0.background_event(ctx, params)
    }
    fn launcher_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        self.0.launcher_activate(ctx, params)
    }
    fn launcher_search<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        self.0.launcher_search(ctx, params)
    }
    fn shutdown<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        self.0.shutdown(ctx)
    }
}

/// `before` is the session as it was before a call in an open view.
fn settle(before: Option<Value>, state: &mut Value, result: CoreResult) -> CoreResult {
    let mut reply = match (result, before) {
        (Err(reason), Some(before)) => {
            // The view on screen stays, so its actions have to stay valid too.
            *state = before;
            json!({"ok": true, "mode": "unchanged", "effects": [{"kind": "toast", "style": "failure", "title": reason}]})
        }
        (result, _) => result?,
    };
    present(&mut reply);
    Ok(reply)
}

fn present(reply: &mut Value) {
    let Some(effects) = reply.get_mut("effects").and_then(Value::as_array_mut).filter(|e| !e.is_empty()) else {
        return;
    };
    for effect in effects.iter_mut().filter(|e| e["kind"] == "toast" || e["kind"] == "hud") {
        let text = |key: &str| effect[key].as_str().unwrap_or_default().trim().to_owned();
        let line = match (text("title"), text("message")) {
            (title, message) if message.is_empty() => title,
            (title, message) if title.is_empty() => message,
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
    let last = LAST
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| Some(now.max(last + 1)))
        .unwrap_or_default();
    now.max(last + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_becomes_visible_every_time() {
        let toast = json!({"ok": true, "mode": "unchanged", "effects": [
            {"kind": "toast", "style": "failure", "title": "Not saved.", "message": "The disk is full"}]});
        let shown = |reply: &Value| settle(None, &mut json!({}), Ok(reply.clone())).unwrap();
        let (first, second) = (shown(&toast), shown(&toast));
        assert_eq!((&first["mode"], &first["effects"][0]["title"]), (&json!("no-view"), &json!("Not saved: The disk is full")));
        assert!(second["effectSequence"].as_u64() > first["effectSequence"].as_u64());
        let view = shown(&json!({"ok": true, "mode": "view", "effects": [{"kind": "hud", "title": "Saved"}]}));
        assert_eq!((&view["mode"], &view["effects"][0]["title"]), (&json!("view"), &json!("Saved")));
    }

    #[test]
    fn a_failed_action_keeps_the_view_and_says_why() {
        let old = json!({"actions": {"a-1": {}}});
        let mut state = json!({"actions": {}});
        let reply = settle(Some(old.clone()), &mut state, Err("No network".into())).unwrap();
        assert_eq!((state, &reply["effects"][0]["title"]), (old, &json!("No network")));
        assert_eq!(settle(None, &mut json!({}), Err("No key".into())), Err("No key".into()));
    }

    #[test]
    fn other_replies_are_left_alone() {
        for reply in [json!(true), json!({"ok": true, "mode": "unchanged"}), json!({"ok": true, "mode": "view", "effects": []})] {
            assert_eq!(settle(Some(json!({})), &mut json!({}), Ok(reply.clone())).unwrap(), reply);
        }
    }
}
