//! The costs in the menu bar or tray. It keeps its own encrypted copy of the settings, because
//! those only arrive with a command, and it has to work after a restart of Tezbar.
use super::{
    data::{self, amount, dollars, full, share, short, Plan, Usage},
    BILLING, OVERVIEW, SITE, USAGE,
};
use crate::{kit, secrets, task::Fault};
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const MENU: &str = "cursor-costs-menu";
const SAVED: &str = "tray";
/// Tezbar takes 128 menu items at most, with those inside submenus.
const MODELS_WITH_MENU: usize = 8;
const MODELS_SHOWN: usize = 20;

struct Tray {
    on: AtomicBool,
    restore: AtomicBool,
    /// The time between two updates.
    minutes: AtomicU64,
    wake: Notify,
    busy: Mutex<()>,
}

static TRAY: Tray = Tray {
    on: AtomicBool::new(false),
    restore: AtomicBool::new(false),
    minutes: AtomicU64::new(1),
    wake: Notify::const_new(),
    busy: Mutex::const_new(()),
};

/// Started once with the extension. Sleeps until the tray item is switched on.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let own = ctx.clone();
    ctx.spawn(async move {
        loop {
            let due = if TRAY.on.load(Ordering::SeqCst) {
                let pause = Duration::from_secs(60 * TRAY.minutes.load(Ordering::SeqCst));
                tokio::select! {
                    _ = TRAY.wake.notified() => false,
                    _ = tokio::time::sleep(pause) => true,
                }
            } else {
                TRAY.wake.notified().await;
                false
            };
            let restored = TRAY.restore.swap(false, Ordering::SeqCst);
            if restored && retain(&own).await.is_err() {
                TRAY.restore.store(true, Ordering::SeqCst);
            }
            if due || restored {
                // A failed update is tried again at the next turn; the menu keeps its last state.
                let _ = update(&own).await;
            }
        }
    })
}

async fn retain(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": MENU, "durable": true, "data": {}})).await?;
    match reply["retained"] == true && reply["key"] == MENU {
        true => Ok(()),
        false => Err("Tezbar could not keep the tray item running".into()),
    }
}

/// Loads the costs and draws the menu.
async fn update(ctx: &ExtensionContext) -> Result<(), String> {
    let _busy = TRAY.busy.lock().await;
    if !TRAY.on.load(Ordering::SeqCst) {
        return Ok(());
    }
    let saved = secrets::load(ctx, SAVED).await?;
    let settings = &saved["preferences"];
    TRAY.minutes.store(data::minutes(settings), Ordering::SeqCst);
    let loaded = match data::token(ui::text(&saved, "token")) {
        Ok(token) => data::fetch(&token, settings["dateRangeSource"] != "month").await,
        Err(reason) => Err(Fault::key(reason)),
    };
    let menu = match loaded {
        Ok(data) => menu(&Usage::read(&data), settings),
        Err(fault) => broken(&fault),
    };
    let reply = ctx.host("host.tray.set", menu).await?;
    ui::checked(reply, "Tezbar did not show the tray item").map(|_| ())
}

async fn remove(ctx: &ExtensionContext) -> Result<(), String> {
    let _busy = TRAY.busy.lock().await;
    TRAY.on.store(false, Ordering::SeqCst);
    TRAY.restore.store(false, Ordering::SeqCst);
    ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?;
    ctx.host("host.background.release", json!({"key": MENU})).await?;
    secrets::remove(ctx, SAVED).await
}

pub async fn show(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let mut settings = payload["preferences"].clone();
    let token = data::token(ui::text(&settings, "workosSessionToken"))?;
    if let Some(all) = settings.as_object_mut() {
        all.remove("workosSessionToken");
    }
    secrets::update(ctx, SAVED, move |saved| {
        *saved = json!({"token": token, "preferences": settings});
        Ok(())
    })
    .await?;
    let was_on = TRAY.on.swap(true, Ordering::SeqCst);
    let shown = async {
        update(ctx).await?;
        retain(ctx).await
    };
    if let Err(reason) = shown.await {
        if !was_on {
            let _ = remove(ctx).await;
        }
        return Err(reason);
    }
    // The background task may still wait for the time an older setting gave.
    TRAY.wake.notify_one();
    Ok(sdk::unchanged())
}

