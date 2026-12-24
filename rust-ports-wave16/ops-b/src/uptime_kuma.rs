//! Uptime Kuma: the monitors of one server with their state, uptime and response time.
mod socket;

use crate::{
    api,
    kit::{self, array, id, note, text, words, After, App, Fault, Page, Row, View},
    secret,
};
use chrono::{Local, NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Value};
use socket::{Message, Socket};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::time::Instant;

const EVERY: u64 = 30_000;
const STATES: [(&str, &str); 6] =
    [("up", "Up"), ("down", "Down"), ("pending", "Pending"), ("maintenance", "Maintenance"), ("paused", "Paused"), ("unknown", "Unknown")];

struct Kuma;

/// Uptime Kuma answers with the names of its translations.
fn reason(answer: &Value) -> String {
    match text(answer, "msg") {
        "authIncorrectCreds" => "The user name or the password is wrong.".into(),
        "authInvalidToken" => "The login is no longer valid, or the 2FA code is wrong.".into(),
        "authUserInactiveOrDeleted" => "This user is inactive or was deleted.".into(),
        "" => "Uptime Kuma did not accept the login.".into(),
        other => ui::clean_line(other, 300),
    }
}

fn no_answer(error: String) -> Fault {
    Fault::titled("No Connection to Uptime Kuma", error).fix("Log In Again", json!({"kind": "login", "above": true}))
}

fn again(message: impl Into<String>) -> Fault {
    Fault::titled("Log In Again", message).fix("Log In", json!({"kind": "login", "above": true}))
}

/// A connection that is logged in as the saved user.
async fn connect(account: &Value) -> Result<Socket, Fault> {
    let sealed = text(account, "token");
    let mut socket = Socket::open(text(account, "url")).await.map_err(no_answer)?;
    // Servers without a login start by themselves.
    if !sealed.is_empty() {
        let token = secret::unseal(sealed).ok_or_else(|| again("The saved login cannot be read on this computer."))?;
        let number = socket.emit("loginByToken", vec![json!(token)]).await.map_err(no_answer)?;
        return login(socket, number).await;
    }
    Ok(socket)
}

/// Waits for the end of the login. What the server sends meanwhile is kept.
async fn login(mut socket: Socket, number: u64) -> Result<Socket, Fault> {
    let end = Instant::now() + Duration::from_secs(12);
    let mut kept = vec![];
    while let Some(message) = socket.next(end).await.map_err(no_answer)? {
        match message {
            Message::Answer(n, answer) if n == number => {
                if answer["ok"] != true {
                    socket.close().await;
                    return Err(again(reason(&answer)));
                }
                socket.keep(kept);
                return Ok(socket);
            }
            other => kept.push(other),
        }
    }
    Err(no_answer("Uptime Kuma took too long to answer".into()))
}

/// Gathers what the server sends after a login until every monitor is complete.
#[derive(Default)]
struct Board {
    monitors: Vec<Value>,
    listed: bool,
    refused: bool,
}

impl Board {
    fn monitor(&mut self, key: &Value) -> Option<&mut Value> {
        let key = id(key);
        self.monitors.iter_mut().find(|m| text(m, "id") == key)
    }

    fn take(&mut self, name: &str, data: &[Value]) {
        let get = |index: usize| data.get(index).unwrap_or(&Value::Null);
        match name {
            "monitorList" => {
                let all = get(0).as_object().into_iter().flatten().map(|(_, m)| m);
                let old = std::mem::take(&mut self.monitors);
                self.monitors = all.map(|m| {
                    let key = id(&m["id"]);
                    let mut fresh = json!({
                        "id": key, "name": m["name"], "url": m["url"], "type": m["type"], "active": m["active"] != false && m["active"] != 0,
                        "tags": array(&m["tags"]).iter().map(|t| {
                            let (name, value) = (text(t, "name"), text(t, "value"));
                            if value.is_empty() { name.to_owned() } else { format!("{name}: {value}") }
                        }).collect::<Vec<_>>(),
                    });
                    // Beats may arrive before the list is sent again.
                    if let Some(known) = old.iter().find(|o| text(o, "id") == key) {
                        for field in ["beats", "last", "average", "day", "month"] {
                            fresh[field] = known[field].clone();
                        }
                    }
                    fresh
                }).collect();
                self.listed = true;
            }
            "heartbeatList" => {
                if let Some(monitor) = self.monitor(get(0)) {
                    let beats = array(get(1));
                    let from = beats.len().saturating_sub(30);
                    monitor["beats"] = beats[from..].iter().map(|b| b["status"].clone()).collect();
                    monitor["last"] = beats.last().map(beat).unwrap_or_default();
                }
            }
            "heartbeat" => {
                if let Some(monitor) = self.monitor(&get(0)["monitorID"]) {
                    if let Some(beats) = monitor["beats"].as_array_mut() {
                        beats.push(get(0)["status"].clone());
                    }
                    monitor["last"] = beat(get(0));
                }
            }
            "avgPing" => {
                if let Some(monitor) = self.monitor(get(0)) {
                    monitor["average"] = get(1).clone();
                }
            }
            "uptime" => {
                let field = match id(get(1)).as_str() {
                    "24" => "day",
                    "720" => "month",
                    _ => return,
                };
                if let Some(monitor) = self.monitor(get(0)) {
                    monitor[field] = get(2).as_f64().map_or(Value::Null, |share| json!(share * 100.0));
                }
            }
            "loginRequired" => self.refused = true,
            _ => {}
        }
    }

