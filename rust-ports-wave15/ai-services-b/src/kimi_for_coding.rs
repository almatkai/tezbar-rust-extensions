//! Kimi for Coding: how much of the weekly and short-term quota is used, and when it resets.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const USAGE: &str = "https://api.kimi.com/coding/v1/usages";
const TITLE: &str = "Kimi for Coding Usage";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => ("refresh".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_else(|| ("refresh".to_owned(), Value::Null)),
        _ => return Ok(sdk::unchanged()),
    };
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        _ => {}
    }
    let hint = "Create a key in the Kimi for Coding console and add it as \"API Key\" in the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "Kimi for Coding", &[("apiKey", "API key")], hint) {
        return Ok(screen);
    }
    let key = kit::preference(payload, "apiKey");
    let usage = kit::call(Request::get(USAGE).bearer(&key), &[&key]).await;
    Ok(match usage {
        Ok(data) if data["usage"].is_object() || data["user"].is_object() || data["limits"].is_array() => usage_view(state, &data),
        Ok(_) => kit::trouble(state, TITLE, "Could not load your usage", "Kimi sent an answer Tezbar could not read", false),
        Err(reason) => kit::trouble(state, TITLE, "Could not load your usage", &reason, false),
    })
}

/// `LEVEL_ADVANCED` → `Advanced`.
fn readable(raw: &str, prefix: &str) -> String {
    let words = raw.trim_start_matches(prefix).replace('_', " ").to_lowercase();
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// `(how much is used, how much is left)`; the numbers arrive as text, and zero is left out.
fn quota(detail: &Value) -> (String, String) {
    let limit = kit::number(&detail["limit"]).filter(|n| *n > 0.0);
    let (used, left) = (kit::number(&detail["used"]), kit::number(&detail["remaining"]));
    let Some(limit) = limit else {
        return (format!("{} used", used.unwrap_or(0.0)), String::new());
    };
    let used = used.or(left.map(|left| limit - left)).unwrap_or(0.0).max(0.0);
    let left = left.unwrap_or(limit - used).max(0.0);
    let share = |n: f64| format!("{:.0}%", n / limit * 100.0);
    let counts = if limit == 100.0 { String::new() } else { format!(" ({used} of {limit})") };
    (format!("{} used{counts}", share(used)), format!("{} left", share(left)))
}

/// "5 hours" for 300 minutes.
fn window(value: &Value) -> String {
    let count = kit::number(&value["duration"]).unwrap_or(0.0);
    let seconds = match ui::text(value, "timeUnit") {
        "TIME_UNIT_SECOND" => 1.0,
        "TIME_UNIT_MINUTE" => 60.0,
        "TIME_UNIT_HOUR" => 3600.0,
        "TIME_UNIT_DAY" => 86400.0,
        other => return format!("{count} {}", readable(other, "TIME_UNIT_").to_lowercase()).trim().to_owned(),
    };
    let total = count * seconds;
    let units = [(86400.0, "day"), (3600.0, "hour"), (60.0, "minute"), (1.0, "second")];
    let (size, name) = units.into_iter().find(|(size, _)| total >= *size && total % size == 0.0).unwrap_or((1.0, "second"));
    let count = total / size;
    format!("{count} {name}{}", if count == 1.0 { "" } else { "s" })
}

fn usage_view(state: &mut Value, data: &Value) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let mut number = 0;
    let mut row = |view: &mut View, title: &str, texts: &[&str]| {
        number += 1;
        let texts: Vec<String> = texts.iter().map(|t| ui::clean_line(t, 200)).collect();
        let copy = view.act("Copy Value", "copy", texts.join(", "));
        let mut item = ui::list_item(&format!("row-{number}"), title, "", None, vec![refresh.clone(), copy]);
        kit::accessories(&mut item, &texts.iter().map(String::as_str).collect::<Vec<_>>());
        item
    };
    let mut usage = |view: &mut View, title: String, detail: &Value| {
        let (used, left) = quota(detail);
        let mut rows = vec![row(view, "Usage", &[&used, &left])];
        if let Some(time) = kit::local_time(&detail["resetTime"]) {
            rows.push(row(view, "Resets", &[&time]));
        }
        ui::section(&title, rows)
    };
    let mut sections = vec![];
    if data["usage"].is_object() {
        sections.push(usage(&mut view, "Weekly Usage".into(), &data["usage"]));
    }
    for limit in kit::list(&data["limits"]).iter().take(20) {
        sections.push(usage(&mut view, format!("Limit per {}", window(&limit["window"])), &limit["detail"]));
    }
    let user = &data["user"];
    let facts = [
        ("Membership", readable(ui::text(&user["membership"], "level"), "LEVEL_")),
        ("Region", readable(ui::text(user, "region"), "REGION_")),
        ("User ID", ui::text(user, "userId").to_owned()),
        ("Business ID", ui::text(user, "businessId").to_owned()),
    ];
    let account: Vec<Value> =
        facts.iter().filter(|(_, text)| !text.is_empty()).map(|(title, text)| row(&mut view, title, &[text])).collect();
    if !account.is_empty() {
        sections.push(ui::section("Account", account));
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No usage yet", "Kimi reports no quota for this key.", std::slice::from_ref(&refresh)));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter", "actionIds": [refresh]}), sections);
    kit::show(view, state, TITLE, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotas_are_shares_of_the_limit() {
        let pair = |v: Value| quota(&v);
        assert_eq!(pair(json!({"limit": "100", "used": "42", "remaining": "58"})), ("42% used".into(), "58% left".into()));
        assert_eq!(pair(json!({"limit": "2048", "used": "512"})), ("25% used (512 of 2048)".into(), "75% left".into()));
        assert_eq!(pair(json!({"limit": "100", "remaining": "100"})), ("0% used".into(), "100% left".into()));
        assert_eq!(pair(json!({"limit": 100, "remaining": 10})), ("90% used".into(), "10% left".into()));
        assert_eq!(pair(json!({"limit": "0", "used": "3"})), ("3 used".into(), String::new()));
        assert_eq!(pair(Value::Null).0, "0 used");
    }

    #[test]
    fn windows_use_the_largest_whole_unit() {
        let text = |n: Value, unit: &str| window(&json!({"duration": n, "timeUnit": format!("TIME_UNIT_{unit}")}));
        assert_eq!(text(json!(300), "MINUTE"), "5 hours");
        assert_eq!(text(json!("1"), "DAY"), "1 day");
        assert_eq!(text(json!(90), "SECOND"), "90 seconds");
        assert_eq!(text(json!(2), "MONTH"), "2 month");
        assert_eq!(window(&Value::Null), "0");
    }

    #[test]
    fn constants_become_words() {
        assert_eq!(readable("LEVEL_ADVANCED", "LEVEL_"), "Advanced");
        assert_eq!(readable("", "LEVEL_"), "");
    }
}