pub fn background_activate(params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background task".into());
    }
    TRAY.on.store(true, Ordering::SeqCst);
    TRAY.restore.store(true, Ordering::SeqCst);
    TRAY.wake.notify_one();
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown tray item".into());
    }
    let id = params["actionId"].as_str().unwrap_or_default();
    let address = match id.split('-').next().unwrap_or_default() {
        "refresh" => {
            update(ctx).await?;
            return Ok(sdk::unchanged());
        }
        "remove" => {
            remove(ctx).await?;
            return Ok(sdk::unchanged());
        }
        "settings" => return kit::settings(ctx).await,
        "billing" => BILLING,
        "usage" => USAGE,
        "overview" => OVERVIEW,
        "site" => SITE,
        _ => return Ok(sdk::unchanged()),
    };
    ui::open_url(ctx, address).await
}

/// Menu items with ids that never repeat. The id says what a click does; "line" does nothing.
#[derive(Default)]
struct Items {
    all: Vec<Value>,
    count: usize,
}

impl Items {
    fn item(&mut self, does: &str, title: &str) -> Value {
        self.count += 1;
        json!({"id": format!("{does}-{}", self.count), "title": ui::clean_line(title, 200), "enabled": does != "line"})
    }

    fn add(&mut self, does: &str, title: &str) {
        let item = self.item(does, title);
        self.all.push(item);
    }

    fn head(&mut self, title: &str) {
        let mut item = self.item("head", title);
        item["kind"] = json!("section");
        self.all.push(item);
    }

    fn submenu(&mut self, title: &str, lines: Vec<String>) {
        let inside: Vec<Value> = lines.iter().map(|line| self.item("line", line)).collect();
        let mut item = self.item("menu", title);
        item["kind"] = json!("submenu");
        item["items"] = json!(inside);
        self.all.push(item);
    }

    fn line(&mut self) {
        let mut item = self.item("rule", "-");
        item["kind"] = json!("separator");
        self.all.push(item);
    }

    fn end(mut self) -> Vec<Value> {
        self.add("remove", "Remove from Tray");
        self.all
    }
}

fn tray(title: &str, tooltip: &str, icon: &str, items: Vec<Value>) -> Value {
    json!({"resourceId": MENU, "title": title, "tooltip": ui::bounded(tooltip, 120), "icon": format!("resources/{icon}.png"), "items": items})
}

fn broken(fault: &Fault) -> Value {
    let mut items = Items::default();
    let headline = if fault.key { "The Cursor session token does not work" } else { "Cursor costs could not be loaded" };
    items.add("line", headline);
    items.add("line", &fault.text);
    items.line();
    items.add("refresh", "Try Again");
    items.add("site", "Get a New Token on cursor.com");
    items.add("settings", "Update Token in Settings");
    tray("⚠", &format!("{headline}. {}", fault.text), "icon", items.end())
}

/// The amount in the title, which has settings of its own.
fn title_amount(cents: f64, settings: &Value) -> String {
    let sign = settings["showDollarSign"] != false;
    if cents == 0.0 {
        return if sign { "$0".into() } else { "0".into() };
    }
    let decimals = match ui::text(settings, "displayFormat") {
        "0" => 0,
        "1" => 1,
        _ => 2,
    };
    amount(cents, decimals, sign)
}

fn title(usage: &Usage, plan: Option<&Plan>, settings: &Value) -> String {
    let Some(plan) = plan else { return title_amount(usage.cents, settings) };
    let cost = || title_amount(plan.used + plan.bonus, settings);
    match ui::text(settings, "menuBarDisplay") {
        "cost" => cost(),
        "usage" => plan.fraction(),
        "both" => format!("{} • {}", cost(), plan.percent()),
        _ => plan.percent(),
    }
}

