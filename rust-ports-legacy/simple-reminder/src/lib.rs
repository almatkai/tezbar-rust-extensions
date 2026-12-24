pub mod model;
pub mod parser;
pub mod ui;

use crate::model::{
    bounded_sleep_ms, now_local, sanitize_for_notification, Frequency, ProductionClock, Reminder,
    ReminderStore, SharedClock, MAX_TIMER_SLEEP_MS, MENU_BAR_REFRESH_MS, RESOURCE_ID, STORE_NAME,
    TWO_HOURS_MS,
};
use crate::parser::parse_reminder_input;
use crate::ui::{opt_text, render_add_form, render_reminders_list, text};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};

pub const COMMANDS: &[&str] = &["index", "reminderNotifications", "reminderMenuBar"];

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";
pub const DISPOSE: &str = "extension:dispose-session";

const MAX_TRACKED_NOTIFICATIONS: usize = 100;
const DELIVERY_RETRY_BACKOFF_MS: u64 = 15_000;
const NTFY_TOKEN_PREF: &str = "mobileNotificationNtfyServerAccessToken";
const MAX_NTFY_TOPIC_BYTES: usize = 256;
const NTFY_QUEUE_CAPACITY: usize = 16;

struct SchedulerHandle {
    reschedule_tx: watch::Sender<u64>,
    stop_tx: watch::Sender<bool>,
}

struct NtfyWorker {
    queue: mpsc::Sender<(NtfyTarget, String)>,
    task: tokio::task::JoinHandle<()>,
}

impl NtfyWorker {
    fn start() -> Self {
        let (queue, mut incoming) = mpsc::channel(NTFY_QUEUE_CAPACITY);
        let task = tokio::spawn(async move {
            let Ok(client) = ntfy_client() else { return };
            while let Some((target, body)) = incoming.recv().await {
                let _ = send_ntfy(&client, target, body).await;
            }
        });
        Self { queue, task }
    }
}

impl Drop for NtfyWorker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct SimpleReminder {
    root_ctx: AsyncMutex<Option<ExtensionContext>>,
    prefs_cache: AsyncMutex<Value>,
    op_lock: AsyncMutex<()>,
    scheduler: AsyncMutex<Option<SchedulerHandle>>,
    ntfy_worker: StdMutex<Option<NtfyWorker>>,
    lease_retained: AtomicBool,
    lease_needs_restore: AtomicBool,
    tray_active: AtomicBool,
    tray_payload: StdMutex<Option<Value>>,
    pending_deliveries: StdMutex<HashSet<(String, i64)>>,
    shown_notifications: StdMutex<VecDeque<String>>,
    open_sessions: StdMutex<HashMap<String, ExtensionContext>>,
    clock: SharedClock,
}

impl Default for SimpleReminder {
    fn default() -> Self {
        Self::with_clock(Arc::new(ProductionClock))
    }
}

impl SimpleReminder {
    pub fn with_clock(clock: SharedClock) -> Self {
        Self {
            root_ctx: AsyncMutex::new(None),
            prefs_cache: AsyncMutex::new(json!({})),
            op_lock: AsyncMutex::new(()),
            scheduler: AsyncMutex::new(None),
            ntfy_worker: StdMutex::new(None),
            lease_retained: AtomicBool::new(false),
            lease_needs_restore: AtomicBool::new(false),
            tray_active: AtomicBool::new(false),
            tray_payload: StdMutex::new(None),
            pending_deliveries: StdMutex::new(HashSet::new()),
            shown_notifications: StdMutex::new(VecDeque::new()),
            open_sessions: StdMutex::new(HashMap::new()),
            clock,
        }
    }

    async fn bg_ctx(&self, fallback: &ExtensionContext) -> ExtensionContext {
        self.root_ctx
            .lock()
            .await
            .clone()
            .unwrap_or_else(|| fallback.clone())
    }

    async fn record_preferences(
        &self,
        ctx: &ExtensionContext,
        prefs: &Value,
    ) -> Result<(), String> {
        if !prefs.as_object().is_some_and(|obj| !obj.is_empty()) {
            return Ok(());
        }
        let mut cached = self.prefs_cache.lock().await;
        *cached = prefs.clone();
        save_preferences(ctx, &strip_secret_preferences(prefs)).await
    }

    async fn current_preferences(&self, ctx: &ExtensionContext) -> Value {
        let cached = self.prefs_cache.lock().await;
        if cached.as_object().is_some_and(|o| !o.is_empty()) {
            return cached.clone();
        }
        load_preferences(ctx).await.unwrap_or_else(|_| json!({}))
    }

    fn track_session(&self, session_id: Option<&str>, ctx: &ExtensionContext) {
        if let Some(id) = session_id {
            if let Ok(mut map) = self.open_sessions.lock() {
                map.insert(id.to_string(), ctx.clone());
            }
        }
    }

    fn untrack_session(&self, session_id: Option<&str>) {
        if let Some(id) = session_id {
            if let Ok(mut map) = self.open_sessions.lock() {
                map.remove(id);
            }
        }
    }

    fn invalidate_open_sessions(&self) {
        if let Ok(mut map) = self.open_sessions.lock() {
            map.retain(|_, ctx| ctx.invalidate().is_ok());
        }
    }

    async fn show_notification(
        &self,
        ctx: &ExtensionContext,
        id: &str,
        body: &str,
    ) -> Result<(), String> {
        let notif_id = format!("rem-{id}");
        let stale_id = {
            let mut tracked = self.shown_notifications.lock().map_err(|e| e.to_string())?;
            if tracked.iter().any(|existing| existing == &notif_id) {
                None
            } else if tracked.len() >= MAX_TRACKED_NOTIFICATIONS {
                tracked.pop_front()
            } else {
                None
            }
        };
        if let Some(old) = stale_id {
            let _ = ctx
                .host("host.notifications.remove", json!({"id": old}))
                .await;
        }
        let result = ctx
            .host(
                "host.notifications.show",
                json!({
                    "id": notif_id,
                    "title": "Simple Reminder",
                    "body": body
                }),
            )
            .await?;
        if result != true {
            return Err("Host did not acknowledge the notification".into());
        }
        if let Ok(mut tracked) = self.shown_notifications.lock() {
            if !tracked.iter().any(|existing| existing == &notif_id) {
                tracked.push_back(notif_id);
            }
        }
        Ok(())
    }

    /// Delivers all currently due reminders under `self.op_lock`.
    /// Each delivered reminder is committed to `recently_delivered` and removed
    /// (one-shot) or advanced (`Frequency::advance_past`) after `host.notifications.show`
    /// succeeds, providing at-least-once durable delivery with persistent
    /// deduplication once committed. Optional ntfy pushes are queued after the
    /// commit and sent by a separate worker.
    async fn deliver_due_locked(
        &self,
        ctx: &ExtensionContext,
        prefs: &Value,
    ) -> Result<usize, String> {
        let store = read_reminders(ctx).await?;
        self.pending_deliveries.lock().unwrap().retain(|(id, ts)| {
            store
                .reminders
                .iter()
                .any(|r| &r.id == id && r.timestamp_ms == *ts)
        });
        let now = self.clock.now_ms();
        let due: Vec<Reminder> = store
            .reminders
            .iter()
            .filter(|r| r.timestamp_ms <= now)
            .cloned()
            .collect();
        if due.is_empty() {
            return Ok(0);
        }

        let mut notified = 0usize;
        let mut local_error: Option<String> = None;
        let mobile_target = prepare_ntfy_request(prefs).ok().flatten();

        for r in due {
            let occurrence = (r.id.clone(), r.timestamp_ms);
            let clean = sanitize_for_notification(&r.topic);
            let committed = store.was_delivered(&r.id, r.timestamp_ms);
            let pending = self
                .pending_deliveries
                .lock()
                .unwrap()
                .contains(&occurrence);
            let next = r.next_occurrence(now);

            if !committed && !pending {
                if let Err(err) = self.show_notification(ctx, &r.id, &clean).await {
                    local_error.get_or_insert(err);
                    continue;
                }
                self.pending_deliveries
                    .lock()
                    .unwrap()
                    .insert(occurrence.clone());
            }

            let (target_id, fired_ts) = occurrence.clone();
            if let Err(err) = update_reminders(ctx, move |s| {
                s.record_delivered(target_id.clone(), fired_ts);
                apply_delivered_transition(s, &target_id, fired_ts, next);
                Ok(())
            })
            .await
            {
                local_error.get_or_insert(err);
                break;
            }

            self.pending_deliveries.lock().unwrap().remove(&occurrence);
            if !committed {
                notified += 1;
                if let Some(target) = &mobile_target {
                    // Drop new pushes when the bounded queue is full.
                    let mut worker = self.ntfy_worker.lock().unwrap();
                    let _ = worker
                        .get_or_insert_with(NtfyWorker::start)
                        .queue
                        .try_send((target.clone(), clean));
                }
            }
        }

        if notified > 0 {
            self.invalidate_open_sessions();
        }

        if let Some(err) = local_error {
            return Err(err);
        }

        Ok(notified)
    }

