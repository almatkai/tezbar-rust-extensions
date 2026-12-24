//! IP Info: where an IP address is and who runs it, from ipinfo.io, with a local history.
use crate::shared::{self, list, ACT, RUN};
use serde_json::{json, Value};
use std::net::IpAddr;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const HISTORY: &str = "history";
const KEPT: usize = 200;

/// The flag of a two-letter country code.
fn flag(code: &str) -> String {
    if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
        return String::new();
    }
    code.to_ascii_uppercase().chars().filter_map(|c| char::from_u32(0x1F1E6 + c as u32 - 'A' as u32)).collect()
}

/// The small answer has "country_code", the full one a code in "country".
fn country_code(info: &Value) -> &str {
    match ui::text(info, "country_code") {
        "" => ui::text(info, "country"),
        code => code,
    }
}

fn country(info: &Value) -> String {
    let name = match ui::text(info, "country_name") {
        "" => ui::text(info, "country"),
        name => name,
    };
    format!("{} {}", ui::clean_line(name, 200), flag(country_code(info))).trim().to_owned()
}

fn pretty(info: &Value) -> String {
    serde_json::to_string_pretty(info).unwrap_or_default()
}

fn markdown(info: &Value) -> String {
    let place = ui::escape_markdown(&country(info));
    let place = if place.is_empty() { String::new() } else { format!("## {place}\n\n") };
    // Inside JSON every line starts with a space or a brace, so nothing can end the block early.
    let json = ui::bounded(&pretty(info), 64 * 1024);
    format!("# {}\n\n{place}```json\n{json}\n```\n", ui::escape_markdown(&ui::clean_line(ui::text(info, "ip"), 100)))
}

fn facts(info: &Value) -> Vec<(&'static str, String)> {
    let text = |key: &str| ui::text(info, key).to_owned();
    let network = [text("asn"), text("as_name")].join(" ").trim().to_owned();
    vec![
        ("IP address", text("ip")),
        ("Host name", text("hostname")),
        ("City", text("city")),
        ("Region", text("region")),
        ("Country", country(info)),
        ("Continent", text("continent")),
        ("Postal code", text("postal")),
        ("Coordinates", text("loc")),
        ("Time zone", text("timezone")),
        ("Provider", if network.is_empty() { text("org") } else { network }),
    ]
}

async fn ask(url: String, token: &str) -> Result<Value, Value> {
    let failed = |error: String| json!({"error": error});
    let reply = web::Request::get(url).header("Accept", "application/json").bearer(token).send().await.map_err(failed)?;
    if matches!(reply.status, 401 | 403) {
        return Err(json!({"error": "ipinfo.io rejected your API token. Check it in the extension settings.", "key": true}));
    }
    let data = reply.success().and_then(|reply| reply.json()).map_err(failed)?;
    match data["ip"].is_string() {
        true => Ok(data),
        false => Err(failed("ipinfo.io sent an answer this extension cannot read".into())),
    }
}

/// `None` asks about this computer's public address.
async fn lookup(token: &str, address: Option<IpAddr>) -> Value {
    if token.trim().is_empty() {
        return json!({"error": "Add your free ipinfo.io API token in the extension settings.", "key": true});
    }
    let small = |what: String| ask(format!("https://api.ipinfo.io/lite/{what}"), token);
    let result = match address {
        None => small("me".into()).await,
        Some(ip) => {
            // The full answer has only a country code; the small one knows the names.
            let (full, names) = tokio::join!(ask(format!("https://ipinfo.io/{ip}/json"), token), small(ip.to_string()));
            full.map(|mut info| {
                if let (Ok(names), false) = (names, info["bogon"] == true) {
                    for (from, to) in [("country", "country_name"), ("continent", "continent")] {
                        if names[from].is_string() {
                            info[to] = names[from].clone();
                        }
                    }
                }
                info
            })
        }
    };
    match result {
        Ok(info) => json!({"info": info}),
        Err(problem) => problem,
    }
}

