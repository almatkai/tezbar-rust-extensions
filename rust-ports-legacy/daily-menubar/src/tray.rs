use crate::effect;
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tokio::{
    sync::{Mutex, Notify},
    task::JoinHandle,
};

pub struct Tray<A> {
    key: &'static str,
    inner: Arc<Mutex<State<A>>>,
    wake: Arc<Notify>,
}

struct State<A> {
    job: Option<JoinHandle<()>>,
    actions: HashMap<String, A>,
    generation: u64,
    preferences: Value,
}

impl<A: Clone + Send + 'static> Tray<A> {
    pub fn new(key: &'static str) -> Self {
        Self {
            key,
            inner: Arc::new(Mutex::new(State {
                job: None,
                actions: HashMap::new(),
                generation: 0,
                preferences: Value::Null,
            })),
            wake: Arc::new(Notify::new()),
        }
    }

    pub async fn start<F, Fut>(&self, ctx: &ExtensionContext, prefs: Value, update: F) -> CoreResult
    where
        F: FnOnce(Writer<A>, Arc<Notify>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut inner = self.inner.lock().await;
        if inner.job.as_ref().is_some_and(|job| !job.is_finished()) && inner.preferences == prefs {
            self.refresh();
            return Ok(json!(true));
        }
        // The host restores durable leases by key. Refresh and tray publication run
        // independently of activation, including when the desktop is unavailable.
        effect(
            ctx,
            "host.background.retain",
            json!({
                "key": self.key, "durable": true, "data": {"preferences": prefs}
            }),
        )
        .await?;
        if let Some(job) = inner.job.take() {
            job.abort();
        }
        inner.preferences = prefs;
        inner.generation += 1;
        let writer = Writer {
            key: self.key,
            ctx: ctx.clone(),
            inner: self.inner.clone(),
            generation: inner.generation,
        };
        inner.job = Some(tokio::spawn(update(writer, self.wake.clone())));
        Ok(json!(true))
    }

    pub async fn remove(&self, ctx: &ExtensionContext) -> CoreResult {
        let mut inner = self.inner.lock().await;
        effect(ctx, "host.background.release", json!({"key": self.key})).await?;
        if let Some(job) = inner.job.take() {
            job.abort();
        }
        inner.generation += 1;
        inner.actions.clear();
        inner.preferences = Value::Null;
        effect(ctx, "host.tray.remove", json!({"resourceId": self.key})).await
    }

    pub async fn action(&self, params: &Value) -> Result<A, String> {
        if params["resourceId"] != self.key {
            return Err("Unknown tray resource".into());
        }
        let inner = self.inner.lock().await;
        inner
            .actions
            .get(crate::text(params, "actionId"))
            .cloned()
            .ok_or_else(|| "Tray action is no longer available".into())
    }

    pub fn refresh(&self) {
        self.wake.notify_one();
    }
}

impl<A> Drop for Tray<A> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.inner.try_lock() {
            if let Some(task) = state.job.take() {
                task.abort();
            }
        }
    }
}

pub struct Writer<A> {
    key: &'static str,
    pub ctx: ExtensionContext,
    inner: Arc<Mutex<State<A>>>,
    generation: u64,
}

impl<A: Send + 'static> Writer<A> {
    pub async fn show(
        &self,
        title: String,
        tooltip: String,
        icon: Option<&str>,
        menu: Menu<A>,
    ) -> CoreResult {
        let mut inner = self.inner.lock().await;
        if inner.generation != self.generation {
            return Err("Tray activation superseded".into());
        }
        let mut payload = json!({
            "resourceId": self.key, "title": clean(&title, 180), "tooltip": clean(&tooltip, 240),
            "items": menu.items
        });
        if let Some(icon) = icon {
            payload["icon"] = json!(icon);
        }
        let reply = effect(&self.ctx, "host.tray.set", payload).await?;
        inner.actions = menu.actions;
        Ok(reply)
    }
}

pub async fn wait(wake: &Notify, success: bool, interval: u64) {
    tokio::select! {
        _ = wake.notified() => (),
        _ = tokio::time::sleep(Duration::from_secs(if success { interval } else { 15 })) => (),
    }
}

static NEXT_ITEM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_id() -> String {
    use std::sync::atomic::Ordering::Relaxed;
    format!("item-{}", NEXT_ITEM.fetch_add(1, Relaxed))
}

pub fn clean(text: &str, max: usize) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(max)
        .collect()
}

pub struct Menu<A> {
    pub items: Vec<Value>,
    actions: HashMap<String, A>,
}

impl<A> Menu<A> {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            actions: HashMap::new(),
        }
    }

    pub fn item(&mut self, title: &str, action: A) {
        let id = next_id();
        self.items
            .push(json!({"id": id, "title": clean(title, 240)}));
        self.actions.insert(id, action);
    }

    pub fn label(&mut self, title: &str) {
        self.items
            .push(json!({"id": next_id(), "title": clean(title, 240), "kind": "section"}));
    }

    pub fn command(&mut self, title: &str, name: &str) {
        self.items
            .push(json!({"id": next_id(), "title": title, "commandName": name}));
    }

    pub fn submenu(&mut self, title: &str, submenu: Self) {
        if !submenu.items.is_empty() {
            self.items
                .push(json!({"id": next_id(), "title": clean(title, 240),
                "kind": "submenu", "items": submenu.items}));
            self.actions.extend(submenu.actions);
        }
    }
}
