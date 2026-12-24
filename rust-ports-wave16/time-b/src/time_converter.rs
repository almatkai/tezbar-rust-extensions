//! Convert Time: one time or span, written for several places at once.
use crate::{
    clock::Now,
    kit,
    when::{self, Reading},
    zones,
};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const FORMATS: [(&str, &str); 2] = [("inline", "Inline"), ("list", "List")];
const MAX_PLACES: usize = 30;
const HELP: &str = "Times: 3pm, 15:30, noon, now. Days: tomorrow 3pm, next Friday 2pm, in 3 hours. \
                    Spans: 1pm - 3pm. Times are in your time zone unless you add one, such as 9am PST.";

type Place = (String, Tz);

/// The typed places, or the usual ones. Every unknown name is reported.
fn places(typed: &str, usual: &str) -> Result<Vec<Place>, String> {
    let text = if typed.trim().is_empty() { usual } else { typed };
    let names: Vec<&str> = text.split(',').map(str::trim).filter(|name| !name.is_empty()).collect();
    if names.is_empty() {
        return Err("Enter at least one place".into());
    }
    if names.len() > MAX_PLACES {
        return Err(format!("At most {MAX_PLACES} places can be converted at once"));
    }
    let found = names.iter().map(|name| zones::find(name).map(|zone| (zones::display(name), zone)));
    let (known, unknown): (Vec<_>, Vec<_>) = found.partition(Result::is_ok);
    if unknown.is_empty() {
        return Ok(known.into_iter().flatten().collect());
    }
    Err(unknown.into_iter().filter_map(Result::err).collect::<Vec<_>>().join(" "))
}

fn line(reading: &Reading, (name, zone): &Place, days: bool) -> String {
    let show = |at: DateTime<Utc>, format: &str| at.with_timezone(zone).format(format).to_string();
    let Some(end) = reading.end else {
        let format = match (reading.dated, reading.with_year) {
            (false, _) => "%-I:%M %p",
            (true, false) => "%A, %b %-d, %-I:%M %p",
            (true, true) => "%A, %b %-d, %Y %-I:%M %p",
        };
        return format!("{} {name}", show(reading.start, format));
    };
    let (from, to) = (show(reading.start, "%-I:%M %p"), show(end, "%-I:%M %p"));
    let (first, last) = (show(reading.start, "%A"), show(end, "%A"));
    match (days, first == last) {
        (false, _) => format!("{from} - {to} {name}"),
        (true, true) => format!("{from} - {to} ({last}) {name}"),
        (true, false) => format!("{from} ({first}) - {to} ({last}) {name}"),
    }
}

fn convert(reading: &Reading, places: &[Place], list: bool) -> String {
    let crosses = |zone: &Tz| {
        let day = |at: DateTime<Utc>| at.with_timezone(zone).date_naive();
        reading.end.is_some_and(|end| day(reading.start) != day(end))
    };
    // One place that needs the names of days gives them to all.
    let days = reading.dated || places.iter().any(|(_, zone)| crosses(zone));
    let lines = places.iter().map(|place| line(reading, place, days));
    if list {
        lines.map(|line| format!("• {line}")).collect::<Vec<_>>().join("\n")
    } else {
        lines.collect::<Vec<_>>().join(" / ")
    }
}

#[derive(Default)]
struct Errors {
    time: Option<String>,
    locations: Option<String>,
}

fn chosen_format(payload: &Value) -> &'static str {
    let typed = kit::typed(payload, "outputFormat");
    let wanted = if typed.is_empty() { ui::text(&payload["preferences"], "defaultFormat") } else { &typed };
    if wanted == "list" { "list" } else { "inline" }
}

