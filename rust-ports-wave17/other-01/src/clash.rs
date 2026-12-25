//! Clash: watches and controls Clash (or mihomo) through its own HTTP controller.
//!
//! The addresses and secrets of the controllers are kept encrypted. A secret is only sent to the
//! controller it belongs to and never shown.
use crate::kit::{self, array, copy, danger, refresh, text, After, App, Fault, View};
use crate::{secrets, stream};
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SAVED: &str = "backends";
const LOCAL: &str = "http://127.0.0.1:9090";
const NONE: &str = "Add the controller of your Clash first. Its address is the external-controller setting of Clash, usually 127.0.0.1:9090.";
const GROUPS: [&str; 5] = ["Selector", "URLTest", "Fallback", "LoadBalance", "Relay"];
const MODES: [(&str, &str, &str); 4] = [
    ("rule", "Rule", "The rules decide for each connection"),
    ("global", "Global", "Everything goes through the GLOBAL proxy"),
    ("direct", "Direct", "Nothing goes through a proxy"),
    ("script", "Script", "A script decides; not every Clash has this mode"),
];
const LEVELS: [(&str, &str); 4] = [("debug", "Debug"), ("info", "Info"), ("warning", "Warning"), ("error", "Error")];
const SCREENS: [(&str, &str, &str, &str); 7] = [
    ("overview", "Overview", "Speed, totals and connections", "Circle"),
    ("mode", "Mode", "Rule, global or direct", "Gear"),
    ("proxies", "Proxies", "Groups and the proxy each one uses", "Globe"),
    ("rules", "Rules", "Which traffic goes where", "TextDocument"),
    ("connections", "Connections", "What is connected right now", "Link"),
    ("logs", "Logs", "Messages as they come", "Terminal"),
    ("backends", "Backends", "The Clash controllers you use", "Folder"),
];
/// How many messages of the log are kept.
const LINES: usize = 100;

/// The saved controllers, read once.
static BACKENDS: Mutex<Option<Value>> = Mutex::new(None);
/// What arrives without being asked for, by the id in the state of the screen that shows it.
static LIVE: LazyLock<Mutex<HashMap<String, Arc<Mutex<Live>>>>> = LazyLock::new(Mutex::default);

struct Live {
    up: u64,
    down: u64,
    logs: VecDeque<(String, String)>,
    fault: Option<String>,
    /// When a screen last looked. Nobody tells a background task that its screen was left.
    seen: Instant,
}

#[derive(Clone)]
struct Backend {
    url: String,
    secret: String,
}

struct Clash;

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The address of a controller without a slash at its end.
fn controller(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    let url = url::Url::parse(&kit::web_url(&full)?).ok()?;
    (url.query().is_none() && url.fragment().is_none()).then(|| url.as_str().trim_end_matches('/').to_owned())
}

fn bytes(count: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut value, mut unit) = (count as f64, 0);
    while value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let digits = if unit == 0 || value >= 99.95 { 0 } else { 1 };
    format!("{value:.digits$} {}", UNITS[unit])
}

async fn backends(ctx: &ExtensionContext) -> Result<Value, String> {
    if let Some(known) = locked(&BACKENDS).clone() {
        return Ok(known);
    }
    let read = secrets::load(ctx, SAVED).await?;
    Ok(locked(&BACKENDS).insert(read).clone())
}

/// Changes the saved controllers. `{"used": address, "all": {address: secret}}`.
async fn change(ctx: &ExtensionContext, change: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), String> {
    let new = secrets::update(ctx, SAVED, move |saved| {
        if !saved["all"].is_object() {
            *saved = json!({"used": "", "all": {}});
        }
        change(saved);
        Ok(saved.clone())
    });
    let new = new.await?;
    *locked(&BACKENDS) = Some(new);
    Ok(())
}

async fn used(ctx: &ExtensionContext) -> Result<Backend, Fault> {
    let saved = backends(ctx).await?;
    let url = text(&saved, "used");
    match saved["all"][url].as_str() {
        Some(secret) => Ok(Backend { url: url.to_owned(), secret: secret.to_owned() }),
        None => Err(NONE.into()),
    }
}

