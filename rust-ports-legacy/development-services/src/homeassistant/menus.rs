use crate::{host, http, launch, open, rows, text, ui};
use reqwest::Client;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::Duration,
};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::Mutex;
use url::Url;

use super::{entity_id, event_date, filter, instance_label, status, title, Home, FILE};

pub fn interval(command: &str) -> Option<Duration> {
    Some(Duration::from_secs(match command {
        "acmenu" | "notificationmenu" | "mediaplayermenu" | "lightsmenu" | "calendarmenu" => 60,
        "entitymenu01" | "entitymenu02" | "entitymenu03" => 300,
        "weathermenu" | "coversmenu" | "entitiesmenu" => 900,
        "batteriesmenu" => 1800,
        _ => return None,
    }))
}

#[derive(Default)]
pub struct Menus {
    root: OnceLock<ExtensionContext>,
    active: Mutex<HashMap<String, Menu>>,
}

struct Menu {
    prefs: Value,
    links: HashMap<String, Destination>,
    revision: u64,
    lease: u64,
}

enum Destination {
    Browser(Url),
    Entity(String),
}

impl Menus {
    pub fn initialize(&self, ctx: &ExtensionContext) {
        let _ = self.root.set(ctx.clone());
    }

    pub async fn activate(
        self: &Arc<Self>,
        ctx: &ExtensionContext,
        client: &Client,
        key: &str,
        prefs: &Value,
    ) -> Result<(), String> {
        let mut menus = self.active.lock().await;
        self.start(ctx, client, key, prefs, &mut menus).await
    }

    async fn start(
        self: &Arc<Self>,
        ctx: &ExtensionContext,
        client: &Client,
        key: &str,
        prefs: &Value,
        menus: &mut HashMap<String, Menu>,
    ) -> Result<(), String> {
        let period = interval(key).ok_or("Unknown Home Assistant menu.")?;
        let _ = Home::new(client, prefs)?;
        let root = self
            .root
            .get()
            .ok_or("Tezbar did not initialize tray support.")?
            .clone();
        let existing = menus.get(key);
        static NEXT_LEASE: AtomicU64 = AtomicU64::new(1);
        let lease = existing.map_or_else(
            || NEXT_LEASE.fetch_add(1, Ordering::Relaxed),
            |menu| menu.lease,
        );
        let mut menu = Menu {
            prefs: prefs.clone(),
            links: HashMap::new(),
            revision: existing.map_or(0, |menu| menu.revision),
            lease,
        };
        refresh(ctx, client, key, &mut menu).await?;
        if existing.is_some() {
            menus.insert(key.into(), menu);
            return Ok(());
        }
        if let Err(error) = host(
            ctx,
            "host.background.retain",
            json!({"key":key,"durable":false}),
        )
        .await
        {
            let _ = host(ctx, "host.tray.remove", json!({"resourceId":key})).await;
            return Err(error);
        }
        let key = key.to_owned();
        let task_key = key.clone();
        let client = client.clone();
        let menus_ref = Arc::downgrade(self);
        let background = root.clone();
        if let Err(error) = root.spawn(async move {
            loop {
                tokio::time::sleep(period).await;
                let Some(instance) = menus_ref.upgrade() else {
                    break;
                };
                let mut menus = instance.active.lock().await;
                let Some(menu) = menus.get_mut(&task_key) else {
                    break;
                };
                // A reactivation owns a fresh task, so only the matching lease may refresh.
                if menu.lease != lease {
                    break;
                }
                let _ = refresh(&background, &client, &task_key, menu).await;
            }
        }) {
            let _ = remove(ctx, &key).await;
            return Err(error);
        }
        menus.insert(key, menu);
        Ok(())
    }

    pub async fn toggle_ac(
        self: &Arc<Self>,
        ctx: &ExtensionContext,
        client: &Client,
        prefs: &Value,
    ) -> Result<bool, String> {
        let mut menus = self.active.lock().await;
        if menus.contains_key("acmenu") {
            remove(ctx, "acmenu").await?;
            menus.remove("acmenu");
            return Ok(false);
        }
        self.start(ctx, client, "acmenu", prefs, &mut menus).await?;
        Ok(true)
    }

    pub async fn event(
        &self,
        ctx: &ExtensionContext,
        client: &Client,
        params: &Value,
    ) -> Result<(), String> {
        let key = text(params, "resourceId");
        let mut menus = self.active.lock().await;
        let Some(menu) = menus.get_mut(key) else {
            return Ok(());
        };
        match text(params, "actionId") {
            "refresh" => refresh(ctx, client, key, menu).await?,
            "hide" => {
                remove(ctx, key).await?;
                menus.remove(key);
            }
            action => match menu.links.get(action) {
                Some(Destination::Browser(url)) => {
                    open(ctx, url).await?;
                }
                Some(Destination::Entity(id)) => {
                    launch(ctx, "attributes", json!({"entityId":id})).await?;
                }
                None => {}
            },
        }
        Ok(())
    }
}

