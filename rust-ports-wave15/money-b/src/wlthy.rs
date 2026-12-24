//! wlthy: net worth, allocation, assets and debts from a wlthy account, read-only. The net worth
//! can also stay in the menu bar on macOS or in the system tray on Windows.
use crate::{
    kit::{self, ACT, RUN},
    secrets,
};
use serde_json::{json, Value};
use std::time::{Duration, SystemTime};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use tokio::sync::Mutex;

/// Command name, tray resource, background lease and name of the saved settings.
const MENU: &str = "net-worth-menu-bar";
const DIMENSIONS: [(&str, &str); 4] =
    [("class", "Asset class"), ("currency", "Currency"), ("geography", "Geography"), ("sector", "Sector")];
const PAGE: usize = 200;
const MOST_ASSETS: usize = 2000;
const TESTING: bool = cfg!(feature = "fixture-network");
/// Looking often and comparing clocks also catches wake from sleep.
const CHECK_EVERY: Duration = if TESTING { Duration::from_millis(50) } else { Duration::from_secs(30) };
const REFRESH_AFTER: Duration = if TESTING { Duration::from_millis(200) } else { Duration::from_secs(3600) };
const RETRY_AFTER: Duration = if TESTING { Duration::from_millis(100) } else { Duration::from_secs(300) };

#[derive(Clone)]
struct Api {
    base: String,
    key: String,
}

impl Api {
    fn new(settings: &Value) -> Result<Self, String> {
        let (key, raw) = (ui::text(settings, "apiKey").trim(), ui::text(settings, "instanceUrl").trim());
        if key.is_empty() {
            return Err("Add your wlthy API key in the extension settings".into());
        }
        let raw = if raw.is_empty() { "https://wlthy.io" } else { raw };
        let link = web::safe_link(raw).ok_or("The wlthy URL in the extension settings is not a web address")?;
        let url = url::Url::parse(&link).map_err(|_| "The wlthy URL in the extension settings is not a web address")?;
        let own_computer = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if url.scheme() != "https" && !own_computer {
            return Err("The wlthy URL must start with https://, or your key would travel in the open".into());
        }
        let base = link.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/').to_owned();
        Ok(Self { base, key: key.into() })
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        let request = web::Request::get(format!("{}/api/v1/rest{path}", self.base)).bearer(&self.key);
        // The address was checked: plain http is only possible inside this computer.
        let reply = request.allow_http().send().await?;
        match reply.status {
            401 => Err("wlthy rejected the key. Create a new read-only key in wlthy under Settings, API & MCP.".into()),
            _ => reply.success()?.json(),
        }
    }

    async fn dashboard(&self) -> Result<Value, String> {
        let data = self.get("/dashboard").await?;
        if kit::number(&data["net_worth_usd"]).is_none() {
            return Err("wlthy has changed its answer format".into());
        }
        Ok(data)
    }

    async fn assets(&self) -> Result<Value, String> {
        let (mut all, mut total): (Vec<Value>, usize) = (vec![], 0);
        while all.len() < MOST_ASSETS {
            let page = self.get(&format!("/assets?limit={PAGE}&offset={}", all.len())).await?;
            let fresh = rows(&page, "assets")?;
            total = page["total"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
            all.extend_from_slice(fresh);
            if fresh.is_empty() || all.len() >= total {
                break;
            }
        }
        all.truncate(MOST_ASSETS);
        Ok(json!({"total": total.max(all.len()), "assets": all}))
    }
}

fn rows<'a>(data: &'a Value, key: &str) -> Result<&'a [Value], String> {
    data[key].as_array().map(Vec::as_slice).ok_or_else(|| "wlthy has changed its answer format".into())
}

/// `$1.74M`, `$12.5K`, `$412`.
fn short(value: &Value) -> String {
    let Some(usd) = kit::number(value) else { return "n/a".into() };
    let (sign, n) = (if usd <= -0.5 { "-" } else { "" }, usd.abs());
    // The limits are where the smaller unit would round up to a full larger one.
    if n >= 999_950.0 {
        format!("{sign}${:.2}M", n / 1e6)
    } else if n >= 999.5 {
        format!("{sign}${:.1}K", n / 1e3)
    } else {
        format!("{sign}${n:.0}")
    }
}

