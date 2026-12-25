//! Lights, scenarios and snapshots in the menu bar (notification area on Windows).
use super::{cloud::Cloud, lights::{self, Order}, scenes, STORE};
use crate::{kit::{array, change, text}, secrets, tray::{self, Menu, Source}};
use serde_json::{json, Value};
use std::{sync::Mutex, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const KEY: &str = "cloud";

pub struct Lights;

/// The lights of the last drawing. A click acts on them.
static SHOWN: Mutex<Vec<Value>> = Mutex::new(vec![]);

async fn cloud(ctx: &ExtensionContext) -> Result<Option<Cloud>, String> {
    Ok(Cloud::new(text(&secrets::load(ctx, KEY).await?, "key")))
}

/// The user ran the command. The app gives no settings to background work, so they are kept: the
/// key where only this user can read it.
pub async fn show(ctx: &ExtensionContext, key: &str, order: &[&str], wait: Duration) -> CoreResult {
    if key.is_empty() {
        secrets::remove(ctx, KEY).await?;
    } else {
        let key = key.to_owned();
        secrets::update(ctx, KEY, move |saved| {
            *saved = json!({"key": key});
            Ok(())
        })
        .await?;
    }
    tray::enable::<Lights>(ctx, &json!({"order": order, "wait": wait.as_millis() as u64})).await
}

impl Source for Lights {
    const KEY: &'static str = "govee-menu-bar";
    const NAME: &'static str = "Govee";
    /// The cloud counts every question, so it is not asked often. After a click it is asked at once.
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let saved = sdk::read_store(ctx, STORE).await?;
        let wait = Duration::from_millis(preferences["wait"].as_u64().unwrap_or(5000));
        let (found, trouble) = lights::discover(cloud(ctx).await?.as_ref(), wait).await;
        let mut found = Value::Array(found);
        lights::show(&mut found);
        let screen = json!({"saved": saved, "lights": found});
        let mut menu = Menu::named("Govee");
        menu.command("Open Control Govee Lights", "control-govee-lights");
        if let Some(trouble) = trouble {
            menu.separator();
            menu.label(&format!("{}: {}", trouble.title, trouble.message));
        }
        for section in array(&preferences["order"]).iter().filter_map(Value::as_str).filter(|section| *section != "music") {
            let rows: Vec<Value> = super::rows(&screen, section).into_iter().filter(|row| !super::is_hidden(&screen, row)).collect();
            if rows.is_empty() {
                continue;
            }
            menu.separator();
            menu.label(super::heading(section, false));
            for row in rows {
                let light = &screen["lights"][row["at"].as_u64().unwrap_or_default() as usize];
                let (name, data) = (text(&row, "name"), json!({"section": section, "id": row["id"], "light": light["id"], "value": row["value"]}));
                let state = match section {
                    "devices" if light["on"] != true => "Off".to_owned(),
                    "devices" if light["levels"] == true => format!("On · {}%", light["brightness"]),
                    "devices" => "On".to_owned(),
                    "scenarios" => super::summary(&screen, &row),
                    _ => text(&row, "light").to_owned(),
                };
                menu.action(&if state.is_empty() { name.to_owned() } else { format!("{name} — {state}") }, data);
            }
        }
        *SHOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = array(&screen["lights"]).to_vec();
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        let shown = SHOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let cloud = cloud(ctx).await?;
        if data["section"] == "scenarios" {
            let saved = sdk::read_store(ctx, STORE).await?;
            let scenario = array(&saved["scenarios"]).iter().find(|scenario| scenario["id"] == data["id"]).ok_or("This scenario no longer exists")?;
            return Ok(scenes::run(ctx, cloud.as_ref(), scenario, &shown).await?);
        }
        let light = shown.iter().find(|light| light["id"] == data["light"]).ok_or("This light cannot be reached at the moment")?;
        if data["section"] == "devices" {
            lights::toggle(ctx, cloud.as_ref(), light).await?;
        } else {
            lights::send(ctx, cloud.as_ref(), light, Order::Snapshot(data["value"].clone())).await?;
        }
        Ok(())
    }

    /// Without the item the key is not needed any more.
    async fn removed(ctx: &ExtensionContext) -> Result<(), String> {
        secrets::remove(ctx, KEY).await
    }
}

/// Changes what the user has set up, and lets the menu show it.
pub async fn save(ctx: &ExtensionContext, work: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), String> {
    change(ctx, STORE, move |saved| {
        // Entries are written into these two, so a damaged file must not leave something else there.
        for part in ["names", "tags"] {
            if !saved[part].is_object() {
                saved[part] = json!({});
            }
        }
        work(saved);
        Ok(())
    })
    .await?;
    tray::wake();
    Ok(())
}
