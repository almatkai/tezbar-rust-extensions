//! Package Tracker: one parcel at any carrier, through the 17TRACK API.
//!
//! 17TRACK only answers for numbers that were registered with the account. A number that this
//! extension registered is removed there again once its information has arrived; a number that the
//! user registered elsewhere is never removed.
use crate::shared::{self, list, plain, Panel, Problem, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.17track.net/track/v2/";
/// Numbers that this extension registered and that wait for their information.
const STORE: &str = "registered";
const ALREADY_REGISTERED: i64 = -18019901;
const NOTHING_YET: i64 = -18019909;

async fn call(path: &str, number: &str, key: &str) -> Result<Value, Problem> {
    let reply = web::Request::post(format!("{API}{path}"), json!([{"number": number}])).header("17token", key).timeout(20).send().await?;
    let answer = shared::answer(reply, key)?;
    let data = answer["data"].clone();
    if data["accepted"].is_array() || data["rejected"].is_array() {
        return Ok(data);
    }
    // A refusal can also come with status 200.
    let said = shared::said(&json!({"data": data}), key).unwrap_or_else(|| "17TRACK sent an answer this extension cannot read".into());
    Err(Problem { text: said, key: matches!(answer["code"].as_i64(), Some(401 | 403)) })
}

/// The code and words of the first refused number.
fn refusal(data: &Value, key: &str) -> Option<(i64, String)> {
    let error = &list(&data["rejected"]).first()?["error"];
    let said = ui::clean_line(&ui::text(error, "message").replace(key, "***"), 300);
    Some((error["code"].as_i64().unwrap_or(0), if said.is_empty() { "17TRACK refused this number".into() } else { said }))
}

fn found(info: &Value) -> bool {
    list(&info["tracking"]["providers"]).iter().any(|provider| !list(&provider["events"]).is_empty())
}

async fn waiting(ctx: &ExtensionContext, number: &str) -> bool {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    list(&store["numbers"]).iter().any(|kept| kept == number)
}

async fn remember(ctx: &ExtensionContext, number: &str, waits: bool) -> Result<(), String> {
    let number = number.to_owned();
    let change = move |store: &mut Value| {
        let mut numbers: Vec<Value> = list(&store["numbers"]).iter().filter(|kept| **kept != number).cloned().collect();
        if waits {
            numbers.push(json!(number));
        }
        *store = json!({"numbers": numbers});
        Ok(())
    };
    sdk::update_store(ctx, STORE, change).await.map(|_| ())
}

async fn track(ctx: &ExtensionContext, payload: &Value) -> Result<Value, Problem> {
    let number = shared::argument(payload, "packageNumber").replace(' ', "").to_uppercase();
    let key = shared::secret(payload, "apiKey", "17TRACK", "api.17track.net")?;
    if number.is_empty() || number.len() > 50 || !number.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("This is not a tracking number. It has only letters, digits and dashes.".into());
    }
    let mut mine = waiting(ctx, &number).await;
    if !mine {
        match refusal(&call("register", &number, key).await?, key) {
            None => {
                mine = true;
                remember(ctx, &number, true).await?;
            }
            Some((ALREADY_REGISTERED, _)) => {}
            Some((_, said)) => return Err(format!("17TRACK says: {said}").into()),
        }
    }
    let answer = call("gettrackinfo", &number, key).await?;
    let info = match (refusal(&answer, key), list(&answer["accepted"]).first()) {
        (_, Some(accepted)) => accepted["track_info"].clone(),
        (None | Some((NOTHING_YET, _)), None) => Value::Null,
        (Some((_, said)), None) => return Err(format!("17TRACK says: {said}").into()),
    };
    if mine && found(&info) {
        // When the number stays there, the next visit tries again.
        if call("deletetrack", &number, key).await.is_ok() {
            let _ = remember(ctx, &number, false).await;
        }
    }
    Ok(json!({"number": number, "info": info}))
}

fn address(address: &Value) -> String {
    let parts = ["city", "state", "country"].map(|part| plain(&address[part]));
    parts.into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(", ")
}

/// "InTransit" as "In Transit".
fn spaced(text: &str) -> String {
    let mut words = String::new();
    for c in text.chars() {
        if c.is_uppercase() && !words.is_empty() && !words.ends_with([' ', '_']) {
            words.push(' ');
        }
        words.push(if c == '_' { ' ' } else { c });
    }
    words
}