fn form(payload: &Value, result: &str, errors: &Errors, state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = vec![view.submit("Convert Time", "paste", Value::Null), view.submit("Convert and Copy", "copy", Value::Null)];
    let usual = ui::clean_line(ui::text(&payload["preferences"], "defaultLocations"), 500);
    let time = kit::field("Form.TextField", "time", "Time", &kit::typed(payload, "time"), "3pm, 1pm - 3pm, next Thursday 2pm");
    let locations = kit::field("Form.TextField", "locations", "Locations", &kit::typed(payload, "locations"), &usual);
    let mut fields = vec![
        kit::with_error(time, errors.time.as_ref()),
        kit::with_error(locations, errors.locations.as_ref()),
        kit::choice("outputFormat", "Format", chosen_format(payload), &FORMATS),
    ];
    if !result.is_empty() {
        fields.push(ui::node("Form.Description", json!({"title": "Result", "text": result}), vec![]));
    }
    fields.push(ui::node("Form.Description", json!({"title": "Examples", "text": HELP}), vec![]));
    view.finish(state, "Convert Time", ui::node("Form", json!({"actionIds": actions}), fields))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let verb = match op {
        "extension:run-command" => String::new(),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default().0,
        _ => return Ok(sdk::unchanged()),
    };
    if verb.is_empty() {
        return Ok(form(payload, "", &Errors::default(), state));
    }
    let reading = when::read_text(&kit::typed(payload, "time"), Now::read());
    let places = places(&kit::typed(payload, "locations"), ui::text(&payload["preferences"], "defaultLocations"));
    let (reading, places) = match (reading, places) {
        (Ok(reading), Ok(places)) => (reading, places),
        (reading, places) => {
            let errors = Errors { time: reading.err(), locations: places.err() };
            return Ok(form(payload, "", &errors, state));
        }
    };
    let text = convert(&reading, &places, chosen_format(payload) == "list");
    let view = form(payload, &text, &Errors::default(), state);
    let copied = kit::copied(ctx, &text, view.clone(), "Times converted and copied").await;
    if verb == "paste" && copied["effects"][0]["style"] == "success" && kit::paste(ctx, &text).await.is_ok() {
        return Ok(kit::notice(view, "Times converted and pasted", true));
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    fn result(text: &str, list: bool) -> String {
        // Wednesday, 24 June 2026, 10:15 in Austin.
        let now = now("2026-06-24T15:15:00Z", "America/Chicago");
        convert(&when::read_text(text, now).unwrap(), &places("", "Austin, London, Tokyo").unwrap(), list)
    }

    #[test]
    fn times_are_written_for_every_place() {
        assert_eq!(result("3pm", false), "3:00 PM Austin / 9:00 PM London / 5:00 AM Tokyo");
        assert_eq!(
            result("tomorrow 3pm", true),
            "• Thursday, Jun 25, 3:00 PM Austin\n• Thursday, Jun 25, 9:00 PM London\n• Friday, Jun 26, 5:00 AM Tokyo"
        );
        assert!(result("Mar 14 2027 3pm", false).starts_with("Sunday, Mar 14, 2027 3:00 PM Austin / Sunday, Mar 14, 2027 8:00 PM"));
    }

    #[test]
    fn spans_name_days_when_needed() {
        assert_eq!(result("5am - 6am", false), "5:00 AM - 6:00 AM Austin / 11:00 AM - 12:00 PM London / 7:00 PM - 8:00 PM Tokyo");
        assert_eq!(
            result("5pm - 7pm", false),
            "5:00 PM - 7:00 PM (Wednesday) Austin / 11:00 PM (Wednesday) - 1:00 AM (Thursday) London / 7:00 AM - 9:00 AM (Thursday) Tokyo"
        );
        assert!(result("friday 5am - 6am", false).starts_with("5:00 AM - 6:00 AM (Friday) Austin"));
    }

    #[test]
    fn places_come_from_the_field_or_the_settings() {
        let names = |typed: &str, usual: &str| places(typed, usual).map(|found| found.into_iter().map(|(name, _)| name).collect::<Vec<_>>());
        assert_eq!(names("nyc,, new york ,LAX", "Austin").unwrap(), ["Nyc", "New York", "LAX"]);
        assert_eq!(names(" ", "Austin").unwrap(), ["Austin"]);
        assert_eq!(names("", " , ").unwrap_err(), "Enter at least one place");
        let error = names("Paris, Атлантида, frank", "").unwrap_err();
        assert!(error.contains("“Атлантида”") && error.contains("Frankfurt") && !error.contains("Paris"), "{error}");
        assert!(names(&"Paris,".repeat(31), "").is_err());
    }
}
