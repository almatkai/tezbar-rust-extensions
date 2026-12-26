//! UptimeRobot: the account and the monitors, over version 2 of its interface. The key is a field
//! of the POST body there; the interface has no header for it.
use crate::kit::{self, array, describe, field, form, text, After, App, Call, Fact, Fault, Page, Row, View};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};
use url::Url;

const API: &str = "https://api.uptimerobot.com/v2/";
const DAY: i64 = 86_400_000;
const PAGE: usize = 50;
const INTERVALS: [(u64, &str); 5] = [(300, "5 minutes"), (1800, "30 minutes"), (3600, "1 hour"), (43_200, "12 hours"), (86_400, "24 hours")];
const TIMEOUTS: [u64; 5] = [1, 15, 30, 45, 60];

/// Calls a method. Reads are repeated after a rate limit, changes never.
async fn call_api(call: Call<'_>, method: &str, fields: &[(&str, String)], reads: bool) -> Result<Value, Fault> {
    let key = kit::key(call.preferences(), "main_api_key", "UptimeRobot main API key")?;
    let request = || {
        let mut form = vec![("api_key".to_owned(), key.clone()), ("format".to_owned(), "json".to_owned())];
        form.extend(fields.iter().map(|(name, value)| ((*name).to_owned(), value.clone())));
        Request::new(reqwest::Method::POST, format!("{API}{method}")).body(Body::Form(form))
    };
    let reply = if reads { kit::read(request).await? } else { request().send().await? };
    let answer = reply.json().unwrap_or_default();
    if answer["stat"] == "fail" {
        return Err(refusal(&answer["error"], &key));
    }
    let answer = kit::judge(reply, "UptimeRobot")?;
    if answer["stat"] == "ok" { Ok(answer) } else { Err(kit::unreadable("UptimeRobot")) }
}

fn refusal(error: &Value, key: &str) -> Fault {
    let (kind, message) = (text(error, "type"), ui::clean_line(&text(error, "message").replace(key, "[hidden]"), 300));
    if message.to_lowercase().contains("api_key") || error["parameter_name"] == "api_key" {
        return Fault::setup("Key Refused", "UptimeRobot did not accept the key. This needs the main API key of the account; keys of single monitors and read-only keys are not enough for everything.");
    }
    let said = if message.is_empty() { kind.replace('_', " ") } else { message };
    Fault::titled("UptimeRobot Refused", if said.is_empty() { "It gave no reason.".into() } else { said })
}

/// Whole numbers, which the service sometimes sends as text.
fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => ui::clean_line(text, 200),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// The parts of a monitor that are shown. A monitor can also carry a password for the website
/// behind it, so nothing else is kept.
fn slim(raw: &Value) -> Option<Value> {
    Some(json!({
        "id": number(&raw["id"])?.to_string(),
        "name": ui::clean_line(text(raw, "friendly_name"), 300),
        "type": number(&raw["type"]), "status": number(&raw["status"]),
        "interval": number(&raw["interval"]), "created": number(&raw["create_datetime"]),
    }))
}

fn account(raw: &Value) -> Value {
    let names = [
        "email", "user_id", "firstname", "sms_credits", "registered_at", "active_subscription", "subscription_expiry_date",
        "monitor_limit", "monitor_interval", "up_monitors", "down_monitors", "paused_monitors", "payment_processor", "payment_period",
    ];
    names.iter().map(|name| ((*name).to_owned(), json!(shown(&raw[*name])))).collect::<Map<_, _>>().into()
}

fn status(code: Option<u64>) -> (&'static str, Value) {
    match code {
        Some(0) => ("Paused", kit::icon("‖", "yellow")),
        Some(1) => ("Preparing", kit::icon("●", "secondary-text")),
        Some(2) => ("Up", kit::icon("↑", "green")),
        Some(8) => ("Seems Down", kit::icon("↓", "orange")),
        Some(9) => ("Down", kit::icon("↓", "red")),
        _ => ("Unknown", kit::icon("●", "secondary-text")),
    }
}

fn kind(code: Option<u64>) -> &'static str {
    match code {
        Some(1) => "HTTP",
        Some(2) => "Keyword",
        Some(3) => "Ping",
        Some(4) => "Port",
        Some(5) => "Heartbeat",
        _ => "",
    }
}

fn interval(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds.filter(|s| *s > 0) else { return String::new() };
    if let Some((_, name)) = INTERVALS.iter().find(|(known, _)| *known == seconds) {
        return (*name).into();
    }
    if seconds % 60 == 0 { kit::count((seconds / 60) as usize, "minute") } else { kit::count(seconds as usize, "second") }
}

