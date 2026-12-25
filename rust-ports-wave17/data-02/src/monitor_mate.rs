//! Watches whether servers answer on a port, and remembers the last thirty checks of each.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{fmt::Write, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "monitor-mate";
const KEPT: usize = 30;
const PORTS: [(&str, u16); 33] = [
    ("http", 80), ("https", 443), ("ftp", 21), ("ssh", 22), ("telnet", 23), ("smtp", 25), ("dns", 53), ("dhcp", 67), ("tftp", 69), ("http-alt", 8080), ("pop3", 110),
    ("imap", 143), ("ldap", 389), ("https-alt", 8443), ("microsoft-ds", 445), ("mysql", 3306), ("postgresql", 5432), ("mssql", 1433), ("rdp", 3389), ("vnc", 5900), ("snmp", 161), ("snmp-trap", 162),
    ("ntp", 123), ("netbios-ns", 137), ("netbios-dgm", 138), ("netbios-ssn", 139), ("ldaps", 636), ("kerberos", 88), ("kpasswd", 464), ("kadmin", 749), ("kpop", 1109), ("knetd", 2053), ("kshell", 544),
];

fn kind_of(port: &str) -> &'static str {
    let port = port.trim().parse().ok();
    PORTS.iter().find(|(_, known)| Some(*known) == port).map_or("other", |(name, _)| name)
}

/// The name to connect to. A pasted web address is accepted as well.
fn host(raw: &str) -> String {
    let host = match raw.contains("://").then(|| url::Url::parse(raw)) {
        Some(Ok(address)) => address.host_str().unwrap_or_default().to_owned(),
        _ => raw.to_owned(),
    };
    host.trim().trim_matches(['[', ']']).to_owned()
}

/// One check: whether something accepts a connection within five seconds.
async fn check(target: String, port: u16) -> Value {
    let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let host = host(&target);
    let connected = tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect((host.as_str(), port))).await;
    json!({"status": matches!(connected, Ok(Ok(_))), "timestamp": time})
}

fn port_of(resource: &Value) -> u16 {
    resource["port"].as_u64().and_then(|port| u16::try_from(port).ok()).unwrap_or(0)
}

/// Adds a check to the history of a resource.
fn note(resource: &mut Value, result: Value) {
    let Some(fields) = resource.as_object_mut() else { return };
    let mut history = array(fields.get("history").unwrap_or(&Value::Null)).to_vec();
    history.push(result);
    let old = history.len().saturating_sub(KEPT);
    fields.insert("history".into(), history.split_off(old).into());
}

fn last(resource: &Value) -> &Value {
    array(&resource["history"]).last().unwrap_or(&Value::Null)
}

/// Saves a resource, in place of the one with the ID `edited`.
fn save(store: &mut Value, mut resource: Value, edited: Option<u64>) -> Result<(), String> {
    let mut all = array(&store["resources"]).to_vec();
    let same = |a: &Value, b: &Value| a["url"] == b["url"] && a["port"] == b["port"];
    if all.iter().any(|known| same(known, &resource) && known["id"].as_u64() != edited) {
        return Err("Resource with this URL and port already exists.".into());
    }
    match edited {
        Some(id) => {
            let old = all.iter_mut().find(|known| known["id"].as_u64() == Some(id)).ok_or("This resource was deleted in the meantime.")?;
            resource["id"] = json!(id);
            // The checks belong to the address. They stay when only the type changes.
            if same(old, &resource) {
                let result = last(&resource).clone();
                resource["history"] = old["history"].clone();
                note(&mut resource, result);
            }
            *old = resource;
        }
        None => {
            let next = all.iter().filter_map(|known| known["id"].as_u64()).max().unwrap_or(0).saturating_add(1);
            resource["id"] = json!(next);
            all.push(resource);
        }
    }
    *store = json!({"resources": all});
    Ok(())
}

/// Test builds make no sound. They note that one was asked for.
#[cfg(feature = "fixture-network")]
async fn alarm() {
    if let Some(path) = std::env::var_os("TEZBAR_PORT_SOUNDS") {
        let _ = tokio::fs::write(path, "alarm").await;
    }
}

