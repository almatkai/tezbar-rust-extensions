//! Discord Timestamps: `<t:...>` codes for the current time, a chosen date, or the moment
//! inside a Discord ID.
use crate::toolbox::dates;
use chrono::{DateTime, Local, SecondsFormat, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STYLES: &[(&str, &str)] = &[
    ("t", "Short Time"),
    ("T", "Long Time"),
    ("d", "Short Date"),
    ("D", "Long Date"),
    ("f", "Short Date/Time"),
    ("F", "Long Date/Time"),
    ("R", "Relative Time"),
    ("E", "Epoch Time"),
    ("I", "ISO Date/Time"),
];
/// Discord counts its IDs from the start of 2015.
const EPOCH: i64 = 1_420_070_400_000;
const GUIDE: &str = "# What is a snowflake?\n\nEvery message, user, channel and server on Discord has a number called a snowflake. The number contains the moment when the item was created, so this command can turn it into a date.\n\n## Copy one\n\n1. In Discord, open **User Settings**, then **Advanced**, and turn on **Developer Mode**.\n2. Right-click a message, user or server.\n3. Choose **Copy ID**.\n4. Return here and choose **Use Snowflake from Clipboard**.";

fn code(time: DateTime<Utc>, style: &str) -> String {
    match style {
        "E" => time.timestamp_millis().to_string(),
        "I" => time.to_rfc3339_opts(SecondsFormat::Millis, true),
        _ => format!("<t:{}:{style}>", time.timestamp()),
    }
}

fn preview(time: DateTime<Utc>, style: &str, now: DateTime<Utc>) -> String {
    let format = match style {
        "t" => "%-I:%M %p",
        "T" => "%-I:%M:%S %p",
        "d" => "%-m/%-d/%Y",
        "D" => "%B %-d, %Y",
        "f" => "%B %-d, %Y %-I:%M %p",
        "F" => "%A, %B %-d, %Y %-I:%M %p",
        "R" => return relative(time, now),
        _ => return code(time, style),
    };
    time.with_timezone(&Local).format(format).to_string()
}

fn relative(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = time.timestamp() - now.timestamp();
    let away = seconds.abs();
    let (count, unit) = match away {
        0..=59 => (away, "second"),
        60..=3_599 => (away / 60, "minute"),
        3_600..=86_399 => (away / 3_600, "hour"),
        86_400..=2_591_999 => (away / 86_400, "day"),
        2_592_000..=31_535_999 => (away / 2_592_000, "month"),
        _ => (away / 31_536_000, "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    if seconds > 0 {
        format!("in {count} {unit}{plural}")
    } else {
        format!("{count} {unit}{plural} ago")
    }
}

fn snowflake(text: &str) -> Result<DateTime<Utc>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("The clipboard holds no text".into());
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("A snowflake has only digits".into());
    }
    let id: u64 = text.parse().map_err(|_| "This number is too large for a snowflake")?;
    if id < 1 << 22 {
        return Err("This number is too small for a snowflake".into());
    }
    let millis = i64::try_from(id >> 22).map_err(|_| "This number is too large for a snowflake")? + EPOCH;
    DateTime::from_timestamp_millis(millis).ok_or_else(|| "This number is too large for a snowflake".into())
}

/// The chosen moment, or the current one while none is chosen.
fn moment(state: &Value, now: DateTime<Utc>) -> DateTime<Utc> {
    state["millis"].as_i64().and_then(DateTime::from_timestamp_millis).unwrap_or(now)
}

/// Ids stay the same because the screen is drawn again each second.
fn add(view: &mut ui::View, title: &str, verb: &str, data: &str) -> String {
    let id = format!("{verb}:{data}");
    view.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
    view.actions.push(json!({"kind": "action", "id": id, "title": title}));
    id
}

fn list(state: &mut Value, payload: &Value) -> Value {
    state["screen"] = json!("list");
    let now = Utc::now();
    let time = moment(state, now);
    let live = !state["millis"].is_i64();
    let paste_first = payload["preferences"]["defaultAction"] == "paste";
    let mut view = ui::View::default();
    let choose = vec![add(&mut view, "Choose a Date", "choose", "")];
    let clipboard = vec![
        add(&mut view, "Use Snowflake from Clipboard", "snowflake", ""),
        add(&mut view, "What Is a Snowflake?", "guide", ""),
    ];
    let current = vec![add(&mut view, "Use Current Time", "now", "")];
    let sources = vec![
        ui::list_item("choose", "Choose a Date", "", None, choose),
        ui::list_item("snowflake", "Use Snowflake from Clipboard", "", None, clipboard),
        ui::list_item("now", "Use Current Time", "", live.then_some("Active"), current),
    ];
    let codes = STYLES
        .iter()
        .map(|(style, title)| {
            let copy = add(&mut view, "Copy to Clipboard", "copy", style);
            let paste = add(&mut view, "Paste to Active App", "paste", style);
            let actions = if paste_first { vec![paste, copy] } else { vec![copy, paste] };
            ui::list_item(style, title, &preview(time, style, now), None, actions)
        })
        .collect();
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search formats"}),
        vec![ui::section("Date", sources), ui::section("Timestamps in your time zone", codes)],
    );
    let mut reply = view.finish(state, "Generate Discord Timestamp", root);
    // The relative time of a chosen date also moves on, but slowly enough.
    reply["refreshMs"] = json!(if live { 1000 } else { 10_000 });
    reply
}