fn markdown(info: &Value) -> String {
    let status = &info["latest_status"];
    let mut text = format!("# Status: {}", shared::safe(&spaced(ui::text(status, "status"))));
    let more = ui::text(status, "sub_status_descr");
    if !more.is_empty() {
        text.push_str(&format!("\n\n{}", shared::safe(more)));
    }
    for provider in list(&info["tracking"]["providers"]) {
        text.push_str(&format!("\n\n---\n\n## {}", shared::safe(ui::text(&provider["provider"], "name"))));
        let mut events: Vec<&Value> = list(&provider["events"]).iter().collect();
        let when = |event: &Value| ["time_utc", "time_iso"].iter().find_map(|key| chrono::DateTime::parse_from_rfc3339(ui::text(event, key)).ok());
        // Newest first; events without a time keep their order at the end.
        events.sort_by_key(|event| std::cmp::Reverse(when(event)));
        for event in events.into_iter().take(200) {
            let time = when(event).map(|time| shared::local(&time.to_rfc3339())).unwrap_or_default();
            let place = ui::clean_line(ui::text(event, "location"), 300);
            let heading: Vec<String> = [time, place].into_iter().filter(|part| !part.is_empty()).collect();
            let heading = if heading.is_empty() { "Unknown time".into() } else { heading.join(" - ") };
            text.push_str(&format!("\n\n### {}\n\n{}", shared::safe(&heading), shared::safe(ui::text(event, "description"))));
        }
    }
    text
}

fn panel(info: &Value) -> Panel {
    let (times, shipping) = (&info["time_metrics"], &info["shipping_info"]);
    let mut panel = Panel::detail();
    for (title, key) in [
        ("Days Since Ordered", "days_after_order"),
        ("Days in Transit", "days_of_transit"),
        ("Days Since Last Update", "days_after_last_update"),
    ] {
        panel.known(title, plain(&times[key]));
    }
    panel.gap();
    panel.text("From", address(&shipping["shipper_address"]));
    panel.text("To", address(&shipping["recipient_address"]));
    let expected = &times["estimated_delivery_date"];
    let date = |key: &str| ui::text(expected, key).get(..10).unwrap_or_default().to_owned();
    let (from, to) = (date("from"), date("to"));
    let tag = |name: &str, date: String| if date.is_empty() { date } else { format!("{name} {date}") };
    panel.tags("Estimated Delivery", [(tag("From", from), "purple"), (tag("Until", to), "blue")]);
    panel
}

fn show(state: &mut Value) -> Value {
    let data = state["result"]["data"].clone();
    if !data.is_object() {
        return shared::failure(state, "Track Parcel", "Could not track this parcel");
    }
    let number = ui::text(&data, "number");
    let mut view = ui::View::default();
    let actions = [
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open on 17TRACK", "open", format!("https://t.17track.net/en#nums={number}")),
        view.action("Copy Tracking Number", "copy", number),
    ];
    let root = if found(&data["info"]) {
        panel(&data["info"]).page(&markdown(&data["info"]), &actions)
    } else {
        let text = "17TRACK is still asking the carrier about this number. That takes from a few seconds to a few minutes. Choose Refresh to look again.";
        ui::node("Detail", json!({"markdown": format!("# No information yet\n\n{text}"), "actionIds": actions}), vec![])
    };
    shared::finish(view, state, number, root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        RUN => ("refresh".to_owned(), Value::Null),
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    if verb == "refresh" {
        *state = json!({"result": shared::outcome(track(ctx, payload).await)});
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_listed_newest_first() {
        let events = json!([
            {"time_utc": "2026-01-01T00:00:00Z", "description": "*Old*", "location": null},
            {"description": "No time"},
            {"time_utc": "2026-01-03T00:00:00Z", "description": "New", "location": "Oslo"},
        ]);
        let info = json!({"latest_status": {"status": "InTransit"}, "tracking": {"providers": [{"provider": {"name": "Post"}, "events": events}]}});
        let text = markdown(&info);
        let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part} in {text}"));
        assert!(text.starts_with("# Status: In Transit"), "{text}");
        assert!(at("## Post") < at("Oslo") && at("New") < at("\\*Old\\*") && at("\\*Old\\*") < at("### Unknown time"), "{text}");
        assert!(found(&info) && !found(&json!({"tracking": {"providers": [{"events": []}]}})) && !found(&Value::Null));
    }

    #[test]
    fn facts_survive_missing_parts() {
        assert_eq!(address(&json!({"city": "Oslo", "state": null, "country": "NO"})), "Oslo, NO");
        assert_eq!(address(&Value::Null), "");
        assert_eq!(spaced("InTransit_PickedUp"), "In Transit Picked Up");
        let page = panel(&json!({"time_metrics": {"days_of_transit": 3, "estimated_delivery_date": {"from": "ж"}}})).page("", &[]);
        let texts: Vec<_> = list(&page["metadata"]["children"]).iter().map(|row| ui::text(&row["props"], "text")).collect();
        assert_eq!(texts, ["-", "3", "-"]);
    }

    #[test]
    fn a_refusal_is_quoted_without_the_key() {
        let data = json!({"rejected": [{"number": "1", "error": {"code": -5, "message": "k1 is bad"}}]});
        assert_eq!(refusal(&data, "k1"), Some((-5, "*** is bad".into())));
        assert_eq!(refusal(&json!({"rejected": []}), "k"), None);
    }
}
