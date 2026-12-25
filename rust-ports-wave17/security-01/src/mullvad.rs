//! Mullvad VPN: checks the connection, chooses the server and turns the VPN on and off.
//!
//! The check asks Mullvad's own service; everything else is done by the `mullvad` program that
//! comes with the app.
use crate::{
    shared::{self, Step},
    tools::{self, Output, Setup},
};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const CHECK: &str = "https://am.i.mullvad.net/json";
const DOWNLOAD: &str = "https://mullvad.net/download/vpn";
const MISSING: &str = "The Mullvad VPN app is not installed. Get it from mullvad.net and try again.";
const LIMIT: Duration = Duration::from_secs(15);

// ---- The mullvad program ----

fn program() -> Option<PathBuf> {
    let mut folders = tools::folders();
    if cfg!(all(windows, not(feature = "fixture-network"))) {
        // The installer adds this folder to the PATH, but a running app does not notice.
        folders.extend(std::env::var_os("ProgramFiles").map(|all| PathBuf::from(all).join("Mullvad VPN").join("resources")));
    }
    if cfg!(all(target_os = "macos", not(feature = "fixture-network"))) {
        folders.push("/Applications/Mullvad VPN.app/Contents/Resources".into());
    }
    tools::find("mullvad", &folders)
}

async fn mullvad(args: &[&str]) -> Result<Output, String> {
    let output = tools::run(&program().ok_or(MISSING)?, args, Setup::default(), LIMIT).await?;
    if output.ok { Ok(output) } else { Err(format!("Mullvad reported a problem: {}", output.reason("no reason was given"))) }
}

/// "Connected", "Disconnected", "Connecting", "Blocked" …
fn condition(status: &str) -> &str {
    status.lines().map(str::trim).find(|line| !line.is_empty()).and_then(|line| line.split([' ', ':', '.']).next()).unwrap_or_default()
}

async fn change(command: &str) -> Result<&'static str, String> {
    let status = mullvad(&["status"]).await?;
    let (connected, disconnected) = match condition(&tools::plain(&status.stdout)) {
        "Connected" => (true, false),
        "Disconnected" => (false, true),
        _ => (false, false),
    };
    Ok(match command {
        "connect" if connected => "Mullvad is already connected",
        "disconnect" if disconnected => "Mullvad is already disconnected",
        // Reconnecting while disconnected does nothing.
        "reconnect" if disconnected => "Mullvad is not connected",
        "connect" => mullvad(&["connect"]).await.map(|_| "Mullvad is connecting")?,
        "disconnect" => mullvad(&["disconnect"]).await.map(|_| "Mullvad is disconnected")?,
        "reconnect" => mullvad(&["reconnect"]).await.map(|_| "Mullvad is reconnecting")?,
        _ => return Err("Unknown command".into()),
    })
}

// ---- The relay list ----

/// "Tirana (tia) @ 41.3°N, 19.8°W" is the name and the code of a place.
fn place(line: &str) -> Option<(&str, &str)> {
    let end = line.find(')')?;
    let start = line[..end].rfind('(')?;
    let (name, code) = (line[..start].trim(), line[start + 1..end].trim());
    (!name.is_empty() && safe(code)).then_some((name, code))
}

/// Codes and host names as Mullvad uses them; nothing else reaches the program.
fn safe(code: &str) -> bool {
    !code.is_empty() && !code.starts_with('-') && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
}