    async fn sync_tray_locked(
        &self,
        ctx: &ExtensionContext,
        store: &ReminderStore,
    ) -> Result<(), String> {
        if !cfg!(target_os = "macos") && !cfg!(feature = "fixture-desktop") && !cfg!(test) {
            return Ok(());
        }
        let payload = ui::build_tray_payload(store, self.clock.now_ms());
        if self.tray_payload.lock().unwrap().as_ref() == Some(&payload) {
            return Ok(());
        }
        if ctx.host("host.tray.set", payload.clone()).await? != true {
            return Err("Host did not acknowledge the menu bar update".into());
        }
        *self.tray_payload.lock().unwrap() = Some(payload);
        self.tray_active.store(true, Ordering::Release);
        Ok(())
    }

    async fn remove_tray_if_active_locked(&self, ctx: &ExtensionContext) -> Result<(), String> {
        if self.tray_active.load(Ordering::Acquire) {
            let reply = ctx
                .host("host.tray.remove", json!({"resourceId": RESOURCE_ID}))
                .await?;
            if reply != true {
                return Err("Host did not acknowledge menu bar removal".into());
            }
            *self.tray_payload.lock().unwrap() = None;
            self.tray_active.store(false, Ordering::Release);
        }
        Ok(())
    }

    async fn release_lease_if_retained_locked(&self, ctx: &ExtensionContext) -> Result<(), String> {
        if self.lease_retained.load(Ordering::Acquire) {
            let reply = ctx
                .host("host.background.release", json!({"key": RESOURCE_ID}))
                .await?;
            if reply["retained"] != false || reply["key"] != RESOURCE_ID {
                return Err("Host did not acknowledge background lease release".into());
            }
            self.lease_retained.store(false, Ordering::Release);
            self.lease_needs_restore.store(false, Ordering::Release);
        }
        Ok(())
    }

    async fn retain_lease_locked(&self, ctx: &ExtensionContext) -> Result<(), String> {
        if self.lease_retained.load(Ordering::Acquire)
            && !self.lease_needs_restore.load(Ordering::Acquire)
        {
            return Ok(());
        }
        let reply = ctx
            .host(
                "host.background.retain",
                json!({"key": RESOURCE_ID, "durable": true, "data": {}}),
            )
            .await?;
        if reply["retained"] != true || reply["key"] != RESOURCE_ID {
            return Err("Host did not acknowledge background lease retention".into());
        }
        self.lease_retained.store(true, Ordering::Release);
        self.lease_needs_restore.store(false, Ordering::Release);
        Ok(())
    }

    async fn sync_runtime_locked(
        &self,
        ctx: &ExtensionContext,
        store: &ReminderStore,
    ) -> Result<bool, String> {
        let needed = !store.reminders.is_empty() || store.menu_bar_enabled;
        if needed {
            self.retain_lease_locked(ctx).await?;
        }
        if store.menu_bar_enabled {
            self.sync_tray_locked(ctx, store).await?;
        } else {
            self.remove_tray_if_active_locked(ctx).await?;
        }
        if !needed {
            self.release_lease_if_retained_locked(ctx).await?;
        }
        Ok(needed)
    }

    async fn stop_scheduler_locked(&self) {
        if let Some(handle) = self.scheduler.lock().await.take() {
            handle.stop_tx.send_replace(true);
        }
    }

    async fn ensure_scheduler_running_locked(
        self: &Arc<Self>,
        bg: &ExtensionContext,
        initial_backoff: bool,
    ) -> Result<(), String> {
        let mut sched_guard = self.scheduler.lock().await;
        if let Some(handle) = sched_guard.as_ref() {
            if !*handle.stop_tx.borrow() {
                if !initial_backoff {
                    handle.reschedule_tx.send_modify(|n| *n = n.wrapping_add(1));
                }
                return Ok(());
            }
        }

        let (reschedule_tx, mut reschedule_rx) = watch::channel(0u64);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let stop_tx_check = stop_tx.clone();
        let weak = Arc::downgrade(self);
        let loop_ctx = bg.clone();

        bg.spawn(async move {
            if initial_backoff {
                let Some(this) = weak.upgrade() else { return };
                tokio::select! {
                    biased;
                    _ = loop_ctx.cancelled() => return,
                    _ = stop_rx.wait_for(|v| *v) => return,
                    _ = reschedule_rx.changed() => {},
                    _ = this.clock.sleep_ms(DELIVERY_RETRY_BACKOFF_MS) => {},
                }
            }

            loop {
                let Some(this) = weak.upgrade() else { break };
                let sleep_ms = {
                    let _guard = this.op_lock.lock().await;
                    if *stop_rx.borrow() {
                        break;
                    }
                    if this.lease_needs_restore.load(Ordering::Acquire)
                        && this.retain_lease_locked(&loop_ctx).await.is_err()
                    {
                        DELIVERY_RETRY_BACKOFF_MS
                    } else {
                        let prefs = this.current_preferences(&loop_ctx).await;
                        let delivery_failed =
                            this.deliver_due_locked(&loop_ctx, &prefs).await.is_err();
                        if delivery_failed {
                            DELIVERY_RETRY_BACKOFF_MS
                        } else if let Ok(store) = read_reminders(&loop_ctx).await {
                            match this.sync_runtime_locked(&loop_ctx, &store).await {
                                Ok(false) => {
                                    let mut guard = this.scheduler.lock().await;
                                    if guard
                                        .as_ref()
                                        .is_some_and(|h| h.stop_tx.same_channel(&stop_tx_check))
                                    {
                                        *guard = None;
                                    }
                                    break;
                                }
                                Ok(true) => {
                                    let now = this.clock.now_ms();
                                    store.reminders.first().map_or(MAX_TIMER_SLEEP_MS, |next| {
                                        let cap = if store.menu_bar_enabled
                                            && next.timestamp_ms.saturating_sub(now) < TWO_HOURS_MS
                                        {
                                            MENU_BAR_REFRESH_MS
                                        } else {
                                            MAX_TIMER_SLEEP_MS
                                        };
                                        bounded_sleep_ms(next.timestamp_ms, now, cap)
                                    })
                                }
                                Err(_) => DELIVERY_RETRY_BACKOFF_MS,
                            }
                        } else {
                            DELIVERY_RETRY_BACKOFF_MS
                        }
                    }
                };

                if sleep_ms == 0 {
                    tokio::task::yield_now().await;
                    continue;
                }

                tokio::select! {
                    biased;
                    _ = loop_ctx.cancelled() => break,
                    _ = stop_rx.wait_for(|v| *v) => break,
                    _ = reschedule_rx.changed() => continue,
                    _ = this.clock.sleep_ms(sleep_ms) => continue,
                }
            }
        })?;

        *sched_guard = Some(SchedulerHandle {
            reschedule_tx,
            stop_tx,
        });
        Ok(())
    }

    async fn reconcile_runtime_locked(
        self: &Arc<Self>,
        fallback_ctx: &ExtensionContext,
        initial_backoff: bool,
    ) -> Result<(), String> {
        let bg = self.bg_ctx(fallback_ctx).await;
        let result = async {
            let store = read_reminders(&bg).await?;
            self.sync_runtime_locked(&bg, &store).await
        }
        .await;

        match result {
            Ok(false) => self.stop_scheduler_locked().await,
            Ok(true) => {
                self.ensure_scheduler_running_locked(&bg, initial_backoff)
                    .await?
            }
            Err(_) => self.ensure_scheduler_running_locked(&bg, true).await?,
        }
        result.map(|_| ())
    }

    async fn handle_notifications(self: &Arc<Self>, ctx: &ExtensionContext) -> CoreResult {
        let _guard = self.op_lock.lock().await;
        let prefs = self.current_preferences(ctx).await;
        let delivery_res = self.deliver_due_locked(ctx, &prefs).await;
        self.reconcile_runtime_locked(ctx, delivery_res.is_err())
            .await?;
        let notified = delivery_res?;
        let store = read_reminders(ctx).await?;
        if notified > 0 {
            return Ok(sdk::no_view(&format!(
                "Notified {notified} reminder{}",
                if notified == 1 { "" } else { "s" }
            )));
        }
        if store.reminders.is_empty() {
            Ok(sdk::no_view("No reminders scheduled"))
        } else {
            Ok(sdk::no_view("No due reminders"))
        }
    }

    async fn handle_menu_bar(self: &Arc<Self>, ctx: &ExtensionContext) -> CoreResult {
        let _guard = self.op_lock.lock().await;
        update_reminders(ctx, |s| {
            s.menu_bar_enabled = true;
            Ok(())
        })
        .await?;
        self.reconcile_runtime_locked(ctx, false).await?;
        Ok(sdk::unchanged())
    }

    pub async fn run_background_activate(
        self: &Arc<Self>,
        ctx: &ExtensionContext,
        params: &Value,
    ) -> CoreResult {
        if !cfg!(target_os = "macos") && !cfg!(feature = "fixture-desktop") && !cfg!(test) {
            return Err("Simple Reminder requires macOS".into());
        }
        if params.get("key").and_then(Value::as_str) != Some(RESOURCE_ID) {
            return Err("Unknown Simple Reminder background key".into());
        }
        let bg = self.bg_ctx(ctx).await;
        self.lease_retained.store(true, Ordering::Release);
        // The durable record exists, but beta.24 still needs a lease for this worker.
        self.lease_needs_restore.store(true, Ordering::Release);
        self.ensure_scheduler_running_locked(&bg, false).await?;
        Ok(json!(true))
    }