/// The warning sound of the system. The original brings a sound file, which works on macOS only.
#[cfg(all(windows, not(feature = "fixture-network")))]
async fn alarm() {
    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(name: *const u16, module: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const SND_ALIAS: u32 = 0x1_0000;
    let play = || {
        let name: Vec<u16> = "SystemHand".encode_utf16().chain([0]).collect();
        // SAFETY: `name` ends with a zero and outlives the call, which returns after the sound.
        unsafe { PlaySoundW(name.as_ptr(), std::ptr::null_mut(), SND_ALIAS) };
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), tokio::task::spawn_blocking(play)).await;
}

#[cfg(all(not(windows), not(feature = "fixture-network")))]
async fn alarm() {
    let mut command = tokio::process::Command::new("/usr/bin/afplay");
    command.arg("/System/Library/Sounds/Sosumi.aiff").stdin(std::process::Stdio::null()).kill_on_drop(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), command.output()).await;
}

/// A bar for each check, the oldest on the left.
fn chart(history: &[Value]) -> String {
    let mut svg = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"600\" height=\"120\" viewBox=\"0 0 600 120\">");
    for (index, one) in history.iter().take(KEPT).enumerate() {
        let color = if one["status"] == true { "#30a46c" } else { "#e5484d" };
        let _ = write!(svg, "<rect x=\"{}\" y=\"10\" width=\"16\" height=\"100\" rx=\"3\" fill=\"{color}\"/>", index * 20 + 2);
    }
    svg.push_str("</svg>");
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

struct Mate {
    adding: bool,
    sound: bool,
}

fn new_form() -> Value {
    json!({"kind": "form", "type": "http", "port": "80", "round": 0})
}

fn state_icon(up: bool) -> Value {
    if up { kit::icon("circle-filled", "green") } else { kit::icon("xmark", "red") }
}

