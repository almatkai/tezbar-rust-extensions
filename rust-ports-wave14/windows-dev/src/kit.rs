//! Small helpers shared by the extensions of this lane.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Rows shown at once. A longer list is narrowed by typing.
pub const PAGE: usize = 100;

pub fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    ui::checked(ctx.host(method, params).await?, "Tezbar could not do that")
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    effect(ctx, "host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    effect(ctx, "host.shell.reveal", json!({"path": path})).await?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": title, "detail": detail, "buttons": ["Cancel", button], "type": "warning"});
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1)
}

/// The view with a short notice on top of it.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(text, "", success)["effects"].take();
    reply
}

/// A list that does its own searching, so text typed in an earlier screen cannot hide its rows.
pub fn list(placeholder: &str, rows: Vec<Value>, actions: &[String]) -> Value {
    ui::node(
        "List",
        json!({"searchBarPlaceholder": placeholder, "__hasServerSearch": true, "filtering": false, "actionIds": actions}),
        rows,
    )
}

pub fn nothing(title: &str, detail: &str, actions: &[String]) -> Value {
    ui::empty("List.EmptyView", title, detail, actions)
}

pub fn row(id: &str, title: &str, subtitle: &str, icon: Value, notes: &[&str], actions: Vec<String>) -> Value {
    let mut item = ui::list_item(id, title, subtitle, None, actions);
    item["props"]["icon"] = icon;
    item["props"]["accessories"] = notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": n})).collect();
    item
}

pub fn detail(markdown: &str, actions: &[String]) -> Value {
    ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![])
}

pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Label"), json!({"title": title, "text": text}), vec![])
}

pub fn field(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

/// Empties a field after its text was saved. The app replaces only the text it still shows.
pub fn clear(field: &mut Value, typed: &str) {
    let turn = chrono::Utc::now().timestamp_micros();
    field["props"]["value"] = json!("");
    field["props"]["replacementId"] = json!(format!("{}-{turn}", ui::text(&field["props"], "id")));
    field["props"]["replacementBase"] = json!(typed);
}

pub fn note(text: &str) -> Value {
    ui::node("Form.Description", json!({"text": text}), vec![])
}

/// Every typed word occurs somewhere in the text.
pub fn matches(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// A code block that text containing back-ticks cannot leave.
#[cfg(any(windows, test))]
pub fn fence(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}\n{}\n{ticks}", text.trim_end())
}

pub fn back(view: &mut View, root: &mut Value) {
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
}

/// Live objects of this process, found again by a name.
pub struct Shelf<T>(Mutex<BTreeMap<String, Arc<T>>>);

impl<T> Shelf<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    pub fn get(&self, key: &str) -> Option<Arc<T>> {
        lock(&self.0).get(key).cloned()
    }

    pub fn put(&self, key: &str, value: Arc<T>) {
        lock(&self.0).insert(key.to_owned(), value);
    }

    pub fn remove(&self, key: &str) -> Option<Arc<T>> {
        lock(&self.0).remove(key)
    }
}

/// Tells an open view that work in the background moved on.
#[derive(Default)]
pub struct Signal {
    finished: AtomicBool,
    seen: AtomicBool,
}

impl Signal {
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    pub fn finish(&self) {
        self.finished.store(true, Ordering::SeqCst);
    }

    /// Asked while drawing: whether the work is over. The view then shows the final state.
    pub fn draw(&self) -> bool {
        let finished = self.finished();
        self.seen.fetch_or(finished, Ordering::SeqCst);
        finished
    }
}

/// Redraws the open view until it has shown the end of the work. A refresh that meets a busy
/// session is dropped by the SDK, hence the repetition.
pub fn watch(ctx: &ExtensionContext, signal: &Arc<Signal>) -> Result<(), String> {
    let (watcher, signal) = (ctx.clone(), signal.clone());
    ctx.spawn(async move {
        let (mut pause, mut after) = (100, 0);
        while after < 12 && !(after >= 2 && signal.seen.load(Ordering::SeqCst)) {
            tokio::time::sleep(Duration::from_millis(pause)).await;
            pause = (pause + 100).min(600);
            after += usize::from(signal.finished());
            if watcher.invalidate().is_err() {
                return;
            }
        }
    })
}

/// Runs work to its end even when the command is closed, because stopping it half-way would
/// leave a mess. The app keeps this process until the work is over.
pub async fn carry_on(
    ctx: &ExtensionContext,
    signal: &Arc<Signal>,
    work: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("work-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    effect(ctx, "host.background.retain", json!({"key": key, "durable": false})).await?;
    let (host, signal) = (ctx.host_client.clone(), signal.clone());
    tokio::spawn(async move {
        // A task of its own, so that a panic in the work still releases the process.
        let _ = tokio::spawn(work).await;
        signal.finish();
        let _ = host.call("host.background.release", json!({"key": key})).await;
    });
    Ok(())
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work stopped unexpectedly".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_blocks_hold_text_with_back_ticks() {
        assert_eq!(fence("a\n"), "```\na\n```");
        assert_eq!(fence("x ```` y"), "`````\nx ```` y\n`````");
        assert_eq!(fence(""), "```\n\n```");
    }

    #[test]
    fn search_ignores_case_and_order() {
        assert!(matches("КОД my", "My код"));
        assert!(matches(" ", ""));
        assert!(!matches("🚀", "My код"));
    }

    #[test]
    fn the_end_counts_as_seen_only_after_it_was_drawn() {
        let signal = Signal::default();
        assert!(!signal.draw() && !signal.seen.load(Ordering::SeqCst));
        signal.finish();
        assert!(!signal.seen.load(Ordering::SeqCst));
        assert!(signal.draw() && signal.seen.load(Ordering::SeqCst));
    }
}