/// `$1,740,000`.
fn full(value: &Value) -> String {
    let Some(usd) = kit::number(value) else { return "n/a".into() };
    let sign = if usd <= -0.5 { "-" } else { "" };
    format!("{sign}${}", kit::group(&format!("{:.0}", usd.abs()), ','))
}

fn percent(value: &Value, digits: usize) -> String {
    kit::number(value).map_or_else(|| "n/a".into(), |n| format!("{n:.digits$}%"))
}

/// `▲ $1.2K (0.35%)`.
fn change(data: &Value, period: &str) -> String {
    let (usd, pct) = (&data[format!("delta_{period}_usd")], &data[format!("delta_{period}_pct")]);
    let arrow = match kit::number(usd) {
        None => return "Not available".into(),
        Some(n) if n > 0.0 => "▲",
        Some(n) if n < 0.0 => "▼",
        Some(_) => "◆",
    };
    format!("{arrow} {} ({})", short(usd), percent(pct, 2))
}

fn bar(pct: &Value) -> String {
    let filled = (kit::number(pct).unwrap_or(0.0) / 10.0).round().clamp(0.0, 10.0) as usize;
    format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled))
}

fn flag(code: &str) -> String {
    let letters: Vec<char> = code
        .chars()
        .filter(char::is_ascii_alphabetic)
        .filter_map(|c| char::from_u32(0x1F1E6 + u32::from(c.to_ascii_uppercase()) - u32::from('A')))
        .collect();
    if code.len() == 2 && letters.len() == 2 { letters.into_iter().collect() } else { "🌍".into() }
}

fn count(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}

fn counts(data: &Value) -> String {
    let some = |n: u64, one: &str, more: &str| format!("{n} {}", if n == 1 { one } else { more });
    let (assets, debts) = (count(&data["asset_count"]), count(&data["debt_count"]));
    format!("{} · {}", some(assets, "asset", "assets"), some(debts, "debt", "debts"))
}

fn sorted(rows: &[Value], key: &str) -> Vec<Value> {
    let mut rows = rows.to_vec();
    let value = |row: &Value| kit::number(&row[key]).unwrap_or(f64::NEG_INFINITY);
    rows.sort_by(|a, b| value(b).total_cmp(&value(a)));
    rows
}

/// A row with texts on the right side.
fn item(id: &str, title: &str, subtitle: &str, right: &[String], actions: Vec<String>) -> Value {
    let mut item = ui::list_item(id, title, subtitle, None, actions);
    item["props"]["accessories"] =
        right.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    item
}

fn name(row: &Value, key: &str, fallback: &str) -> String {
    let text = ui::clean_line(ui::text(row, key), 300);
    if text.is_empty() { fallback.into() } else { text }
}

fn net_worth(state: &mut Value, base: &str, data: &Value) -> Value {
    let mut view = View::default();
    let actions = [
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open Dashboard", "open", format!("{base}/networth")),
        view.action("Open Allocation", "open", format!("{base}/reports")),
        view.action("Copy Net Worth", "copy", full(&data["net_worth_usd"])),
    ];
    let mut markdown = format!("# {}\n\nNet worth · {}\n", full(&data["net_worth_usd"]), counts(data));
    match count(&data["unvalued_count"]) {
        0 => {}
        1 => markdown.push_str("\n> 1 asset has no value yet.\n"),
        n => markdown.push_str(&format!("\n> {n} assets have no value yet.\n")),
    }
    let label = |title: &str, text: String| kit::label("Detail", title, &text);
    let rows = vec![
        label("Today", change(data, "1d")),
        label("Past 30 Days", change(data, "30d")),
        ui::node("Detail.Metadata.Separator", json!({}), vec![]),
        label("Assets", full(&data["total_assets_usd"])),
        label("Debts", full(&data["total_debts_usd"])),
        label("Figures In", "USD".into()),
    ];
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    kit::finish(view, state, "Net Worth", root)
}

