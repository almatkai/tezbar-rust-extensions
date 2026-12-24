//! TrackFlight: one flight number on one day, from AeroDataBox at RapidAPI.
use crate::shared::{self, list, plain, Panel, Problem, ACT, RUN};
use chrono::{Days, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const HOST: &str = "aerodatabox.p.rapidapi.com";
const SITE: &str = "rapidapi.com/aedbx-aedbx/api/aerodatabox";
/// The other days one can switch to, relative to today.
const DAYS: [(&str, i64); 4] = [("Tomorrow", 1), ("Yesterday", -1), ("The Day After Tomorrow", 2), ("Today", 0)];

/// "ab 123" as "AB123": two or three characters of the airline, one to four digits and sometimes
/// a letter. Codes such as U2 and 6E contain a digit.
fn flight_number(raw: &str) -> Option<String> {
    let number: String = raw.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(char::to_uppercase).collect();
    if !number.is_ascii() || !number.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let digits = |text: &str| {
        let text = text.strip_suffix(|c: char| c.is_ascii_alphabetic()).unwrap_or(text);
        (1..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
    };
    let airline = |text: &str| match text.len() {
        2 => text.bytes().any(|b| b.is_ascii_alphabetic()),
        _ => text.bytes().all(|b| b.is_ascii_alphabetic()),
    };
    let fits = [2, 3].into_iter().any(|at| match (number.get(..at), number.get(at..)) {
        (Some(code), Some(rest)) => airline(code) && digits(rest),
        _ => false,
    });
    fits.then_some(number)
}

fn date(offset: i64) -> NaiveDate {
    let today = Local::now().date_naive();
    let days = Days::new(offset.unsigned_abs());
    let day = if offset < 0 { today.checked_sub_days(days) } else { today.checked_add_days(days) };
    day.unwrap_or(today)
}

async fn fetch(payload: &Value, offset: i64) -> Result<Value, Problem> {
    let raw = shared::argument(payload, "flightNumber");
    let number = flight_number(&raw).ok_or_else(|| Problem::from(format!("\"{raw}\" is not a flight number. It looks like AB123.")))?;
    let key = shared::secret(payload, "ApiToken", "AeroDataBox", SITE)?;
    let day = date(offset).format("%Y-%m-%d");
    let url = format!("https://{HOST}/flights/number/{number}/{day}?withAircraftImage=false&withLocation=false");
    let request = web::Request::get(url).header("X-RapidAPI-Key", key).header("X-RapidAPI-Host", HOST).timeout(20);
    let reply = request.send().await?;
    if matches!(reply.status, 204 | 404) {
        return Ok(json!([]));
    }
    let flights = shared::answer(reply, key)?;
    match flights.is_array() {
        true => Ok(list(&flights).iter().filter(|flight| flight.is_object()).take(20).cloned().collect()),
        false => Err("AeroDataBox sent an answer this extension cannot read".into()),
    }
}

/// The time of an event. The service changed its form: `scheduledTime.local` replaced
/// `scheduledTimeLocal`, and both are read.
fn time<'a>(place: &'a Value, names: &[&str], zone: &str) -> &'a str {
    let read = |name: &&str| {
        let old = format!("{name}{}", shared::capital(zone));
        place[*name][zone].as_str().or_else(|| place[&old].as_str())
    };
    names.iter().find_map(read).unwrap_or_default()
}

/// "14:05" of "2026-12-24 14:05+01:00": the clock at the airport, not of this computer.
fn clock(text: &str) -> &str {
    text.get(11..16).filter(|time| time.as_bytes()[2] == b':').unwrap_or_default()
}

fn day(text: &str) -> String {
    let date = text.get(..10).and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok());
    date.map(|date| date.format("%a, %b %-d, %Y").to_string()).unwrap_or_default()
}

