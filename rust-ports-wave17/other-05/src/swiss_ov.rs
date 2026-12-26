//! Swiss ÖV: connections of Swiss public transport from transport.opendata.ch.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Utc, Weekday};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://transport.opendata.ch/v1/connections";
const SERVICE: &str = "transport.opendata.ch";
const STORE: &str = "connections";
const FIELD: &str = "%Y-%m-%d %H:%M";
const SHOWN: &str = "%H:%M, %d.%m.%Y";
const KEPT: usize = 200;

/// What a date field holds, as milliseconds since 1970.
fn entered(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if let Ok(exact) = DateTime::parse_from_rfc3339(raw) {
        return Some(exact.timestamp_millis());
    }
    let day_and_time = [FIELD, "%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"].iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok());
    let there = day_and_time.or_else(|| Some(NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_time(NaiveTime::MIN)))?;
    Some(Local.from_local_datetime(&there).earliest()?.timestamp_millis())
}

/// The last Sunday of a month, 01:00 UTC: when the clocks change in Switzerland.
fn change(year: i32, month: u32) -> Option<DateTime<Utc>> {
    let last = NaiveDate::from_ymd_opt(year, month, 31)?;
    let sunday = last.checked_sub_signed(TimeDelta::try_days(last.weekday().days_since(Weekday::Sun).into())?)?;
    Some(sunday.and_hms_opt(1, 0, 0)?.and_utc())
}

/// Date and time on a clock in Switzerland. The timetable understands nothing else.
fn swiss(ms: i64) -> Option<(String, String)> {
    let at = DateTime::from_timestamp_millis(ms)?;
    let summer = at >= change(at.year(), 3)? && at < change(at.year(), 10)?;
    let there = at.checked_add_signed(TimeDelta::try_hours(if summer { 2 } else { 1 })?)?;
    Some((there.format("%Y-%m-%d").to_string(), there.format("%H:%M").to_string()))
}

/// "00d01:05:00" as "1 h 5 min".
fn duration(raw: &str) -> String {
    let parts: Vec<u32> = raw.split(['d', ':']).filter_map(|part| part.parse().ok()).collect();
    let [days, hours, minutes, _] = parts[..] else { return raw.to_owned() };
    let named: Vec<String> = [(days, "d"), (hours, "h"), (minutes, "min")].iter().filter(|(count, _)| *count > 0).map(|(count, unit)| format!("{count} {unit}")).collect();
    if named.is_empty() { "0 min".into() } else { named.join(" ") }
}

fn when(raw: &Value) -> String {
    raw.as_str().and_then(kit::moment).map_or("unknown".into(), |ms| kit::local(ms, SHOWN))
}

fn platform(stop: &Value) -> String {
    let platform = kit::show(&stop["platform"]);
    if platform.is_empty() { "unknown".into() } else { platform }
}

fn connection(raw: &Value, index: usize, now: i64, actions: Vec<String>) -> Value {
    let (from, to) = (&raw["from"], &raw["to"]);
    let products = kit::array(&raw["products"]).iter().map(kit::show).collect::<Vec<_>>().join(", ");
    let leaves = kit::moment(kit::text(from, "departure")).map(|ms| kit::distance(now, ms)).unwrap_or_default();
    let mut markdown = format!("# {} to {}\n\n{} ({})\n\n", kit::md(&from["station"]["name"]), kit::md(&to["station"]["name"]), ui::escape_markdown(&products), ui::escape_markdown(&leaves));
    let sections = kit::array(&raw["sections"]);
    if sections.len() > 1 {
        for section in sections.iter().take(60) {
            let (a, b) = (&section["departure"], &section["arrival"]);
            let line = |label: &str, at: &Value, stop: &Value| format!("{label}: {}, platform {}\n\n", when(at), ui::escape_markdown(&platform(stop)));
            markdown += &format!("## {} to {}\n\n", kit::md(&a["station"]["name"]), kit::md(&b["station"]["name"]));
            let line_name = format!("{} {}", kit::show(&section["journey"]["category"]), kit::show(&section["journey"]["number"]));
            let how = if section["journey"].is_object() { line_name.trim().to_owned() } else { "On foot".into() };
            markdown += &format!("*{}*\n\n{}{}", ui::escape_markdown(&how), line("Departure", &a["departure"], a), line("Arrival", &b["arrival"], b));
        }
    }
    let title = if products.is_empty() { "On foot" } else { &products };
    let start = kit::moment(kit::text(from, "departure")).map(|ms| kit::local(ms, "%H:%M")).unwrap_or_default();
    let end = kit::moment(kit::text(to, "arrival")).map(|ms| kit::local(ms, "%H:%M")).unwrap_or_default();
    let mut row = Row { id: &index.to_string(), title, subtitle: &leaves, icon: kit::icon("🚆", "red"), extras: vec![format!("{start} – {end}")], actions }.build();
    let facts = vec![
        Fact::Label("Platform", platform(from)),
        Fact::Label("Departure", when(&from["departure"])),
        Fact::Label("Arrival", when(&to["arrival"])),
        Fact::Label("Duration", duration(kit::text(raw, "duration"))),
        Fact::Label("Transfers", kit::show(&raw["transfers"])),
    ];
    kit::aside(&mut row, &markdown, facts);
    row
}