fn form(state: &mut Value, value: &str, error: &str) -> Value {
    state["screen"] = json!("form");
    let mut view = ui::View::default();
    let set = view.submit("Set Date", "set", Value::Null);
    let back = view.callback("back", Value::Null);
    let mut field = json!({"id": "date", "title": "Date and time", "placeholder": "2026-01-31 18:00", "value": value, "required": true});
    if !error.is_empty() {
        field["error"] = json!(error);
    }
    let root = ui::node(
        "Form",
        json!({"navigationTitle": "Choose a Date", "actionIds": [set], "backActionId": back}),
        vec![ui::node("Form.DatePicker", field, vec![])],
    );
    let mut reply = view.finish(state, "Choose a Date", root);
    reply["refreshMs"] = Value::Null;
    reply
}

fn guide(state: &mut Value) -> Value {
    state["screen"] = json!("guide");
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let root = ui::node("Detail", json!({"markdown": GUIDE, "backActionId": back}), vec![]);
    let mut reply = view.finish(state, "What Is a Snowflake?", root);
    reply["refreshMs"] = Value::Null;
    reply
}

fn told(mut reply: Value, style: &str, title: &str, message: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": title, "message": message}]);
    reply
}

fn local(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string()
}

fn chosen(state: &mut Value, payload: &Value, time: DateTime<Utc>) -> Value {
    state["millis"] = json!(time.timestamp_millis());
    told(list(state, payload), "success", "Date set", &local(time))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    match verb.as_str() {
        "copy" | "paste" => {
            let text = code(moment(state, Utc::now()), data.as_str().unwrap_or("f"));
            if verb == "copy" {
                ui::checked(sdk::copy(ctx, &text).await?, "Tezbar could not write to the clipboard")?;
                return Ok(sdk::no_view(&format!("Copied {text}")));
            }
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
            ui::checked(reply, "Tezbar could not paste the timestamp")?;
            Ok(sdk::no_view(&format!("Pasted {text}")))
        }
        "choose" => {
            let value = local(moment(state, Utc::now()));
            Ok(form(state, &value, ""))
        }
        "set" => {
            let value = ui::text(&payload["formValues"], "date");
            Ok(match dates::parse(value) {
                Ok(time) => chosen(state, payload, time),
                Err(error) => form(state, value, &error),
            })
        }
        "snowflake" => {
            let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
            let text = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
            Ok(match snowflake(text) {
                Ok(time) => chosen(state, payload, time),
                Err(error) => told(list(state, payload), "failure", "Not a snowflake", &error),
            })
        }
        "guide" => Ok(guide(state)),
        "now" => {
            state["millis"] = Value::Null;
            Ok(list(state, payload))
        }
        _ => Ok(list(state, payload)),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            Ok(list(state, payload))
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        "extension:refresh-session" if state["screen"] == "list" => Ok(list(state, payload)),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    #[test]
    fn codes_round_down_to_the_second() {
        let time = DateTime::from_timestamp_millis(1_702_400_391_999).unwrap();
        assert_eq!(code(time, "R"), "<t:1702400391:R>");
        assert_eq!(code(time, "E"), "1702400391999");
        assert_eq!(code(time, "I"), "2023-12-12T16:59:51.999Z");
        // Before 1970 the second below is further from zero.
        assert_eq!(code(DateTime::from_timestamp_millis(-1).unwrap(), "t"), "<t:-1:t>");
    }

    #[test]
    fn previews_use_the_local_zone_and_a_twelve_hour_clock() {
        let at = |hour| Local.with_ymd_and_hms(2024, 1, 5, hour, 4, 9).unwrap().with_timezone(&Utc);
        let show = |hour, style| preview(at(hour), style, at(hour));
        assert_eq!(show(0, "t"), "12:04 AM");
        assert_eq!(show(13, "T"), "1:04:09 PM");
        assert_eq!(show(13, "d"), "1/5/2024");
        assert_eq!(show(13, "D"), "January 5, 2024");
        assert_eq!(show(12, "f"), "January 5, 2024 12:04 PM");
        assert_eq!(show(13, "F"), "Friday, January 5, 2024 1:04 PM");
    }

    #[test]
    fn relative_times_use_whole_units() {
        let now = Utc::now();
        let show = |seconds| relative(now + Duration::seconds(seconds), now);
        assert_eq!(show(0), "0 seconds ago");
        assert_eq!(show(1), "in 1 second");
        assert_eq!(show(-60), "1 minute ago");
        assert_eq!(show(7_199), "in 1 hour");
        assert_eq!(show(-86_400 * 45), "1 month ago");
        assert_eq!(show(31_536_000 * 2), "in 2 years");
    }

    #[test]
    fn snowflakes_hold_their_creation_time() {
        // The example in Discord's own documentation.
        assert_eq!(code(snowflake(" 175928847299117063\n").unwrap(), "I"), "2016-04-30T11:18:25.796Z");
        assert!(snowflake("18446744073709551615").is_ok());
        for bad in ["", " ", "12", "4194303", "-175928847299117063", "1.7e17", "99999999999999999999", "id 175928847299117063", "١٢"] {
            assert!(snowflake(bad).is_err(), "{bad}");
        }
    }
}