impl App for Mate {
    fn home(&self, _: &Value) -> Value {
        if self.adding { new_form() } else { kit::listing("list", json!({})) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        match text(screen, "kind") {
            "list" => screen["rows"] = store["resources"].clone(),
            "details" => screen["resource"] = array(&store["resources"]).iter().find(|one| one["id"] == screen["id"]).cloned().ok_or_else(|| Fault::titled("Not Found", "This resource was deleted."))?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "form" => draw_form(screen, view),
            "details" => draw_details(&screen["resource"], view),
            _ => draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "new" => Ok(After::Push(new_form())),
            "edit" => Ok(After::Push(json!({
                "kind": "form", "id": data["id"], "type": data["type"], "port": port_of(&data).to_string(), "round": 0, "values": {"url": data["url"]},
            }))),
            "type" => {
                let chosen = kit::given(payload, "value");
                screen["type"] = json!(chosen);
                if let Some((_, port)) = PORTS.iter().find(|(name, _)| *name == chosen) {
                    screen["port"] = json!(port.to_string());
                    // The app keeps what was typed into a field, so the new port needs a new field.
                    screen["round"] = json!(screen["round"].as_u64().unwrap_or(0).saturating_add(1));
                }
                Ok(After::Redraw)
            }
            "port" => {
                let typed = kit::given(payload, "value");
                let kind = kind_of(typed);
                screen["port"] = json!(typed);
                if screen["type"] == kind {
                    return Ok(After::Stay);
                }
                screen["type"] = json!(kind);
                Ok(After::Redraw)
            }
            "save" => self.save(ctx, payload, screen).await,
            "delete" => {
                let id = data["id"].as_u64();
                kit::change(ctx, STORE, move |store| {
                    let left: Vec<Value> = array(&store["resources"]).iter().filter(|one| one["id"].as_u64() != id).cloned().collect();
                    *store = json!({"resources": left});
                    Ok(())
                })
                .await?;
                let name = format!("{}:{}", text(&data, "url"), port_of(&data));
                if text(screen, "kind") == "details" { kit::done("Deleted Resource", name) } else { kit::changed("Deleted Resource", name) }
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Mate {
    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let field = port_field(screen);
        let (target, typed) = (kit::given(payload, "url"), kit::given(payload, &field));
        let port = typed.parse::<u16>().ok().filter(|port| *port > 0);
        screen["port"] = json!(typed);
        screen["type"] = json!(kit::given(payload, "type"));
        let mut errors = vec![];
        if target.is_empty() || target.len() > 2000 || host(target).is_empty() {
            errors.push(("url", "Invalid URL. Please enter a valid URL.".to_owned()));
        }
        if port.is_none() {
            errors.push((field.as_str(), "Invalid port. Please enter a valid port number.".to_owned()));
        }
        let Some(port) = port.filter(|_| errors.is_empty()) else { return Err(kit::invalid(screen, payload, &errors)) };
        kit::typed(screen, payload);
        let result = check(target.to_owned(), port).await;
        let up = result["status"] == true;
        let resource = json!({"url": target, "type": screen["type"], "port": port, "history": [result]});
        let edited = screen["id"].as_u64();
        kit::change(ctx, STORE, move |store| save(store, resource, edited)).await.map_err(|problem| Fault::titled("Not Saved", problem))?;
        if !up && self.sound {
            alarm().await;
        }
        let title = if edited.is_some() { "Updated Resource" } else { "Added Resource" };
        let message = format!("{target}:{port} is {}", if up { "up" } else { "not reachable" });
        if self.adding {
            return Ok(After::Next(kit::listing("list", json!({})), title.into(), message));
        }
        kit::done(title, message)
    }
}

/// The port has a new field after each choice of a type.
fn port_field(screen: &Value) -> String {
    format!("port{}", screen["round"].as_u64().unwrap_or(0))
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let title = if screen["id"].is_null() { "Add Resource" } else { "Update Resource" };
    let actions = vec![view.submit(title, "save", Value::Null)];
    let options: Vec<Value> = PORTS.iter().map(|(name, _)| json!([name, name])).chain([json!(["other", "Other"])]).collect();
    let (kind, port) = (kit::live(view, "type"), kit::live(view, "port"));
    let fields = vec![
        kit::field("TextField", "url", "Resource URL", screen, json!(""), json!({"placeholder": "example.com or 192.0.2.1"})),
        kit::field("Dropdown", "type", "Resource Type", screen, json!("http"), json!({"options": options, "value": screen["type"], "actionId": kind})),
        kit::field("TextField", &port_field(screen), "Port", screen, screen["port"].clone(), json!({"placeholder": "Port number", "actionId": port})),
    ];
    Page::new(title, kit::form(fields, actions))
}

fn draw_list(screen: &Value, view: &mut View) -> Page {
    let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |one| format!("{} {} {}", text(one, "url"), port_of(one), text(one, "type")));
    let mut rows = vec![];
    for one in found {
        let checked = last(one);
        let up = checked["status"] == true;
        let id = one["id"].to_string();
        let mut actions = vec![view.action("Details", "push", json!({"kind": "details", "id": one["id"]}))];
        actions.extend(manage(view, one));
        rows.push(
            Row {
                id: &id,
                title: text(one, "url"),
                subtitle: &format!("Port: {}", port_of(one)),
                icon: state_icon(up),
                accessories: vec![kit::note(format!("Last checked: {}", kit::ago(text(checked, "timestamp")))), kit::tag(if up { "Up" } else { "Down" }, if up { "green" } else { "red" })],
                actions,
            }
            .build(),
        );
    }
    if rows.is_empty() && !text(screen, "query").is_empty() {
        rows.push(kit::nothing(screen, "", "", &[]));
    } else if !hidden {
        let actions = vec![view.action("Add Resource", "new", Value::Null)];
        rows.push(Row { id: "add", title: "Add Resource", subtitle: "Add a new resource to monitor", icon: kit::icon("plus", "blue"), actions, ..Row::default() }.build());
    }
    Page::new("MonitorMate", kit::searchable(screen, "Search resources", hidden, rows))
}

fn manage(view: &mut View, one: &Value) -> [String; 3] {
    let data = json!({"id": one["id"], "url": one["url"], "type": one["type"], "port": one["port"]});
    [view.action("Edit", "edit", data.clone()), kit::danger(view, "Delete", "delete", data), kit::refresh(view)]
}

fn draw_details(one: &Value, view: &mut View) -> Page {
    let history = array(&one["history"]);
    let (name, checked) = (text(one, "url"), last(one));
    let up = checked["status"] == true;
    let time = |check: Option<&Value>| kit::moment(text(check.unwrap_or(&Value::Null), "timestamp"), kit::MINUTE);
    let markdown = format!(
        "## Resource {}\n\n![Status history]({})\n\nFrom {} to {}. Green: up, red: down.",
        ui::escape_markdown(name), chart(history), time(history.first()), time(history.last()),
    );
    let down = history.iter().filter(|check| check["status"] != true).count();
    let facts = vec![
        kit::fact("Resource URL", name),
        kit::fact("Port", port_of(one).to_string()),
        kit::fact("Type", text(one, "type")),
        kit::tagged("Current Status", if up { "Up" } else { "Down" }, if up { "green" } else { "red" }),
        kit::fact("Last Checked", kit::ago(text(checked, "timestamp"))),
        kit::Fact::Line,
        kit::fact("Status History", format!("Down in {down} of the last {} {}", kit::plural(history.len(), "check"), if down > 0 { "😟" } else { "😊" })),
    ];
    let actions = manage(view, one).to_vec();
    Page::new(format!("{name} Details"), kit::detail(&markdown, facts, actions))
}

/// Checks every resource at the same time.
async fn check_all(ctx: &ExtensionContext, sound: bool) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let targets: Vec<(String, u16)> = array(&store["resources"]).iter().map(|one| (text(one, "url").to_owned(), port_of(one))).collect();
    if targets.is_empty() {
        return Ok(sdk::no_view("No resources to check. Add one with the Add Resource command."));
    }
    let results = kit::fan_out(targets, 32, |(target, port)| async move { (check(target.clone(), port).await, target, port) }).await;
    let down: Vec<String> = results.iter().filter(|(result, ..)| result["status"] != true).map(|(_, target, port)| format!("{target}:{port}")).collect();
    let count = results.len();
    kit::change(ctx, STORE, move |store| {
        let mut all = array(&store["resources"]).to_vec();
        // The list may have changed while the checks ran.
        for (result, target, port) in results {
            if let Some(one) = all.iter_mut().find(|one| text(one, "url") == target && port_of(one) == port) {
                note(one, result);
            }
        }
        *store = json!({"resources": all});
        Ok(())
    })
    .await?;
    if down.is_empty() {
        return Ok(sdk::no_view(&if count == 1 { "The resource is up".to_owned() } else { format!("All {count} resources are up") }));
    }
    if sound {
        alarm().await;
    }
    let names = down.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    let rest = if down.len() > 3 { format!(" and {} more", down.len() - 3) } else { String::new() };
    Ok(sdk::no_view(&ui::clean_line(&format!("Not reachable: {names}{rest}"), 500)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let sound = payload["preferences"]["alertSound"] == true;
    if command == "check-status" {
        return if op == "extension:run-command" { check_all(ctx, sound).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Mate { adding: command == "add-resource", sound }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_have_types() {
        assert_eq!([kind_of("443"), kind_of(" 22 "), kind_of("81"), kind_of("порт"), kind_of("")], ["https", "ssh", "other", "other", "other"]);
        assert_eq!([host("https://user@example.com:8443/a?b"), host("[::1]"), host(" пример.рф "), host("https://")].map(String::from), ["example.com", "::1", "пример.рф", "https://"]);
    }

    #[test]
    fn a_history_keeps_thirty_checks() {
        let mut one = json!({"history": "damaged"});
        for number in 0..35 {
            note(&mut one, json!({"status": number % 2 == 0, "timestamp": number}));
        }
        let kept = array(&one["history"]);
        assert_eq!((kept.len(), &kept[0]["timestamp"], &last(&one)["timestamp"]), (30, &json!(5), &json!(34)));
        assert!(chart(kept).starts_with("data:image/svg+xml;base64,") && chart(&[]).len() > 30);
        assert_eq!(last(&json!(5)), &Value::Null);
    }

    #[test]
    fn addresses_are_unique() {
        let mut store = json!({});
        let one = |url: &str, port: u16| json!({"url": url, "port": port, "history": [{"status": true}]});
        save(&mut store, one("a", 80), None).unwrap();
        save(&mut store, one("a", 81), None).unwrap();
        assert!(save(&mut store, one("a", 80), None).is_err() && save(&mut store, one("a", 80), Some(2)).is_err());
        save(&mut store, one("a", 80), Some(1)).unwrap();
        save(&mut store, one("b", 81), Some(2)).unwrap();
        assert!(save(&mut store, one("c", 1), Some(9)).unwrap_err().contains("deleted"));
        let all = array(&store["resources"]);
        assert_eq!((all.len(), array(&all[0]["history"]).len(), array(&all[1]["history"]).len()), (2, 2, 1));
    }
}