/// The day of a time that is written out, or the text itself.
fn day(raw: &str) -> String {
    let parsed = chrono::DateTime::parse_from_rfc3339(raw).map(|time| time.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string());
    parsed.unwrap_or_else(|_| raw.to_owned())
}

/// Holds the name of the command.
struct UptimeRobot<'a>(&'a str);

impl UptimeRobot<'_> {
    /// What was fetched less than a day ago for the same key, unless the user asks for news.
    async fn cached(&self, call: Call<'_>, name: &str) -> Result<Option<Value>, Fault> {
        let store = sdk::read_store(call.ctx, "cache").await?;
        let entry = &store[name];
        let fresh = entry["time"].as_i64().is_some_and(|time| (0..DAY).contains(&kit::now().saturating_sub(time)));
        Ok((fresh && entry["account"] == mark(call)).then(|| entry["value"].clone()))
    }

    async fn keep(&self, call: Call<'_>, name: &'static str, value: Value) -> Result<(), Fault> {
        let entry = json!({"time": kit::now(), "account": mark(call), "value": value});
        let keep = move |store: &mut Value| {
            if let Some(store) = store.as_object_mut() {
                store.insert(name.into(), entry);
            }
            Ok(())
        };
        Ok(kit::change(call.ctx, "cache", keep).await?)
    }

    /// Fetches the page of monitors after the ones that are there.
    async fn page(&self, call: Call<'_>, screen: &mut Value, offset: usize) -> Result<(), Fault> {
        let fields = [("limit", PAGE.to_string()), ("offset", offset.to_string())];
        let answer = call_api(call, "getMonitors", &fields, true).await?;
        let raw = answer["monitors"].as_array().ok_or_else(|| kit::unreadable("UptimeRobot"))?;
        let mut all = if offset == 0 { vec![] } else { array(&screen["monitors"]).to_vec() };
        for monitor in raw.iter().filter_map(slim) {
            if !all.iter().any(|known| known["id"] == monitor["id"]) {
                all.push(monitor);
            }
        }
        let total = number(&answer["pagination"]["total"]).unwrap_or_default();
        let next = offset + PAGE;
        screen["more"] = json!(!raw.is_empty() && (next as u64) < total && all.len() < 2_000);
        screen["next"] = json!(next);
        screen["monitors"] = json!(all);
        self.keep(call, "monitors", json!({"monitors": all, "more": screen["more"], "next": next})).await
    }
}