/// The actions of a row: its page in wlthy, refresh and its value.
fn actions(view: &mut View, page: &str, link: String, copy: &str, value: &Value) -> Vec<String> {
    vec![
        view.action(page, "open", link),
        view.action("Refresh", "refresh", Value::Null),
        view.action(copy, "copy", full(value)),
    ]
}

fn allocation(view: &mut View, base: &str, data: &Value) -> Result<Vec<Value>, String> {
    let link = format!("{base}/reports");
    let mut items = vec![];
    for (index, row) in rows(data, "rows")?.iter().enumerate() {
        let actions = actions(view, "Open Reports", link.clone(), "Copy Value", &row["value_usd"]);
        let title = Some(kit::readable(ui::text(row, "category"))).filter(|text| !text.is_empty());
        let right = [percent(&row["pct"], 1), short(&row["value_usd"])];
        items.push(item(&format!("row-{index}"), title.as_deref().unwrap_or("Other"), &bar(&row["pct"]), &right, actions));
    }
    if !items.is_empty() {
        let actions = actions(view, "Open Reports", link, "Copy Total", &data["total_usd"]);
        items.push(item("total", "Total", "", &[short(&data["total_usd"])], actions));
    }
    Ok(items)
}

fn by_country(view: &mut View, base: &str, data: &Value) -> Result<Vec<Value>, String> {
    let link = format!("{base}/networth");
    let owes = |value: &Value| kit::number(value).is_some_and(|n| n > 0.0);
    let mut items = vec![];
    for (index, row) in sorted(rows(data, "rows")?, "net_usd").iter().enumerate() {
        let country = name(row, "country", "Unknown");
        let subtitle = if owes(&row["debts_usd"]) {
            format!("{} assets − {} debt", full(&row["assets_usd"]), full(&row["debts_usd"]))
        } else {
            String::new()
        };
        let actions = actions(view, "Open Dashboard", link.clone(), "Copy Net Value", &row["net_usd"]);
        let right = [percent(&row["asset_pct"], 1), full(&row["net_usd"])];
        items.push(item(&format!("row-{index}"), &format!("{} {country}", flag(&country)), &subtitle, &right, actions));
    }
    if items.is_empty() {
        return Ok(items);
    }
    let debt = &data["total_debts_usd"];
    let debt = if owes(debt) { format!("−{} debt", short(debt)) } else { String::new() };
    let actions = actions(view, "Open Dashboard", link, "Copy Net Worth", &data["total_net_usd"]);
    let total = item("total", "Net worth", "", &[debt, full(&data["total_net_usd"])], actions);
    Ok(vec![ui::section("Net worth by country", items), ui::section("Total", vec![total])])
}

fn assets(view: &mut View, base: &str, data: &Value) -> Result<Vec<Value>, String> {
    let link = format!("{base}/assets");
    let mut items = vec![];
    for (index, row) in sorted(rows(data, "assets")?, "value_usd").iter().enumerate() {
        let quantity = match &row["quantity"] {
            Value::Number(n) if n.as_f64() != Some(0.0) => format!("{n} ×"),
            Value::String(text) => format!("{} ×", ui::clean_line(text, 60)),
            _ => String::new(),
        };
        let status = ui::text(row, "valuation_status");
        let warning = if matches!(status, "ok" | "") { "" } else { "⚠ Value needs a check" };
        let right = [kit::readable(ui::text(row, "type")), warning.into(), full(&row["value_usd"])];
        let actions = actions(view, "Open Assets", link.clone(), "Copy Value", &row["value_usd"]);
        items.push(item(&format!("row-{index}"), &name(row, "name", "Unnamed asset"), &quantity, &right, actions));
    }
    if items.is_empty() {
        return Ok(items);
    }
    let (shown, total) = (items.len() as u64, count(&data["total"]));
    let title = if shown < total { format!("{shown} of {total} assets") } else { format!("{total} assets") };
    Ok(vec![ui::section(&title, items)])
}

