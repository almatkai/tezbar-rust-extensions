//! The menu bar item: today's time, the timer, favorites and all projects.
use super::{api::{self, clock, running, spent, Moco}, marks, offer, order, text, HIDDEN, STORE};
use crate::{kit::{self, Fault}, secrets, tray::{self, Menu, Source}};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

pub const SECRET: &str = "key";
/// Entries kept free for what comes after the projects.
const REST: usize = 30;

/// What MOCO said last, for the time it cannot be reached. The running timer goes on then.
struct Known {
    account: String,
    projects: Vec<Value>,
    activities: Vec<Value>,
}

static KNOWN: Mutex<Option<Known>> = Mutex::const_new(None);

fn start(menu: &mut Menu, title: &str, project: &Value, task: &Value) {
    menu.action(title, json!({"start": task["id"], "project": project["id"], "name": task["name"]}));
}

fn unhide(rows: &[(String, &'static str, Value)]) -> Menu {
    let mut inner = Menu::default();
    for (title, what, id) in rows.iter().take(12) {
        inner.action(&format!("Unhide {title}"), json!({"unhide": id, "what": what}));
    }
    if rows.len() > 12 {
        inner.action(&format!("{} More…", rows.len() - 12), json!({"tool": "tasks"}));
    }
    inner
}

fn project_menu(project: &Value, saved: &Value) -> Option<Menu> {
    let mut inner = Menu::default();
    let shown: Vec<&Value> = kit::array(&project["tasks"]).iter().filter(|task| marks(saved, "tasks", &task["id"]) != HIDDEN).collect();
    for task in &shown {
        start(&mut inner, text(task, "name"), project, task);
    }
    inner.separator();
    inner.action("Actions for This Project…", json!({"tool": "tasks", "project": project["id"]}));
    (!shown.is_empty()).then_some(inner)
}

fn day(menu: &mut Menu, activities: &[Value], total: &str, now: DateTime<Utc>) {
    let mut inner = Menu::default();
    inner.command("Add Activity…", "start_timer");
    inner.action("Open Activities in MOCO", json!({"open": "activities"}));
    inner.command("Edit or Delete Activities…", "moco_today");
    if !activities.is_empty() {
        inner.separator();
    }
    // The oldest first, as they happened.
    for activity in activities.iter().take(25).rev() {
        let sign = if running(activity) { "▶ " } else { "" };
        let title = format!("{sign}{} · {}", text(&activity["task"], "name"), clock(spent(activity, now)));
        inner.action(&title, json!({"timer": activity["id"], "on": !running(activity)}));
    }
    menu.submenu(&format!("Today · {total} ({})", activities.len()), inner);
}

/// Projects by customer, in the order of the answer. The customer without a name comes first.
fn customers<'a>(projects: &[&'a Value]) -> Vec<(u64, &'a str, Vec<&'a Value>)> {
    let mut all: Vec<(u64, &str, Vec<&Value>)> = vec![];
    for project in projects {
        let customer = &project["customer"];
        let id = customer["id"].as_u64().unwrap_or(0);
        match all.iter_mut().find(|(known, ..)| *known == id) {
            Some((.., rows)) => rows.push(project),
            None => all.push((id, if id == 0 { "Other" } else { text(customer, "name") }, vec![project])),
        }
    }
    all
}