fn same_way(a: &Value, b: &Value) -> bool {
    a["from"] == b["from"] && a["to"] == b["to"]
}

struct SwissOv;

impl App for SwissOv {
    fn home(&self, command: &str, _: &Value) -> Value {
        if command == "connection-history" { json!({"kind": "history", "search": "here"}) } else { json!({"kind": "form", "last": true}) }
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        match kit::text(screen, "kind") {
            "history" => screen["history"] = sdk::read_store(ctx, STORE).await?["history"].clone(),
            "form" => {
                let old = if screen["last"] == true { sdk::read_store(ctx, STORE).await?["last"].clone() } else { screen["wish"].clone() };
                // A time that has passed is no use, except to look an arrival up again.
                let again = old["isArrival"] == true && screen["last"] != true;
                let date = old["date"].as_i64().filter(|date| again || *date > kit::now()).unwrap_or_else(kit::now);
                screen["wish"] = json!({"from": kit::text(&old, "from"), "to": kit::text(&old, "to"), "isArrival": old["isArrival"] == true, "date": kit::local(date, FIELD)});
            }
            _ => {
                let wish = &screen["wish"];
                let (date, time) = wish["date"].as_i64().and_then(swiss).ok_or("This date cannot be used")?;
                let place = |name| sdk::encode_component(kit::text(wish, name));
                let arrival = u8::from(wish["isArrival"] == true);
                let address = format!("{API}?from={}&to={}&isArrivalTime={arrival}&date={date}&time={}", place("from"), place("to"), sdk::encode_component(&time));
                let answer = kit::judge(&web::Request::get(address).send().await?, SERVICE)?;
                if !answer["connections"].is_array() {
                    return Err(kit::unreadable(SERVICE));
                }
                screen["found"] = json!(kit::array(&answer["connections"]).iter().take(30).collect::<Vec<_>>());
                screen["at"] = json!(kit::now());
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let wish = &screen["wish"];
        let way = |wish: &Value| format!("{} to {}", kit::text(wish, "from"), kit::text(wish, "to"));
        match kit::text(screen, "kind") {
            "history" => {
                let (shown, more) = kit::visible(screen, kit::array(&screen["history"]).iter(), way);
                let mut rows = vec![];
                for (index, wish) in shown.into_iter().enumerate() {
                    let actions = vec![view.action("Open", "push", json!({"kind": "form", "wish": wish})), kit::danger(view, "Delete", "delete", wish.clone())];
                    rows.push(Row { id: &index.to_string(), title: &way(wish), icon: kit::icon("clock", "blue"), actions, ..Row::default() }.build());
                }
                if rows.is_empty() {
                    rows.push(kit::nothing("No Connections Yet", "Connections you search for are listed here.", &[]));
                }
                ("Connection History".into(), kit::list(rows, kit::props(screen, "Search your connections", more)))
            }
            "form" => {
                let field = |id: &str, title: &str| kit::field("TextField", id, title, json!(kit::text(wish, id)), json!({"placeholder": "Station, stop or address", "required": true, "error": screen["errors"][id]}));
                let fields = vec![
                    kit::describe("", "Swiss Public Transport Connection"),
                    field("from", "From"),
                    field("to", "To"),
                    kit::field("Checkbox", "isArrival", "Is Arrival", wish["isArrival"].clone(), json!({"label": "The date is the time of arrival"})),
                    kit::field("DatePicker", "date", "Date", wish["date"].clone(), json!({"placeholder": "2026-12-31 18:30", "error": screen["errors"]["date"]})),
                ];
                let submit = view.submit("Search Connections", "search", Value::Null);
                ("Search Connection".into(), kit::form(fields, vec![submit]))
            }
            _ => {
                let again = kit::refresh(view);
                let now = screen["at"].as_i64().unwrap_or_default();
                let found = kit::array(&screen["found"]);
                if found.is_empty() {
                    let empty = kit::nothing("No Connection Found", "The timetable knows no connection. Check the names of both places.", &[again]);
                    return (way(wish), kit::list(vec![empty], json!({})));
                }
                let rows = found.iter().enumerate().map(|(index, one)| connection(one, index, now, vec![again.clone()])).collect();
                (way(wish), kit::list(rows, json!({"isShowingDetail": true})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "search" => {
                let values = &payload["formValues"];
                let place = |name| ui::clean_line(kit::text(values, name), 200);
                let (from, to, raw) = (place("from"), place("to"), kit::text(values, "date"));
                let is_arrival = values["isArrival"] == true;
                let date = if raw.trim().is_empty() { Some(kit::now()) } else { entered(raw) };
                let missing = |text: &str| text.is_empty().then_some("Enter a place");
                let wrong = date.is_none().then_some("Enter a date such as 2026-12-31 18:30");
                screen["wish"] = json!({"from": from, "to": to, "isArrival": is_arrival, "date": raw});
                screen["errors"] = json!({"from": missing(&from), "to": missing(&to), "date": wrong});
                let Some(date) = date.filter(|_| !from.is_empty() && !to.is_empty()) else { return Ok(After::Redraw) };
                let wish = json!({"from": from, "to": to, "isArrival": is_arrival, "date": date});
                let kept = wish.clone();
                sdk::update_store(ctx, STORE, move |store| {
                    let store = store.as_object_mut().ok_or("The saved connections are damaged")?;
                    let old = store.remove("history").unwrap_or_default();
                    let others = kit::array(&old).iter().filter(|one| !same_way(one, &kept)).take(KEPT - 1);
                    let history: Vec<Value> = std::iter::once(&kept).chain(others).cloned().collect();
                    store.insert("history".into(), json!(history));
                    store.insert("last".into(), kept);
                    Ok(())
                })
                .await?;
                Ok(After::Push(json!({"kind": "found", "wish": wish})))
            }
            "delete" => {
                screen["history"] = kit::change(ctx, STORE, "history", move |old| json!(kit::array(&old).iter().filter(|one| !same_way(one, &data)).collect::<Vec<_>>())).await?;
                Ok(After::Said("Deleted from the history".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&SwissOv, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swiss_clocks() {
        let at = |raw: &str| kit::moment(raw).and_then(swiss).map(|(date, time)| format!("{date} {time}"));
        for (utc, there) in [
            ("2026-12-26T09:00:00Z", "2026-12-26 10:00"),
            ("2026-07-01T22:30:00Z", "2026-07-02 00:30"),
            ("2026-03-29T00:59:00Z", "2026-03-29 01:59"),
            ("2026-03-29T01:00:00Z", "2026-03-29 03:00"),
            ("2026-10-25T00:59:00Z", "2026-10-25 02:59"),
            ("2026-10-25T01:00:00Z", "2026-10-25 02:00"),
            ("2027-10-31T01:00:00Z", "2027-10-31 02:00"),
        ] {
            assert_eq!(at(utc).as_deref(), Some(there), "{utc}");
        }
        assert_eq!(swiss(i64::MAX), None);
    }

    #[test]
    fn dates_are_read() {
        let back = |raw: &str| entered(raw).map(|ms| kit::local(ms, FIELD));
        assert_eq!(back("2026-12-31 18:30").as_deref(), Some("2026-12-31 18:30"));
        assert_eq!(back(" 2026-12-31T18:30:00 ").as_deref(), Some("2026-12-31 18:30"));
        assert_eq!(back("2026-12-31").as_deref(), Some("2026-12-31 00:00"));
        assert_eq!((entered("1970-01-01T00:00:01Z"), entered("morgen"), entered("2026-13-01")), (Some(1000), None, None));
    }

    #[test]
    fn durations() {
        for (raw, text) in [("00d00:26:00", "26 min"), ("01d02:05:00", "1 d 2 h 5 min"), ("00d00:00:00", "0 min"), ("bald", "bald"), ("", "")] {
            assert_eq!(duration(raw), text);
        }
    }
}