fn debts(view: &mut View, base: &str, data: &Value) -> Result<Vec<Value>, String> {
    let link = format!("{base}/debts");
    let mut items = vec![];
    let all = sorted(rows(data, "debts")?, "balance_usd");
    for (index, row) in all.iter().enumerate() {
        let currency = ui::clean_line(ui::text(row, "currency"), 20);
        let native = kit::number(&row["balance_native"]).filter(|_| currency != "USD");
        let native = native.map(|n| format!("{}{} {currency}", if n <= -0.5 { "-" } else { "" }, kit::group(&format!("{:.0}", n.abs()), ',')));
        let country = ui::text(row, "country");
        let country = if country.is_empty() { String::new() } else { flag(country) };
        let right = [country, kit::readable(ui::text(row, "type")), full(&row["balance_usd"])];
        let actions = actions(view, "Open Debts", link.clone(), "Copy Balance", &row["balance_usd"]);
        let title = name(row, "name", "Unnamed debt");
        items.push(item(&format!("row-{index}"), &title, &native.unwrap_or_default(), &right, actions));
    }
    if items.is_empty() {
        return Ok(items);
    }
    let total = json!(all.iter().filter_map(|row| kit::number(&row["balance_usd"])).sum::<f64>());
    let actions = actions(view, "Open Debts", link, "Copy Total", &total);
    let title = if items.len() == 1 { "1 debt".into() } else { format!("{} debts", items.len()) };
    Ok(vec![ui::section(&title, items), ui::section("Total", vec![item("total", "Total debt", "", &[full(&total)], actions)])])
}

/// Title, placeholder and the text for an empty account of each list command.
fn texts(command: &str) -> (&'static str, &'static str, &'static str) {
    match command {
        "allocation" => ("Allocation", "Filter", "Add assets in wlthy to see how they are spread"),
        "by-country" => ("By Country", "Filter countries", "Add assets in wlthy to see them by country"),
        "assets" => ("Assets", "Search your holdings", "Add your first asset in wlthy"),
        _ => ("Debts", "Search your debts", "There are no debts in your account"),
    }
}

async fn screen(state: &mut Value, command: &str, settings: &Value) -> Result<Value, String> {
    let api = Api::new(settings)?;
    if command == "net-worth" {
        let data = api.dashboard().await?;
        return Ok(net_worth(state, &api.base, &data));
    }
    let mut view = View::default();
    let base = api.base.as_str();
    let by = ui::text(state, "by").to_owned();
    let mut children = match command {
        "allocation" => allocation(&mut view, base, &api.get(&format!("/allocation?by={by}")).await?)?,
        "by-country" => by_country(&mut view, base, &api.get("/holdings/by-country").await?)?,
        "assets" => assets(&mut view, base, &api.assets().await?)?,
        _ => debts(&mut view, base, &api.get("/debts").await?)?,
    };
    let (title, placeholder, nothing) = texts(command);
    if children.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        children.push(ui::empty("List.EmptyView", "Nothing here yet", nothing, &[refresh]));
    }
    let mut root = ui::node("List", json!({"searchBarPlaceholder": placeholder}), children);
    if command == "allocation" {
        root["props"]["searchBarAccessory"] = view.dropdown("Break down by", &by, "by", DIMENSIONS.into_iter());
    }
    Ok(kit::finish(view, state, title, root))
}

async fn refresh(state: &mut Value, command: &str, payload: &Value) -> Value {
    match screen(state, command, &payload["preferences"]).await {
        Ok(reply) => reply,
        Err(reason) => {
            let title = if command == "net-worth" { "Net Worth" } else { texts(command).0 };
            kit::trouble(state, title, "Could not load this from wlthy", &reason, kit::Also::Settings)
        }
    }
}

struct Menu {
    /// The account whose net worth the menu shows; `None` while there is no menu.
    api: Option<Api>,
    loaded: Option<SystemTime>,
    failed: bool,
}

static TRAY: Mutex<Menu> = Mutex::const_new(Menu { api: None, loaded: None, failed: false });