/// Tells accounts apart without keeping any part of the key: a short check value.
fn mark(call: Call) -> Value {
    let key = text(call.preferences(), "main_api_key").trim();
    let mark = key.bytes().fold(0u32, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
    json!(mark % 65_521)
}

impl App for UptimeRobot<'_> {
    fn home(&self, _call: Call) -> Value {
        json!({"kind": if self.0 == "account-details" { "account" } else { "monitors" }})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let again = screen["seen"] == true;
        screen["seen"] = json!(true);
        match text(screen, "kind") {
            "account" => {
                if let Some(known) = if again { None } else { self.cached(call, "account").await? } {
                    screen["account"] = known;
                    return Ok(());
                }
                let answer = call_api(call, "getAccountDetails", &[], true).await?;
                if !answer["account"].is_object() {
                    return Err(kit::unreadable("UptimeRobot"));
                }
                screen["account"] = account(&answer["account"]);
                self.keep(call, "account", screen["account"].clone()).await
            }
            "monitors" => {
                let known = if again { None } else { self.cached(call, "monitors").await? };
                if let Some(known) = known.filter(|known| !array(&known["monitors"]).is_empty()) {
                    for name in ["monitors", "more", "next"] {
                        screen[name] = known[name].clone();
                    }
                    return Ok(());
                }
                self.page(call, screen, 0).await
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "account" => account_page(&screen["account"], view),
            "add" => add_form(screen, view),
            _ => monitors_page(screen, view),
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "more" => {
                let next = screen["next"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or_default();
                self.page(call, screen, next).await?;
                Ok(After::Redraw)
            }
            "delete" => {
                let (id, name) = (text(&data, "id"), text(&data, "name"));
                let question = format!("UptimeRobot stops watching \"{name}\" and deletes its history. This cannot be undone.");
                if !kit::confirm(call.ctx, "Delete this monitor?", &question, "Delete").await? {
                    return Ok(After::Stay);
                }
                call_api(call, "deleteMonitor", &[("id", id.to_owned())], false).await?;
                let left: Vec<Value> = array(&screen["monitors"]).iter().filter(|monitor| monitor["id"] != id).cloned().collect();
                screen["monitors"] = json!(left);
                // The next page moves up by the deleted row.
                screen["next"] = json!(screen["next"].as_u64().unwrap_or_default().saturating_sub(1));
                self.keep(call, "monitors", json!({"monitors": left, "more": screen["more"], "next": screen["next"]})).await?;
                Ok(After::Said("Monitor deleted".into()))
            }
            "kind" => {
                kit::keep(call, screen, &["url", "friendly_name", "interval", "timeout"]);
                screen["ping"] = json!(screen["ping"] != true);
                Ok(After::Redraw)
            }
            "create" => create(call, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

fn account_page(account: &Value, view: &mut View) -> Page {
    let or = |name: &str| Some(text(account, name)).filter(|value| !value.is_empty()).unwrap_or("N/A").to_owned();
    let cell = |name: &str| ui::escape_markdown(&or(name));
    let markdown = format!(
        "| Monitors | |\n|---|---|\n| Limit | {} |\n| Interval | {} |\n| Up | {} |\n| Down | {} |\n| Paused | {} |\n\n| Payment Processor | Payment Period |\n|---|---|\n| {} | {} |",
        cell("monitor_limit"), cell("monitor_interval"), cell("up_monitors"), cell("down_monitors"), cell("paused_monitors"),
        cell("payment_processor"), cell("payment_period"),
    );
    let facts = vec![
        Fact::label("Email", or("email")),
        Fact::label("User ID", or("user_id")),
        Fact::label("First Name", or("firstname")),
        Fact::label("SMS Credits", or("sms_credits")),
        Fact::label("Registered", day(&or("registered_at"))),
        Fact::label("Active Subscription", or("active_subscription")),
        Fact::label("Subscription Expiry Date", day(&or("subscription_expiry_date"))),
    ];
    let actions = vec![kit::refresh(view, "Refresh Account Details")];
    Page::new("Account Details", kit::detail(&markdown, facts, actions))
}

fn monitors_page(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view, "Refresh Monitors");
    let add = view.action("Add New Monitor", "push", json!({"kind": "add"}));
    let more = (screen["more"] == true).then(|| view.action("Load More Monitors", "more", Value::Null));
    let rows: Vec<Value> = array(&screen["monitors"])
        .iter()
        .map(|monitor| {
            let id = text(monitor, "id");
            let url = format!("https://dashboard.uptimerobot.com/monitors/{id}");
            let mut actions = vec![refresh.clone(), add.clone(), view.action("Open in Dashboard", "open", url)];
            kit::shortcut(view, "cmd+o");
            actions.push(view.action("Delete Monitor", "delete", json!({"id": id, "name": monitor["name"]})));
            kit::danger(view);
            kit::shortcut(view, "ctrl+x");
            actions.extend(more.clone());
            let (state, icon) = status(monitor["status"].as_u64());
            let created = monitor["created"].as_i64().and_then(|seconds| seconds.checked_mul(1000)).map(kit::local).unwrap_or_default();
            let every = interval(monitor["interval"].as_u64());
            let accessories = vec![kit::note(state), kit::note(if every.is_empty() { every } else { format!("every {every}") }), kit::note(created.get(..10).unwrap_or_default())];
            Row { id, title: text(monitor, "name"), subtitle: kind(monitor["type"].as_u64()), icon, accessories, actions, ..Row::default() }.build()
        })
        .collect();
    let rows = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No Monitors", "Add a monitor to watch a website or a server.", &[add, refresh])]
    } else {
        rows
    };
    let mut props = json!({"searchBarPlaceholder": "Search monitors"});
    if screen["more"] == true {
        props["pagination"] = json!({"hasMore": true, "pageSize": PAGE});
    }
    Page::new("Monitors", kit::list(rows, props))
}

fn add_form(screen: &Value, view: &mut View) -> Page {
    let ping = screen["ping"] == true;
    let create = view.submit("Create Monitor", "create", Value::Null);
    let other = view.submit(if ping { "Switch to Website Monitoring" } else { "Switch to Ping Monitoring" }, "kind", Value::Null);
    let intervals: Vec<Value> = INTERVALS.iter().map(|(seconds, name)| json!([seconds.to_string(), name])).collect();
    let timeouts: Vec<Value> = TIMEOUTS.iter().map(|seconds| json!([seconds.to_string(), kit::count(*seconds as usize, "second")])).collect();
    let (about, title, example) = if ping {
        ("Ping monitoring: checks that a server or a device answers in the network.", "IP or Host to Monitor", "203.0.113.7 or example.com")
    } else {
        ("Website monitoring: checks a website, an API or anything else that speaks HTTP.", "URL to Monitor", "https://example.com")
    };
    let mut fields = vec![
        describe("Monitor Type", about),
        field("TextField", "url", title, screen, json!(""), json!({"placeholder": example})),
        field("TextField", "friendly_name", "Name of the Monitor", screen, json!(""), json!({"placeholder": "blog"})),
    ];
    if !ping {
        fields.push(field("Dropdown", "interval", "Monitor Interval", screen, json!("300"), json!({"options": intervals})));
    }
    let info = "With a short timeout a slow website counts as down earlier.";
    fields.push(field("Dropdown", "timeout", "Request Timeout", screen, json!("30"), json!({"options": timeouts, "info": info})));
    Page::new("Add New Monitor", form(fields, vec![create, other]))
}

async fn create(call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
    let ping = screen["ping"] == true;
    let (url, name) = (call.field("url").trim().to_owned(), call.field("friendly_name").trim().to_owned());
    let mut errors = vec![];
    let website = Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
    if url.is_empty() {
        errors.push(("url", if ping { "Enter an IP address or a host" } else { "Enter a web address" }.to_owned()));
    } else if !ping && !website {
        errors.push(("url", "Enter a full web address, for example https://example.com".to_owned()));
    } else if ping && url.chars().any(|c| c.is_whitespace() || c == '/') {
        errors.push(("url", "Enter only the IP address or the host, without http://".to_owned()));
    }
    if name.is_empty() {
        errors.push(("friendly_name", "Enter a name".to_owned()));
    }
    let kept = ["url", "friendly_name", "interval", "timeout"];
    if !errors.is_empty() {
        return Err(kit::invalid(call, screen, &kept, &errors));
    }
    kit::keep(call, screen, &kept);
    let timeout = call.field("timeout").parse().ok().filter(|seconds| TIMEOUTS.contains(seconds)).unwrap_or(30);
    let mut fields = vec![("type", if ping { "3" } else { "1" }.to_owned()), ("url", url), ("friendly_name", name), ("timeout", timeout.to_string())];
    if !ping {
        let interval = call.field("interval").parse().ok().filter(|seconds| INTERVALS.iter().any(|(known, _)| known == seconds)).unwrap_or(300);
        fields.push(("interval", interval.to_string()));
    }
    call_api(call, "newMonitor", &fields, false).await?;
    Ok(After::Done("Monitor created".into()))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&UptimeRobot(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitors_lose_their_private_parts() {
        let raw = json!({"id": 777, "friendly_name": "Блог\n", "type": 1, "status": "2", "interval": 300, "create_datetime": 1_700_000_000, "http_username": "u", "http_password": "hunter2", "url": "https://a.example?token=1"});
        let monitor = slim(&raw).unwrap();
        assert_eq!(monitor["name"], "Блог");
        assert_eq!((monitor["id"].as_str(), monitor["status"].as_u64()), (Some("777"), Some(2)));
        assert!(!monitor.to_string().contains("hunter2") && !monitor.to_string().contains("token"));
        assert!(slim(&json!({"id": null})).is_none() && slim(&json!([])).is_none());
    }

    #[test]
    fn words_for_numbers() {
        assert_eq!(interval(Some(300)), "5 minutes");
        assert_eq!(interval(Some(60)), "1 minute");
        assert_eq!(interval(Some(45)), "45 seconds");
        assert_eq!(interval(None), "");
        assert_eq!(status(Some(9)).0, "Down");
        assert_eq!(day("2020-01-02T12:00:00Z"), "2020-01-02");
        assert_eq!(day("N/A"), "N/A");
        assert_eq!(account(&json!({"email": 5, "up_monitors": 0}))["up_monitors"], "0");
    }

    #[test]
    fn a_refused_key_leads_to_the_settings() {
        let fault = refusal(&json!({"type": "invalid_parameter", "parameter_name": "api_key", "message": "api_key u1-k is wrong"}), "u1-k");
        assert!(fault.settings && !fault.message.contains("u1-k"));
        assert_eq!(refusal(&json!({"type": "already_exists"}), "k").message, "already exists");
        assert!(!refusal(&Value::Null, "k").message.is_empty());
    }
}