/// "EnRoute" as "En Route", and its color.
fn status(text: &str) -> (String, &'static str) {
    let color = match text {
        "Approaching" | "Expected" | "EnRoute" | "CheckIn" | "Boarding" | "GateClosed" | "Departed" | "Arrived" => "green",
        "Canceled" | "CanceledUncertain" | "Diverted" => "red",
        "Delayed" => "orange",
        _ => "purple",
    };
    let name = match text {
        "EnRoute" => "En Route",
        "CheckIn" => "Check-In",
        "GateClosed" => "Gate Closed",
        "CanceledUncertain" => "Probably Canceled",
        "" => "Unknown",
        other => other,
    };
    (name.into(), color)
}

fn general(flight: &Value) -> Panel {
    let mut panel = Panel::side();
    let (from, to) = (&flight["departure"], &flight["arrival"]);
    panel.known("Airline", ui::text(&flight["airline"], "name"));
    panel.known("Flight Number", ui::text(flight, "number"));
    panel.known("Date", day(time(from, &["scheduledTime"], "local")));
    panel.gap();
    panel.known("From", ui::text(&from["airport"], "iata"));
    panel.known("To", ui::text(&to["airport"], "iata"));
    panel.gap();
    panel.tags("Status", [status(ui::text(flight, "status"))]);
    let updated = ui::text(flight, "lastUpdatedUtc");
    // This moment belongs to no airport, so it is shown in the time of this computer.
    let updated = chrono::DateTime::parse_from_str(&updated.replace('Z', "+00:00").replace('T', " "), "%Y-%m-%d %H:%M%:z");
    panel.known("Last Updated", updated.map(|time| time.with_timezone(&Local).format("%H:%M").to_string()).unwrap_or_default());
    panel.gap();
    panel.known("Aircraft", ui::text(&flight["aircraft"], "model"));
    panel.known("Cargo Flight", if flight["isCargo"] == true { "Yes" } else { "No" });
    panel.gap();
    let distance = shared::num(&flight["greatCircleDistance"]["km"]).map(|km| format!("{km:.0} km"));
    panel.known("Distance", distance.unwrap_or_default());
    panel
}

fn airport(place: &Value, departs: bool) -> Panel {
    let mut panel = Panel::side();
    panel.known("Airport", ui::text(&place["airport"], "name"));
    panel.known("IATA Code", ui::text(&place["airport"], "iata"));
    panel.gap();
    let scheduled = time(place, &["scheduledTime"], "local");
    let actual = time(place, &["actualTime", "runwayTime", "revisedTime"], "local");
    let (planned, real) = if departs { ("Scheduled Take-Off", "Latest Take-Off") } else { ("Scheduled Landing", "Latest Landing") };
    panel.known(&format!("{planned} (Local Time)"), clock(scheduled));
    panel.known(&format!("{real} (Local Time)"), clock(actual));
    panel.known("Date", day(scheduled));
    panel.gap();
    panel.known("Terminal", plain(&place["terminal"]));
    if departs {
        panel.known("Check-In Desk", plain(&place["checkInDesk"]));
    }
    panel.known("Gate", plain(&place["gate"]));
    if !departs {
        panel.known("Baggage Belt", plain(&place["baggageBelt"]));
    }
    panel.gap();
    panel.tags("Data Quality", list(&place["quality"]).iter().map(|quality| (plain(quality), "blue")));
    panel
}