fn joined((title, text): (&str, String)) -> String {
    format!("{title}: {text}")
}

fn menu(usage: &Usage, settings: &Value) -> Value {
    let plan = usage.summary.as_ref().and_then(|s| s.usage.as_ref());
    let on = |name: &str| settings[name] != false;
    let tokens: fn(f64) -> String = if settings["tokenFormat"] == "full" { full } else { short };
    let mut items = Items::default();
    // Windows shows no title beside the icon, so the first line repeats it.
    let mut headline = format!("Cursor: {}", dollars(usage.cents));
    if let Some(plan) = plan {
        headline += &format!(" • {} used", plan.percent());
    }
    items.add("line", &headline);
    if on("showSubscriptionSection") {
        subscription(&mut items, usage);
    }
    if usage.models.is_empty() {
        items.add("line", if usage.month { "No costs this month" } else { "No costs in this period" });
    } else {
        if on("showCostSection") {
            items.head(if usage.month { "Cost, This Month" } else { "Cost" });
            let mut lines = vec![];
            if let Some(plan) = plan.filter(|p| p.bonus > 0.0) {
                lines.push(format!("Bonus: {}", dollars(plan.bonus)));
            }
            if usage.free() > 0.0 {
                lines.push(format!("Free: {}", dollars(usage.free())));
            }
            lines.extend(usage.tokens.facts(tokens).into_iter().map(joined));
            items.submenu(&format!("Total: {}", dollars(usage.cents)), lines);
        }
        if on("showModelsSection") {
            models(&mut items, usage, settings, tokens);
        }
        if settings["showTokensSection"] == true {
            items.head("Tokens");
            for fact in usage.tokens.facts(tokens) {
                items.add("billing", &joined(fact));
            }
        }
    }
    items.line();
    items.all.push(json!({"id": "list", "title": "Show All Costs", "commandName": "cursor-costs-list"}));
    if settings["showRefreshButton"] == true {
        items.add("refresh", "Refresh");
    }
    items.add("usage", "Open Dashboard");
    if settings["showSettingsButton"] == true {
        items.add("settings", "Settings");
    }
    let percents = plan.map(Plan::percents).unwrap_or_default();
    let tooltip = std::iter::once(headline).chain(percents.into_iter().map(joined)).collect::<Vec<_>>().join(" • ");
    let icon = match plan.filter(|_| settings["menuBarIcon"] == "progress").map(Plan::part) {
        None => "icon",
        Some(part) if part >= 95.0 => "progress-100",
        Some(part) if part >= 75.0 => "progress-75",
        Some(part) if part >= 50.0 => "progress-50",
        Some(part) if part >= 5.0 => "progress-25",
        Some(_) => "progress-0",
    };
    tray(&title(usage, plan, settings), &tooltip, icon, items.end())
}

fn subscription(items: &mut Items, usage: &Usage) {
    let Some(summary) = &usage.summary else { return };
    items.head("Subscription");
    items.add("billing", &format!("Period: {}", summary.period()));
    items.add("overview", &format!("Plan: {}", summary.plan));
    let Some(plan) = &summary.usage else { return };
    items.add("usage", &format!("Usage: {} ({}) • {} left", plan.fraction(), plan.percent(), dollars(plan.remaining)));
    for fact in plan.percents() {
        items.add("usage", &joined(fact));
    }
    if plan.bonus > 0.0 {
        items.add("usage", &format!("Bonus: {}", dollars(plan.bonus)));
    }
}