    pub async fn run_background_event(
        self: &Arc<Self>,
        ctx: &ExtensionContext,
        params: &Value,
    ) -> CoreResult {
        if !cfg!(target_os = "macos") && !cfg!(feature = "fixture-desktop") && !cfg!(test) {
            return Err("Simple Reminder requires macOS".into());
        }
        if params["resourceId"] != RESOURCE_ID {
            return Err("Unknown Simple Reminder tray resource".into());
        }
        let action_id = params["actionId"].as_str().unwrap_or_default();
        if action_id == "hide-menubar" {
            let _guard = self.op_lock.lock().await;
            update_reminders(ctx, |s| {
                s.menu_bar_enabled = false;
                Ok(())
            })
            .await?;
            self.reconcile_runtime_locked(ctx, false).await?;
            return Ok(sdk::no_view("Hid Reminder Menu Bar"));
        }
        let Some(rem_id) = action_id.strip_prefix("copy-") else {
            return Err("Unknown Simple Reminder tray action".into());
        };
        let store = read_reminders(ctx).await?;
        let reminder = store
            .reminders
            .iter()
            .find(|r| r.id == rem_id)
            .ok_or("Reminder is no longer available")?;
        ctx.host("host.clipboard.write", json!({"text": reminder.topic}))
            .await?;
        Ok(sdk::no_view("Copied reminder to clipboard"))
    }

    pub async fn run_handle(
        self: &Arc<Self>,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        if !cfg!(target_os = "macos") && !cfg!(feature = "fixture-desktop") && !cfg!(test) {
            return Err("Simple Reminder requires macOS".into());
        }
        if operation == DISPOSE {
            self.untrack_session(payload["sessionId"].as_str());
            return Ok(sdk::unchanged());
        }
        match operation {
            RUN => {
                *state = json!({
                    "arguments": payload["argumentValues"],
                    "launchContext": payload["launchContext"],
                    "query": "",
                });
            }
            SEARCH => {
                let query = text(payload, "searchText");
                if query.len() > 1024 || query.contains('\0') {
                    return Err("Search query is invalid".into());
                }
                state["query"] = json!(query);
            }
            ACTION | REFRESH => {}
            _ => return Err("Unsupported operation".into()),
        }

        if matches!(operation, RUN | ACTION | REFRESH) {
            let _ = self.record_preferences(ctx, &payload["preferences"]).await;
        }

        let route = if operation == ACTION {
            state["actions"]
                .get(text(payload, "actionId"))
                .cloned()
                .ok_or("Action is no longer available")?
        } else {
            Value::Null
        };

        match command {
            "reminderNotifications" => {
                if operation != RUN && operation != REFRESH {
                    return Ok(sdk::unchanged());
                }
                return self.handle_notifications(ctx).await;
            }
            "reminderMenuBar" => {
                if operation != RUN && operation != REFRESH {
                    return Ok(sdk::unchanged());
                }
                return self.handle_menu_bar(ctx).await;
            }
            "index" => self.track_session(payload["sessionId"].as_str(), ctx),
            _ => return Err("Unknown Simple Reminder command".into()),
        }

        if operation == ACTION {
            let verb = text(&route, "verb");
            let rval = &route["value"];
            match verb {
                "open-form" => {
                    state["screen"] = json!("form");
                    return render_add_form(state);
                }
                "back-list" => {
                    state["screen"] = Value::Null;
                }
                "set-reminder" | "submit-form" => {
                    let raw_input = if verb == "submit-form" {
                        payload["formValues"]["reminderText"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned()
                    } else {
                        text(state, "query").to_owned()
                    };
                    let now_dt = now_local(self.clock.as_ref())?;
                    let (topic, timestamp_ms) = parse_reminder_input(&raw_input, now_dt)?;
                    let reminder = Reminder {
                        id: uuid::Uuid::new_v4().to_string(),
                        topic: topic.clone(),
                        timestamp_ms,
                        frequency: None,
                        recurrence_time: None,
                    };
                    let rem_id = reminder.id.clone();

                    let store = {
                        let _guard = self.op_lock.lock().await;
                        let store = update_reminders(ctx, move |s| {
                            s.reminders.push(reminder);
                            Ok(())
                        })
                        .await?;
                        if let Err(err) = self.reconcile_runtime_locked(ctx, false).await {
                            let rollback_id = rem_id.clone();
                            let _ = update_reminders(ctx, move |s| {
                                s.reminders.retain(|r| r.id != rollback_id);
                                Ok(())
                            })
                            .await;
                            return Err(err);
                        }
                        store
                    };

                    state["query"] = json!("");
                    state["screen"] = Value::Null;
                    let mut reply = render_reminders_list(state, &store)?;
                    reply["message"] = json!(format!("Reminder set: {topic}"));
                    return Ok(reply);
                }
                "set-recurrence" => {
                    let id = text(rval, "id").to_owned();
                    let freq = Frequency::from_str(text(rval, "frequency"))
                        .ok_or("Invalid recurrence frequency")?;
                    let store = {
                        let _guard = self.op_lock.lock().await;
                        let store = update_reminders(ctx, move |s| {
                            let r = s
                                .reminders
                                .iter_mut()
                                .find(|r| r.id == id)
                                .ok_or("Reminder not found")?;
                            r.frequency = Some(freq);
                            r.recurrence_time = None;
                            Ok(())
                        })
                        .await?;
                        self.reconcile_runtime_locked(ctx, false).await?;
                        store
                    };
                    let mut reply = render_reminders_list(state, &store)?;
                    reply["message"] = json!("Recurrence updated");
                    return Ok(reply);
                }
                "copy-topic" => {
                    let topic = rval.as_str().unwrap_or_default();
                    ctx.host("host.clipboard.write", json!({"text": topic}))
                        .await?;
                    let mut reply = render_reminders_list(state, &read_reminders(ctx).await?)?;
                    reply["message"] = json!("Copied reminder to clipboard");
                    return Ok(reply);
                }
                "delete-reminder" => {
                    let id = rval.as_str().unwrap_or_default().to_owned();
                    let topic = {
                        let _guard = self.op_lock.lock().await;
                        let store = read_reminders(ctx).await?;
                        store
                            .reminders
                            .iter()
                            .find(|r| r.id == id)
                            .map(|r| r.topic.clone())
                            .ok_or_else(|| "Reminder is no longer available".to_string())?
                    };

                    let confirm = ctx
                        .host(
                            "host.dialog.confirm",
                            json!({
                                "title": "Delete reminder",
                                "message": format!("Are you sure you wish to delete \"{topic}\"?"),
                                "buttons": ["Cancel", "Remove"],
                                "type": "warning"
                            }),
                        )
                        .await?;
                    if confirm["response"].as_u64() != Some(1) {
                        return Ok(sdk::unchanged());
                    }

                    let store = {
                        let _guard = self.op_lock.lock().await;
                        let store = update_reminders(ctx, move |s| {
                            s.reminders.retain(|r| r.id != id);
                            Ok(())
                        })
                        .await?;
                        self.reconcile_runtime_locked(ctx, false).await?;
                        store
                    };
                    let mut reply = render_reminders_list(state, &store)?;
                    reply["message"] = json!("Reminder deleted");
                    return Ok(reply);
                }
                _ => return Err("Unsupported Simple Reminder action".into()),
            }
        }

        if state["screen"] == "form" {
            return render_add_form(state);
        }
        let store = read_reminders(ctx).await?;
        render_reminders_list(state, &store)
    }
}

/// Wrapper implementing `tezbar_extension_sdk::Extension` around `Arc<SimpleReminder>`.
#[derive(Clone, Default)]
pub struct SimpleReminderExtension(pub Arc<SimpleReminder>);

impl SimpleReminderExtension {
    pub fn with_clock(clock: SharedClock) -> Self {
        Self(Arc::new(SimpleReminder::with_clock(clock)))
    }
}

impl Extension for SimpleReminderExtension {
    fn id(&self) -> &'static str {
        "com.tezbar.native.simple-reminder"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") || cfg!(feature = "fixture-desktop") {
            COMMANDS
        } else {
            &[]
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            *self.0.root_ctx.lock().await = Some(ctx.clone());
            let _ = load_preferences(ctx).await;
            Ok(json!({"ready": true}))
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.0
                .run_handle(ctx, command, operation, payload, state)
                .await
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { self.0.run_background_activate(ctx, params).await })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { self.0.run_background_event(ctx, params).await })
    }

    fn shutdown<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.0.stop_scheduler_locked().await;
            self.0.ntfy_worker.lock().unwrap().take();
            Ok(json!(true))
        })
    }
}

pub async fn run() -> Result<(), String> {
    tezbar_visible_replies::serve(SimpleReminderExtension::default()).await
}

fn apply_delivered_transition(
    store: &mut ReminderStore,
    id: &str,
    fired_ts: i64,
    next: Option<(i64, chrono::NaiveTime)>,
) {
    if let Some((timestamp, time)) = next {
        if let Some(item) = store
            .reminders
            .iter_mut()
            .find(|r| r.id == id && r.timestamp_ms == fired_ts)
        {
            item.timestamp_ms = timestamp;
            item.recurrence_time = Some(time);
        }
    } else {
        store
            .reminders
            .retain(|r| !(r.id == id && r.timestamp_ms == fired_ts));
    }
}

