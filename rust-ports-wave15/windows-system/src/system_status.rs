//! System Status: network, volume, battery, time and date in one list.
use crate::kit::{self, MAIN_KEY};
use chrono::{Datelike, NaiveDateTime, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[cfg(feature = "fixture-network")]
#[path = "system_status/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "system_status/windows.rs"]
mod system;

/// The clock moves every second; everything else is read this often.
const READ_EVERY: i64 = 15;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Network {
    pub connected: bool,
    /// "Wi-Fi", "Ethernet" or "Other".
    pub kind: String,
    /// The name of the Wi-Fi network, or of the adapter.
    pub name: String,
    pub signal: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Volume {
    pub level: u32,
    pub muted: bool,
    pub device: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Battery {
    pub present: bool,
    pub percent: Option<u32>,
    pub charging: bool,
    pub plugged: bool,
    pub saver: bool,
    pub seconds_left: Option<u32>,
}

/// What was read last. A part that cannot be read keeps its old value and says why.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Snapshot {
    network: Option<Network>,
    volume: Option<Volume>,
    battery: Option<Battery>,
    problems: Vec<String>,
    read_at: i64,
}

fn keep<T>(slot: &mut Option<T>, answer: Result<T, String>, problems: &mut Vec<String>) {
    match answer {
        Ok(value) => *slot = Some(value),
        Err(reason) => problems.push(reason),
    }
}

async fn read(old: Snapshot, now: i64) -> Snapshot {
    kit::blocking(move || {
        let mut next = Snapshot { problems: vec![], read_at: now, ..old };
        keep(&mut next.network, system::network(), &mut next.problems);
        keep(&mut next.volume, system::volume(), &mut next.problems);
        keep(&mut next.battery, system::battery(), &mut next.problems);
        Ok(next)
    })
    .await
    .unwrap_or_else(|reason| Snapshot { problems: vec![reason], read_at: now, ..Default::default() })
}

fn clock(now: &NaiveDateTime, format: &str, seconds: bool) -> String {
    let (_, hour) = now.time().hour12();
    let half = if now.hour() < 12 { "AM" } else { "PM" };
    let tail = if seconds { format!(":{:02}", now.second()) } else { String::new() };
    match format {
        "24h-short" => format!("{}:{:02}{tail}", now.hour(), now.minute()),
        "24h-long" => format!("{:02}:{:02}{tail}", now.hour(), now.minute()),
        _ => format!("{hour}:{:02}{tail} {half}", now.minute()),
    }
}

fn date(now: &NaiveDateTime, format: &str) -> String {
    let (d, m, y) = (now.day(), now.month(), now.year());
    let short = y.rem_euclid(100);
    match format {
        "D/MM/YY" => format!("{d}/{m:02}/{short:02}"),
        "D/M/YY" => format!("{d}/{m}/{short:02}"),
        "D/M/YYYY" => format!("{d}/{m}/{y}"),
        "DD/MM/YY" => format!("{d:02}/{m:02}/{short:02}"),
        "DD/MM/YYYY" => format!("{d:02}/{m:02}/{y}"),
        "DD-Mth-YY" => now.format("%d-%b-%y").to_string(),
        "DD-Month-YYYY" => now.format("%d-%B-%Y").to_string(),
        "YYYY-MM-DD" => format!("{y}-{m:02}-{d:02}"),
        "YY/MM/DD" => format!("{short:02}/{m:02}/{d:02}"),
        "YYYY/MM/DD" => format!("{y}/{m:02}/{d:02}"),
        _ => format!("{d}/{m:02}/{y}"),
    }
}

fn long_date(now: &NaiveDateTime, format: &str) -> String {
    let date = format!("{} {}", now.day(), now.format("%B %Y"));
    if format == "D Month YYYY" { date } else { format!("{}, {date}", now.format("%A")) }
}

fn yes(value: bool) -> String {
    if value { "Yes" } else { "No" }.into()
}

struct Row {
    key: &'static str,
    label: &'static str,
    title: String,
    icon: &'static str,
    details: Vec<(String, String)>,
}

fn network_row(network: Option<&Network>) -> Row {
    let (title, details) = match network {
        None => ("Unknown".to_owned(), vec![]),
        Some(Network { connected: false, .. }) => ("Not connected".to_owned(), vec![("Status", "Not connected".into())]),
        Some(network) => {
            let mut details = vec![("Status", "Connected".into()), ("Connection", network.kind.clone())];
            details.push((if network.kind == "Wi-Fi" { "Network" } else { "Adapter" }, network.name.clone()));
            if let Some(signal) = network.signal {
                details.push(("Signal", format!("{signal}%")));
            }
            (network.name.clone(), details)
        }
    };
    Row { key: "internet", label: "Internet", title, icon: "Globe", details: kit::rows(&details) }
}

fn volume_row(volume: Option<&Volume>) -> Row {
    let (title, details) = match volume {
        None => ("Unknown".to_owned(), vec![]),
        Some(volume) => (
            format!("{}%{}", volume.level, if volume.muted { " (muted)" } else { "" }),
            vec![
                ("Level", format!("{}%", volume.level)),
                ("Muted", yes(volume.muted)),
                ("Output", if volume.device.is_empty() { "Unknown".into() } else { volume.device.clone() }),
            ],
        ),
    };
    Row { key: "volume", label: "Volume", title, icon: "🔊", details: kit::rows(&details) }
}

fn battery_row(battery: Option<&Battery>) -> Row {
    let (title, details) = match battery {
        None => ("Unknown".to_owned(), vec![]),
        Some(Battery { present: false, .. }) => ("No battery".to_owned(), vec![("Status", "This computer has no battery".into())]),
        Some(battery) => {
            let level = battery.percent.map_or("Unknown".to_owned(), |percent| format!("{percent}%"));
            let status = match (battery.charging, battery.plugged) {
                (true, _) => "Charging",
                (false, true) => "Plugged in, not charging",
                (false, false) => "On battery",
            };
            let mut details = vec![("Level", level.clone()), ("Status", status.into()), ("Battery Saver", yes(battery.saver))];
            if let Some(left) = battery.seconds_left {
                details.push(("Time Left", kit::duration_words(u64::from(left / 60) * 60)));
            }
            (format!("{level}{}", if battery.charging { " (charging)" } else { "" }), details)
        }
    };
    Row { key: "battery", label: "Battery", title, icon: "🔋", details: kit::rows(&details) }
}

fn all_rows(snapshot: &Snapshot, now: &NaiveDateTime, payload: &Value) -> Vec<Row> {
    let format = kit::preference(payload, "timeFormat");
    let time = clock(now, &format, kit::flag(payload, "showSeconds", false));
    let time_details = [("Time", clock(now, &format, true)), ("Time Zone", system::zone())];
    let date_title = date(now, &kit::preference(payload, "dateFormat"));
    let date_details = [
        ("Today", long_date(now, &kit::preference(payload, "dateDetailFormat"))),
        ("Week", now.iso_week().week().to_string()),
        ("Day of Year", now.ordinal().to_string()),
    ];
    vec![
        network_row(snapshot.network.as_ref()),
        volume_row(snapshot.volume.as_ref()),
        battery_row(snapshot.battery.as_ref()),
        Row { key: "time", label: "Time", title: time, icon: "Clock", details: kit::rows(&time_details) },
        Row { key: "date", label: "Date", title: date_title, icon: "Calendar", details: kit::rows(&date_details) },
    ]
}

fn as_text(details: &[(String, String)]) -> String {
    details.iter().map(|(title, text)| format!("{title}: {text}")).collect::<Vec<_>>().join("\n")
}

fn problem_row(snapshot: &Snapshot) -> Option<Row> {
    if snapshot.problems.is_empty() {
        return None;
    }
    let details = snapshot.problems.iter().map(|reason| ("Problem".to_owned(), reason.clone())).collect();
    let title = match snapshot.problems.len() {
        1 => "One value could not be read".to_owned(),
        many => format!("{many} values could not be read"),
    };
    Some(Row { key: "problem", label: "Showing the last known values", title, icon: "Warning", details })
}

fn list_view(rows: &[Row], inline: bool, state: &mut Value) -> Value {
    let mut view = View::default();
    let mut items = vec![];
    for row in rows {
        let mut ids = vec![];
        if !inline {
            ids.push(view.action("Show Details", "details", row.key));
        }
        let copy = view.action("Copy Details", "copy", as_text(&row.details));
        let refresh = view.action("Refresh", "refresh", Value::Null);
        kit::shortcut(&mut view, &refresh, &[MAIN_KEY], "r");
        ids.extend(if inline { [refresh, copy] } else { [copy, refresh] });
        let mut item = ui::list_item(row.key, &row.title, row.label, None, ids);
        item["props"]["icon"] = json!(row.icon);
        if inline {
            item["children"] = json!([kit::panel("List.Item.Detail", None, &row.details)]);
        }
        items.push(item);
    }
    let root = ui::node("List", json!({"isShowingDetail": inline, "searchBarPlaceholder": "Search status"}), items);
    view.finish(state, "System Status", root)
}

fn detail_view(row: &Row, state: &mut Value) -> Value {
    let mut view = View::default();
    let copy = view.action("Copy Details", "copy", as_text(&row.details));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let back = view.callback("back", Value::Null);
    let markdown = format!("# {}\n\n{}", row.label, ui::escape_markdown(&row.title));
    let mut root = kit::panel("Detail", Some(&markdown), &row.details);
    root["props"]["actionIds"] = json!([copy, refresh]);
    root["props"]["backActionId"] = json!(back);
    view.finish(state, row.label, root)
}

fn show(payload: &Value, state: &mut Value, snapshot: &Snapshot, now: &NaiveDateTime, forced: bool) -> Value {
    let mut rows = all_rows(snapshot, now, payload);
    rows.extend(problem_row(snapshot));
    let inline = kit::preference(payload, "detailViewMode") != "subpage";
    let open = rows.iter().find(|row| !inline && state["open"] == row.key);
    // Drawing again only when something on the screen differs keeps the selection calm.
    let drawn: Vec<Value> = match open {
        Some(row) => vec![json!([row.title, row.details])],
        None if inline => rows.iter().map(|row| json!([row.title, row.details])).collect(),
        None => rows.iter().map(|row| json!([row.title])).collect(),
    };
    let drawn = json!([open.map(|row| row.key), drawn]);
    if !forced && state["drawn"] == drawn {
        return sdk::unchanged();
    }
    state["drawn"] = drawn;
    match open {
        Some(row) => detail_view(row, state),
        None => {
            state["open"] = Value::Null;
            list_view(&rows, inline, state)
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({});
            ("refresh".to_owned(), Value::Null)
        }
        "extension:refresh-session" => ("tick".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if verb == "copy" {
        return ui::copy_text(ctx, &kit::word(&data), "Copied the details").await;
    }
    let (now, stamp) = system::now()?;
    let mut snapshot: Snapshot = serde_json::from_value(state["snapshot"].clone()).unwrap_or_default();
    let age = stamp - snapshot.read_at;
    if verb == "refresh" || !(0..READ_EVERY).contains(&age) {
        snapshot = read(snapshot, stamp).await;
        state["snapshot"] = json!(snapshot);
    }
    match verb.as_str() {
        "details" => state["open"] = data,
        "back" => state["open"] = Value::Null,
        _ => {}
    }
    Ok(show(payload, state, &snapshot, &now, verb != "tick"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        text.parse().unwrap()
    }

    #[test]
    fn times_follow_the_chosen_format() {
        let (night, evening) = (at("2026-03-05T00:07:09"), at("2026-03-05T21:30:00"));
        assert_eq!(clock(&night, "12h", false), "12:07 AM");
        assert_eq!(clock(&evening, "12h", true), "9:30:00 PM");
        assert_eq!(clock(&night, "24h-short", false), "0:07");
        assert_eq!(clock(&night, "24h-long", true), "00:07:09");
    }

    #[test]
    fn dates_follow_the_chosen_format() {
        let day = at("2026-03-05T00:00:00");
        for (format, expected) in [
            ("D/MM/YYYY", "5/03/2026"), ("D/MM/YY", "5/03/26"), ("D/M/YY", "5/3/26"), ("D/M/YYYY", "5/3/2026"),
            ("DD/MM/YY", "05/03/26"), ("DD/MM/YYYY", "05/03/2026"), ("DD-Mth-YY", "05-Mar-26"),
            ("DD-Month-YYYY", "05-March-2026"), ("YYYY-MM-DD", "2026-03-05"), ("YY/MM/DD", "26/03/05"),
            ("YYYY/MM/DD", "2026/03/05"),
        ] {
            assert_eq!(date(&day, format), expected, "{format}");
        }
        assert_eq!(long_date(&day, "Day, D Month YYYY"), "Thursday, 5 March 2026");
        assert_eq!(long_date(&day, "D Month YYYY"), "5 March 2026");
    }

    #[test]
    fn battery_states_are_named() {
        let battery = Battery { present: true, percent: Some(80), seconds_left: Some(5400), ..Default::default() };
        let row = battery_row(Some(&battery));
        assert_eq!(row.title, "80%");
        assert_eq!(as_text(&row.details), "Level: 80%\nStatus: On battery\nBattery Saver: No\nTime Left: 1 hour 30 minutes");
        let row = battery_row(Some(&Battery { charging: true, plugged: true, ..battery }));
        assert_eq!(row.title, "80% (charging)");
        assert_eq!(battery_row(Some(&Battery::default())).title, "No battery");
    }

    #[test]
    fn a_failed_part_keeps_its_old_value() {
        let (mut slot, mut problems) = (Some(3), vec![]);
        keep(&mut slot, Err("gone".into()), &mut problems);
        assert_eq!((slot, problems), (Some(3), vec!["gone".to_owned()]));
    }
}