/// The cities, each with its country and servers. Tabs show the level of a line.
fn cities(list: &str) -> Vec<Value> {
    type Place<'a> = Option<(&'a str, &'a str)>;
    let (mut out, mut servers): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    let (mut country, mut city): (Place, Place) = (None, None);
    let mut close = |country: Place, city: Place, servers: &mut Vec<Value>| {
        if let (Some(country), Some(city)) = (country, city) {
            let key = format!("{} {}", country.1, city.1);
            out.push(json!({"id": key, "country": country.0, "city": city.0, "servers": std::mem::take(servers)}));
        }
        servers.clear();
    };
    for line in list.lines().filter(|line| !line.trim().is_empty()) {
        match line.chars().take_while(|c| *c == '\t').count() {
            0 => {
                close(country, city, &mut servers);
                (country, city) = (place(line), None);
            }
            1 => {
                close(country, city, &mut servers);
                city = place(line);
            }
            _ => {
                let line = line.trim();
                let name = line.split_whitespace().next().unwrap_or_default();
                if city.is_some() && safe(name) {
                    let about = line.rsplit_once(" - ").map_or("", |(_, about)| about);
                    servers.push(json!({"name": name, "about": ui::clean_line(about, 120)}));
                }
            }
        }
    }
    close(country, city, &mut servers);
    out
}

fn by_rank<'a>(rows: &'a [Value], key: &str, visits: &Value) -> Vec<&'a Value> {
    let mut sorted: Vec<&Value> = rows.iter().collect();
    // The sort keeps Mullvad's order among those that were never used.
    sorted.sort_by(|a, b| shared::rank(visits, ui::text(b, key)).total_cmp(&shared::rank(visits, ui::text(a, key))));
    sorted
}

// ---- Check Connection ----

fn connection(state: &mut Value, about: &Value) -> Value {
    let mut view = ui::View::default();
    let again = view.action("Refresh", "refresh", Value::Null);
    let connected = about["mullvad_exit_ip"] == true;
    let mut rows = vec![];

    let text = if connected { "You are connected to Mullvad" } else { "You are not connected to Mullvad" };
    let server = [shared::show(&about["mullvad_exit_ip_hostname"]), shared::show(&about["mullvad_server_type"])].join(" ");
    let mut actions = view.link_actions("Open Connection Check", "Copy Page Address", "https://mullvad.net/check");
    actions.push(view.action("Copy Report as JSON", "copy", serde_json::to_string_pretty(about).unwrap_or_default()));
    actions.push(again.clone());
    rows.push(shared::row("status", text, server.trim(), if connected { "🔒" } else { "🔓" }, &[], &actions));

    let ip = shared::show(&about["ip"]);
    if !ip.is_empty() {
        let actions = [view.action("Copy IP Address", "copy", ip.as_str()), again.clone()];
        rows.push(shared::row("ip", &ip, &shared::show(&about["organization"]), "🌐", &["IP address".into()], &actions));
    }

    let place: Vec<String> = ["city", "country"].iter().map(|key| shared::show(&about[*key])).filter(|text| !text.is_empty()).collect();
    if !place.is_empty() {
        let place = place.join(", ");
        let mut actions = vec![];
        if let (Some(latitude), Some(longitude)) = (about["latitude"].as_f64(), about["longitude"].as_f64()) {
            actions.push(view.action("Open in OpenStreetMap", "open", format!("https://www.openstreetmap.org/?mlat={latitude}&mlon={longitude}#map=10/{latitude}/{longitude}")));
            actions.push(view.action("Open in Google Maps", "open", format!("https://www.google.com/maps/search/?api=1&query={latitude}%2C{longitude}")));
        }
        actions.extend([view.action("Copy Location", "copy", place.as_str()), again.clone()]);
        rows.push(shared::row("place", &place, "", "📍", &["Location".into()], &actions));
    }

    if let Some(listed) = about["blacklisted"]["blacklisted"].as_bool() {
        let on: Vec<String> = shared::list(&about["blacklisted"]["results"]).iter().filter(|entry| entry["blacklisted"] == true).map(|entry| shared::show(&entry["name"])).collect();
        let text = if listed { "Your IP address is on a blocklist" } else { "Your IP address is on no blocklist" };
        rows.push(shared::row("blocked", text, &on.join(", "), if listed { "⚠️" } else { "✅" }, &[], &[again]));
    }
    shared::finish(state, view, "Mullvad Connection", ui::node("List", json!({}), rows))
}