async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    host(ctx, "host.tray.remove", json!({"resourceId":key})).await?;
    host(ctx, "host.background.release", json!({"key":key})).await?;
    Ok(())
}

async fn refresh(
    ctx: &ExtensionContext,
    client: &Client,
    key: &str,
    menu: &mut Menu,
) -> Result<(), String> {
    let home = Home::new(client, &menu.prefs)?;
    let mut items = Vec::new();
    let mut links = HashMap::new();
    let revision = menu.revision.wrapping_add(1);
    let labels = if key == "calendarmenu" {
        calendar_labels(&home, &menu.prefs).await
    } else {
        state_labels(ctx, &home, key, &menu.prefs).await
    };
    let header = match labels {
        Ok(labels) if labels.is_empty() => {
            items.push(
                json!({"id":"empty","title":"No matching Home Assistant items","enabled":false}),
            );
            title(key).to_owned()
        }
        Ok(labels) => {
            let count = labels.len();
            for (index, (label, target)) in labels.into_iter().take(30).enumerate() {
                let id = format!("row-{}-{revision}-{index}", menu.lease);
                items.push(json!({"id":id,"title":ui::clean(&label,100),"enabled":true}));
                links.insert(id, target);
            }
            if key == "notificationmenu" && menu.prefs["showcount"] == true {
                format!("{} ({count})", title(key))
            } else {
                title(key).to_owned()
            }
        }
        Err(_) => {
            items.push(json!({"id":"error","title":"Could not read Home Assistant. Check the connection.","enabled":false}));
            title(key).to_owned()
        }
    };
    items.extend([
        json!({"id":"dashboard","title":"Open Home Assistant"}),
        json!({"id":"refresh","title":"Refresh"}),
        json!({"id":"hide","title":"Hide Menu"}),
    ]);
    links.insert("dashboard".into(), Destination::Browser(home.base));
    host(
        ctx,
        "host.tray.set",
        json!({"resourceId":key,"title":header,"tooltip":header,
        "icon":"resources/home-assistant.png","items":items}),
    )
    .await?;
    menu.links = links;
    menu.revision = revision;
    Ok(())
}

async fn state_labels(
    ctx: &ExtensionContext,
    home: &Home<'_>,
    key: &str,
    prefs: &Value,
) -> Result<Vec<(String, Destination)>, String> {
    let states = home.states().await?;
    let settings = tezbar_extension_sdk::read_store(ctx, FILE).await?;
    let mut labels = Vec::new();
    for row in &states {
        if !filter(key, row, prefs, &settings) {
            continue;
        }
        let name = instance_label(row, &settings);
        let label = format!("{name} / {}", status(row));
        labels.push((
            label,
            Destination::Entity(text(row, "entity_id").to_owned()),
        ));
    }
    if key == "weathermenu" {
        for preference in ["temperatureEntity", "humidityEntity"] {
            let id = text(prefs, preference);
            if id.is_empty() {
                continue;
            }
            if let Some(row) = states.iter().find(|row| row["entity_id"] == id) {
                let label = format!("{} / {}", instance_label(row, &settings), status(row));
                labels.push((label, Destination::Entity(id.to_owned())));
            }
        }
    }
    labels.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(labels)
}

async fn calendar_labels(
    home: &Home<'_>,
    prefs: &Value,
) -> Result<Vec<(String, Destination)>, String> {
    let result = home.get(&["api", "calendars"]).await?;
    let Some(calendar) = rows(&result)?.iter().find(|row| {
        text(row, "entity_id").starts_with("calendar.") && entity_id(text(row, "entity_id"))
    }) else {
        return Ok(vec![]);
    };
    let result = home.calendar(text(calendar, "entity_id")).await?;
    let length = text(prefs, "maxRootTextLength")
        .parse::<usize>()
        .unwrap_or(85)
        .clamp(15, 100);
    let target = http::endpoint(&home.base, &["calendar"]);
    Ok(rows(&result)?
        .iter()
        .take(20)
        .map(|event| {
            (
                ui::clean(
                    &format!("{} / {}", event_date(event), text(event, "summary")),
                    length,
                ),
                Destination::Browser(target.clone()),
            )
        })
        .collect())
}