fn show(state: &mut Value, payload: &Value) -> Value {
    let flights = list(&state["result"]["data"]);
    let offset = state["day"].as_i64().unwrap_or(0);
    let title = shared::argument(payload, "flightNumber").to_uppercase();
    let mut view = ui::View::default();
    let failed = !state["result"]["data"].is_array();
    let mut actions = vec![];
    if !failed || state["result"]["key"] != true {
        actions.extend(DAYS.iter().filter(|(_, day)| *day != offset).map(|(name, day)| view.action(name, "day", *day)));
    }
    let mut children = vec![];
    if failed {
        children.push(shared::failed(&mut view, "Could not track this flight", &state["result"]));
    } else if flights.is_empty() {
        actions.push(view.action("Refresh", "refresh", Value::Null));
        let text = format!("AeroDataBox knows no such flight on {}. Another day may have one.", date(offset).format("%A, %B %-d"));
        children.push(ui::empty("List.EmptyView", "No flight found", &text, &actions));
    } else {
        actions.push(view.action("Refresh", "refresh", Value::Null));
        for (index, flight) in flights.iter().enumerate() {
            let (from, to) = (&flight["departure"], &flight["arrival"]);
            let rows = [
                ("general", "General", "✈️", general(flight), status(ui::text(flight, "status")).0),
                ("departure", "Departure", "🛫", airport(from, true), clock(time(from, &["scheduledTime"], "local")).to_owned()),
                ("arrival", "Arrival", "🛬", airport(to, false), clock(time(to, &["scheduledTime"], "local")).to_owned()),
            ];
            let rows = rows.into_iter().map(|(id, title, icon, panel, note)| {
                let mut row = ui::list_item(&format!("{id}-{index}"), title, "", Some(&note), actions.clone());
                row["props"]["icon"] = json!(icon);
                row["children"] = json!([panel.beside("")]);
                row
            });
            let code = |place: &Value| ui::clean_line(ui::text(&place["airport"], "iata"), 10);
            let heading = format!("{} {} - {}", ui::clean_line(ui::text(flight, "number"), 20), code(from), code(to));
            children.push(ui::section(&heading, rows.collect()));
        }
    }
    let props = json!({"isShowingDetail": !failed && !flights.is_empty(), "searchBarPlaceholder": "Filter"});
    shared::finish(view, state, &title, ui::node("List", props, children))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        RUN => ("day".to_owned(), json!(0)),
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    if verb == "day" {
        *state = json!({"day": data});
    }
    if matches!(verb.as_str(), "day" | "refresh") {
        state["result"] = shared::outcome(fetch(payload, state["day"].as_i64().unwrap_or(0)).await);
    }
    Ok(show(state, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_numbers_are_recognised() {
        for (raw, number) in [("ab123", "AB123"), (" u2 8001 ", "U28001"), ("6e-1", "6E1"), ("UAL525", "UAL525"), ("BA 1a", "BA1A")] {
            assert_eq!(flight_number(raw).as_deref(), Some(number));
        }
        for bad in ["", "AB", "123", "AB12345", "1234567", "AB/12", "ÄB12", "../x1", "АВ123", "✈️1"] {
            assert_eq!(flight_number(bad), None, "{bad}");
        }
    }

    #[test]
    fn both_forms_of_a_time_are_read() {
        let old = json!({"scheduledTimeLocal": "2026-12-24 14:05+01:00"});
        let new = json!({"scheduledTime": {"utc": "2026-12-24 13:05Z", "local": "2026-12-24 14:05+01:00"}, "revisedTime": {"local": "2026-12-24 14:20+01:00"}});
        for place in [&old, &new] {
            assert_eq!(clock(time(place, &["scheduledTime"], "local")), "14:05");
        }
        assert_eq!(clock(time(&new, &["actualTime", "revisedTime"], "local")), "14:20");
        assert_eq!(day("2026-12-24 14:05+01:00"), "Thu, Dec 24, 2026");
        for bad in ["", "2026-12-24", "ЖЖЖЖЖЖЖЖЖЖЖЖЖ", "aaaaaaaaaaaaaaaaaaa"] {
            assert_eq!((clock(bad), day(bad).len() > 20), ("", false), "{bad}");
        }
    }

    #[test]
    fn panels_survive_an_empty_flight() {
        for panel in [general(&json!({})), airport(&json!({}), true), airport(&Value::Null, false)] {
            assert!(list(&panel.beside("")["metadata"]["children"]).len() > 5);
        }
        assert_eq!(status("EnRoute"), ("En Route".into(), "green"));
        assert_eq!(status("Новый"), ("Новый".into(), "purple"));
    }
}
