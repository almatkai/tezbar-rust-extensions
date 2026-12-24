//! The running timer in the menu bar or system tray. The API key stays in memory: what Tezbar
//! stores for the next start holds only the region.
use super::{joined, length, since, Account, SITE};
use crate::kit::{self, text, Fault};
use crate::time;
use chrono::Utc;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const KEY: &str = "clockifymenu";
const DRAW: Duration = Duration::from_secs(10);
const FETCH: Duration = Duration::from_secs(60);
const RECENT: Duration = Duration::from_secs(600);

#[derive(Default)]
struct Lease {
    /// `{"preferences": {"token", "region"}}`; no token after a restart.
    account: Value,
    who: Value,
    running: Value,
    /// Seconds of finished entries of the running project today.
    today: i64,
    recent: Vec<Value>,
    fault: Option<Fault>,
    fetched: Option<Instant>,
    listed: Option<Instant>,
    drawn: Value,
}

static LEASE: Mutex<Option<Lease>> = Mutex::const_new(None);
static WAKE: Notify = Notify::const_new();

/// Keeps the menu current. It does nothing until the menu command has run.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            let woken = tokio::select! {
                _ = tokio::time::sleep(DRAW) => false,
                _ = WAKE.notified() => true,
            };
            if let Some(lease) = LEASE.lock().await.as_mut() {
                // A failed update is tried again at the next turn.
                let _ = lease.show(&background, woken).await;
            }
        }
    })
}

/// Something changed that the menu shows.
pub fn wake() {
    WAKE.notify_one();
}

fn account(payload: &Value) -> Value {
    let prefs = &payload["preferences"];
    json!({"preferences": {"token": prefs["token"], "region": prefs["region"]}})
}

/// After a restart the menu has no key until any command of the extension runs.
pub fn learn(payload: &Value) {
    // Busy means that a refresh runs with a key it already has: do not wait for it.
    let Ok(mut current) = LEASE.try_lock() else { return };
    let Some(lease) = current.as_mut() else { return };
    let account = account(payload);
    if lease.account != account {
        *lease = Lease { account, ..Lease::default() };
        wake();
    }
}

impl Lease {
    async fn fetch(&mut self) -> Result<(), Fault> {
        let account = Account::from(&self.account)?;
        if self.who.is_null() {
            self.who = account.who().await?;
        }
        self.running = account.running(&self.who).await?;
        if self.running.is_object() {
                    let midnight = time::moment(time::midnight(time::now().date()));
            let range = kit::query(&[("start", &time::iso(midnight)), ("end", &time::iso(Utc::now())), ("hydrated", "true"), ("page-size", "1000")]);
            let entries = account.list(&account.entries(&self.who, &format!("?{range}"))).await?;
            self.today = finished(&entries, &self.running["projectId"]);
        } else if self.listed.is_none_or(|at| at.elapsed() > RECENT) {
            let mut recent = account.recent(&self.who).await?;
            recent.retain(|entry| entry["projectId"].is_string());
            recent.truncate(5);
            self.recent = recent;
            self.listed = Some(Instant::now());
        }
        Ok(())
    }

    async fn show(&mut self, ctx: &ExtensionContext, now: bool) -> Result<(), String> {
        if now || self.fetched.is_none_or(|at| at.elapsed() > FETCH) {
            self.fault = self.fetch().await.err();
            self.fetched = Some(Instant::now());
        }
        let menu = self.menu();
        if menu == self.drawn {
            return Ok(());
        }
        ui::checked(ctx.host("host.tray.set", menu.clone()).await?, "Tezbar could not show the menu")?;
        self.drawn = menu;
        Ok(())
    }

    fn menu(&self) -> Value {
        let mut items = vec![];
        let mut title = String::new();
        let line = |id: &str, title: &str| json!({"id": id, "title": cut(title, 100)});
        let rule = |id: &str| json!({"id": id, "kind": "separator", "title": ""});
        if let Some(fault) = &self.fault {
            let restarted = text(&self.account["preferences"], "token").is_empty();
            items.push(line("problem", if restarted { "Open a Clockify command once to connect again" } else { &fault.message }));
        } else if self.running.is_object() {
            let entry = &self.running;
            let (description, project) = (text(entry, "description"), text(entry, "project"));
            let spent = length(since(entry));
            title = joined(&[&spent, if description.is_empty() { project } else { description }]);
            items.push(line("description", if description.is_empty() { "No description" } else { description }));
            items.push(line("time", &format!("Running for {spent}")));
            if !project.is_empty() {
                items.push(line("project", &format!("Project: {project}")));
                items.push(line("today", &format!("{} on {project} today", length(self.today + since(entry)))));
            }
            if !text(entry, "task").is_empty() {
                items.push(line("task", &format!("Task: {}", text(entry, "task"))));
            }
            items.extend([rule("rule-stop"), line("stop", "Stop Timer")]);
        } else {
            items.push(line("idle", "No timer is running"));
            if !self.recent.is_empty() {
                items.push(rule("rule-recent"));
            }
            for (index, entry) in self.recent.iter().enumerate() {
                let name = joined(&[text(entry, "description"), text(entry, "project"), text(entry, "task")]);
                items.push(line(&format!("start-{index}"), &format!("Start: {name}")));
            }
        }
        items.extend([rule("rule-end"), line("site", "Open Clockify"), line("refresh", "Refresh"), line("turn-off", "Turn Off Menu")]);
        let tooltip = if title.is_empty() { "Clockify".to_owned() } else { format!("Clockify: {}", cut(&title, 80)) };
        let mut menu = json!({"resourceId": KEY, "tooltip": tooltip, "icon": "resources/icon.png", "items": items});
        if !title.is_empty() {
            menu["title"] = json!(cut(&title, 40));
        }
        menu
    }
}

