//! Cron Description: explains a cron expression and works out its next runs in a time zone.
mod schedule;

use chrono::{DateTime, Duration, Local, Offset, TimeZone, Utc};
use chrono_tz::{Tz, TZ_VARIANTS};
use schedule::Cron;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const START: &str = "* * * * *";
const FORMAT: &str = "%a, %b %-d, %Y, %H:%M:%S %Z";

/// The computer's own time zone, or UTC when the system does not name a known one.
fn local_zone() -> Tz {
    let named = iana_time_zone::get_timezone().ok().and_then(|name| name.parse().ok());
    zone_like(named, |utc| Local.offset_from_utc_datetime(&utc.naive_utc()).fix().local_minus_utc(), Utc::now())
}

/// The named zone, unless it contradicts the computer's own clock. Windows reports "Central Asia
/// Standard Time" (UTC+6) as Asia/Almaty, which moved to UTC+5 in 2024.
fn zone_like(named: Option<Tz>, system: impl Fn(DateTime<Utc>) -> i32, utc: DateTime<Utc>) -> Tz {
    let offset = |zone: Tz, at: DateTime<Utc>| at.with_timezone(&zone).offset().fix().local_minus_utc();
    if let Some(zone) = named.filter(|zone| offset(*zone, utc) == system(utc)) {
        return zone;
    }
    let year: Vec<_> = (0..12).map(|month| utc + Duration::days(month * 30)).map(|at| (at, system(at))).collect();
    let region = |zone: Tz| zone.name().split('/').next();
    let alike = || TZ_VARIANTS.iter().copied().filter(|zone| year.iter().all(|(at, east)| offset(*zone, *at) == *east));
    let near = alike().find(|zone| named.is_some_and(|named| region(named) == region(*zone)));
    near.or_else(|| alike().next()).unwrap_or(Tz::UTC)
}

/// The zone from the settings, and whether the setting was unusable.
fn default_zone(payload: &Value) -> (Tz, bool) {
    match ui::text(&payload["preferences"], "defaultTimezone").trim() {
        "" => (local_zone(), false),
        name => name.parse().map_or_else(|_| (local_zone(), true), |zone| (zone, false)),
    }
}

fn describe(field: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": field, "text": text}), vec![])
}

struct Answer {
    description: String,
    next: Option<DateTime<Tz>>,
    later: Vec<DateTime<Tz>>,
}

fn answer(expression: &str, zone: Tz, now: DateTime<Utc>) -> Result<Answer, String> {
    let cron = Cron::parse(expression)?;
    let mut runs = Vec::new();
    let mut from = now;
    while runs.len() < 4 {
        let Some(run) = cron.next(zone, from) else { break };
        from = run.with_timezone(&Utc);
        runs.push(run);
    }
    let mut runs = runs.into_iter();
    Ok(Answer { description: cron.describe(), next: runs.next(), later: runs.collect() })
}

fn stamp(run: &DateTime<Tz>, zone: Tz) -> String {
    format!("{} ({zone})", run.with_timezone(&zone).format(FORMAT))
}

fn show(state: &mut Value) -> Value {
    let expression = ui::text(state, "cron").to_owned();
    let zone: Tz = ui::text(state, "timezone").parse().unwrap_or(Tz::UTC);
    let local = local_zone();
    let result = answer(&expression, zone, Utc::now());
    let mut view = ui::View::default();
    // Submit actions carry the current field values, so a copy never uses an older expression.
    let actions = [
        view.submit("Copy Description", "copy-description", Value::Null),
        view.submit("Copy Cron Expression", "copy-expression", Value::Null),
        view.submit("Copy Next Run", "copy-next", Value::Null),
    ];
    // The field keeps what is being typed: without `value` the app never overwrites it.
    let mut cron = ui::node(
        "Form.TextField",
        json!({"id": "cron", "title": "Cron Expression", "defaultValue": expression, "placeholder": START,
               "autoFocus": true, "actionId": view.callback("cron", Value::Null)}),
        vec![],
    );
    let zones = TZ_VARIANTS
        .iter()
        .map(|zone| ui::node("Form.Dropdown.Item", json!({"value": zone.name(), "title": zone.name()}), vec![]))
        .collect();
    let dropdown = ui::node(
        "Form.Dropdown",
        json!({"id": "timezone", "title": "Cron Timezone", "defaultValue": zone.name(),
               "actionId": view.callback("timezone", Value::Null)}),
        zones,
    );
    let mut rows = Vec::new();
    match result {
        Err(reason) => {
            cron["props"]["error"] = json!(reason);
            rows.push(describe("Description", "—"));
            rows.push(describe("Next Run", "—"));
        }
        Ok(answer) => {
            rows.push(describe("Description", &answer.description));
            match answer.next {
                None => rows.push(describe("Next Run", "Never: no date in the next 40 years matches")),
                Some(run) => {
                    rows.push(describe("Next Run", &stamp(&run, zone)));
                    if zone != local {
                        rows.push(describe("In Your Timezone", &stamp(&run, local)));
                    }
                    let later: Vec<_> = answer.later.iter().map(|run| run.format(FORMAT).to_string()).collect();
                    if !later.is_empty() {
                        rows.push(describe("After That", &later.join("\n")));
                    }
                }
            }
        }
    }
    let mut children = vec![cron, dropdown, ui::node("Form.Separator", json!({}), vec![])];
    children.append(&mut rows);
    let mut reply =
        view.finish(state, "Describe Cron", ui::node("Form", json!({"actionIds": actions}), children));
    reply["refreshMs"] = Value::Null;
    reply
}

async fn copy(ctx: &ExtensionContext, verb: &str, state: &Value) -> CoreResult {
    let expression = ui::text(state, "cron").trim();
    let zone: Tz = ui::text(state, "timezone").parse().unwrap_or(Tz::UTC);
    let (text, done) = if verb == "copy-expression" {
        (expression.to_owned(), "Copied the cron expression")
    } else {
        let answer = match answer(expression, zone, Utc::now()) {
            Ok(answer) => answer,
            Err(reason) => return Ok(sdk::no_view(&format!("Nothing copied. {reason}"))),
        };
        if verb == "copy-description" {
            (answer.description, "Copied the description")
        } else {
            match answer.next {
                Some(run) => (stamp(&run, local_zone()), "Copied the next run in your timezone"),
                None => return Ok(sdk::no_view("Nothing copied. This schedule never runs.")),
            }
        }
    };
    if text.is_empty() {
        return Ok(sdk::no_view("Nothing copied. Type a cron expression first."));
    }
    ui::checked(sdk::copy(ctx, &text).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(done))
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
            let (zone, invalid) = default_zone(payload);
            *state = json!({"cron": START, "timezone": zone.name()});
            let reply = show(state);
            Ok(if invalid {
                let text = format!("The default timezone in the settings is unknown. Using {zone}.");
                crate::with_notice(reply, &text, false)
            } else {
                reply
            })
        }
        "extension:invoke-action" => {
            let values = &payload["formValues"];
            let route = ui::route(state, payload);
            let verb = route.as_ref().map_or("", |(verb, _)| verb.as_str());
            for field in ["cron", "timezone"] {
                let value = if verb == field { &values["value"] } else { &values[field] };
                if let Some(value) = value.as_str() {
                    state[field] = json!(value);
                }
            }
            if verb.starts_with("copy-") { copy(ctx, verb, state).await } else { Ok(show(state)) }
        }
        "extension:refresh-session" => Ok(show(state)),
        _ => Ok(sdk::unchanged()),
    }
}