fn models(items: &mut Items, usage: &Usage, settings: &Value, tokens: fn(f64) -> String) {
    let info = ui::text(settings, "modelInfoDisplay");
    items.head(&format!("Models ({})", usage.models.len()));
    for (i, model) in usage.models.iter().take(MODELS_SHOWN).enumerate() {
        let part = format!("{:.1}%", share(model.cents, usage.cents));
        let mut name = vec![ui::clean_line(&model.name, 60)];
        if settings["showModelPercent"] != false {
            name.push(part.clone());
        }
        if !matches!(info, "cost" | "none") {
            name.push(tokens(model.tokens.sum()));
        }
        if !matches!(info, "tokens" | "none") {
            name.push(dollars(model.cents));
        }
        let name = name.join(" • ");
        if i < MODELS_WITH_MENU {
            let mut lines = vec![format!("Cost: {}", dollars(model.cents)), format!("Share: {part}")];
            lines.extend(model.tokens.facts(tokens).into_iter().map(joined));
            items.submenu(&name, lines);
        } else {
            items.add("usage", &name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(models: usize) -> Usage {
        let models: Vec<Value> = (0..models).map(|i| json!({"modelIntent": format!("model-{i}"), "totalCents": 1000 - i, "inputTokens": "2000"})).collect();
        Usage::read(&json!({
            "usage": {"aggregations": models, "totalCostCents": 5000, "totalInputTokens": "2000"},
            "summary": {"membershipType": "pro", "billingCycleStart": "2025-11-21T12:00:00Z", "billingCycleEnd": "2025-12-21T12:00:00Z",
                "individualUsage": {"plan": {"enabled": true, "used": 1107, "limit": 2000, "remaining": 893, "breakdown": {"included": 2000, "bonus": 100, "total": 2100},
                    "autoPercentUsed": 1, "apiPercentUsed": 2, "totalPercentUsed": 3}}},
        }))
    }

    fn all(items: &Value) -> Vec<Value> {
        kit::list(items).iter().flat_map(|item| std::iter::once(item.clone()).chain(all(&item["items"]))).collect()
    }

    #[test]
    fn the_fullest_menu_fits() {
        let settings = json!({"showTokensSection": true, "showRefreshButton": true, "showSettingsButton": true});
        let items = all(&menu(&usage(300), &settings)["items"]);
        let mut ids: Vec<&str> = items.iter().map(|item| ui::text(item, "id")).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), items.len());
        assert!(items.len() <= 128, "{}", items.len());
        assert!(items.iter().all(|item| !ui::text(item, "title").is_empty()));
    }

    #[test]
    fn the_title_follows_the_settings() {
        let usage = usage(1);
        let of = |settings: Value| menu(&usage, &settings)["title"].as_str().unwrap().to_owned();
        assert_eq!(of(json!({})), "60%");
        assert_eq!(of(json!({"menuBarDisplay": "cost"})), "$12.07");
        assert_eq!(of(json!({"menuBarDisplay": "usage"})), "$12.07 / $20.00");
        assert_eq!(of(json!({"menuBarDisplay": "both", "displayFormat": "0", "showDollarSign": false})), "12 • 60%");
        let none = Usage::read(&json!({"usage": {}}));
        assert_eq!(menu(&none, &json!({}))["title"], "$0");
        assert_eq!(menu(&usage, &json!({"menuBarIcon": "progress"}))["icon"], "resources/progress-50.png");
    }

    #[test]
    fn sections_can_be_hidden() {
        let hidden = json!({"showSubscriptionSection": false, "showCostSection": false, "showModelsSection": false});
        let titles = |settings: &Value| all(&menu(&usage(2), settings)["items"]).iter().map(|i| ui::text(i, "title").to_owned()).collect::<Vec<_>>();
        assert_eq!(titles(&hidden), ["Cursor: $50.00 • 60% used", "-", "Show All Costs", "Open Dashboard", "Remove from Tray"]);
        assert!(titles(&json!({})).contains(&"model-0 • 20.0% • 2.0k • $10.00".to_owned()));
        assert!(titles(&json!({"modelInfoDisplay": "none", "showModelPercent": false})).contains(&"model-1".to_owned()));
    }
}