impl Backend {
    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut request = web::Request::new(method, format!("{}{path}", self.url)).allow_http().timeout(8).limit(16 * 1024 * 1024);
        if !self.secret.is_empty() {
            request = request.bearer(&self.secret);
        }
        if let Some(body) = body {
            request = request.body(web::Body::Json(body));
        }
        let reply = request.send().await.map_err(|why| match why.starts_with("Could not reach") {
            true => "Clash does not answer. Check that it runs, and its address under Backends.".to_owned(),
            false => why,
        })?;
        match reply.status {
            401 | 403 => Err("Clash refused the secret. Open Backends and add this controller again with the right one.".into()),
            _ if reply.ok() && reply.body.is_empty() => Ok(Value::Null),
            _ if reply.ok() => Ok(reply.json()?),
            status => {
                let said = ui::clean_line(text(&reply.json().unwrap_or_default(), "message"), 200);
                Err(format!("Clash answered with HTTP {status}. {said}").trim_end().into())
            }
        }
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.ask(Method::GET, path, None).await
    }
}

/// One line of a stream.
fn take(live: &mut Live, line: &str) {
    let Ok(line) = serde_json::from_str::<Value>(line) else { return };
    if line["payload"].is_string() {
        live.logs.push_front((text(&line, "type").to_owned(), ui::bounded(text(&line, "payload"), 2000)));
        live.logs.truncate(LINES);
    } else {
        live.up = line["up"].as_u64().unwrap_or_default();
        live.down = line["down"].as_u64().unwrap_or_default();
    }
}

/// Reads a stream of the controller, again after it broke, until no screen looks any more.
async fn follow(backend: Backend, path: String, id: String, live: Arc<Mutex<Live>>) {
    let left = || locked(&live).seen.elapsed() > Duration::from_secs(20);
    while !left() {
        let opened = stream::open(Method::GET, &format!("{}{path}", backend.url), &backend.secret, None, true).await;
        let why = match opened {
            Ok(response) if response.status().is_success() => {
                locked(&live).fault = None;
                let mut lines = stream::Lines::new(response);
                loop {
                    tokio::select! {
                        line = lines.next() => match line {
                            Ok(Some(line)) => take(&mut locked(&live), &line),
                            Ok(None) => break "Clash ended the connection.".to_owned(),
                            Err(why) => break why,
                        },
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    }
                    if left() {
                        break String::new();
                    }
                }
            }
            Ok(response) => format!("Clash answered with HTTP {}.", response.status().as_u16()),
            Err(why) => why,
        };
        {
            let mut live = locked(&live);
            (live.up, live.down, live.fault) = (0, 0, Some(why));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    locked(&LIVE).remove(&id);
}

/// The stream of a screen, started when there is none.
fn live(ctx: &ExtensionContext, backend: &Backend, path: &str, screen: &mut Value) -> Result<Arc<Mutex<Live>>, Fault> {
    let source = json!([backend.url, path]);
    if let Some(found) = locked(&LIVE).get(text(screen, "live")).filter(|_| screen["source"] == source).cloned() {
        locked(&found).seen = Instant::now();
        return Ok(found);
    }
    let id = kit::new_id()?;
    let new = Arc::new(Mutex::new(Live { up: 0, down: 0, logs: VecDeque::new(), fault: None, seen: Instant::now() }));
    let mut all = locked(&LIVE);
    all.remove(text(screen, "live"));
    all.insert(id.clone(), new.clone());
    drop(all);
    ctx.spawn(follow(backend.clone(), path.to_owned(), id.clone(), new.clone()))?;
    screen["live"] = json!(id);
    screen["source"] = source;
    Ok(new)
}

/// The groups in the order of the configuration, which only the GLOBAL group knows.
fn groups(proxies: &Value) -> Vec<Value> {
    let order = array(&proxies["GLOBAL"]["all"]);
    let place = |name: &str| order.iter().position(|known| known == name).unwrap_or(usize::MAX);
    let all = proxies.as_object().into_iter().flatten().filter(|(_, proxy)| GROUPS.contains(&text(proxy, "type")));
    let mut found: Vec<(usize, Value)> = all.map(|(name, proxy)| (place(name), json!({"name": name, "type": proxy["type"], "now": text(proxy, "now")}))).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| text(&a.1, "name").cmp(text(&b.1, "name"))));
    found.into_iter().map(|(_, group)| group).collect()
}