    fn complete(&self) -> bool {
        self.listed && self.monitors.iter().all(|m| !m["beats"].is_null() && !m["month"].is_null())
    }
}

fn beat(raw: &Value) -> Value {
    json!({"status": raw["status"], "ping": raw["ping"], "at": raw["time"], "message": raw["msg"]})
}

async fn board(account: &Value) -> Result<Vec<Value>, Fault> {
    let mut socket = connect(account).await?;
    let start = Instant::now();
    let mut board = Board::default();
    while !board.complete() {
        // New monitors have no uptime yet, so silence ends the wait as well.
        let quiet = Duration::from_millis(if board.listed { 2500 } else { 12_000 });
        let end = (Instant::now() + quiet).min(start + Duration::from_secs(15));
        match socket.next(end).await.map_err(no_answer)? {
            Some(Message::Event(name, data)) => board.take(&name, &data),
            Some(Message::Answer(..)) => {}
            None => break,
        }
        if board.refused && text(account, "token").is_empty() {
            socket.close().await;
            return Err(again("This server needs a user name and a password."));
        }
    }
    socket.close().await;
    if !board.listed {
        return Err(no_answer("Uptime Kuma did not send its monitors.".into()));
    }
    board.monitors.sort_by_cached_key(|m| text(m, "name").to_lowercase());
    Ok(board.monitors)
}

fn state(monitor: &Value) -> &'static str {
    if monitor["active"] == false {
        return "paused";
    }
    match monitor["last"]["status"].as_u64() {
        Some(0) => "down",
        Some(1) => "up",
        Some(2) => "pending",
        Some(3) => "maintenance",
        _ => "unknown",
    }
}

fn look(state: &str) -> Value {
    match state {
        "up" => kit::icon("checkmark", "green"),
        "down" => kit::icon("xmark", "red"),
        "pending" => kit::icon("warning", "orange"),
        "maintenance" => kit::icon("gear", "blue"),
        "paused" => kit::icon("minus", "yellow"),
        _ => kit::icon("circle", "secondaryText"),
    }
}

fn beats(monitor: &Value, count: usize) -> String {
    let all = array(&monitor["beats"]);
    all[all.len().saturating_sub(count)..].iter().map(|status| match status.as_u64() {
        Some(0) => '🟥',
        Some(1) => '🟩',
        Some(2) => '🟧',
        Some(3) => '🟦',
        _ => '⬜',
    }).collect()
}

fn percent(value: &Value) -> String {
    value.as_f64().map(|share| format!("{share:.2}%")).unwrap_or_default()
}

fn millis(value: &Value) -> String {
    value.as_f64().map(|ms| format!("{} ms", ms.round())).unwrap_or_default()
}

/// Uptime Kuma writes times in UTC, without saying so.
fn checked(raw: &str) -> String {
    let time = NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").ok().map(|t| Utc.from_utc_datetime(&t).with_timezone(&Local));
    time.map_or_else(|| kit::stamp(raw), |t| t.format("%b %-d, %Y %H:%M:%S").to_string())
}

fn joined(parts: [(String, &str); 2]) -> String {
    parts.into_iter().filter(|(value, _)| !value.is_empty()).map(|(value, label)| format!("{value} ({label})")).collect::<Vec<_>>().join(" / ")
}