fn tray(outcome: &Result<Value, String>) -> Value {
    let section = |id: &str, title: &str| json!({"id": id, "title": title, "kind": "section"});
    let line = |id: &str, title: String| json!({"id": id, "title": title, "enabled": false});
    let (title, mut items) = match outcome {
        Ok(data) => (
            short(&data["net_worth_usd"]),
            vec![
                section("worth", "Net worth"),
                line("total", full(&data["net_worth_usd"])),
                section("change", "Change"),
                line("day", format!("Today {}", change(data, "1d"))),
                line("month", format!("30 days {}", change(data, "30d"))),
                section("counts", &format!("{} · USD", counts(data))),
            ],
        ),
        // No number at all is better than an old one that looks current.
        Err(reason) => ("wlthy".into(), vec![line("problem", reason.clone())]),
    };
    items.extend([
        json!({"id": "open", "title": "Open in wlthy"}),
        json!({"id": "refresh", "title": "Refresh"}),
        json!({"id": "settings", "title": "Settings"}),
        json!({"id": "remove", "title": "Remove"}),
    ]);
    // Windows has no text next to a tray icon, so the tooltip carries the number too.
    json!({
        "resourceId": MENU,
        "title": title,
        "tooltip": if outcome.is_ok() { format!("wlthy net worth: {title}") } else { "wlthy net worth".into() },
        "icon": "resources/icon.png",
        "items": items,
    })
}

impl Menu {
    async fn update(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let Some(api) = self.api.clone() else { return Ok(()) };
        let outcome = api.dashboard().await;
        self.loaded = Some(SystemTime::now());
        self.failed = outcome.is_err();
        ui::checked(ctx.host("host.tray.set", tray(&outcome)).await?, "Tezbar could not show the net worth")?;
        Ok(())
    }

    fn due(&self) -> bool {
        let wait = if self.failed { RETRY_AFTER } else { REFRESH_AFTER };
        // A clock that went backwards makes `elapsed` fail: load again then too.
        self.loaded.is_none_or(|time| time.elapsed().map_or(true, |passed| passed >= wait))
    }

    /// Shows the menu and keeps the extension running for it, also after a restart.
    async fn activate(&mut self, ctx: &ExtensionContext, api: Api) -> Result<(), String> {
        self.api = Some(api);
        let shown = self.update(ctx).await;
        let lease = match shown {
            Ok(()) => ctx.host("host.background.retain", json!({"key": MENU, "durable": true, "data": {}})).await,
            Err(reason) => Err(reason),
        };
        match lease {
            Ok(reply) if reply["retained"] == true && reply["key"] == MENU => Ok(()),
            _ => {
                let _ = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await;
                self.api = None;
                Err("Tezbar could not keep the net worth running. Try again.".into())
            }
        }
    }

    /// Gives the lease back first. If that fails the entry stays, so it can be tried again.
    async fn remove(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let reply = ctx.host("host.background.release", json!({"key": MENU})).await?;
        if reply["retained"] != false {
            return Err("Tezbar could not stop the net worth. Try again.".into());
        }
        self.api = None;
        let forgotten = secrets::remove(ctx, MENU).await;
        let reply = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?;
        ui::checked(reply, "Tezbar could not remove the net worth. Try again.")?;
        forgotten
    }
}

/// Starts the hourly refresh. It does nothing until the menu is active.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(CHECK_EVERY).await;
            let mut menu = TRAY.lock().await;
            if menu.api.is_some() && menu.due() {
                let _ = menu.update(&background).await;
            }
        }
    })
}

/// Tezbar restarted and hands back the durable lease, without the settings.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background key".into());
    }
    let settings = secrets::load(ctx, MENU).await?.ok_or("Run Net Worth in Menu Bar once again")?;
    TRAY.lock().await.activate(ctx, Api::new(&settings)?).await?;
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown tray resource".into());
    }
    let mut menu = TRAY.lock().await;
    match params["actionId"].as_str().unwrap_or_default() {
        "open" => {
            if let Some(api) = &menu.api {
                ui::open_url(ctx, &format!("{}/networth", api.base)).await?;
            }
        }
        "refresh" => menu.update(ctx).await?,
        "settings" => {
            kit::open_settings(ctx).await?;
        }
        "remove" => menu.remove(ctx).await?,
        _ => {}
    }
    Ok(json!(true))
}