/// The members of a group with the last measured delay, 0 for one that did not answer.
fn members(proxies: &Value, group: &str) -> Vec<Value> {
    let member = |name: &Value| {
        let proxy = &proxies[name.as_str()?];
        let delay = array(&proxy["history"]).last().map(|last| last["delay"].clone()).unwrap_or_default();
        Some(json!({"name": name, "type": text(proxy, "type"), "delay": delay}))
    };
    array(&proxies[group]["all"]).iter().filter_map(member).collect()
}

fn connection(raw: &Value) -> Value {
    let about = &raw["metadata"];
    let host = [text(about, "host"), text(about, "destinationIP")].into_iter().find(|host| !host.is_empty()).unwrap_or("unknown");
    let chains: Vec<&str> = array(&raw["chains"]).iter().filter_map(Value::as_str).collect();
    let rule = match text(raw, "rulePayload") {
        "" => text(raw, "rule").to_owned(),
        payload => format!("{} ({payload})", text(raw, "rule")),
    };
    json!({
        "id": kit::id(&raw["id"]), "place": format!("{host}:{}", kit::id(&about["destinationPort"])), "address": text(about, "destinationIP"),
        "chains": chains.join(" / "), "rule": rule, "kind": format!("{} ({})", text(about, "type"), text(about, "network")),
        "process": text(about, "process"), "source": text(about, "sourceIP"), "since": kit::stamp(text(raw, "start")),
        "up": raw["upload"].as_u64().unwrap_or_default(), "down": raw["download"].as_u64().unwrap_or_default(),
    })
}

impl Clash {
    async fn fetch(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let backend = used(ctx).await?;
        match text(screen, "kind") {
            "overview" => {
                let live = live(ctx, &backend, "/traffic", screen)?;
                let all = backend.get("/connections").await?;
                let now = locked(&live);
                let count = array(&all["connections"]).len();
                screen["rows"] = json!([now.up, now.down, all["uploadTotal"], all["downloadTotal"], count]);
                screen["memory"] = all["memory"].clone();
            }
            "mode" => screen["mode"] = json!(text(&backend.get("/configs").await?, "mode").to_lowercase()),
            "proxies" => screen["rows"] = json!(groups(&backend.get("/proxies").await?["proxies"])),
            "group" => {
                let all = backend.get("/proxies").await?["proxies"].take();
                let name = text(screen, "name").to_owned();
                if !all[&name].is_object() {
                    return Err("Clash has no group with this name any more".into());
                }
                screen["now"] = all[&name]["now"].clone();
                screen["type"] = all[&name]["type"].clone();
                screen["all"] = json!(members(&all, &name));
            }
            "rules" => {
                screen["all"] = json!(kit::rows(&backend.get("/rules").await?["rules"])?);
            }
            "connections" => {
                let mut all: Vec<Value> = array(&backend.get("/connections").await?["connections"]).iter().map(connection).collect();
                all.sort_by(|a, b| text(a, "place").cmp(text(b, "place")).then_with(|| text(a, "id").cmp(text(b, "id"))));
                screen["all"] = json!(all);
            }
            "logs" => {
                let level = Some(text(screen, "level")).filter(|level| !level.is_empty()).unwrap_or("info").to_owned();
                let live = live(ctx, &backend, &format!("/logs?level={level}"), screen)?;
                let now = locked(&live);
                if let Some(why) = now.fault.as_ref().filter(|_| now.logs.is_empty()) {
                    return Err(format!("The messages could not be read. {why}").into());
                }
                screen["rows"] = now.logs.iter().map(|(level, line)| json!({"level": level, "line": line})).collect();
            }
            _ => {}
        }
        Ok(())
    }