/// Seconds of the finished entries of one project.
fn finished(entries: &[Value], project: &Value) -> i64 {
    let moment = |entry: &Value, name| time::parse_moment(text(entry, name));
    entries
        .iter()
        .filter(|entry| entry["projectId"] == *project)
        .filter_map(|entry| Some((moment(entry, "end")? - moment(entry, "start")?).num_seconds().max(0)))
        .sum()
}

fn cut(raw: &str, most: usize) -> String {
    let line = ui::clean_line(raw, 1000);
    if line.chars().count() <= most {
        return line;
    }
    line.chars().take(most - 1).chain(['…']).collect()
}

async fn activate(ctx: &ExtensionContext, payload: &Value) -> Result<(), String> {
    let mut current = LEASE.lock().await;
    let mut lease = Lease { account: account(payload), ..Lease::default() };
    lease.show(ctx, true).await?;
    let stored = json!({"region": payload["preferences"]["region"]});
    let kept = ctx.host("host.background.retain", json!({"key": KEY, "durable": true, "data": stored})).await;
    if kept.is_ok_and(|reply| reply["retained"] == true) {
        *current = Some(lease);
        return Ok(());
    }
    // Without the lease the menu would freeze: show nothing instead.
    let _ = ctx.host("host.tray.remove", json!({"resourceId": KEY})).await;
    *current = None;
    Err("Tezbar could not keep the menu running. Try again.".into())
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    // Without a key there is nothing to show.
    Account::from(payload).map_err(Fault::line)?;
    activate(ctx, payload).await?;
    Ok(sdk::no_view(if cfg!(target_os = "macos") { "The timer is in the menu bar" } else { "The timer is in the system tray" }))
}

/// Tezbar restarted and hands back what `activate` stored.
pub async fn restored(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != KEY {
        return Err("Unknown background key".into());
    }
    activate(ctx, &json!({"preferences": {"region": params["data"]["region"]}})).await?;
    Ok(json!(true))
}

pub async fn clicked(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let mut current = LEASE.lock().await;
    let Some(lease) = current.as_mut().filter(|_| params["resourceId"] == KEY) else {
        return Err("Unknown menu".into());
    };
    let action = text(params, "actionId");
    match action {
        "turn-off" => {
            ctx.host("host.background.release", json!({"key": KEY})).await?;
            ctx.host("host.tray.remove", json!({"resourceId": KEY})).await?;
            *current = None;
        }
        "site" => {
            ui::open_url(ctx, SITE).await?;
        }
        "refresh" => {
            lease.listed = None;
            lease.show(ctx, true).await?;
        }
        _ => {
            let entry = action.strip_prefix("start-").and_then(|n| n.parse::<usize>().ok()).and_then(|n| lease.recent.get(n)).cloned();
            if action != "stop" && entry.is_none() {
                return Ok(json!(true));
            }
            let account = Account::from(&lease.account).map_err(Fault::line)?;
            let done = match entry {
                Some(entry) => account.add(&lease.who, &entry, Utc::now(), None).await,
                None => account.stop(&lease.who, Utc::now()).await,
            };
            // Show the state the service is in now, also after a failure.
            lease.listed = None;
            let shown = lease.show(ctx, true).await;
            done.map_err(Fault::line)?;
            shown?;
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(lease: &Lease) -> Vec<String> {
        kit::array(&lease.menu()["items"]).iter().map(|item| text(item, "title").to_owned()).collect()
    }

    #[test]
    fn a_running_timer_is_described() {
        let start = time::iso(Utc::now() - chrono::Duration::minutes(65));
        let mut lease = Lease { running: json!({"description": "Код 😀", "project": "Сайт", "start": start}), today: 3600, ..Lease::default() };
        assert_eq!(titles(&lease)[..4], ["Код 😀", "Running for 1h 5m", "Project: Сайт", "2h 5m on Сайт today"]);
        assert_eq!(lease.menu()["title"], "1h 5m • Код 😀");
        lease.running = Value::Null;
        lease.recent = vec![json!({"project": "Сайт"})];
        assert_eq!((titles(&lease)[0].as_str(), titles(&lease)[2].as_str()), ("No timer is running", "Start: Сайт"));
        lease.fault = Some("no key".into());
        assert_eq!(titles(&lease)[0], "Open a Clockify command once to connect again");
    }

    #[test]
    fn only_finished_entries_of_the_project_count() {
        let entry = |project: &str, end: Value| json!({"projectId": project, "start": "2026-01-02T03:00:00Z", "end": end});
        let entries = [entry("a", json!("2026-01-02T03:10:00Z")), entry("b", json!("2026-01-02T04:00:00Z")), entry("a", Value::Null)];
        assert_eq!(finished(&entries, &json!("a")), 600);
        assert_eq!(cut(&"ж".repeat(50), 10), format!("{}…", "ж".repeat(9)));
    }
}