async fn show_menu(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let settings = &payload["preferences"];
    let api = Api::new(settings)?;
    // After a restart only the lease comes back, so the key has to be stored, encrypted.
    let kept = json!({"apiKey": api.key, "instanceUrl": api.base});
    secrets::save(ctx, MENU, &kept).await?;
    let mut menu = TRAY.lock().await;
    if let Err(reason) = menu.activate(ctx, api).await {
        let _ = secrets::remove(ctx, MENU).await;
        return Err(reason);
    }
    Ok(sdk::no_view(match (menu.failed, cfg!(target_os = "macos")) {
        (true, _) => "wlthy did not answer. The menu shows why and tries again.",
        (_, true) => "Your net worth is in the menu bar",
        _ => "Your net worth is in the system tray",
    }))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match (command, op) {
        (MENU, RUN) => show_menu(ctx, payload).await,
        (MENU, _) => Ok(sdk::unchanged()),
        (_, RUN) => {
            *state = json!({"by": "class"});
            Ok(refresh(state, command, payload).await)
        }
        (_, ACT) => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => ui::open_url(ctx, text).await,
                "copy" => ui::copy_text(ctx, text, "Copied").await,
                "settings" => kit::open_settings(ctx).await,
                "by" => {
                    let picked = kit::field(payload, "value");
                    if let Some((id, _)) = DIMENSIONS.iter().find(|(id, _)| *id == picked) {
                        state["by"] = json!(id);
                    }
                    Ok(refresh(state, command, payload).await)
                }
                _ => Ok(refresh(state, command, payload).await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_is_short_or_full() {
        for (usd, brief, long) in [
            (json!(1_740_000), "$1.74M", "$1,740,000"),
            (json!(12_480.4), "$12.5K", "$12,480"),
            (json!(999.6), "$1.0K", "$1,000"),
            (json!(999_960), "$1.00M", "$999,960"),
            (json!(-412), "-$412", "-$412"),
            (json!(-0.2), "$0", "$0"),
            (json!(null), "n/a", "n/a"),
        ] {
            assert_eq!((short(&usd), full(&usd)), (brief.into(), long.into()));
        }
    }

    #[test]
    fn changes_have_an_arrow() {
        let data = json!({"delta_1d_usd": 1200, "delta_1d_pct": 0.351, "delta_30d_usd": -5, "delta_30d_pct": -0.1});
        assert_eq!(change(&data, "1d"), "▲ $1.2K (0.35%)");
        assert_eq!(change(&data, "30d"), "▼ -$5 (-0.10%)");
        assert_eq!(change(&json!({}), "1d"), "Not available");
    }

    #[test]
    fn bars_and_flags_never_break() {
        for (pct, filled) in [(json!(0), 0), (json!(44.9), 4), (json!(100), 10), (json!(250), 10), (json!(-5), 0)] {
            assert_eq!(bar(&pct).chars().filter(|c| *c == '█').count(), filled);
        }
        assert_eq!(flag("pt"), "🇵🇹");
        for odd in ["", "PRT", "1a", "жж", "é"] {
            assert_eq!(flag(odd), "🌍");
        }
    }

    #[test]
    fn the_key_only_travels_encrypted() {
        let api = |url: &str| Api::new(&json!({"apiKey": "k", "instanceUrl": url})).map(|api| api.base);
        assert_eq!(api("").unwrap(), "https://wlthy.io");
        assert_eq!(api("https://a.example/x/").unwrap(), "https://a.example/x");
        assert_eq!(api("http://localhost:3000").unwrap(), "http://localhost:3000");
        assert_eq!(api("http://[::1]:3000").unwrap(), "http://[::1]:3000");
        for bad in ["http://a.example", "http://localhost.example", "ftp://a", "x", "https://u:p@a.example"] {
            assert!(api(bad).is_err(), "{bad}");
        }
        assert!(Api::new(&json!({"apiKey": " "})).is_err());
    }

    #[test]
    fn a_failure_never_shows_a_number() {
        let shown = tray(&Err("No connection".into()));
        assert_eq!((&shown["title"], &shown["items"][0]["title"]), (&json!("wlthy"), &json!("No connection")));
        let shown = tray(&Ok(json!({"net_worth_usd": 1_740_000, "asset_count": 1})));
        assert_eq!(shown["title"], "$1.74M");
        assert!(shown["items"].to_string().contains("1 asset · 0 debts"));
    }
}
