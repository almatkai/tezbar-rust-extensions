//! What the ten extensions of this lane share: host calls, screens and number and date texts.
use chrono::{DateTime, Local, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
/// Rows on one page of a long list.
pub const PAGE: usize = 100;

/// Waits a moment, so that typing a word sends one request instead of one per letter.
pub async fn pause() {
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// What the user typed or passed, as one short line.
pub fn term(raw: &str) -> String {
    ui::clean_line(raw, 400)
}

/// Asks before something that cannot be taken back. Anything but a clear yes is a no.
pub async fn confirm(ctx: &ExtensionContext, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": button,
        "message": message,
        "buttons": ["Cancel", button],
        "cancelId": 0,
        "defaultId": 0,
        "type": "warning",
        "primaryAction": {"title": button, "style": "destructive"},
    });
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

/// The verbs that mean the same in every extension; `None` for any other.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let value = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, value).await,
        "copy" => ui::copy_text(ctx, value, "Copied").await,
        "settings" => {
            let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await;
            reply.map(|_| sdk::unchanged())
        }
        _ => return None,
    })
}

pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// Adds a notice to a view that is being returned.
pub fn notify(mut reply: Value, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(message, "", success)["effects"].take();
    reply
}

/// A list whose rows the extension filters itself.
pub fn search_list(query: &str, placeholder: &str, rows: Vec<Value>) -> Value {
    let props = json!({
        "searchText": query,
        "searchBarPlaceholder": placeholder,
        "filtering": false,
        "__hasServerSearch": true,
    });
    ui::node("List", props, rows)
}

/// A failed load: the reason and a way to try again. With `settings`, those come first.
pub fn failure(view: &mut ui::View, title: &str, reason: &str, link: &str, settings: bool) -> Value {
    let mut actions = vec![];
    if settings {
        actions.push(view.action("Open Settings", "settings", Value::Null));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    if !link.is_empty() {
        actions.push(view.action("Open in Browser", "open", link));
    }
    ui::empty("List.EmptyView", title, reason, &actions)
}

/// A metadata panel. A row without a title is a separator; a row without a text is left out.
/// `kind` is "Detail" or "List.Item.Detail".
pub fn facts(kind: &str, rows: &[(&str, String)]) -> Value {
    let children = rows
        .iter()
        .filter(|(title, text)| title.is_empty() || !text.trim().is_empty())
        .map(|(title, text)| match title.is_empty() {
            true => ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![]),
            false => ui::node(
                &format!("{kind}.Metadata.Label"),
                json!({"title": title, "text": ui::clean_line(text, 2000)}),
                vec![],
            ),
        })
        .collect();
    ui::node(&format!("{kind}.Metadata"), json!({}), children)
}

/// The side panel of a list row.
pub fn side_panel(markdown: &str, rows: &[(&str, String)]) -> Value {
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !rows.is_empty() {
        panel["metadata"] = facts("List.Item.Detail", rows);
    }
    panel
}

/// The body of a web page. Sites answer 401 and 403 to programs they do not like, not to keys.
pub async fn page(url: &str) -> Result<web::Reply, String> {
    let reply = web::Request::get(url).header("Accept", "text/html").limit(8 * 1024 * 1024).follow().send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err("The site refused the request. Open the page in your browser instead.".into());
    }
    Ok(reply)
}

/// Groups digits in threes.
pub fn grouped(digits: &str, separator: char) -> String {
    let count = digits.chars().count();
    let mut out = String::with_capacity(digits.len() + count / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (count - index).is_multiple_of(3) {
            out.push(separator);
        }
        out.push(digit);
    }
    out
}

/// A count from a service, which may be missing: "1,234".
pub fn count(value: &Value) -> String {
    value.as_u64().map(|n| grouped(&n.to_string(), ',')).unwrap_or_else(|| "unknown".into())
}

/// "1.234,56", as amounts are written in Brazil and the Netherlands.
pub fn amount(raw: &str) -> Option<String> {
    let (whole, cents) = raw.trim().split_once('.').unwrap_or((raw.trim(), ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(cents) {
        return None;
    }
    let cents: String = cents.chars().chain("00".chars()).take(2).collect();
    Some(format!("{},{cents}", grouped(whole, '.')))
}

pub fn now() -> i64 {
    Utc::now().timestamp_millis()
}

/// A stored moment in local time.
pub fn moment(milliseconds: &Value) -> String {
    let time = milliseconds.as_i64().and_then(|ms| Local.timestamp_millis_opt(ms).single());
    time.map(|t| t.format("%b %-d, %Y, %H:%M").to_string()).unwrap_or_default()
}

/// A moment from a service in local time, or nothing when it is not a date.
pub fn local(raw: &str, format: &str) -> String {
    let time = DateTime::parse_from_rfc3339(raw);
    time.map(|t| t.with_timezone(&Local).format(format).to_string()).unwrap_or_default()
}

/// The day at the start of "2025-09-17T00:00:00", whatever follows it.
pub fn day(raw: &str) -> String {
    let date = raw.get(..10).and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    date.map(|d| d.format("%B %-d, %Y").to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped() {
        let cases = [("", ""), ("7", "7"), ("123", "123"), ("1234", "1,234"), ("152445165", "152,445,165")];
        for (raw, expected) in cases {
            assert_eq!(grouped(raw, ','), expected);
        }
        assert_eq!(count(&json!(12090695)), "12,090,695");
        assert_eq!(count(&Value::Null), "unknown");
    }

    #[test]
    fn amounts_use_a_decimal_comma() {
        assert_eq!(amount("120000000000.00").as_deref(), Some("120.000.000.000,00"));
        assert_eq!(amount("667").as_deref(), Some("667,00"));
        assert_eq!(amount("0.5").as_deref(), Some("0,50"));
        for bad in ["", "-1", "1e9", "ж", "1.2.3"] {
            assert_eq!(amount(bad), None, "{bad}");
        }
    }

    #[test]
    fn dates_that_are_not_dates_are_empty() {
        assert_eq!(day("2025-09-17T00:00:00.000"), "September 17, 2025");
        for bad in ["", "2025", "2025-13-40", "дата и время"] {
            assert_eq!(day(bad), "");
            assert_eq!(local(bad, "%Y"), "");
        }
        assert_eq!(moment(&json!(i64::MAX)), "");
    }

    #[test]
    fn panels_leave_out_what_is_unknown() {
        let panel = facts("Detail", &[("A", "1".into()), ("", String::new()), ("B", " ".into())]);
        let kinds: Vec<_> = list(&panel["children"]).iter().map(|c| ui::text(c, "type")).collect();
        assert_eq!(kinds, ["Detail.Metadata.Label", "Detail.Metadata.Separator"]);
    }
}