    fn filter(&self, screen: &mut Value) {
        match text(screen, "kind") {
            "group" => kit::narrow(screen, |row, query| kit::contains(query, &[text(row, "name")])),
            "rules" => kit::narrow(screen, |row, query| kit::contains(query, &[text(row, "type"), text(row, "payload"), text(row, "proxy")])),
            "connections" => kit::narrow(screen, |row, query| kit::contains(query, &[text(row, "place"), text(row, "address"), text(row, "process")])),
            _ => {}
        }
    }

    fn draw_overview(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let again = refresh(view);
        let value = |at: usize| screen["rows"][at].as_u64().unwrap_or_default();
        let mut lines = vec![
            ("Upload", format!("{}/s", bytes(value(0))), "Upload"),
            ("Download", format!("{}/s", bytes(value(1))), "Download"),
            ("Upload Total", bytes(value(2)), "Upload"),
            ("Download Total", bytes(value(3)), "Download"),
            ("Active Connections", value(4).to_string(), "Link"),
        ];
        if let Some(memory) = screen["memory"].as_u64().filter(|memory| *memory > 0) {
            lines.push(("Memory", bytes(memory), "Circle"));
        }
        let row = |(index, (title, value, icon)): (usize, (&str, String, &str))| {
            let mut row = kit::row(&format!("o{index}"), title, "", vec![kit::note(value)], vec![again.clone()]);
            row["props"]["icon"] = json!(icon);
            row
        };
        lines.into_iter().enumerate().map(row).collect()
    }

    fn draw_mode(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let again = refresh(view);
        MODES.iter().map(|(mode, title, about)| {
            let active = screen["mode"] == *mode;
            let mut actions = vec![again.clone()];
            if !active {
                actions.insert(0, view.action("Use This Mode", "mode", *mode));
            }
            let mut row = kit::row(mode, title, about, if active { vec![kit::tag("Current", "green")] } else { vec![] }, actions);
            row["props"]["icon"] = json!(if active { "Checkmark" } else { "Circle" });
            row
        }).collect()
    }

    fn draw_group(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let again = refresh(view);
        array(&screen["rows"]).iter().enumerate().map(|(index, row)| {
            let name = text(row, "name");
            let active = row["name"] == screen["now"];
            let mut actions = vec![copy(view, "Copy Name", name, "Name copied"), again.clone()];
            if !active && screen["type"] == "Selector" {
                actions.insert(0, view.action("Use This Proxy", "select", name));
            }
            let mut notes = match row["delay"].as_u64() {
                Some(0) => vec![kit::note("No answer")],
                Some(delay) => vec![kit::note(format!("{delay} ms"))],
                None => vec![],
            };
            if active {
                notes.push(kit::tag("Current", "green"));
            }
            let mut item = kit::row(&format!("m{index}"), name, text(row, "type"), notes, actions);
            item["props"]["icon"] = json!(if active { "Checkmark" } else { "Circle" });
            item
        }).collect()
    }

    fn draw_connections(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let details = screen["details"] == true;
        let toggle = view.action(if details { "Show Traffic" } else { "Show Rules" }, "details", Value::Null);
        let again = refresh(view);
        array(&screen["rows"]).iter().map(|row| {
            let place = text(row, "place");
            let number = |name: &str| bytes(row[name].as_u64().unwrap_or_default());
            let (about, notes) = match details {
                true => (text(row, "rule"), vec![kit::note(text(row, "process")), kit::note(text(row, "since")), kit::tag(text(row, "kind"), "blue")]),
                false => (text(row, "chains"), vec![kit::note(format!("{} ↓  {} ↑", number("down"), number("up")))]),
            };
            kit::row(text(row, "id"), place, about, notes, vec![toggle.clone(), copy(view, "Copy Address", place, "Address copied"), again.clone()])
        }).collect()
    }

