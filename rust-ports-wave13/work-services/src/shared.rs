//! Small pieces the five extensions of this lane have in common.
use chrono::{DateTime, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn pref(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

/// A string or number as text. Services are not consistent about the type of their ids.
pub fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// One path segment of a service address, so an id can never change the request's target.
pub fn segment(value: &str) -> String {
    sdk::encode_component(value)
}

/// Service messages are shown to the user: keep them short and never let a key through.
pub fn scrub(message: &str, secret: &str) -> String {
    let line = ui::clean_line(message, 400);
    match secret.trim() {
        "" => line,
        secret => line.replace(secret, "[hidden]"),
    }
}

pub async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    action: &str,
    destructive: bool,
) -> Result<bool, String> {
    let style = if destructive { "destructive" } else { "default" };
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": title,
                "message": message,
                "buttons": ["Cancel", action],
                "cancelId": 0,
                "defaultId": 0,
                "primaryAction": {"title": action, "style": style},
                "type": "warning",
            }),
        )
        .await?;
    Ok(reply["response"] == 1 || reply == true || reply["confirmed"] == true)
}

/// A finished view that the app should not poll.
pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_toast(mut reply: Value, success: bool, title: &str, message: &str) -> Value {
    reply["effects"] = json!([{
        "kind": "toast",
        "style": if success { "success" } else { "failure" },
        "title": title,
        "message": message,
    }]);
    reply
}

/// Shown when a key is missing: what to set, where to get it, and the way there.
pub fn setup(state: &mut Value, title: &str, text: &str, key_page: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let mut ids = vec![view.action("Open Settings", "settings", Value::Null)];
    if let Some(page) = key_page {
        ids.push(view.action("Get a Key", "open", page));
    }
    ids.push(view.action("Check Again", "refresh", Value::Null));
    let markdown = format!("# {title}\n\n{text}");
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    finish(view, state, title, root)
}

/// Shown when the service could not be read. Refresh repeats the attempt.
pub fn problem(state: &mut Value, title: &str, reason: &str) -> Value {
    let mut view = ui::View::default();
    let ids = [
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let markdown =
        format!("# {title}\n\n{}\n\nPress Refresh to try again.", ui::escape_markdown(reason));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    finish(view, state, title, root)
}

/// The verbs every extension has: open a link, copy text, open the settings.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "settings" => ctx
            .host("host.settings.open", json!({"section": "extensions"}))
            .await
            .map(|_| sdk::unchanged()),
        _ => return None,
    })
}

pub fn shortcut(view: &mut ui::View, id: &str, key: &str, modifiers: &[&str]) {
    if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id) {
        action["shortcut"] = json!({"key": key, "modifiers": modifiers});
    }
}

pub fn destructive(view: &mut ui::View, id: &str) {
    if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id) {
        action["style"] = json!("destructive");
    }
}

/// `items` as a dropdown field of a form. `value` controls it together with `action`.
pub fn choice(
    id: &str,
    title: &str,
    value: &str,
    action: Option<&str>,
    options: impl IntoIterator<Item = (String, String)>,
) -> Value {
    let mut props = json!({"id": id, "title": title});
    match action {
        Some(action) => {
            props["value"] = json!(value);
            props["actionId"] = json!(action);
        }
        None => props["defaultValue"] = json!(value),
    }
    let children = options
        .into_iter()
        .map(|(value, title)| option(&value, &title))
        .collect();
    ui::node("Form.Dropdown", props, children)
}

pub fn option(value: &str, title: &str) -> Value {
    ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])
}

pub fn input(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node(
        kind,
        json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}),
        vec![],
    )
}

/// The app does not send a form while a required field is empty.
pub fn required(mut field: Value) -> Value {
    field["props"]["required"] = json!(true);
    field
}

pub fn label(title: &str, text: &str) -> Value {
    ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

pub fn metadata(rows: Vec<Value>) -> Value {
    ui::node("List.Item.Detail.Metadata", json!({}), rows)
}

/// The detail pane of a list row.
pub fn pane(markdown: &str, rows: Vec<Value>) -> Value {
    ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![metadata(rows)])
}

/// An instant from the service, in the user's zone.
pub fn local(raw: &str) -> Option<DateTime<Local>> {
    Some(DateTime::parse_from_rfc3339(raw.trim()).ok()?.with_timezone(&Local))
}

pub fn moment(raw: &str) -> String {
    local(raw).map_or_else(
        || "time unknown".into(),
        |at| at.format("%a, %b %-d, %H:%M").to_string(),
    )
}

pub fn iso(at: DateTime<Local>) -> String {
    at.with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Wall clock time to an instant. An hour that is skipped in spring moves forward by an hour;
/// one that happens twice in autumn is the first.
pub fn on_wall(at: NaiveDateTime) -> Option<DateTime<Local>> {
    match Local.from_local_datetime(&at) {
        LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => Some(at),
        LocalResult::None => Local
            .from_local_datetime(&at.checked_add_signed(chrono::Duration::hours(1))?)
            .earliest(),
    }
}

/// A typed date: `2026-03-05`, `2026-03-05 14:30`, or a full timestamp.
pub fn typed_moment(raw: &str) -> Option<DateTime<Local>> {
    let raw = raw.trim();
    if let Some(at) = local(raw) {
        return Some(at);
    }
    for format in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(at) = NaiveDateTime::parse_from_str(raw, format) {
            return on_wall(at);
        }
    }
    on_wall(NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_time(NaiveTime::MIN))
}

pub fn typed_day(raw: &str) -> Option<NaiveDate> {
    typed_moment(raw).map(|at| at.date_naive())
}

/// "Today", "Tomorrow", "Yesterday" or the date.
pub fn day_name(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ => day.format("%A, %B %-d").to_string(),
    }
}

/// At most `count` characters, with an ellipsis when something was cut.
pub fn shorten(text: &str, count: usize) -> String {
    let text = ui::clean_line(text, 4000);
    if text.chars().count() <= count {
        return text;
    }
    format!("{}…", text.chars().take(count).collect::<String>().trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_dates_accept_the_usual_forms() {
        let at = typed_moment("2026-03-05 14:30").unwrap();
        assert_eq!(at.format("%Y-%m-%d %H:%M").to_string(), "2026-03-05 14:30");
        assert_eq!(typed_moment("2026-03-05T14:30"), Some(at));
        assert_eq!(typed_moment(&iso(at)), Some(at));
        assert_eq!(typed_day(" 2026-03-05 "), NaiveDate::from_ymd_opt(2026, 3, 5));
        for bad in ["", "tomorrow", "2026-13-01", "05.03.2026", "🎉"] {
            assert!(typed_moment(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn messages_never_carry_the_key() {
        assert_eq!(scrub("bad key abc123\nretry", "abc123"), "bad key [hidden] retry");
        assert_eq!(scrub("plain", ""), "plain");
    }

    #[test]
    fn cutting_respects_characters() {
        assert_eq!(shorten("Встреча с командой", 7), "Встреча…");
        assert_eq!(shorten("🎉🎉🎉", 2), "🎉🎉…");
        assert_eq!(shorten("", 5), "");
        assert_eq!(shorten(&"д".repeat(10_000), 3), "ддд…");
    }

    #[test]
    fn near_days_have_names() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        assert_eq!(day_name(day(5), day(5)), "Today");
        assert_eq!(day_name(day(6), day(5)), "Tomorrow");
        assert_eq!(day_name(day(4), day(5)), "Yesterday");
        assert_eq!(day_name(day(9), day(5)), "Monday, March 9");
    }
}
