//! Forecasts and sun times of MET Norway. Its terms: say where the data comes from, ask again only
//! after the time in `Expires`, and send coordinates with at most four decimals.
use crate::{
    cache,
    kit::{self, text, Fault},
    yr_places::degrees,
};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::Request};

const FORECAST: &str = "https://api.met.no/weatherapi/locationforecast/2.0/compact";
const SUN: &str = "https://api.met.no/weatherapi/sunrise/3.0/sun";
const NAME: &str = "MET Norway";
/// A forecast older than this is not shown, even without a connection.
const OLDEST: i64 = 24 * 60 * 60;

/// One time of a forecast, in metric units.
#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub time: DateTime<Local>,
    pub temperature: Option<f64>,
    pub wind: Option<f64>,
    /// Where the wind comes from, in degrees.
    pub from: Option<f64>,
    pub symbol: String,
    /// Millimeters in the hours after this time.
    pub rain: Option<f64>,
}

fn seconds(stamp: &str) -> Option<i64> {
    let stamp = stamp.trim();
    // The sun times come without seconds.
    let time = DateTime::parse_from_rfc3339(stamp).or_else(|_| DateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M%:z")).or_else(|_| DateTime::parse_from_rfc2822(stamp));
    time.ok().map(|time| time.timestamp())
}

pub fn local(seconds: i64) -> Option<DateTime<Local>> {
    Some(DateTime::<Utc>::from_timestamp(seconds, 0)?.with_timezone(&Local))
}

fn finite(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite() && number.abs() < 1e6)
}

/// What is kept of a forecast: one short list per time.
fn compact(body: &Value) -> Option<Value> {
    let series = body["properties"]["timeseries"].as_array()?;
    let mut rows = vec![];
    for entry in series.iter().take(400) {
        let (Some(time), data) = (seconds(text(entry, "time")), &entry["data"]) else { continue };
        let next = ["next_1_hours", "next_6_hours", "next_12_hours"].map(|part| &data[part]);
        let symbol = next.iter().map(|part| text(&part["summary"], "symbol_code")).find(|code| !code.is_empty()).unwrap_or_default();
        let rain = next.iter().find_map(|part| finite(&part["details"]["precipitation_amount"]));
        let now = &data["instant"]["details"];
        rows.push(json!([time, finite(&now["air_temperature"]), finite(&now["wind_speed"]), finite(&now["wind_from_direction"]), ui::clean_line(symbol, 60), rain]));
    }
    (!rows.is_empty()).then(|| json!({"updated": seconds(text(&body["properties"]["meta"], "updated_at")), "series": rows}))
}

pub fn points(forecast: &Value) -> Vec<Point> {
    let point = |row: &Value| {
        Some(Point {
            time: local(row[0].as_i64()?)?, temperature: finite(&row[1]), wind: finite(&row[2]), from: finite(&row[3]),
            symbol: row[4].as_str().unwrap_or_default().to_owned(), rain: finite(&row[5]),
        })
    };
    let mut points: Vec<Point> = kit::array(&forecast["series"]).iter().filter_map(point).collect();
    points.sort_by_key(|point| point.time);
    points
}

/// Removes the oldest entries beyond `most`.
fn prune(entries: &mut Value, most: usize) {
    let Some(entries) = entries.as_object_mut() else { return };
    let mut ages: Vec<i64> = entries.values().map(|entry| entry["asked"].as_i64().unwrap_or_default()).collect();
    if ages.len() > most {
        ages.sort_unstable();
        let limit = ages[ages.len() - most];
        entries.retain(|_, entry| entry["asked"].as_i64().unwrap_or_default() >= limit);
    }
}

/// Asks for one forecast. `old` is the expired one, if any.
async fn fetch(lat: f64, lon: f64, old: Value) -> Result<Value, Fault> {
    let url = kit::address(FORECAST, &[("lat", &degrees(lat)), ("lon", &degrees(lon))]);
    let modified = text(&old, "modified").to_owned();
    let request = || {
        let request = Request::get(&url);
        if modified.is_empty() { request } else { request.header("If-Modified-Since", &modified) }
    };
    let reply = kit::read(request).await?;
    let now = Utc::now().timestamp();
    // Half an hour when the header is missing; a wrong one must not keep a forecast for days.
    let expires = reply.header("expires").and_then(seconds).unwrap_or(now + 1800).clamp(now + 60, now + 6 * 3600);
    let modified = ui::clean_line(reply.header("last-modified").unwrap_or(&modified), 100);
    let mut entry = if reply.status == 304 && old.is_object() {
        old
    } else {
        let body = kit::judge(reply, NAME)?;
        compact(&body).ok_or_else(|| Fault::titled("Unreadable Answer", "MET Norway sent no forecast for this place."))?
    };
    entry["expires"] = json!(expires);
    entry["modified"] = json!(modified);
    entry["asked"] = json!(now);
    Ok(entry)
}

