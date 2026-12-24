//! The menu that shows running and recent deployments.
use super::api::{accounts, SITE};
use crate::{
    kit::text,
    tray::{Menu, Source},
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{encode_component as enc, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

/// A finished deployment stays in the menu for this long.
const RECENT: Duration = Duration::from_secs(180);

pub struct Deployments;

/// When each site was last seen deploying. `None` until the first look, which is not news.
#[derive(Default)]
struct Watch {
    seen: Option<HashMap<String, (Instant, bool)>>,
}

impl Watch {
    /// The sites whose deployment started since the last look.
    fn look(&mut self, sites: &[Value], now: Instant) -> Vec<String> {
        let first = self.seen.is_none();
        let seen = self.seen.get_or_insert_with(HashMap::new);
        let mut started = vec![];
        for site in sites {
            let (id, running) = (text(site, "id").to_owned(), site["status"] == "deploying");
            let before = seen.get(&id).is_some_and(|(_, running)| *running);
            if running {
                if !before && !first {
                    started.push(text(site, "name").to_owned());
                }
                seen.insert(id, (now, true));
            } else if let Some(entry) = seen.get_mut(&id) {
                entry.1 = false;
            }
        }
        seen.retain(|_, (at, running)| *running || now.saturating_duration_since(*at) < RECENT);
        started
    }

    fn recent(&self, site: &Value) -> bool {
        site["status"] != "deploying" && self.seen.as_ref().is_some_and(|seen| seen.contains_key(text(site, "id")))
    }
}

static WATCH: Mutex<Watch> = Mutex::const_new(Watch { seen: None });

fn menu(sites: &[Value], watch: &Watch) -> Menu {
    let running: Vec<&Value> = sites.iter().filter(|s| s["status"] == "deploying").collect();
    let recent: Vec<&Value> = sites.iter().filter(|s| watch.recent(s)).collect();
    let mut menu = Menu::named(&if running.is_empty() { "Laravel Forge: idle".into() } else { format!("Laravel Forge: {} deploying", running.len()) });
    if !running.is_empty() {
        menu.title = running.len().to_string();
    }
    for (title, rows) in [("Deploying Now", &running), ("Just Finished", &recent)] {
        if !rows.is_empty() {
            menu.label(title);
        }
        for site in rows.iter().take(30) {
            let state = if text(site, "status").is_empty() { "deployed" } else { text(site, "status") };
            let url = format!("{SITE}/servers/{}/sites/{}", enc(text(site, "server")), enc(text(site, "id")));
            menu.action(&format!("{} ({state})", text(site, "name")), json!({"open": url}));
        }
    }
    if running.is_empty() && recent.is_empty() {
        menu.label("Nothing Is Being Deployed");
    }
    menu.separator();
    menu.command("Manage Servers", "index");
    menu
}

impl Source for Deployments {
    const KEY: &'static str = "check-deploy-status";
    const NAME: &'static str = "Forge Deployments";
    const EVERY: Duration = Duration::from_secs(10);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let mut sites = vec![];
        for account in accounts(preferences).map_err(|f| f.message)? {
            sites.extend(account.all_sites().await.map_err(|f| f.message)?);
        }
        let mut watch = WATCH.lock().await;
        let started = watch.look(&sites, Instant::now());
        if let Some(first) = started.first() {
            let more = if started.len() > 1 { format!(" and {} more", started.len() - 1) } else { String::new() };
            let note = json!({"id": "deploying", "title": "Laravel Forge", "body": format!("Deploying {}{more}", ui::clean_line(first, 200))});
            // The menu shows it as well, so a refused notification is no failure.
            let _ = ctx.host("host.notifications.show", note).await;
        }
        Ok(Some(menu(&sites, &watch)))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, text(data, "open")).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_deployments_are_news() {
        let site = |status: &str| [json!({"id": "1", "name": "сайт", "status": status, "server": "9"})];
        let (mut watch, start) = (Watch::default(), Instant::now());
        assert!(watch.look(&site("deploying"), start).is_empty());
        assert!(watch.look(&site("deploying"), start).is_empty());
        assert!(watch.look(&site(""), start).is_empty());
        assert!(watch.recent(&site("")[0]));
        assert_eq!(watch.look(&site("deploying"), start), ["сайт"]);
        watch.look(&site(""), start + RECENT);
        assert!(!watch.recent(&site("")[0]));
    }

    #[test]
    fn the_title_counts_running_deployments() {
        let sites = [json!({"id": "1", "name": "a", "status": "deploying"}), json!({"id": "2", "name": "b", "status": ""})];
        assert_eq!(menu(&sites, &Watch::default()).title, "1");
        assert_eq!(menu(&[], &Watch::default()).title, "");
    }
}