/// A lookup of a chosen address, which is remembered.
async fn full(ctx: &ExtensionContext, token: &str, raw: &str) -> Value {
    let Ok(address) = raw.trim().parse::<IpAddr>() else {
        return json!({"error": "This is not an IP address. Type one like 8.8.8.8 or 2001:4860:4860::8888."});
    };
    let result = lookup(token, Some(address)).await;
    if result["info"].is_object() {
        let entry = json!({"info": result["info"], "timestamp": shared::now()});
        let _ = sdk::update_store(ctx, HISTORY, move |store| {
            let mut entries = vec![entry];
            entries.extend(list(&store["entries"]).iter().cloned());
            entries.truncate(KEPT);
            store["entries"] = json!(entries);
            Ok(())
        })
        .await;
    }
    result
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let result = &state["result"];
    let info = &result["info"];
    let back = state["before"].is_object().then(|| view.callback("back", Value::Null));
    let mut root = if info["bogon"] == true {
        let actions = [view.action("Copy IP", "copy", ui::text(info, "ip"))];
        let text = "This is a bogon address: it is private or reserved, so it has no place on the internet.";
        ui::node("List", json!({}), vec![ui::empty("List.EmptyView", ui::text(info, "ip"), text, &actions)])
    } else if info.is_object() {
        let mut actions = vec![
            view.action("Copy IP", "copy", ui::text(info, "ip")),
            view.action("Copy JSON", "copy", pretty(info)),
        ];
        if state["small"] == true {
            actions.push(view.action("Full IP Lookup", "full", ui::text(info, "ip")));
        }
        actions.push(view.action("Refresh", "refresh", Value::Null));
        let mut root = ui::node("Detail", json!({"markdown": markdown(info), "actionIds": actions}), vec![]);
        root["metadata"] = shared::facts("Detail", &facts(info));
        root
    } else {
        let key = result["key"] == true;
        let title = if key { "API token needed" } else { "Could not look up the address" };
        let child = shared::failure(&mut view, title, ui::text(result, "error"), "", key);
        ui::node("List", json!({}), vec![child])
    };
    if let Some(back) = back {
        root["props"]["backActionId"] = json!(back);
    }
    shared::finish(view, state, "IP Info", root)
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows: Vec<Value> = match sdk::read_store(ctx, HISTORY).await {
        Err(_) => vec![shared::failure(&mut view, "Could not read the history", "The history file is damaged.", "", false)],
        Ok(store) if list(&store["entries"]).is_empty() => {
            vec![ui::empty("List.EmptyView", "No history yet", "Addresses you look up will appear here.", &[])]
        }
        Ok(store) => {
            let rows = list(&store["entries"]).iter().enumerate().map(|(index, entry)| {
                let info = &entry["info"];
                let ip = ui::text(info, "ip");
                let actions = vec![
                    view.action("Copy IP", "copy", ip),
                    view.action("Copy JSON", "copy", pretty(info)),
                    view.action("Clear History", "clear", Value::Null),
                ];
                let when = shared::moment(&entry["timestamp"]);
                let mut row = ui::list_item(&index.to_string(), ip, &when, None, actions);
                row["children"] = json!([shared::side_panel(&ui::bounded(&markdown(info), 6000), &[])]);
                row
            });
            rows.collect()
        }
    };
    let filled = rows.iter().any(|row| row["type"] == "List.Item");
    let props = json!({"searchBarPlaceholder": "Search the history", "isShowingDetail": filled});
    shared::finish(view, state, "IP Info History", ui::node("List", props, rows))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let token = ui::text(&payload["preferences"], "apiToken");
    let asked = ui::text(&payload["argumentValues"], "ipAddress");
    let (verb, data) = match op {
        RUN => ("refresh".to_owned(), Value::Null),
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    if command == "history" {
        if verb == "clear" {
            if !shared::confirm(ctx, "Remove all addresses from the history?", "Clear History").await? {
                return Ok(sdk::unchanged());
            }
            let cleared = sdk::update_store(ctx, HISTORY, |store| {
                *store = json!({});
                Ok(())
            });
            cleared.await.map_err(|_| "The history could not be cleared")?;
        }
        return Ok(history(ctx, state).await);
    }
    match verb.as_str() {
        "full" => {
            let before = state["result"].take();
            let address = data.as_str().unwrap_or_default();
            *state = json!({"before": before, "address": address, "result": full(ctx, token, address).await});
        }
        "back" => *state = json!({"small": true, "result": state["before"].take()}),
        "refresh" if state["before"].is_object() => {
            let address = ui::text(state, "address").to_owned();
            state["result"] = full(ctx, token, &address).await;
        }
        "refresh" if command == "my-ip" => *state = json!({"small": true, "result": lookup(token, None).await}),
        "refresh" => *state = json!({"result": full(ctx, token, asked).await}),
        _ => {}
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_need_two_letters() {
        assert_eq!(flag("us"), "🇺🇸");
        for bad in ["", "U", "USA", "1A", "ж", "é"] {
            assert_eq!(flag(bad), "", "{bad}");
        }
    }

    #[test]
    fn both_kinds_of_answer_name_the_country() {
        assert_eq!(country(&json!({"country": "United States", "country_code": "US"})), "United States 🇺🇸");
        assert_eq!(country(&json!({"country": "US", "country_name": "United States"})), "United States 🇺🇸");
        assert_eq!(country(&json!({"country": "US"})), "US 🇺🇸");
        assert_eq!(country(&json!({})), "");
    }

    #[test]
    fn a_code_block_cannot_be_left() {
        let text = markdown(&json!({"ip": "1.1.1.1", "org": "a\n```\n# b"}));
        assert_eq!(text.lines().filter(|line| line.starts_with("```")).count(), 2, "{text}");
        assert!(text.starts_with("# 1\\.1\\.1\\.1\n\n```json\n"), "{text}");
    }
}