/// The forecasts of several places, in the order given. Without a connection an older one is used.
pub async fn forecasts(ctx: &ExtensionContext, places: &[(f64, f64)]) -> Vec<Result<Value, Fault>> {
    let mut saved = cache::load(ctx, "forecasts").await;
    let now = Utc::now().timestamp();
    let key = |&(lat, lon): &(f64, f64)| format!("{},{}", degrees(lat), degrees(lon));
    let mut due: Vec<(String, f64, f64, Value)> = vec![];
    for place in places {
        let key = key(place);
        let valid = saved[&key]["expires"].as_i64().is_some_and(|until| (now..now + 7 * 3600).contains(&until)) && saved[&key]["series"].is_array();
        if !valid && !due.iter().any(|(other, ..)| *other == key) {
            due.push((key.clone(), place.0, place.1, saved[&key].clone()));
        }
    }
    let asked = !due.is_empty();
    let answers = kit::fan_out(due, 4, |(key, lat, lon, old)| async move { (key, fetch(lat, lon, old).await) }).await;
    let mut faults: Map<String, Value> = Map::new();
    let mut failed = vec![];
    for (key, answer) in answers {
        match answer {
            Ok(entry) => saved[&key] = entry,
            Err(fault) => {
                faults.insert(key.clone(), json!(failed.len()));
                failed.push(fault);
            }
        }
    }
    let result = places.iter().map(|place| {
        let key = key(place);
        let usable = saved[&key]["series"].is_array() && saved[&key]["asked"].as_i64().is_some_and(|asked| now - asked < OLDEST);
        match faults.get(&key).and_then(Value::as_u64).and_then(|at| failed.get(usize::try_from(at).ok()?)) {
            Some(fault) if !usable => Err(fault.clone()),
            _ => Ok(saved[&key].clone()),
        }
    }).collect();
    if asked {
        prune(&mut saved, 60);
        cache::save(ctx, "forecasts", &saved).await;
    }
    result
}

/// Sunrise and sunset, `[null, null]` when unknown or when the sun stays up or down.
pub async fn suns(ctx: &ExtensionContext, wanted: Vec<(f64, f64, NaiveDate)>) -> Vec<Value> {
    let mut saved = cache::load(ctx, "suns").await;
    let key = |&(lat, lon, day): &(f64, f64, NaiveDate)| format!("{},{},{day}", degrees(lat), degrees(lon));
    let due: Vec<(f64, f64, NaiveDate)> = wanted.iter().filter(|spot| !saved[&key(spot)]["sun"].is_array()).copied().collect();
    let asked = !due.is_empty();
    let answers = kit::fan_out(due, 4, |spot| async move {
        let (lat, lon, day) = spot;
        let url = kit::address(SUN, &[("lat", &degrees(lat)), ("lon", &degrees(lon)), ("date", &day.to_string())]);
        let body = kit::judge(Request::get(url).send().await.ok()?, NAME).ok()?;
        let events = body["properties"].as_object()?;
        let at = |event: &str| events.get(event).and_then(|event| seconds(text(event, "time")));
        Some((spot, json!([at("sunrise"), at("sunset")])))
    });
    for (spot, sun) in answers.await.into_iter().flatten() {
        saved[&key(&spot)] = json!({"sun": sun, "asked": Utc::now().timestamp()});
    }
    let result = wanted.iter().map(|spot| Some(&saved[&key(spot)]["sun"]).filter(|sun| sun.is_array()).cloned().unwrap_or(json!([null, null]))).collect();
    if asked {
        prune(&mut saved, 400);
        cache::save(ctx, "suns", &saved).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_come_in_three_forms() {
        assert_eq!(seconds("2026-12-25T08:19+00:00"), seconds("2026-12-25T08:19:00Z"));
        assert_eq!(seconds("Fri, 25 Dec 2026 08:19:00 GMT"), seconds("2026-12-25T08:19:00Z"));
        assert_eq!((seconds(""), seconds("soon"), local(i64::MAX)), (None, None, None));
    }

    #[test]
    fn a_forecast_is_shortened_and_read_back() {
        let body = json!({"properties": {"meta": {"updated_at": "2026-12-25T08:00:00Z"}, "timeseries": [
            {"time": "2026-12-25T10:00:00Z", "data": {"instant": {"details": {"air_temperature": -3.4, "wind_speed": 2, "wind_from_direction": 350.1}}, "next_6_hours": {"summary": {"symbol_code": "snow"}, "details": {"precipitation_amount": 1.5}}}},
            {"time": "2026-12-25T09:00:00Z", "data": {}}, {"time": "later"}, null,
        ]}});
        let points = points(&compact(&body).unwrap());
        assert_eq!(points.len(), 2);
        assert_eq!((points[0].temperature, points[0].symbol.as_str()), (None, ""));
        assert_eq!((points[1].temperature, points[1].from, points[1].symbol.as_str(), points[1].rain), (Some(-3.4), Some(350.1), "snow", Some(1.5)));
        assert_eq!((compact(&json!({})), compact(&json!({"properties": {"timeseries": []}}))), (None, None));
    }

    #[test]
    fn the_oldest_entries_go_first() {
        let mut entries = json!({"a": {"asked": 1}, "b": {"asked": 3}, "c": {"asked": 2}});
        prune(&mut entries, 2);
        assert_eq!(entries.as_object().unwrap().keys().collect::<Vec<_>>(), ["b", "c"]);
    }
}