    fn draw_backends(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let add = view.action("Add a Backend", "push", json!({"kind": "form"}));
        let mut rows = vec![];
        for row in array(&screen["rows"]) {
            let url = text(row, "url");
            let active = row["used"] == true;
            let mut actions = vec![];
            if !active {
                actions.push(view.action("Use This Backend", "use", url));
            }
            actions.extend([copy(view, "Copy Address", url, "Address copied"), add.clone(), danger(view, "Remove Backend…", "remove", url)]);
            let mut notes = vec![kit::note(if row["secret"] == true { "With a secret" } else { "No secret" })];
            if active {
                notes.push(kit::tag("Current", "green"));
            }
            let mut item = kit::row(url, url, "", notes, actions);
            item["props"]["icon"] = json!(if active { "Checkmark" } else { "Circle" });
            rows.push(item);
        }
        let mut last = kit::row("add", "Add a Backend", "", vec![], vec![add]);
        last["props"]["icon"] = json!("Plus");
        let any = !rows.is_empty();
        rows.push(last);
        if any {
            let wipe = danger(view, "Remove All Backends…", "wipe", Value::Null);
            let mut wipe = kit::row("wipe", "Remove All Backends", "", vec![], vec![wipe]);
            wipe["props"]["icon"] = json!("Trash");
            rows.push(wipe);
        }
        rows
    }

    async fn add(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        let url = controller(kit::typed(payload, "url")).ok_or("Enter the address of the controller, such as http://127.0.0.1:9090")?;
        let secret = kit::typed(payload, "secret").to_owned();
        if !secret.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("The secret has characters that cannot be sent".into());
        }
        let backend = Backend { url: url.clone(), secret: secret.clone() };
        if let Err(fault) = backend.get("/version").await {
            let sure = kit::confirm(ctx, "Save this backend anyway?", &format!("{url} did not work. {}", fault.message), "Save").await?;
            if !sure {
                return Ok(After::Redraw);
            }
        }
        change(ctx, move |saved| {
            saved["used"] = json!(url);
            saved["all"][url] = json!(secret);
        })
        .await?;
        Ok(After::Done("Backend saved and in use".into()))
    }
}