async fn account(ctx: &ExtensionContext) -> Result<Value, Fault> {
    Ok(sdk::read_store(ctx, "account").await?)
}

async fn keep(ctx: &ExtensionContext, account: Value) -> Result<(), Fault> {
    sdk::update_store(ctx, "account", move |store| {
        *store = account;
        Ok(())
    })
    .await?;
    Ok(())
}

impl Kuma {
    /// The actions that the list and the details of a monitor share.
    fn shared(&self, monitor: &Value, base: &str, view: &mut View) -> Vec<String> {
        let (key, name, url) = (text(monitor, "id"), text(monitor, "name"), text(monitor, "url"));
        let data = json!({"id": key, "name": name});
        let mut actions = vec![if monitor["active"] == false { view.action("Resume Monitor", "resume", data) } else { view.action("Pause Monitor", "pause", data) }];
        actions.push(view.action("Open in Uptime Kuma", "open", format!("{base}/dashboard/{key}")));
        // Other kinds of monitors have an empty "https://" here.
        if web::safe_link(url).is_some() {
            actions.push(view.action("Open Monitored Page", "open", url));
        }
        actions.push(kit::refresh(view));
        actions
    }

    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let filter = Some(text(screen, "state")).filter(|s| !s.is_empty()).unwrap_or("all");
        let rows = array(&screen["rows"]).iter().filter(|m| filter == "all" || state(m) == filter);
        let window = kit::window(screen, rows, |m| {
            let tags: Vec<&str> = array(&m["tags"]).iter().filter_map(Value::as_str).collect();
            format!("{} {} {}", text(m, "name"), text(m, "url"), tags.join(" "))
        });
        let base = text(screen, "url");
        let shown: Vec<Value> = window.rows.iter().map(|monitor| {
            let mut actions = vec![view.action("Show Details", "push", json!({"kind": "monitor", "url": base, "monitor": monitor, "fresh": true}))];
            actions.extend(self.shared(monitor, base, view));
            actions.push(kit::danger(view, "Log Out", "logout", Value::Null));
            let accessories = vec![
                note(joined([(millis(&monitor["average"]), "average"), (millis(&monitor["last"]["ping"]), "last")])),
                note(joined([(percent(&monitor["day"]), "24 h"), (percent(&monitor["month"]), "30 d")])),
                note(beats(monitor, 5)),
            ];
            let state = state(monitor);
            Row { id: text(monitor, "id"), title: text(monitor, "name"), subtitle: &words(state), icon: look(state), accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if shown.is_empty() {
            let actions = [view.action("Open Uptime Kuma", "open", format!("{base}/dashboard")), kit::refresh(view), kit::danger(view, "Log Out", "logout", Value::Null)];
            let hint = if filter == "all" { "Add a monitor in Uptime Kuma to see it here." } else { "No monitor is in this state." };
            vec![window.nothing("No Monitors", hint, &actions)]
        } else {
            vec![kit::section("Monitors", window.total, shown)]
        };
        let options = [vec![("all", "All")], STATES.to_vec()].concat();
        let accessory = kit::choice(view, "Status", "state", filter, "set", &options);
        let root = window.list("Search monitors", children, json!({"searchBarAccessory": accessory}));
        Page { poll: Some(EVERY), ..Page::new("Uptime Kuma", root) }
    }

    fn details(&self, screen: &Value, view: &mut View) -> Page {
        let (monitor, base) = (&screen["monitor"], text(screen, "url"));
        let last = &monitor["last"];
        let web = matches!(text(monitor, "type"), "http" | "keyword" | "json-query");
        let tags: Vec<&str> = array(&monitor["tags"]).iter().filter_map(Value::as_str).collect();
        let shown = |raw: &str| if web::safe_link(raw).is_some() { raw.to_owned() } else { String::new() };
        let facts = [
            ("Name", text(monitor, "name").to_owned()),
            ("Status", words(state(monitor))),
            ("Tags", tags.join(", ")),
            ("Last Checks", beats(monitor, 30)),
            (if web { "Average Response" } else { "Average Ping" }, millis(&monitor["average"])),
            (if web { "Last Response" } else { "Last Ping" }, millis(&last["ping"])),
            ("Uptime 24 Hours", percent(&monitor["day"])),
            ("Uptime 30 Days", percent(&monitor["month"])),
            ("Type", text(monitor, "type").to_owned()),
            ("URL", shown(text(monitor, "url"))),
            ("Message", ui::clean_line(text(last, "message"), 500)),
            ("Last Check", checked(text(last, "at"))),
        ];
        let rows: Vec<Value> = facts.iter().filter(|(_, value)| !value.is_empty()).map(|(title, value)| {
            let mut actions = vec![kit::copy(view, &format!("Copy {title}"), value, "Copied")];
            actions.extend(self.shared(monitor, base, view));
            let icon = if *title == "Status" { look(state(monitor)) } else { Value::Null };
            Row { id: title, title, icon, accessories: vec![note(value.as_str())], actions, ..Row::default() }.build()
        }).collect();
        Page { poll: Some(EVERY), ..Page::new(text(monitor, "name"), kit::list(rows, json!({}))) }
    }

    fn login_form(&self, screen: &Value, view: &mut View) -> Page {
        let fields = vec![
            kit::field("TextField", "kuma_url", "URL", screen, json!(text(screen, "url")), json!({"placeholder": "https://status.example.com"})),
            kit::field("TextField", "kuma_username", "Username", screen, json!(""), json!({})),
            kit::field("PasswordField", "kuma_password", "Password", screen, json!(""), json!({})),
            kit::field("TextField", "kuma_2fa", "2FA Code", screen, json!(""), json!({"placeholder": "Only if your account uses it"})),
            kit::describe("", "The password is used once and not saved. Leave the name and password empty if your server has its login switched off."),
        ];
        let submit = view.submit("Log In", "login", Value::Null);
        Page::new("Log In to Uptime Kuma", kit::form(fields, vec![submit]))
    }

    async fn log_in(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (user, password, code) = (text(form, "kuma_username").trim(), text(form, "kuma_password"), text(form, "kuma_2fa").trim());
        let url = api::address(text(form, "kuma_url"), "Uptime Kuma").ok();
        let mut errors = vec![];
        if url.is_none() {
            errors.push(("kuma_url", "Enter the whole address, starting with http:// or https://".to_owned()));
        }
        if user.is_empty() && !password.is_empty() {
            errors.push(("kuma_username", "Enter the user name".to_owned()));
        }
        if password.is_empty() && !user.is_empty() {
            errors.push(("kuma_password", "Enter the password".to_owned()));
        }
        let failed = |screen: &mut Value, errors: &[(&str, String)]| {
            let fault = kit::invalid(screen, payload, errors);
            // A code works only once.
            screen["values"]["kuma_2fa"] = json!("");
            fault
        };
        let Some(url) = url.filter(|_| errors.is_empty()) else { return Err(failed(screen, &errors)) };
        let mut token = String::new();
        let mut entry = json!({"url": url, "token": ""});
        if user.is_empty() {
            // Only a server without a login shows its monitors now.
            board(&entry).await.map_err(|fault| failed(screen, &[("kuma_username", fault.message)]))?;
        } else {
            let mut socket = Socket::open(&url).await.map_err(|error| failed(screen, &[("kuma_url", error)]))?;
            let sent = vec![json!({"username": user, "password": password, "token": code})];
            let answer = async { let number = socket.emit("login", sent).await?; socket.answer(number).await };
            let answer = answer.await.map_err(|error| failed(screen, &[("kuma_url", error)]))?;
            socket.close().await;
            if answer["tokenRequired"] == true {
                return Err(failed(screen, &[("kuma_2fa", "Enter the code of your authenticator app".into())]));
            }
            if answer["ok"] != true {
                let field = if answer["msg"] == "authInvalidToken" { "kuma_2fa" } else { "kuma_password" };
                return Err(failed(screen, &[(field, reason(&answer))]));
            }
            token.push_str(text(&answer, "token"));
            if token.is_empty() {
                return Err(failed(screen, &[("kuma_url", "Uptime Kuma sent no login token.".into())]));
            }
            let sealed = secret::seal(&token).ok_or_else(|| Fault::titled("Not Saved", "The login could not be encrypted on this computer."))?;
            entry["token"] = json!(sealed);
        }
        keep(ctx, entry).await?;
        if screen["above"] == true {
            return Ok(After::Done("Logged in".into(), String::new()));
        }
        *screen = json!({"kind": ""});
        Ok(After::Changed("Logged in".into(), String::new()))
    }
}

impl App for Kuma {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "login" || screen["fresh"].take() == true {
            return Ok(());
        }
        let account = account(ctx).await?;
        if text(&account, "url").is_empty() {
            *screen = json!({"kind": "login"});
            return Ok(());
        }
        let monitors = board(&account).await?;
        screen["url"] = account["url"].clone();
        if text(screen, "kind") == "monitor" {
            let found = monitors.into_iter().find(|m| m["id"] == screen["monitor"]["id"]);
            screen["monitor"] = found.ok_or_else(|| Fault::titled("Monitor Not Found", "This monitor was deleted in Uptime Kuma."))?;
        } else {
            screen["rows"] = json!(monitors);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "login" => self.login_form(screen, view),
            "monitor" => self.details(screen, view),
            _ => self.list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = ui::clean_line(text(&data, "name"), 200);
        match verb {
            "login" => self.log_in(ctx, payload, screen).await,
            "logout" => {
                if !kit::confirm(ctx, "Log out of Uptime Kuma?", "The saved address and login will be deleted from this computer.", "Log Out").await? {
                    return Ok(After::Stay);
                }
                keep(ctx, json!({})).await?;
                *screen = json!({"kind": "login"});
                Ok(After::Said("Logged out".into(), String::new()))
            }
            "pause" | "resume" => {
                let pause = verb == "pause";
                if pause && !kit::confirm(ctx, "Pause this monitor?", &format!("Uptime Kuma stops checking \"{name}\" and sends no alerts for it."), "Pause").await? {
                    return Ok(After::Stay);
                }
                let mut socket = connect(&account(ctx).await?).await?;
                let number: u64 = text(&data, "id").parse().map_err(|_| "This monitor has no number.")?;
                let event = if pause { "pauseMonitor" } else { "resumeMonitor" };
                let sent = async { let number = socket.emit(event, vec![json!(number)]).await?; socket.answer(number).await };
                let answer = sent.await.map_err(|error: String| Fault::titled("No Answer from Uptime Kuma", format!("{error} The change may still have gone through; refresh and look.")))?;
                socket.close().await;
                if answer["ok"] != true {
                    return Err(Fault::titled("Not Changed", reason(&answer)));
                }
                Ok(After::Changed(if pause { "Monitor paused" } else { "Monitor resumed" }.into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Kuma, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_fill_the_board() {
        let mut board = Board::default();
        board.take("monitorList", &[json!({"7": {"id": 7, "name": "Сайт", "active": 1, "tags": [{"name": "prod", "value": ""}, {"name": "зона", "value": "eu"}]}, "8": {"id": 8, "active": false}})]);
        assert!(!board.complete());
        for key in [json!("7"), json!(8)] {
            board.take("heartbeatList", &[key.clone(), json!([{"status": 1, "ping": 9}, {"status": 0, "ping": null, "time": "2026-01-01 10:00:00.123", "msg": "timeout"}])]);
            board.take("uptime", &[key, json!(720), json!(0.99551)]);
        }
        board.take("uptime", &[json!(7), json!("1y"), json!(0.1)]);
        board.take("avgPing", &[json!(99), json!(1)]);
        board.take("heartbeat", &[]);
        assert!(board.complete());
        let first = &board.monitors[0];
        assert_eq!((state(first), beats(first, 5).as_str(), percent(&first["month"]).as_str()), ("down", "🟩🟥", "99.55%"));
        assert_eq!(first["tags"], json!(["prod", "зона: eu"]));
        assert_eq!(state(&board.monitors[1]), "paused");
        board.take("heartbeat", &[json!({"monitorID": 7, "status": 1, "ping": 12.4})]);
        assert_eq!((state(&board.monitors[0]), millis(&board.monitors[0]["last"]["ping"]).as_str()), ("up", "12 ms"));
        board.take("monitorList", &[json!({"7": {"id": 7, "name": "Новый", "active": true}})]);
        assert!(board.complete() && text(&board.monitors[0], "name") == "Новый");
    }

    #[test]
    fn times_without_a_zone_are_utc() {
        let expected = Utc.with_ymd_and_hms(2026, 1, 1, 10, 0, 0).unwrap().with_timezone(&Local).format("%b %-d, %Y %H:%M:%S").to_string();
        assert_eq!(checked("2026-01-01 10:00:00.123"), expected);
        assert_eq!(checked("soon"), "");
        assert_eq!(joined([(String::new(), "a"), ("5 ms".into(), "last")]), "5 ms (last)");
    }
}