fn load_store(raw: &Value) -> Result<ReminderStore, String> {
    if raw.as_object().is_some_and(|o| o.is_empty()) {
        return Ok(ReminderStore::default());
    }
    let mut store: ReminderStore =
        serde_json::from_value(raw.clone()).map_err(|e| format!("Corrupt reminder store: {e}"))?;
    store.sort();
    Ok(store)
}

async fn read_reminders(ctx: &ExtensionContext) -> Result<ReminderStore, String> {
    let raw = sdk::read_store(ctx, STORE_NAME).await?;
    load_store(&raw)
}

async fn update_reminders<F>(ctx: &ExtensionContext, f: F) -> Result<ReminderStore, String>
where
    F: FnOnce(&mut ReminderStore) -> Result<(), String> + Send + 'static,
{
    let raw = sdk::update_store(ctx, STORE_NAME, move |data| {
        let mut store = load_store(data)?;
        f(&mut store)?;
        store.sort();
        *data = serde_json::to_value(&store).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await?;
    load_store(&raw)
}

static PREFS_LOCK: StdMutex<()> = StdMutex::new(());

pub fn strip_secret_preferences(prefs: &Value) -> Value {
    let Some(obj) = prefs.as_object() else {
        return json!({});
    };
    let mut sanitized = obj.clone();
    sanitized.remove(NTFY_TOKEN_PREF);
    Value::Object(sanitized)
}

fn check_no_symlink(path: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err("Symlink rejected in preferences path".into())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn write_sanitized_preferences_blocking(
    path: &std::path::Path,
    prefs: &Value,
) -> Result<Value, String> {
    use std::io::Write;
    let sanitized = strip_secret_preferences(prefs);
    let parent = path.parent().ok_or("Missing preferences directory")?;
    check_no_symlink(parent)?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    check_no_symlink(parent)?;
    if !parent.is_dir() {
        return Err("Preferences directory is not a directory".into());
    }
    check_no_symlink(path)?;

    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    temp.write_all(&serde_json::to_vec(&sanitized).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    temp.persist(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    std::fs::File::open(parent)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(sanitized)
}

fn prefs_path(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join(STORE_NAME).join("preferences.json")
}

async fn save_preferences(ctx: &ExtensionContext, prefs: &Value) -> Result<(), String> {
    let path = prefs_path(ctx);
    let value = strip_secret_preferences(prefs);
    tokio::task::spawn_blocking(move || {
        let _guard = PREFS_LOCK.lock().map_err(|e| e.to_string())?;
        write_sanitized_preferences_blocking(&path, &value)?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn load_preferences(ctx: &ExtensionContext) -> Result<Value, String> {
    let path = prefs_path(ctx);
    tokio::task::spawn_blocking(move || {
        let _guard = PREFS_LOCK.lock().map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            check_no_symlink(parent)?;
        }
        check_no_symlink(&path)?;
        match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
            Err(e) => Err(e.to_string()),
            Ok(bytes) => {
                let v: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                let Some(obj) = v.as_object() else {
                    return Ok(json!({}));
                };
                if obj.contains_key(NTFY_TOKEN_PREF) {
                    // Clear legacy plaintext token copies safely while preserving non-secret preferences.
                    return write_sanitized_preferences_blocking(&path, &v);
                }
                Ok(v)
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, PartialEq, Eq)]
struct NtfyTarget {
    url: url::Url,
    bearer_token: Option<String>,
}

fn is_valid_ntfy_topic(topic: &str) -> bool {
    !topic.is_empty()
        && topic.len() <= MAX_NTFY_TOPIC_BYTES
        && topic != "."
        && topic != ".."
        && topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_loopback_host(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn is_default_ntfy_host(url: &url::Url) -> bool {
    match url.host_str() {
        Some(host) => {
            let lower = host.trim_end_matches('.').to_ascii_lowercase();
            lower == "ntfy.sh" || lower.ends_with(".ntfy.sh")
        }
        None => false,
    }
}

fn prepare_ntfy_request(prefs: &Value) -> Result<Option<NtfyTarget>, String> {
    if prefs["mobileNotificationNtfy"] != true {
        return Ok(None);
    }
    let Some(ntfy_topic) = opt_text(prefs, "mobileNotificationNtfyTopic") else {
        return Ok(None);
    };
    if !is_valid_ntfy_topic(ntfy_topic) {
        return Err("Invalid ntfy topic: expected a single valid topic segment".into());
    }

    let custom_base = opt_text(prefs, "mobileNotificationNtfyServerUrl");
    let mut parsed = match custom_base {
        Some(raw_base) => {
            let url =
                url::Url::parse(raw_base).map_err(|_| "Invalid ntfy server URL".to_string())?;
            if !url.username().is_empty() || url.password().is_some() {
                return Err("ntfy server URL must not include userinfo".into());
            }
            if url.query().is_some() || url.fragment().is_some() {
                return Err("ntfy server URL must not include query or fragment".into());
            }
            if url.cannot_be_a_base() || url.host().is_none() {
                return Err("Invalid ntfy server URL".into());
            }
            if url.scheme() != "https" && !(url.scheme() == "http" && is_loopback_host(&url)) {
                return Err(
                    "ntfy server URL must use HTTPS (or loopback HTTP for local testing)".into(),
                );
            }
            url
        }
        None => url::Url::parse("https://ntfy.sh")
            .map_err(|_| "Invalid default ntfy server URL".to_string())?,
    };

    let is_default_host = is_default_ntfy_host(&parsed);
    if is_default_host {
        if let Some(host) = parsed.domain().filter(|host| host.ends_with('.')) {
            let canonical = host.trim_end_matches('.').to_owned();
            parsed
                .set_host(Some(&canonical))
                .map_err(|_| "Invalid ntfy server URL".to_string())?;
        }
    }

    {
        let mut segments = parsed
            .path_segments_mut()
            .map_err(|_| "Invalid ntfy server URL".to_string())?;
        segments.pop_if_empty();
        segments.push(ntfy_topic);
    }

    // Never attach a stale access token to default ntfy.sh; only attach when using an explicit custom server.
    let bearer_token = if custom_base.is_some() && !is_default_host {
        match opt_text(prefs, NTFY_TOKEN_PREF) {
            Some(token) => {
                if token.bytes().any(|b| b < 0x20 || b == 0x7f) {
                    return Err("Invalid ntfy access token".into());
                }
                Some(token.to_owned())
            }
            None => None,
        }
    } else {
        None
    };

    Ok(Some(NtfyTarget {
        url: parsed,
        bearer_token,
    }))
}

fn ntfy_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| "Failed to initialize ntfy HTTP client".to_string())
}

async fn send_ntfy(
    client: &reqwest::Client,
    target: NtfyTarget,
    topic_text: String,
) -> Result<(), String> {
    let mut req = client
        .post(target.url)
        .header("Click", "https://www.raycast.com/comoser/simple-reminder")
        .header("Tags", "bell")
        .header("Priority", "urgent")
        .header("Title", "Simple Reminder")
        .body(topic_text);
    if let Some(token) = target.bearer_token {
        req = req.bearer_auth(token);
    }
    let res = req.send().await.map_err(|e| {
        if e.is_timeout() {
            "ntfy request timed out".to_string()
        } else if e.is_connect() {
            "ntfy connection failed".to_string()
        } else {
            "ntfy request failed".to_string()
        }
    })?;
    if res.status().is_redirection() {
        return Err("ntfy server attempted redirect (redirects are disabled)".into());
    }
    if !res.status().is_success() {
        return Err(format!("ntfy returned status {}", res.status().as_u16()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::test_clock::SyntheticClock;
    use chrono::{Duration as ChronoDuration, Local, NaiveDate, NaiveTime, TimeZone};
    use tempfile::tempdir;
    use tezbar_extension_sdk::{ExtensionPaths, TestContext};

    fn fixed_now() -> chrono::DateTime<Local> {
        let ndt = NaiveDate::from_ymd_opt(2026, 12, 5)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap();
        Local.from_local_datetime(&ndt).single().unwrap()
    }

    fn test_ctx(dir: &std::path::Path) -> TestContext {
        TestContext::new(
            ExtensionPaths {
                package_dir: dir.to_path_buf(),
                data_dir: dir.to_path_buf(),
                temp_dir: dir.to_path_buf(),
            },
            &[
                "background",
                "clipboard.write",
                "dialog.confirm",
                "notifications",
                "tray",
            ],
        )
    }

    async fn wait_for(t: &TestContext, condition: impl Fn() -> bool) {
        t.run(tokio::time::timeout(
            std::time::Duration::from_secs(3),
            async {
                while !condition() {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
            },
        ))
        .await
        .unwrap();
    }

    fn action_id(view: &Value, title: &str) -> String {
        view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["title"] == title)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn checked_relative_dates_and_bounds_never_panic() {
        let now = fixed_now();

        let (topic, ts) =
            parse_reminder_input("remind me to call Jane in 15 minutes", now).unwrap();
        assert_eq!(topic, "call Jane");
        assert_eq!(ts, (now + ChronoDuration::minutes(15)).timestamp_millis());

        let (topic, ts) =
            parse_reminder_input("remind me to speak with Joana tomorrow at 1pm", now).unwrap();
        assert_eq!(topic, "speak with Joana");
        let expected = Local
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 12, 6)
                    .unwrap()
                    .and_hms_opt(13, 0, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        assert_eq!(ts, expected.timestamp_millis());

        let (topic, ts) = parse_reminder_input("standup at 9:30am", now).unwrap();
        assert_eq!(topic, "standup");
        let expected_roll = Local
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 12, 6)
                    .unwrap()
                    .and_hms_opt(9, 30, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        assert_eq!(ts, expected_roll.timestamp_millis());

        // Extreme / invalid relative offsets and past/distant dates reject cleanly without panicking.
        for bad in [
            "call someone",
            "in 5 minutes",
            "call Jane in 0 seconds",
            "call Jane in -5 minutes",
            "call Jane in 999999999999999999 seconds",
            "call Jane in 999999999999999999999999999999999 seconds",
            "call Jane in 999999999 days",
            "call Jane in 4294967297 months",
            "call Jane in 500 years",
            "call Jane on 2020-01-01 at 9am",
            "call Jane on 2500-01-01 at 9am",
        ] {
            assert!(
                parse_reminder_input(bad, now).is_err(),
                "expected error for {bad}"
            );
        }

        // Menubar relative formatting never overflows on extreme timestamps.
        assert_eq!(
            crate::model::format_relative_for_menubar(i64::MAX, 0),
            "unknown"
        );
        assert_eq!(
            crate::model::format_relative_for_menubar(i64::MIN, i64::MAX),
            "in 1 minute"
        );
    }

    #[test]
    fn bounded_timer_limits_cap_sleep_durations() {
        let now = 1_700_000_000_000i64;
        assert_eq!(bounded_sleep_ms(now - 500, now, MAX_TIMER_SLEEP_MS), 0);
        assert_eq!(bounded_sleep_ms(now + 1234, now, MAX_TIMER_SLEEP_MS), 1234);
        assert_eq!(
            bounded_sleep_ms(now + 50 * 365 * 86_400_000, now, MAX_TIMER_SLEEP_MS),
            MAX_TIMER_SLEEP_MS
        );
        assert_eq!(
            bounded_sleep_ms(i64::MAX, i64::MIN, MENU_BAR_REFRESH_MS),
            MENU_BAR_REFRESH_MS
        );
    }

    #[test]
    fn recurrence_advances_and_skips_overdue_periods() {
        let now = fixed_now().timestamp_millis();
        assert_eq!(
            Frequency::Daily.advance_one_ms(now).unwrap() - now,
            24 * 60 * 60 * 1000
        );
        assert_eq!(
            Frequency::Weekly.advance_one_ms(now).unwrap() - now,
            7 * 24 * 60 * 60 * 1000
        );
        assert_eq!(
            Frequency::BiWeekly.advance_one_ms(now).unwrap() - now,
            14 * 24 * 60 * 60 * 1000
        );
        assert!(Frequency::Monthly.advance_one_ms(now).unwrap() > now + 27 * 24 * 60 * 60 * 1000);

        // Overdue by 5 days -> jumps strictly past now in one delivery cycle
        let old = now - 5 * 24 * 60 * 60 * 1000 - 1_000;
        let next = Frequency::Daily.advance_past(old, now).unwrap();
        assert!(next > now && next <= now + 24 * 60 * 60 * 1000);
    }

    #[tokio::test]
    async fn synthetic_clock_schedules_delivers_prevents_duplicates_and_releases_lease() {
        let dir = tempdir().unwrap();
        let start_ms = fixed_now().timestamp_millis();
        let clock = SyntheticClock::new(start_ms);
        let ext = SimpleReminderExtension::with_clock(clock.clone());
        let t = test_ctx(dir.path());

        t.run(ext.initialize(&t.context)).await.unwrap();

        // Set up replies for host.background.retain -> host.notifications.show -> host.background.release
        t.reply(Ok(json!({"retained": true, "key": RESOURCE_ID})));
        t.reply(Ok(json!(true)));
        t.reply(Ok(json!({"retained": false, "key": RESOURCE_ID})));

        let mut state = json!({});
        let _view = t
            .run(ext.handle(
                &t.context,
                "index",
                RUN,
                &json!({"sessionId": "s1", "preferences": {}, "argumentValues": {}, "launchContext": {}}),
                &mut state,
            ))
            .await
            .unwrap();
        let view = t
            .run(ext.handle(
                &t.context,
                "index",
                SEARCH,
                &json!({"sessionId": "s1", "searchText": "stretch legs in 30 days"}),
                &mut state,
            ))
            .await
            .unwrap();
        t.run(ext.handle(
            &t.context,
            "index",
            ACTION,
            &json!({"sessionId": "s1", "actionId": action_id(&view, "Set Reminder")}),
            &mut state,
        ))
        .await
        .unwrap();

        // Durable retain was recorded before acknowledging creation; timer step is capped <= MAX_TIMER_SLEEP_MS.
        for _ in 0..50 {
            if !clock.requested_sleeps.lock().unwrap().is_empty() {
                break;
            }
            t.run(tokio::time::sleep(std::time::Duration::from_millis(2)))
                .await;
        }
        let sleeps = clock.requested_sleeps.lock().unwrap().clone();
        assert!(!sleeps.is_empty());
        assert!(sleeps.iter().all(|s| *s <= MAX_TIMER_SLEEP_MS));

        // Advancing 15 days (still before 30 days) must NOT notify.
        clock.advance_ms(15 * 24 * 60 * 60 * 1000);
        t.run(tokio::time::sleep(std::time::Duration::from_millis(20)))
            .await;
        assert!(!t
            .calls()
            .iter()
            .any(|c| c["method"] == "host.notifications.show"));

        // Advance past 30 days -> scheduler wakes, delivers once, and releases durable lease!
        clock.advance_ms(16 * 24 * 60 * 60 * 1000);
        wait_for(&t, || !ext.0.lease_retained.load(Ordering::Acquire)).await;

        let calls = t.calls();
        let notifs: Vec<_> = calls
            .iter()
            .filter(|c| c["method"] == "host.notifications.show")
            .collect();
        assert_eq!(notifs.len(), 1);
        assert_eq!(notifs[0]["params"]["body"], "stretch legs");
        assert!(calls
            .iter()
            .any(|c| c["method"] == "host.background.release"));

        // Manual reminderNotifications refresh afterwards must NOT duplicate delivery.
        let mut n_state = json!({});
        let n_res = t
            .run(ext.handle(
                &t.context,
                "reminderNotifications",
                RUN,
                &json!({"sessionId": "s2", "preferences": {}, "argumentValues": {}, "launchContext": {}}),
                &mut n_state,
            ))
            .await
            .unwrap();
        assert_eq!(n_res["message"], "No reminders scheduled");
        let notifs_after: Vec<_> = t
            .calls()
            .into_iter()
            .filter(|c| c["method"] == "host.notifications.show")
            .collect();
        assert_eq!(notifs_after.len(), 1);
    }

    #[tokio::test]
    async fn worker_restart_background_activate_restores_due_schedule_once() {
        let dir = tempdir().unwrap();
        let start_ms = fixed_now().timestamp_millis();

        // Worker 1 schedules reminder for +10 minutes, then exits before due time.
        {
            let clock1 = SyntheticClock::new(start_ms);
            let ext1 = SimpleReminderExtension::with_clock(clock1);
            let t1 = test_ctx(dir.path());
            t1.run(ext1.initialize(&t1.context)).await.unwrap();
            t1.reply(Ok(json!({"retained": true, "key": RESOURCE_ID})));

            let mut state = json!({});
            let _view = t1
                .run(ext1.handle(
                    &t1.context,
                    "index",
                    RUN,
                    &json!({"sessionId": "s1", "preferences": {}, "argumentValues": {}, "launchContext": {}}),
                    &mut state,
                ))
                .await
                .unwrap();
            let view = t1
                .run(ext1.handle(
                    &t1.context,
                    "index",
                    SEARCH,
                    &json!({"sessionId": "s1", "searchText": "take medicine in 10 minutes"}),
                    &mut state,
                ))
                .await
                .unwrap();
            t1.run(ext1.handle(
                &t1.context,
                "index",
                ACTION,
                &json!({"sessionId": "s1", "actionId": action_id(&view, "Set Reminder")}),
                &mut state,
            ))
            .await
            .unwrap();
            t1.run(ext1.shutdown(&t1.context)).await.unwrap();
        }

        // Worker 2 restarts 15 minutes later -> background_activate delivers overdue reminder once & releases lease.
        {
            let clock2 = SyntheticClock::new(start_ms + 15 * 60 * 1000);
            let ext2 = SimpleReminderExtension::with_clock(clock2);
            let t2 = test_ctx(dir.path());
            t2.run(ext2.initialize(&t2.context)).await.unwrap();
            t2.reply(Ok(json!({"retained": true, "key": RESOURCE_ID})));
            t2.reply(Ok(json!(true))); // host.notifications.show
            t2.reply(Ok(json!({"retained": false, "key": RESOURCE_ID}))); // host.background.release

            let res = t2
                .run(ext2.background_activate(
                    &t2.context,
                    &json!({"key": RESOURCE_ID, "data": {"menuBar": false, "hasReminders": true}}),
                ))
                .await
                .unwrap();
            assert_eq!(res, json!(true));
            wait_for(&t2, || !ext2.0.lease_retained.load(Ordering::Acquire)).await;
            let calls = t2.calls();
            let notifs: Vec<_> = calls
                .iter()
                .filter(|c| c["method"] == "host.notifications.show")
                .collect();
            assert_eq!(notifs.len(), 1);
            assert_eq!(notifs[0]["params"]["body"], "take medicine");
            assert!(calls
                .iter()
                .any(|c| c["method"] == "host.background.release"));
        }

        // Worker 3 restarts again -> no duplicate notification.
        {
            let clock3 = SyntheticClock::new(start_ms + 20 * 60 * 1000);
            let ext3 = SimpleReminderExtension::with_clock(clock3);
            let t3 = test_ctx(dir.path());
            t3.run(ext3.initialize(&t3.context)).await.unwrap();
            t3.reply(Ok(json!({"retained": true, "key": RESOURCE_ID})));
            t3.reply(Ok(json!({"retained": false, "key": RESOURCE_ID})));
            t3.run(ext3.background_activate(&t3.context, &json!({"key": RESOURCE_ID, "data": {}})))
                .await
                .unwrap();
            wait_for(&t3, || !ext3.0.lease_retained.load(Ordering::Acquire)).await;
            assert!(!t3
                .calls()
                .iter()
                .any(|c| c["method"] == "host.notifications.show"));
        }
    }

    #[tokio::test]
    async fn delete_requires_cancel_remove_numeric_affirmative_and_tray_is_flattened() {
        let dir = tempdir().unwrap();
        let start_ms = fixed_now().timestamp_millis();
        let clock = SyntheticClock::new(start_ms);
        let ext = SimpleReminderExtension::with_clock(clock);
        let t = test_ctx(dir.path());
        t.run(ext.initialize(&t.context)).await.unwrap();
        t.reply(Ok(json!({"retained": true, "key": RESOURCE_ID}))); // set-reminder retain

        let mut state = json!({});
        let _view = t
            .run(ext.handle(
                &t.context,
                "index",
                RUN,
                &json!({"sessionId": "s1", "preferences": {}, "argumentValues": {}, "launchContext": {}}),
                &mut state,
            ))
            .await
            .unwrap();
        let view = t
            .run(ext.handle(
                &t.context,
                "index",
                SEARCH,
                &json!({"sessionId": "s1", "searchText": "call Jane tomorrow at 1pm"}),
                &mut state,
            ))
            .await
            .unwrap();
        let view = t
            .run(ext.handle(
                &t.context,
                "index",
                ACTION,
                &json!({"sessionId": "s1", "actionId": action_id(&view, "Set Reminder")}),
                &mut state,
            ))
            .await
            .unwrap();

        // Check tray payload has flattened section (no nested items inside kind == "section")
        t.reply(Ok(json!(true))); // host.tray.set
        let mut mb_state = json!({});
        t.run(ext.handle(
            &t.context,
            "reminderMenuBar",
            RUN,
            &json!({"sessionId": "mb", "preferences": {}, "argumentValues": {}, "launchContext": {}}),
            &mut mb_state,
        ))
        .await
        .unwrap();
        let tray_call = t
            .calls()
            .into_iter()
            .rev()
            .find(|c| c["method"] == "host.tray.set")
            .unwrap();
        for item in tray_call["params"]["items"].as_array().unwrap() {
            if item["kind"] == "section" {
                assert!(
                    item.get("items").is_none(),
                    "section must be flattened: {item}"
                );
            }
            assert!(item["title"].is_string());
        }

        // Cancel delete (response: 0) keeps reminder untouched.
        t.reply(Ok(json!({"response": 0})));
        let del_action = action_id(&view, "Delete Reminder");
        let cancel_res = t
            .run(ext.handle(
                &t.context,
                "index",
                ACTION,
                &json!({"sessionId": "s1", "actionId": del_action}),
                &mut state,
            ))
            .await
            .unwrap();
        assert_eq!(cancel_res["mode"], "unchanged");
        let confirm_call = t
            .calls()
            .into_iter()
            .rev()
            .find(|c| c["method"] == "host.dialog.confirm")
            .unwrap();
        assert_eq!(
            confirm_call["params"]["buttons"],
            json!(["Cancel", "Remove"])
        );

        // Numeric affirmative (response: 1) deletes reminder and updates tray.
        t.reply(Ok(json!({"response": 1})));
        t.reply(Ok(json!(true))); // host.tray.set
        let del_res = t
            .run(ext.handle(
                &t.context,
                "index",
                ACTION,
                &json!({"sessionId": "s1", "actionId": del_action}),
                &mut state,
            ))
            .await
            .unwrap();
        assert_eq!(del_res["message"], "Reminder deleted");
        assert_eq!(del_res["root"]["children"][0]["type"], "List.EmptyView");
    }

    #[derive(Copy, Clone, Debug)]
    struct UsEastern2026Tz;

    impl UsEastern2026Tz {
        fn est() -> chrono::FixedOffset {
            chrono::FixedOffset::west_opt(5 * 3600).unwrap()
        }
        fn edt() -> chrono::FixedOffset {
            chrono::FixedOffset::west_opt(4 * 3600).unwrap()
        }
        fn spring_utc() -> chrono::NaiveDateTime {
            NaiveDate::from_ymd_opt(2026, 3, 8)
                .unwrap()
                .and_hms_opt(7, 0, 0)
                .unwrap()
        }
        fn fall_utc() -> chrono::NaiveDateTime {
            NaiveDate::from_ymd_opt(2026, 11, 1)
                .unwrap()
                .and_hms_opt(6, 0, 0)
                .unwrap()
        }
    }

    impl chrono::TimeZone for UsEastern2026Tz {
        type Offset = chrono::FixedOffset;

        fn from_offset(_offset: &Self::Offset) -> Self {
            Self
        }

        fn offset_from_local_date(&self, local: &NaiveDate) -> chrono::LocalResult<Self::Offset> {
            let start = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
            let end = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
            if *local > start && *local < end {
                chrono::LocalResult::Single(Self::edt())
            } else {
                chrono::LocalResult::Single(Self::est())
            }
        }

        fn offset_from_local_datetime(
            &self,
            local: &chrono::NaiveDateTime,
        ) -> chrono::LocalResult<Self::Offset> {
            let gap_start = NaiveDate::from_ymd_opt(2026, 3, 8)
                .unwrap()
                .and_hms_opt(2, 0, 0)
                .unwrap();
            let gap_end = NaiveDate::from_ymd_opt(2026, 3, 8)
                .unwrap()
                .and_hms_opt(3, 0, 0)
                .unwrap();
            let fold_start = NaiveDate::from_ymd_opt(2026, 11, 1)
                .unwrap()
                .and_hms_opt(1, 0, 0)
                .unwrap();
            let fold_end = NaiveDate::from_ymd_opt(2026, 11, 1)
                .unwrap()
                .and_hms_opt(2, 0, 0)
                .unwrap();
            if *local >= gap_start && *local < gap_end {
                chrono::LocalResult::None
            } else if *local >= fold_start && *local < fold_end {
                chrono::LocalResult::Ambiguous(Self::edt(), Self::est())
            } else if *local >= gap_end && *local < fold_start {
                chrono::LocalResult::Single(Self::edt())
            } else {
                chrono::LocalResult::Single(Self::est())
            }
        }

        fn offset_from_utc_date(&self, utc: &NaiveDate) -> Self::Offset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(12, 0, 0).unwrap())
        }

        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> Self::Offset {
            if *utc >= Self::spring_utc() && *utc < Self::fall_utc() {
                Self::edt()
            } else {
                Self::est()
            }
        }
    }

    #[test]
    fn dst_recurrence_preserves_wall_time_across_spring_gap_and_fall_fold() {
        let tz = UsEastern2026Tz;

        // 1. Daily 09:00 across spring-forward (23-hour day: Mar 7 09:00 EST -> Mar 8 09:00 EDT).
        let mar7_9am = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 3, 7)
                    .unwrap()
                    .and_hms_opt(9, 0, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        let mar8_ms = Frequency::Daily
            .advance_one_in_tz(&tz, mar7_9am.timestamp_millis())
            .unwrap();
        let mar8_dt = chrono::Utc
            .timestamp_millis_opt(mar8_ms)
            .single()
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            mar8_dt.date_naive(),
            NaiveDate::from_ymd_opt(2026, 3, 8).unwrap()
        );
        assert_eq!(mar8_dt.time(), NaiveTime::from_hms_opt(9, 0, 0).unwrap());
        assert_eq!(mar8_ms - mar7_9am.timestamp_millis(), 23 * 3_600_000);

        // 2. Daily 09:00 across fall-back (25-hour day: Oct 31 09:00 EDT -> Nov 1 09:00 EST).
        let oct31_9am = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 10, 31)
                    .unwrap()
                    .and_hms_opt(9, 0, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        let nov1_ms = Frequency::Daily
            .advance_one_in_tz(&tz, oct31_9am.timestamp_millis())
            .unwrap();
        let nov1_dt = chrono::Utc
            .timestamp_millis_opt(nov1_ms)
            .single()
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            nov1_dt.date_naive(),
            NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()
        );
        assert_eq!(nov1_dt.time(), NaiveTime::from_hms_opt(9, 0, 0).unwrap());
        assert_eq!(nov1_ms - oct31_9am.timestamp_millis(), 25 * 3_600_000);

        // 3. Weekly & Monthly preserve 09:00 local wall time across DST transitions.
        let mar1_9am = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 3, 1)
                    .unwrap()
                    .and_hms_opt(9, 0, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        let mar8_weekly = Frequency::Weekly
            .advance_one_in_tz(&tz, mar1_9am.timestamp_millis())
            .unwrap();
        assert_eq!(mar8_weekly, mar8_ms);

        let feb28_9am = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 2, 28)
                    .unwrap()
                    .and_hms_opt(9, 0, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        let mar28_monthly = Frequency::Monthly
            .advance_one_in_tz(&tz, feb28_9am.timestamp_millis())
            .unwrap();
        let mar28_dt = chrono::Utc
            .timestamp_millis_opt(mar28_monthly)
            .single()
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            mar28_dt.date_naive(),
            NaiveDate::from_ymd_opt(2026, 3, 28).unwrap()
        );
        assert_eq!(mar28_dt.time(), NaiveTime::from_hms_opt(9, 0, 0).unwrap());

        // 4. Spring-forward GAP (02:30 on Mar 8 does not exist -> shifts forward to 03:30 EDT;
        //    advancing past Mar 8 returns to 02:30 EDT on Mar 9).
        let mar7_230 = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 3, 7)
                    .unwrap()
                    .and_hms_opt(2, 30, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        let mar8_gap_ms = Frequency::Daily
            .advance_one_in_tz(&tz, mar7_230.timestamp_millis())
            .unwrap();
        let mar8_gap_dt = chrono::Utc
            .timestamp_millis_opt(mar8_gap_ms)
            .single()
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            mar8_gap_dt.date_naive(),
            NaiveDate::from_ymd_opt(2026, 3, 8).unwrap()
        );
        assert_eq!(
            mar8_gap_dt.time(),
            NaiveTime::from_hms_opt(3, 30, 0).unwrap()
        );

        let mar8_4am = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 3, 8)
                    .unwrap()
                    .and_hms_opt(4, 0, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        let mar9_ms = Frequency::Daily
            .advance_past_in_tz(
                &tz,
                mar7_230.timestamp_millis(),
                mar8_4am.timestamp_millis(),
            )
            .unwrap();
        let mar9_dt = chrono::Utc
            .timestamp_millis_opt(mar9_ms)
            .single()
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            mar9_dt.date_naive(),
            NaiveDate::from_ymd_opt(2026, 3, 9).unwrap()
        );
        assert_eq!(mar9_dt.time(), NaiveTime::from_hms_opt(2, 30, 0).unwrap());

        // The occurrence shifted to 03:30, but the next day returns to 02:30.
        let (gap, wall_time) = Frequency::Daily
            .advance_past_at(
                &tz,
                mar7_230.timestamp_millis(),
                mar7_230.timestamp_millis(),
                None,
            )
            .unwrap();
        let (day_after_gap, _) = Frequency::Daily
            .advance_past_at(&tz, gap, gap, Some(wall_time))
            .unwrap();
        let day_after_gap = tz.timestamp_millis_opt(day_after_gap).single().unwrap();
        assert_eq!(
            day_after_gap.time(),
            NaiveTime::from_hms_opt(2, 30, 0).unwrap()
        );

        // 5. Fall-back FOLD (01:30 on Nov 1 occurs twice -> earliest 01:30 EDT; advancing from
        //    01:30 EDT jumps to Nov 2 01:30 EST without double-firing at 01:30 EST on Nov 1).
        let oct31_130 = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 10, 31)
                    .unwrap()
                    .and_hms_opt(1, 30, 0)
                    .unwrap(),
            )
            .single()
            .unwrap();
        let nov1_fold_ms = Frequency::Daily
            .advance_one_in_tz(&tz, oct31_130.timestamp_millis())
            .unwrap();
        let nov1_fold_dt = chrono::Utc
            .timestamp_millis_opt(nov1_fold_ms)
            .single()
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            nov1_fold_dt.date_naive(),
            NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()
        );
        assert_eq!(
            nov1_fold_dt.time(),
            NaiveTime::from_hms_opt(1, 30, 0).unwrap()
        );
        assert_eq!(nov1_fold_dt.offset().local_minus_utc(), -4 * 3600);

        let nov1_145_est = tz
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 11, 1)
                    .unwrap()
                    .and_hms_opt(1, 45, 0)
                    .unwrap(),
            )
            .latest()
            .unwrap();
        let nov2_ms = Frequency::Daily
            .advance_past_in_tz(&tz, nov1_fold_ms, nov1_145_est.timestamp_millis())
            .unwrap();
        let nov2_dt = chrono::Utc
            .timestamp_millis_opt(nov2_ms)
            .single()
            .unwrap()
            .with_timezone(&tz);
        assert_eq!(
            nov2_dt.date_naive(),
            NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()
        );
        assert_eq!(nov2_dt.time(), NaiveTime::from_hms_opt(1, 30, 0).unwrap());
        assert_eq!(nov2_dt.offset().local_minus_utc(), -5 * 3600);
    }

    #[tokio::test]
    async fn preferences_scrub_legacy_token_and_never_persist_new_tokens() {
        let dir = tempdir().unwrap();
        let t = test_ctx(dir.path());
        let p_path = prefs_path(&t.context);
        std::fs::create_dir_all(p_path.parent().unwrap()).unwrap();
        std::fs::write(
            &p_path,
            serde_json::to_vec(&json!({
                "mobileNotificationNtfy": true,
                "mobileNotificationNtfyTopic": "alerts",
                "mobileNotificationNtfyServerUrl": "https://ntfy.example.com",
                "mobileNotificationNtfyServerAccessToken": "legacy-plaintext-secret"
            }))
            .unwrap(),
        )
        .unwrap();

        let ext = SimpleReminderExtension::with_clock(SyntheticClock::new(
            fixed_now().timestamp_millis(),
        ));
        t.run(ext.initialize(&t.context)).await.unwrap();

        let disk_after_init: Value =
            serde_json::from_slice(&std::fs::read(&p_path).unwrap()).unwrap();
        assert!(disk_after_init.get(NTFY_TOKEN_PREF).is_none());
        assert_eq!(disk_after_init["mobileNotificationNtfy"], json!(true));
        assert_eq!(
            disk_after_init["mobileNotificationNtfyTopic"],
            json!("alerts")
        );

        let mut state = json!({});
        t.run(ext.handle(
            &t.context,
            "index",
            RUN,
            &json!({
                "sessionId": "s1",
                "preferences": {
                    "mobileNotificationNtfy": true,
                    "mobileNotificationNtfyTopic": "alerts",
                    "mobileNotificationNtfyServerUrl": "https://ntfy.example.com",
                    "mobileNotificationNtfyServerAccessToken": "session-only-secret"
                },
                "argumentValues": {},
                "launchContext": {}
            }),
            &mut state,
        ))
        .await
        .unwrap();

        let disk_after_run = std::fs::read_to_string(&p_path).unwrap();
        assert!(!disk_after_run.contains("session-only-secret"));
        assert!(!disk_after_run.contains(NTFY_TOKEN_PREF));
        let cached = ext.0.prefs_cache.lock().await.clone();
        assert_eq!(cached[NTFY_TOKEN_PREF], json!("session-only-secret"));
    }

    #[tokio::test]
    async fn ntfy_validation_blocks_stale_default_token_bad_urls_topics_and_redirects() {
        // Stale token must NEVER attach to default ntfy.sh (omitted or explicit ntfy.sh).
        for base in [
            None,
            Some(""),
            Some("https://ntfy.sh"),
            Some("https://NTFY.SH/"),
            Some("https://ntfy.sh./"),
        ] {
            let mut prefs = json!({
                "mobileNotificationNtfy": true,
                "mobileNotificationNtfyTopic": "my-topic",
                "mobileNotificationNtfyServerAccessToken": "stale-secret-token"
            });
            if let Some(url) = base {
                prefs["mobileNotificationNtfyServerUrl"] = json!(url);
            }
            let req = prepare_ntfy_request(&prefs).unwrap().unwrap();
            assert_eq!(req.url.as_str(), "https://ntfy.sh/my-topic");
            assert_eq!(req.bearer_token, None);
        }

        // Custom HTTPS server attaches session token cleanly.
        let custom = prepare_ntfy_request(&json!({
            "mobileNotificationNtfy": true,
            "mobileNotificationNtfyTopic": "my-topic",
            "mobileNotificationNtfyServerUrl": "https://ntfy.example.com/prefix/",
            "mobileNotificationNtfyServerAccessToken": "custom-tok"
        }))
        .unwrap()
        .unwrap();
        assert_eq!(
            custom.url.as_str(),
            "https://ntfy.example.com/prefix/my-topic"
        );
        assert_eq!(custom.bearer_token.as_deref(), Some("custom-tok"));

        // Reject userinfo, query, fragment, non-loopback HTTP, and multi-segment/invalid topics without leaking token/URL.
        for (url, topic) in [
            ("http://ntfy.example.com", "my-topic"),
            ("https://user:secret-pass@ntfy.example.com", "my-topic"),
            ("https://ntfy.example.com?token=secret", "my-topic"),
            ("https://ntfy.example.com#frag", "my-topic"),
            ("https://ntfy.example.com", "bad/topic"),
            ("https://ntfy.example.com", "../admin"),
            ("https://ntfy.example.com", "topic?x=1"),
            ("https://ntfy.example.com", "topic#x"),
            ("https://ntfy.example.com", "bad topic"),
            ("https://ntfy.example.com", ".."),
        ] {
            let err = prepare_ntfy_request(&json!({
                "mobileNotificationNtfy": true,
                "mobileNotificationNtfyTopic": topic,
                "mobileNotificationNtfyServerUrl": url,
                "mobileNotificationNtfyServerAccessToken": "secret-tok"
            }))
            .err()
            .expect("unsafe ntfy input should fail");
            assert!(!err.contains("secret-tok"), "token leaked in error: {err}");
            assert!(
                !err.contains("secret-pass"),
                "url credential leaked in error: {err}"
            );
            assert!(
                !err.contains("ntfy.example.com"),
                "url leaked in error: {err}"
            );
        }

        // Redirects must NOT be followed and diagnostics must not include Location or token.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf);
            let resp = format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:{port}/leak?x=1\r\nContent-Length: 0\r\n\r\n");
            let _ = sock.write_all(resp.as_bytes());
        });
        let target = prepare_ntfy_request(&json!({
            "mobileNotificationNtfy": true,
            "mobileNotificationNtfyTopic": "alerts",
            "mobileNotificationNtfyServerUrl": format!("http://127.0.0.1:{port}"),
            "mobileNotificationNtfyServerAccessToken": "redir-secret"
        }))
        .unwrap()
        .unwrap();
        let err = send_ntfy(&ntfy_client().unwrap(), target, "ping".into())
            .await
            .unwrap_err();
        srv.join().unwrap();
        assert!(err.contains("redirect"));
        assert!(!err.contains("evil.example"));
        assert!(!err.contains("redir-secret"));
    }

    #[tokio::test]
    async fn background_activate_survives_ntfy_and_transient_errors_and_retries_durably() {
        let dir = tempdir().unwrap();
        let start_ms = fixed_now().timestamp_millis();

        // Pre-seed two reminders: one due immediately on activate, one future (+1h), plus ntfy enabled with unreachable port.
        let t_seed = test_ctx(dir.path());
        update_reminders(&t_seed.context, move |s| {
            s.reminders.push(Reminder {
                id: "r-due".into(),
                topic: "due task".into(),
                timestamp_ms: start_ms - 1_000,
                frequency: None,
                recurrence_time: None,
            });
            s.reminders.push(Reminder {
                id: "r-future".into(),
                topic: "future task".into(),
                timestamp_ms: start_ms + 3_600_000,
                frequency: None,
                recurrence_time: None,
            });
            Ok(())
        })
        .await
        .unwrap();
        save_preferences(
            &t_seed.context,
            &json!({
                "mobileNotificationNtfy": true,
                "mobileNotificationNtfyTopic": "alerts",
                "mobileNotificationNtfyServerUrl": "http://127.0.0.1:9"
            }),
        )
        .await
        .unwrap();

        // Case 1: Optional ntfy failure + future reminder -> background_activate MUST succeed and keep worker alive!
        {
            let clock = SyntheticClock::new(start_ms);
            let ext = SimpleReminderExtension::with_clock(clock.clone());
            let t = test_ctx(dir.path());
            t.run(ext.initialize(&t.context)).await.unwrap();
            t.reply(Ok(json!({"retained": true, "key": RESOURCE_ID})));
            t.reply(Ok(json!(true))); // host.notifications.show for r-due

            let res = t
                .run(ext.background_activate(
                    &t.context,
                    &json!({"key": RESOURCE_ID, "data": {"menuBar": false, "hasReminders": true}}),
                ))
                .await
                .unwrap();
            assert_eq!(res, json!(true));
            assert!(ext.0.lease_retained.load(Ordering::Acquire));
            wait_for(&t, || !clock.requested_sleeps.lock().unwrap().is_empty()).await;
            let store = read_reminders(&t.context).await.unwrap();
            assert_eq!(store.reminders.len(), 1);
            assert_eq!(store.reminders[0].id, "r-future");
            t.run(ext.shutdown(&t.context)).await.unwrap();
        }

        // Case 2: Transient host.notifications.show failure during background_activate -> MUST NOT fail activate,
        // keeps lease retained, sleeps DELIVERY_RETRY_BACKOFF_MS, retries and succeeds, then releases lease!
        {
            let clock = SyntheticClock::new(start_ms + 3_700_000);
            let ext = SimpleReminderExtension::with_clock(clock.clone());
            let t = test_ctx(dir.path());
            t.run(ext.initialize(&t.context)).await.unwrap();
            t.reply(Ok(json!({"retained": true, "key": RESOURCE_ID})));
            t.reply(Err("transient notification error".into()));
            t.reply(Ok(json!(true))); // scheduler retry notification succeeds
            t.reply(Ok(json!({"retained": false, "key": RESOURCE_ID}))); // release after retry delivery

            let res = t
                .run(ext.background_activate(
                    &t.context,
                    &json!({"key": RESOURCE_ID, "data": {"menuBar": false, "hasReminders": true}}),
                ))
                .await
                .unwrap();
            assert_eq!(res, json!(true));
            assert!(ext.0.lease_retained.load(Ordering::Acquire));

            wait_for(&t, || !clock.requested_sleeps.lock().unwrap().is_empty()).await;
            clock.advance_ms(DELIVERY_RETRY_BACKOFF_MS as i64);
            wait_for(&t, || !ext.0.lease_retained.load(Ordering::Acquire)).await;

            let calls = t.calls();
            assert_eq!(
                calls
                    .iter()
                    .filter(|c| c["method"] == "host.notifications.show")
                    .count(),
                2
            );
            assert!(calls
                .iter()
                .any(|c| c["method"] == "host.background.release"));
            assert!(!ext.0.lease_retained.load(Ordering::Acquire));
        }
    }

    #[tokio::test]
    async fn transient_store_read_keeps_lease_and_scheduler_and_release_waits_for_ack() {
        let dir = tempdir().unwrap();
        let start_ms = fixed_now().timestamp_millis();
        let clock = SyntheticClock::new(start_ms);
        let ext = SimpleReminderExtension::with_clock(clock.clone());
        let t = test_ctx(dir.path());
        t.run(ext.initialize(&t.context)).await.unwrap();

        t.reply(Ok(json!({"retained": true, "key": RESOURCE_ID})));
        let mut state = json!({});
        let _view = t
            .run(ext.handle(
                &t.context,
                "index",
                RUN,
                &json!({"sessionId": "s1", "preferences": {}, "argumentValues": {}, "launchContext": {}}),
                &mut state,
            ))
            .await
            .unwrap();
        let view = t
            .run(ext.handle(
                &t.context,
                "index",
                SEARCH,
                &json!({"sessionId": "s1", "searchText": "check transient read in 60 seconds"}),
                &mut state,
            ))
            .await
            .unwrap();
        let view = t
            .run(ext.handle(
                &t.context,
                "index",
                ACTION,
                &json!({"sessionId": "s1", "actionId": action_id(&view, "Set Reminder")}),
                &mut state,
            ))
            .await
            .unwrap();

        // Corrupt storage.json temporarily so scheduler read_reminders hits transient Err.
        let store_file = t
            .context
            .paths
            .data_dir
            .join(STORE_NAME)
            .join("storage.json");
        let saved_bytes = std::fs::read(&store_file).unwrap();
        std::fs::write(&store_file, b"{corrupt").unwrap();

        clock.advance_ms(60_000);
        t.run(tokio::time::sleep(std::time::Duration::from_millis(30)))
            .await;

        // Lease MUST still be retained, scheduler MUST still be alive!
        assert!(ext.0.lease_retained.load(Ordering::Acquire));
        assert!(ext.0.scheduler.lock().await.is_some());
        assert!(!t
            .calls()
            .iter()
            .any(|c| c["method"] == "host.background.release"));

        // Restore storage.json and advance retry backoff -> scheduler delivers, then host.background.release fails once!
        std::fs::write(&store_file, &saved_bytes).unwrap();
        t.reply(Ok(json!(true))); // host.notifications.show
        t.reply(Err("transient release failure".into())); // host.background.release fails -> flag stays true!
        clock.advance_ms(DELIVERY_RETRY_BACKOFF_MS as i64);
        t.run(tokio::time::sleep(std::time::Duration::from_millis(30)))
            .await;

        assert!(ext.0.lease_retained.load(Ordering::Acquire));
        assert!(ext.0.scheduler.lock().await.is_some());

        // Next backoff tick retries release and succeeds -> only now clears lease_retained!
        t.reply(Ok(json!({"retained": false, "key": RESOURCE_ID})));
        clock.advance_ms(DELIVERY_RETRY_BACKOFF_MS as i64);
        t.run(tokio::time::sleep(std::time::Duration::from_millis(30)))
            .await;

        assert!(!ext.0.lease_retained.load(Ordering::Acquire));
        assert_eq!(
            t.calls()
                .iter()
                .filter(|c| c["method"] == "host.background.release")
                .count(),
            2
        );
        let _ = view;
    }
}