fn build(projects: &[Value], activities: &[Value], saved: &Value, now: DateTime<Utc>) -> Menu {
    let today = api::today().to_string();
    let seconds = activities.iter().filter(|a| text(a, "date") == today).map(|a| spent(a, now)).sum();
    let (total, timer) = (clock(seconds), api::current(activities));
    let active = timer.is_some_and(running);
    let mut menu = Menu::default();
    menu.tooltip = format!("MOCO: {} today, timer {}", total, if active { "running" } else { "not running" });
    menu.title = match (active, saved["total"] != false) {
        (true, true) => format!("▶ {total}"),
        (true, false) => "▶".into(),
        (false, true) => total.clone(),
        (false, false) => String::new(),
    };
    if let Some(timer) = timer {
        let (name, time) = (text(&timer["task"], "name"), clock(spent(timer, now)));
        menu.label(&format!("{} {} · {time}", if active { "▶" } else { "⏸" }, api::path(timer)));
        menu.action(&format!("{} “{name}”", if active { "Stop" } else { "Continue" }), json!({"timer": timer["id"], "on": !active}));
        menu.command("Edit Timer…", "edit_timer");
    }
    day(&mut menu, activities, &total, now);

    let open: Vec<&Value> = projects.iter().filter(|project| project["off"] != true).collect();
    let favorites = order(&open, saved);
    if !favorites.is_empty() {
        menu.label("Favorites");
        for (project, task) in favorites.iter().take(20) {
            start(&mut menu, &format!("★ {} · {}", text(task, "name"), text(project, "name")), project, task);
        }
    }
    let (hidden, shown): (Vec<&Value>, Vec<&Value>) = open.iter().partition(|project| marks(saved, "projects", &project["id"]) == HIDDEN);
    let layout = |id: u64| text(&saved["layouts"], &id.to_string());
    let (mut left, mut folded) = (false, vec![]);
    for (id, name, rows) in customers(&shown) {
        let menus: Vec<(&str, Menu)> = rows.into_iter().filter_map(|project| Some((text(project, "name"), project_menu(project, saved)?))).collect();
        match layout(id) {
            _ if menus.is_empty() => {}
            HIDDEN => {}
            "submenu" => folded.push((name, menus)),
            _ => {
                let size: usize = menus.iter().map(|(_, inner)| 1 + inner.lines_in_all()).sum();
                if menu.room() < size + 1 + REST {
                    left = true;
                    continue;
                }
                menu.label(name);
                menus.into_iter().for_each(|(name, inner)| menu.submenu(name, inner));
            }
        }
    }
    for (name, menus) in folded {
        let mut inner = Menu::default();
        menus.into_iter().for_each(|(name, tasks)| inner.submenu(name, tasks));
        if menu.room() < inner.lines_in_all() + REST {
            left = true;
            continue;
        }
        menu.submenu(name, inner);
    }
    if left {
        menu.action("More Projects…", json!({"tool": "tasks"}));
    }
    menu.separator();
    let hidden: Vec<(String, &'static str, Value)> = hidden.iter().map(|project| (format!("“{}”", text(project, "name")), "projects", project["id"].clone())).collect();
    if !hidden.is_empty() {
        menu.submenu("Hidden Projects", unhide(&hidden));
    }
    let tasks = open.iter().flat_map(|project| kit::array(&project["tasks"]).iter().map(move |task| (project, task)));
    let hidden: Vec<(String, &'static str, Value)> = tasks.filter(|(_, task)| marks(saved, "tasks", &task["id"]) == HIDDEN).map(|(project, task)| (format!("“{} / {}”", text(project, "name"), text(task, "name")), "tasks", task["id"].clone())).collect();
    if !hidden.is_empty() {
        menu.submenu("Hidden Tasks", unhide(&hidden));
    }
    menu.action("Manage Favorites…", json!({"tool": "favorites"}));
    menu.action("Menu Bar Settings…", json!({"tool": "layout"}));
    menu
}

pub struct Bar;

impl Bar {
    async fn moco(ctx: &ExtensionContext, preferences: &Value) -> Result<Moco, String> {
        Ok(Moco::new(text(preferences, "prefix"), &secrets::load(ctx, SECRET).await?))
    }
}

/// One line for the menu or a notification.
fn told(fault: Fault) -> String {
    format!("{}: {}", fault.title, fault.message)
}

impl Source for Bar {
    const KEY: &'static str = "moco_menu_bar";
    const NAME: &'static str = "MOCO";
    const EVERY: Duration = Duration::from_secs(30);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let moco = Self::moco(ctx, preferences).await?;
        let saved = kit::saved(ctx, STORE).await.map_err(told)?;
        let mut known = KNOWN.lock().await;
        let account = format!("{}\n{}", moco.prefix, moco.key);
        let asked = tokio::join!(moco.projects(), moco.activities(None));
        let trouble = match asked {
            (Ok(projects), Ok(activities)) => {
                *known = Some(Known { account: account.clone(), projects, activities });
                None
            }
            (Err(fault), _) | (_, Err(fault)) => Some(told(fault)),
        };
        // What was known before is still useful while MOCO cannot be reached.
        let Some(known) = known.as_ref().filter(|known| known.account == account) else {
            return Err(trouble.unwrap_or_default());
        };
        let today = api::today().to_string();
        let activities: Vec<Value> = known.activities.iter().filter(|a| running(a) || text(a, "date") == today).cloned().collect();
        let mut menu = build(&known.projects, &activities, &saved, Utc::now());
        if let Some(trouble) = trouble {
            menu.tooltip = format!("{} (not up to date)", menu.tooltip);
            menu.separator();
            menu.label(&format!("Not up to date. {trouble}"));
        }
        Ok(menu)
    }

    /// Nobody reads the answer to a click, so trouble is told by a notification.
    async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> Result<(), String> {
        let moco = Self::moco(ctx, preferences).await?;
        let result = click(ctx, &moco, data).await;
        if let Err(fault) = result {
            ctx.host("host.notifications.show", json!({"id": "moco", "title": fault.title, "body": fault.message})).await?;
        }
        Ok(())
    }

    async fn forget(ctx: &ExtensionContext) -> Result<(), String> {
        *KNOWN.lock().await = None;
        secrets::remove(ctx, SECRET).await
    }
}

async fn click(ctx: &ExtensionContext, moco: &Moco, data: &Value) -> Result<(), Fault> {
    if let Some(id) = data["timer"].as_u64() {
        return moco.timer(id, data["on"] == true).await;
    }
    if let (Some(task), Some(project)) = (data["start"].as_u64(), data["project"].as_u64()) {
        return moco.book(project, task, text(data, "name"), api::today(), None).await;
    }
    if data["unhide"].is_u64() {
        return super::mark(ctx, text(data, "what"), &data["unhide"], "").await.map(drop);
    }
    if data["open"].is_string() {
        ui::open_url(ctx, &format!("{}/activities", moco.site()?)).await?;
        return Ok(());
    }
    // The tools window opens on what was chosen here.
    offer(data.clone());
    let reply = ctx.host("host.window.launchCommand", json!({"commandName": "menu_bar_tools", "launchContext": {}})).await?;
    ui::checked(reply, "Tezbar could not open the window")?;
    Ok(())
}

/// The command was run: show the item with the current settings.
pub async fn show(ctx: &ExtensionContext, moco: &Moco) -> tezbar_extension_sdk::CoreResult {
    moco.site().map_err(told)?;
    secrets::save(ctx, SECRET, &moco.key).await?;
    tray::enable::<Bar>(ctx, json!({"prefix": moco.prefix})).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: u64, customer: u64, tasks: u64) -> Value {
        let tasks: Vec<Value> = (0..tasks).map(|n| json!({"id": id * 1000 + n, "name": format!("Задача {n}")})).collect();
        json!({"id": id, "name": format!("P{id}"), "customer": {"id": customer, "name": format!("C{customer}")}, "off": false, "tasks": tasks})
    }

    fn activity(id: u64, seconds: u64, started: &str) -> Value {
        json!({"id": id, "date": api::today().to_string(), "seconds": seconds, "started": started, "updated": format!("{id}"), "project": {"name": "P1"}, "task": {"name": format!("T{id}")}})
    }

    #[test]
    fn the_menu_follows_the_saved_marks() {
        let all = [project(1, 7, 2), project(2, 7, 1), project(3, 8, 1), project(4, 9, 1), with_off(project(5, 7, 1))];
        let saved = json!({"tasks": {"1000": "favorite", "1001": "hidden"}, "projects": {"2": "hidden"}, "layouts": {"8": "submenu", "9": "hidden"}});
        let now = Utc::now();
        let menu = build(&all, &[activity(2, 3600, &now.to_rfc3339()), activity(1, 1800, "")], &saved, now);
        assert_eq!((menu.title.as_str(), menu.tooltip.as_str()), ("▶ 1:30", "MOCO: 1:30 today, timer running"));
        let lines = menu.lines();
        for wanted in ["▶ P1 / T2 · 1:00", "Stop “T2”", "Today · 1:30 (2) > ▶ T2 · 1:00", "★ Задача 0 · P1", "C7", "P1 > Задача 0", "C8 > P3 > Задача 0", "Hidden Projects > Unhide “P2”", "Hidden Tasks > Unhide “P1 / Задача 1”"] {
            assert!(lines.iter().any(|line| line == wanted), "{wanted}: {lines:?}");
        }
        assert!(!lines.iter().any(|line| line.contains("P4") || line.contains("P5") || line == "P1 > Задача 1"));
        let menu = build(&all, &[activity(1, 1800, "")], &json!({"total": false}), now);
        assert!(menu.title.is_empty() && menu.lines().contains(&"Continue “T1”".to_owned()));
        assert_eq!(build(&[], &[], &json!({}), now).title, "0:00");
    }

    fn with_off(project: Value) -> Value {
        kit::with(project, json!({"off": true}))
    }

    #[test]
    fn many_projects_leave_room_for_the_rest() {
        let all: Vec<Value> = (1..60).map(|id| project(id, id, 4)).collect();
        let lines = build(&all, &[], &json!({}), Utc::now()).lines();
        assert!(lines.len() < 120 && lines.contains(&"More Projects…".to_owned()) && lines.contains(&"Menu Bar Settings…".to_owned()), "{}", lines.len());
    }
}
