//! The sessions of this week in the menu bar.
use crate::{
    jules_api::Jules,
    jules_data::{self as data, GROUPS, WAITING},
    kit::{self, text},
    tray::{Menu, Source},
};
use chrono::Local;
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const DASHBOARD: &str = "https://jules.google.com/sessions";
/// Ids of sessions whose end was already counted in the title.
const STORE: &str = "seen";
/// Sessions whose plan is looked up for the number of its steps.
const PLANS: usize = 5;

pub struct Overview;

/// What the menu needs of the settings.
pub fn wanted(preferences: &Value) -> Value {
    json!({"julesApiKey": preferences["julesApiKey"]})
}

/// Words for the title and for the tooltip. The number tells about the most urgent kind only.
fn headline(sessions: &[Value], seen: &Value) -> (String, String) {
    let count = |states: &[&str]| sessions.iter().filter(|session| states.contains(&text(session, "state"))).count();
    let known = |state: &str, id: &str| seen[state].is_null() || kit::array(&seen[state]).iter().any(|known| known == id);
    let new = |state: &str| sessions.iter().filter(|session| text(session, "state") == state && !known(state, text(session, "id"))).count();
    let kinds = [
        (count(&[WAITING, "AWAITING_USER_FEEDBACK"]), "❗", "waiting for you"),
        (count(&["IN_PROGRESS", "PLANNING", "QUEUED"]), "▶", "running"),
        (new("FAILED"), "✕", "newly failed"),
        (new("COMPLETED"), "✓", "newly completed"),
    ];
    match kinds.iter().find(|(number, ..)| *number > 0) {
        Some((number, sign, words)) => (format!("{sign} {number}"), format!("Jules: {number} {words}")),
        None => (String::new(), "Jules".into()),
    }
}

fn menu(sessions: &[Value], steps: &HashMap<String, usize>, seen: &Value) -> Menu {
    let now = Local::now();
    let mut menu = Menu::default();
    (menu.title, menu.tooltip) = headline(sessions, seen);
    let mut empty = true;
    for (index, name) in GROUPS.iter().enumerate().take(3) {
        let group: Vec<&Value> = sessions.iter().filter(|session| data::group(session, now) == index).collect();
        if group.is_empty() {
            continue;
        }
        empty = false;
        menu.label(name);
        for session in group {
            entry(&mut menu, session, steps);
        }
        menu.separator();
    }
    if empty {
        menu.label("No recent sessions");
        menu.separator();
    }
    // The fixed entries have to stay when there are too many sessions.
    menu.limit(100);
    menu.command("View All Sessions", "list-sessions");
    menu.action("Open Dashboard", json!({"open": DASHBOARD}));
    menu
}

fn entry(menu: &mut Menu, session: &Value, steps: &HashMap<String, usize>) {
    let title = data::headline(session, 50);
    let approve = json!({"approve": session["name"], "title": title});
    let waits = text(session, "state") == WAITING;
    let mut inner = Menu::default();
    inner.label(&format!("Status: {}", data::state(session).0));
    if waits {
        inner.action("Approve Plan", approve.clone());
    }
    inner.action("Open Session", json!({"open": session["url"]}));
    if let Some(url) = session["pull"].as_str() {
        let name = data::pull_request(url).map_or_else(|| url.to_owned(), |(repository, number)| format!("PR {number}  {repository}"));
        inner.action(&name, json!({"open": url}));
    }
    let plan = steps.get(text(session, "name")).map(|steps| format!(" ({steps} steps)")).unwrap_or_default();
    menu.submenu(&format!("{title}{plan}"), inner);
    if waits {
        menu.action(&format!("   Approve Plan for “{title}”"), approve);
    }
}

/// Asks, then approves. Shared by the menu and the windows.
pub async fn approve(ctx: &ExtensionContext, jules: &Jules, session: &str, title: &str) -> Result<bool, kit::Fault> {
    if !kit::confirm(ctx, &format!("Approve the plan of “{title}”?"), "Jules then starts to work on the repository.", "Approve Plan").await? {
        return Ok(false);
    }
    jules.approve(session).await?;
    Ok(true)
}

impl Source for Overview {
    const KEY: &'static str = "jules-overview";
    const NAME: &'static str = "Jules";
    const EVERY: Duration = Duration::from_secs(300);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let jules = Jules::open(preferences)?;
        let (sessions, _) = jules.sessions("").await?;
        let now = Local::now();
        let planned = sessions.iter().filter(|session| ["PLANNING", WAITING].contains(&text(session, "state")) && data::group(session, now) < 3);
        let names: Vec<String> = planned.take(PLANS).map(|session| text(session, "name").to_owned()).collect();
        let count = |name: String| {
            let jules = jules.clone();
            async move {
                // The number is an extra: without it the menu is still right.
                let (activities, _) = jules.activities(&name, false).await.ok()?;
                let steps = data::latest(&activities, |activity| data::plan(activity).is_some()).and_then(data::plan).map_or(0, |plan| data::steps(plan).len());
                (steps > 0).then_some((name, steps))
            }
        };
        let steps = kit::fan_out(names, 3, count).await.into_iter().flatten().collect();
        let seen = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let ended = |state: &str| sessions.iter().filter(|session| text(session, "state") == state).map(|session| session["id"].clone()).collect::<Vec<_>>();
        let now_seen = json!({"COMPLETED": ended("COMPLETED"), "FAILED": ended("FAILED")});
        if now_seen != seen {
            // Without the note the sessions are counted once more.
            let _ = sdk::update_store(ctx, STORE, move |store| {
                *store = now_seen;
                Ok(())
            })
            .await;
        }
        Ok(menu(&sessions, &steps, &seen))
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> Result<String, String> {
        if let Some(url) = data["open"].as_str() {
            return ui::open_url(ctx, url).await.map(|_| String::new());
        }
        let approved = approve(ctx, &Jules::open(preferences)?, text(data, "approve"), text(data, "title")).await?;
        Ok(if approved { "Plan approved".into() } else { String::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, state: &str) -> Value {
        json!({"id": id, "name": format!("sessions/{id}"), "state": state, "created": Local::now().to_rfc3339(), "url": "https://jules.google.com/session/1", "pull": null})
    }

    #[test]
    fn the_title_counts_the_most_urgent_kind() {
        let title = |sessions: &[Value], seen: Value| headline(sessions, &seen).0;
        let done = session("1", "COMPLETED");
        assert_eq!(title(&[session("1", WAITING), session("2", "IN_PROGRESS")], json!({})), "❗ 1");
        assert_eq!(title(&[session("1", "QUEUED"), session("2", "IN_PROGRESS"), done.clone()], json!({})), "▶ 2");
        // The first time nothing is new.
        assert_eq!(title(&[done.clone()], json!({})), "");
        assert_eq!(title(&[done.clone(), session("2", "FAILED")], json!({"COMPLETED": [], "FAILED": []})), "✕ 1");
        assert_eq!(title(&[done.clone()], json!({"COMPLETED": ["7"]})), "✓ 1");
        assert_eq!(title(&[done], json!({"COMPLETED": ["1"]})), "");
        assert_eq!(headline(&[], &json!([])).1, "Jules");
    }
}