async fn check(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => Ok(reply),
        Step::Verb(..) => Ok(sdk::unchanged()),
        Step::Show { .. } => Ok(match Request::get(CHECK).timeout(15).json().await {
            Ok(about) if about.is_object() => connection(state, &about),
            Ok(_) => shared::failed(state, "The connection could not be checked", "Mullvad sent an answer that Tezbar cannot read"),
            Err(reason) => shared::failed(state, "The connection could not be checked", &reason),
        }),
    }
}

// ---- Select Location ----

async fn locations(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let list = match mullvad(&["relay", "list"]).await {
        Ok(output) => cities(&tools::plain(&output.stdout)),
        Err(reason) if reason == MISSING => {
            let mut view = ui::View::default();
            let actions = [view.action("Open Download Page", "open", DOWNLOAD), view.action("Refresh", "refresh", Value::Null)];
            return shared::notice(state, view, "Mullvad is missing", MISSING, &actions, None);
        }
        Err(reason) => return shared::failed(state, "The locations could not be read", &reason),
    };
    let visits = shared::visits(ctx).await;
    let mut view = ui::View::default();
    let again = view.action("Refresh", "refresh", Value::Null);
    if list.is_empty() {
        return shared::notice(state, view, "No locations", "Mullvad has not loaded its servers yet. Open the app once, then refresh.", &[again], None);
    }
    let screen = shared::top(state);
    let mut rows = vec![];
    if let Some(id) = screen["city"].as_str() {
        let Some(city) = list.iter().find(|city| city["id"] == id) else {
            return shared::notice(state, view, "This location is gone", "Go back and choose another one.", &[again], None);
        };
        for server in by_rank(shared::list(&city["servers"]), "name", &visits) {
            let name = ui::text(server, "name");
            let mut actions = vec![view.action("Use This Server", "use", json!({"city": id, "server": name})), view.action("Copy Server Name", "copy", name)];
            if shared::rank(&visits, name) > 0.0 {
                actions.push(view.action("Reset Ranking", "reset", json!([name])));
            }
            rows.push(shared::row(name, name, &shared::show(&server["about"]), "🖥️", &[], &actions));
        }
        let root = ui::node("List", json!({"searchBarPlaceholder": "Search servers"}), rows);
        let mut reply = shared::finish(state, view, &format!("Servers in {}", shared::show(&city["city"])), root);
        // This screen has no search of its own.
        reply["root"]["props"]["filtering"] = json!(true);
        reply["root"]["props"]["__hasServerSearch"] = json!(false);
        return reply;
    }
    for city in by_rank(&list, "id", &visits) {
        let id = ui::text(city, "id");
        let servers = shared::list(&city["servers"]);
        let mut actions = vec![view.action("Use This Location", "use", json!({"city": id})), view.action("Choose a Server", "push", json!({"city": id})), again.clone()];
        let ranked: Vec<&str> = std::iter::once(id).chain(servers.iter().map(|server| ui::text(server, "name"))).filter(|key| shared::rank(&visits, key) > 0.0).collect();
        if !ranked.is_empty() {
            actions.push(view.action("Reset Ranking", "reset", json!(ranked)));
        }
        rows.push(shared::row(id, &shared::show(&city["city"]), &shared::show(&city["country"]), "📍", &[shared::count(servers.len(), "server")], &actions));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search cities and countries"}), rows);
    shared::finish(state, view, "Select Location", root)
}

async fn choose(ctx: &ExtensionContext, payload: &Value, data: &Value) -> Result<String, String> {
    let id = ui::text(data, "city");
    let mut server = ui::text(data, "server").to_owned();
    if server.is_empty() && shared::checked(payload, "selectByRanking") {
        let visits = shared::visits(ctx).await;
        let list = cities(&tools::plain(&mullvad(&["relay", "list"]).await?.stdout));
        let servers = list.iter().find(|city| city["id"] == id).map(|city| shared::list(&city["servers"])).unwrap_or_default();
        let best = by_rank(servers, "name", &visits).first().map(|server| ui::text(server, "name").to_owned());
        server = best.filter(|name| shared::rank(&visits, name) > 0.0).unwrap_or_default();
    }
    let parts: Vec<&str> = if server.is_empty() { id.split(' ').collect() } else { vec![&server] };
    if !parts.iter().all(|part| safe(part)) {
        return Err("This location cannot be used".into());
    }
    let args: Vec<&str> = ["relay", "set", "location"].into_iter().chain(parts).collect();
    mullvad(&args).await?;
    shared::visit(ctx, id).await;
    if !server.is_empty() {
        shared::visit(ctx, &server).await;
    }
    Ok(if server.is_empty() { "Location changed".into() } else { format!("Location changed to {server}") })
}

async fn select(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let done = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => String::new(),
        Step::Verb(verb, data) => match verb.as_str() {
            "use" => choose(ctx, payload, &data).await?,
            "reset" => {
                let keys = shared::list(&data).iter().filter_map(Value::as_str).map(str::to_owned).collect();
                shared::forget_visits(ctx, keys).await?;
                "Ranking reset".into()
            }
            _ => return Ok(sdk::unchanged()),
        },
    };
    let reply = locations(ctx, state).await;
    Ok(if done.is_empty() { reply } else { shared::say(reply, &done) })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "mullvad" => check(ctx, op, payload, state).await,
        "selectLocation" => select(ctx, op, payload, state).await,
        _ if op == "extension:run-command" => Ok(sdk::no_view(change(command).await?)),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "Albania (al)\n\tTirana (tia) @ 41.32795°N, 19.81902°W\n\t\tal-tia-wg-003 (31.171.153.66, 2a04::f001) - WireGuard, hosted by iRegister (rented)\n\t\tal-tia-wg-004 (31.171.154.50) - hosted by X\n\nUSA (us)\n\tNew York, NY (nyc) @ 40°N\n\t\tus-nyc-wg-301 (1.2.3.4)\n\t\t--evil (1.1.1.1)\n\tEmpty (emp)\n";

    #[test]
    fn the_relay_list_is_read() {
        let cities = cities(LIST);
        let ids: Vec<&str> = cities.iter().map(|city| ui::text(city, "id")).collect();
        assert_eq!(ids, ["al tia", "us nyc", "us emp"]);
        assert_eq!((ui::text(&cities[1], "city"), ui::text(&cities[1], "country")), ("New York, NY", "USA"));
        assert_eq!(cities[0]["servers"], json!([{"name": "al-tia-wg-003", "about": "WireGuard, hosted by iRegister (rented)"}, {"name": "al-tia-wg-004", "about": "hosted by X"}]));
        assert_eq!(shared::list(&cities[1]["servers"]).len(), 1);
    }

    #[test]
    fn an_unknown_list_gives_nothing() {
        for text in ["", "no relays", "\t\tal-tia-wg-003 (1.1.1.1)", "Страна\n\tГород ()\n\t\tx", ")(\n\t)("] {
            assert!(cities(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn the_condition_is_the_first_word() {
        assert_eq!(condition("\nConnected to se-got-wg-001\nVisible"), "Connected");
        assert_eq!(condition("Disconnected\n"), "Disconnected");
        assert_eq!(condition("Blocked: offline"), "Blocked");
        assert_eq!(condition(""), "");
    }

    #[test]
    fn used_places_come_first() {
        let rows = [json!({"id": "a"}), json!({"id": "b"}), json!({"id": "c"})];
        let visits = json!({"c": {"points": 2.0, "at": shared::now()}, "b": {"points": 1.0, "at": shared::now()}});
        let order: Vec<&str> = by_rank(&rows, "id", &visits).iter().map(|row| ui::text(row, "id")).collect();
        assert_eq!(order, ["c", "b", "a"]);
    }
}