impl App for Clash {
    fn home(&self, command: &str) -> Value {
        if command == "mode" { json!({"kind": "mode"}) } else { json!({"kind": "home"}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        screen["missing"] = json!(false);
        match kind.as_str() {
            "form" => return Ok(()),
            "home" => {
                screen["used"] = json!(used(ctx).await.map(|backend| backend.url).unwrap_or_default());
                return Ok(());
            }
            "backends" => {
                let saved = backends(ctx).await?;
                let row = |(url, secret): (&String, &Value)| json!({"url": url, "used": saved["used"] == *url, "secret": secret != ""});
                screen["rows"] = saved["all"].as_object().into_iter().flatten().map(row).collect();
                return Ok(());
            }
            _ => {}
        }
        if used(ctx).await.is_err_and(|fault| fault.message == NONE) {
            screen["missing"] = json!(true);
            return Ok(());
        }
        screen["server"] = json!(matches!(kind.as_str(), "group" | "rules" | "connections"));
        screen["polls"] = json!(matches!(kind.as_str(), "overview" | "connections" | "logs"));
        if !kit::only_searching(screen) {
            self.fetch(ctx, screen).await?;
        }
        self.filter(screen);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = text(screen, "kind");
        if screen["missing"] == true {
            let add = view.action("Add a Backend", "push", json!({"kind": "form"}));
            return ("Clash".into(), kit::list(vec![ui::empty("List.EmptyView", "No Backend Yet", NONE, &[add])], json!({})));
        }
        if kind == "form" {
            let fields = vec![
                kit::field("TextField", "url", "Address", json!({"defaultValue": LOCAL, "required": true})),
                kit::field("PasswordField", "secret", "Secret", json!({"placeholder": "Only if your Clash has one"})),
                kit::describe("", "Both are in the configuration of Clash: external-controller and secret."),
            ];
            return ("Add a Backend".into(), kit::form("Add a Backend", fields, vec![view.submit("Save Backend", "add", Value::Null)]));
        }
        let title = SCREENS.iter().find(|(known, ..)| *known == kind).map_or("Clash", |(_, title, ..)| title);
        let again = refresh(view);
        let (rows, props) = match kind {
            "home" => {
                let row = |(kind, title, about, icon): &(&str, &str, &str, &str)| {
                    let about = if *kind == "backends" && !text(screen, "used").is_empty() { text(screen, "used") } else { about };
                    let mut row = kit::row(kind, title, about, vec![], vec![view.action(&format!("Show {title}"), "push", json!({"kind": kind}))]);
                    row["props"]["icon"] = json!(icon);
                    row
                };
                (SCREENS.iter().map(row).collect(), json!({}))
            }
            "overview" => (self.draw_overview(screen, view), json!({})),
            "mode" => (self.draw_mode(screen, view), json!({})),
            "backends" => (self.draw_backends(screen, view), json!({})),
            "proxies" => {
                let row = |(index, row): (usize, &Value)| {
                    let name = text(row, "name");
                    let actions = vec![view.action("Show Proxies", "push", json!({"kind": "group", "name": name})), again.clone()];
                    kit::row(&format!("g{index}"), name, text(row, "type"), vec![kit::note(text(row, "now"))], actions)
                };
                (array(&screen["rows"]).iter().enumerate().map(row).collect(), json!({"searchBarPlaceholder": "Search groups"}))
            }
            "group" => (self.draw_group(screen, view), kit::searched("Search proxies", screen["more"] == true)),
            "rules" => {
                let row = |(index, row): (usize, &Value)| {
                    let payload = text(row, "payload");
                    let title = if payload.is_empty() { "Everything else" } else { payload };
                    let actions = vec![copy(view, "Copy Rule", &format!("{},{payload},{}", text(row, "type"), text(row, "proxy")), "Rule copied"), again.clone()];
                    kit::row(&format!("r{index}"), title, text(row, "proxy"), vec![kit::tag(text(row, "type"), "blue")], actions)
                };
                (array(&screen["rows"]).iter().enumerate().map(row).collect(), kit::searched("Search rules", screen["more"] == true))
            }
            "connections" => (self.draw_connections(screen, view), kit::searched("Search by host, address or program", screen["more"] == true)),
            _ => {
                let level = Some(text(screen, "level")).filter(|level| !level.is_empty()).unwrap_or("info");
                let levels = view.dropdown("Level", level, "level", LEVELS.into_iter());
                let row = |(index, row): (usize, &Value)| {
                    let color = match text(row, "level") {
                        "error" => "red",
                        "warning" => "orange",
                        _ => "blue",
                    };
                    let line = text(row, "line");
                    kit::row(&format!("l{index}"), line, "", vec![kit::tag(text(row, "level"), color)], vec![copy(view, "Copy Message", line, "Message copied"), again.clone()])
                };
                let rows = array(&screen["rows"]).iter().enumerate().map(row).collect();
                (rows, json!({"searchBarPlaceholder": "Search messages", "searchBarAccessory": levels}))
            }
        };
        let name = if kind == "group" { text(screen, "name") } else { title };
        if rows.is_empty() {
            let (title, body) = match (kind, text(screen, "query").trim()) {
                ("logs", _) => ("No Messages Yet", "New messages appear here as Clash writes them."),
                (_, "") => ("Nothing Here", "Clash has nothing to show here."),
                _ => ("Nothing Found", "Try other words."),
            };
            return (name.into(), kit::list(vec![ui::empty("List.EmptyView", title, body, &[again])], props));
        }
        (name.into(), kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "mode" => {
                used(ctx).await?.ask(Method::PATCH, "/configs", Some(json!({"mode": value}))).await?;
                Ok(After::Changed(format!("Mode: {}", MODES.iter().find(|(mode, ..)| *mode == value).map_or("", |(_, title, _)| title))))
            }
            "select" => {
                let path = format!("/proxies/{}", enc(text(screen, "name")));
                used(ctx).await?.ask(Method::PUT, &path, Some(json!({"name": value}))).await?;
                Ok(After::Changed(format!("Now using {}", ui::clean_line(&value, 200))))
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "level" => {
                let level = text(&payload["formValues"], "value");
                if LEVELS.iter().any(|(known, _)| *known == level) && screen["level"] != level {
                    screen["level"] = json!(level);
                    return Ok(After::Reload);
                }
                Ok(After::Redraw)
            }
            "add" => self.add(ctx, payload).await,
            "use" => {
                change(ctx, move |saved| saved["used"] = json!(value)).await?;
                Ok(After::Changed("Backend in use".into()))
            }
            "remove" => {
                if !kit::confirm(ctx, "Remove this backend?", &format!("Tezbar forgets {value} and its secret. Clash itself does not change."), "Remove").await? {
                    return Ok(After::Redraw);
                }
                change(ctx, move |saved| {
                    if let Some(all) = saved["all"].as_object_mut() {
                        all.remove(&value);
                    }
                    if saved["used"] == value {
                        saved["used"] = json!("");
                    }
                })
                .await?;
                Ok(After::Changed("Backend removed".into()))
            }
            "wipe" => {
                if !kit::confirm(ctx, "Remove all backends?", "Tezbar forgets every address and secret. Clash itself does not change.", "Remove All").await? {
                    return Ok(After::Redraw);
                }
                secrets::remove(ctx, SAVED).await?;
                *locked(&BACKENDS) = None;
                Ok(After::Changed("All backends removed".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        let ids: Vec<&str> = array(&state["stack"]).iter().map(|screen| text(screen, "live")).collect();
        locked(&LIVE).retain(|id, _| !ids.contains(&id.as_str()));
    }
    kit::serve(&Clash, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controllers_are_plain_web_addresses() {
        assert_eq!(controller(" 127.0.0.1:9090 ").as_deref(), Some("http://127.0.0.1:9090"));
        assert_eq!(controller("https://a.example/clash/").as_deref(), Some("https://a.example/clash"));
        for bad in ["", "file:///x", "http://u:p@a.example", "http://a.example/?x=1", "http://a b"] {
            assert_eq!(controller(bad), None, "{bad}");
        }
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!([0, 999, 1000, 1536, 99_960, 999_600, 5_000_000_000].map(bytes), ["0 B", "999 B", "1.0 KB", "1.5 KB", "100 KB", "1.0 MB", "5.0 GB"]);
        assert!(bytes(u64::MAX).ends_with(" TB"));
    }

    #[test]
    fn groups_follow_the_order_of_the_configuration() {
        let all = json!({
            "A": {"type": "URLTest", "now": "x"}, "GLOBAL": {"type": "Selector", "all": ["B", "A", "x"]},
            "B": {"type": "Selector", "all": ["x", "gone"]}, "x": {"type": "Vmess", "history": [{"delay": 5}, {"delay": 0}]},
        });
        assert_eq!(groups(&all).iter().map(|g| text(g, "name")).collect::<Vec<_>>(), ["B", "A", "GLOBAL"]);
        assert_eq!(members(&all, "B"), [json!({"name": "x", "type": "Vmess", "delay": 0}), json!({"name": "gone", "type": "", "delay": null})]);
        assert!(groups(&json!(null)).is_empty() && members(&json!([]), "B").is_empty());
    }

    #[test]
    fn streams_change_the_state_and_junk_does_not() {
        let mut live = Live { up: 1, down: 1, logs: VecDeque::new(), fault: None, seen: Instant::now() };
        take(&mut live, "{\"up\":10,\"down\":20}");
        take(&mut live, "junk");
        assert_eq!((live.up, live.down), (10, 20));
        for n in 0..150 {
            take(&mut live, &json!({"type": "info", "payload": format!("line {n}")}).to_string());
        }
        assert_eq!((live.logs.len(), live.logs[0].1.as_str(), live.up), (LINES, "line 149", 10));
    }

    #[test]
    fn a_connection_without_a_host_has_its_address() {
        let row = connection(&json!({"id": "1", "metadata": {"host": "", "destinationIP": "1.2.3.4", "destinationPort": "443", "network": "tcp", "type": "HTTP"}, "chains": ["n", "g"], "rule": "Match", "upload": 5}));
        assert_eq!((text(&row, "place"), text(&row, "chains"), text(&row, "rule"), &row["up"]), ("1.2.3.4:443", "n / g", "Match", &json!(5)));
        assert_eq!(text(&connection(&json!(null)), "place"), "unknown:");
    }
}
