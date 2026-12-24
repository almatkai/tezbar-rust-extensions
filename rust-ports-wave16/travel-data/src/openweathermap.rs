//! OpenWeatherMap: the weather now, by the hour and by the day for one place.
use crate::shared::{self, list, num, Problem, ACT, RUN, SEARCH};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.openweathermap.org/";
const NO_SUBSCRIPTION: &str = "OpenWeatherMap refused the forecast. The key must be valid and needs the separate \"One Call by Call\" \
    subscription, which has a free daily amount. A new key can take a few hours to start working.";

struct Units {
    imperial: bool,
}

impl Units {
    fn of(payload: &Value) -> Self {
        Self { imperial: payload["preferences"]["unitsystem"] == "imperial" }
    }

    fn degree(&self) -> &'static str {
        if self.imperial { "°F" } else { "°C" }
    }

    /// The service sends metres per second in the metric system.
    fn wind(&self, point: &Value, digits: usize) -> String {
        let (factor, unit) = if self.imperial { (1.0, "mph") } else { (3.6, "km/h") };
        let speed = num(&point["wind_speed"]).map_or_else(|| "-".into(), |speed| fixed(speed * factor, digits));
        format!("{speed} {unit} {}", num(&point["wind_deg"]).map_or("", arrow)).trim_end().to_owned()
    }
}

/// Where the wind blows to; the service says where it comes from.
fn arrow(degrees: f64) -> &'static str {
    const ARROWS: [&str; 8] = ["↓", "↙", "←", "↖", "↑", "↗", "→", "↘"];
    ARROWS[((degrees.rem_euclid(360.0) + 22.5) / 45.0) as usize % 8]
}

/// Rounded, without useless zeros and without "-0".
fn fixed(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text };
    if text == "-0" { "0".into() } else { text }
}

fn round(value: &Value) -> String {
    num(value).map_or_else(|| "-".into(), |n| fixed(n, 0))
}

fn exact(value: &Value) -> String {
    num(value).map_or_else(|| "-".into(), |n| fixed(n, 2))
}

/// "51.5,-0.12", when both numbers are a place on Earth.
fn coordinates(query: &str) -> Option<(f64, f64)> {
    let (latitude, longitude) = query.split_once(',')?;
    let read = |text: &str, limit: f64| text.trim().parse::<f64>().ok().filter(|n| n.abs() <= limit);
    Some((read(latitude, 90.0)?, read(longitude, 180.0)?))
}

fn count(payload: &Value, name: &str, default: usize) -> usize {
    match ui::text(&payload["preferences"], name).trim().parse::<f64>() {
        // A negative number becomes zero.
        Ok(number) if !number.is_nan() => number as usize,
        _ => default,
    }
}

async fn ask(path: &str, query: &[(&str, &str)], key: &str) -> Result<Value, Problem> {
    let mut all = query.to_vec();
    all.push(("appid", key));
    let reply = web::Request::get(shared::address(&format!("{API}{path}"), &all)).timeout(15).send().await?;
    shared::answer(reply, key)
}

async fn fetch(payload: &Value, query: &str) -> Result<Value, Problem> {
    let key = shared::secret(payload, "apikey", "OpenWeatherMap", "openweathermap.org")?;
    let (latitude, longitude, place) = match coordinates(query) {
        Some((latitude, longitude)) => (latitude, longitude, format!("{latitude}, {longitude}")),
        None => {
            let found = ask("geo/1.0/direct", &[("q", query), ("limit", "1")], key).await?;
            let first = &list(&found).first().ok_or_else(|| Problem::from(format!("There is no place called \"{query}\".")))?;
            let (Some(latitude), Some(longitude)) = (num(&first["lat"]), num(&first["lon"])) else {
                return Err("OpenWeatherMap sent an answer this extension cannot read".into());
            };
            let parts = ["name", "state", "country"].map(|part| ui::text(first, part));
            (latitude, longitude, parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", "))
        }
    };
    let units = if Units::of(payload).imperial { "imperial" } else { "metric" };
    let place_query = [("lat", &*latitude.to_string()), ("lon", &*longitude.to_string()), ("units", units), ("exclude", "minutely,alerts")];
    let weather = ask("data/3.0/onecall", &place_query, key).await.map_err(|problem| match problem.key {
        true => Problem::key(NO_SUBSCRIPTION),
        false => problem,
    })?;
    if !weather["current"].is_object() {
        return Err("OpenWeatherMap sent an answer this extension cannot read".into());
    }
    let keep = |name: &str, most: usize| -> Vec<Value> { list(&weather[name]).iter().take(most).cloned().collect() };
    Ok(json!({
        "place": place,
        "offset": weather["timezone_offset"],
        "units": units,
        "current": weather["current"],
        "hourly": keep("hourly", 48),
        "daily": keep("daily", 8),
    }))
}

/// A moment at the place, whatever the time zone of this computer.
fn clock(data: &Value, at: &Value, format: &str) -> String {
    let moment = at.as_i64().and_then(|at| at.checked_add(data["offset"].as_i64().unwrap_or(0)));
    let moment = moment.and_then(|at| DateTime::from_timestamp(at, 0));
    moment.map_or_else(|| "-".into(), |moment| moment.format(format).to_string())
}

fn icon(point: &Value) -> Value {
    let code = ui::text(&point["weather"][0], "icon");
    match !code.is_empty() && code.len() < 8 && code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        true => json!(format!("https://openweathermap.org/img/wn/{code}@2x.png")),
        false => json!("⛅"),
    }
}

fn condition(point: &Value) -> &str {
    ui::text(&point["weather"][0], "description")
}

fn show(state: &mut Value, payload: &Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let data = &state["result"]["data"];
    let children = if state["result"].is_null() {
        let settings = [view.action("Open Settings", "settings", Value::Null)];
        let text = "Type a city, or coordinates such as 51.5,-0.12. A default place can be set in the extension settings.";
        vec![ui::empty("List.EmptyView", "Search for a place", text, &settings)]
    } else if !data.is_object() {
        vec![shared::failed(&mut view, "Could not load the weather", &state["result"])]
    } else {
        let units = Units { imperial: data["units"] == "imperial" };
        let mut row = |id: String, title: &str, point: &Value, target: Value, extra: Vec<String>| {
            let actions = vec![view.action("Show Details", "details", target), view.action("Refresh", "refresh", Value::Null)];
            let mut row = ui::list_item(&id, title, condition(point), None, actions);
            row["props"]["icon"] = icon(point);
            let mut texts = vec![format!("💧 {} %", round(&point["humidity"])), format!("💨 {}", units.wind(point, 0))];
            texts.extend(extra);
            shared::notes(&mut row, texts);
            row
        };
        let now = &data["current"];
        let current = row("current".into(), &format!("{} {}", round(&now["temp"]), units.degree()), now, json!(["current", 0]), vec![]);
        let later = list(&data["hourly"]).iter().enumerate().filter(|(_, hour)| hour["dt"].as_i64().is_some_and(|at| at * 1000 > shared::now()));
        let hourly: Vec<Value> = later
            .take(count(payload, "hourlyforecastcount", 3))
            .map(|(index, hour)| {
                let title = format!("{}, {} {}", clock(data, &hour["dt"], "%H:%M"), round(&hour["temp"]), units.degree());
                row(format!("hour-{index}"), &title, hour, json!(["hourly", index]), vec![])
            })
            .collect();
        let days = list(&data["daily"]).iter().take(count(payload, "dailyforecastcount", 7)).enumerate();
        let daily: Vec<Value> = days
            .map(|(index, day)| {
                let limits = vec![format!("⬇️ {}", round(&day["temp"]["min"])), format!("⬆️ {}", round(&day["temp"]["max"]))];
                row(format!("day-{index}"), &clock(data, &day["dt"], "%A %-d. %B"), day, json!(["daily", index]), limits)
            })
            .collect();
        let refresh = vec![view.action("Refresh", "refresh", Value::Null)];
        let mut sun = ui::list_item("sun", "Sun", "", None, refresh);
        sun["props"]["icon"] = json!("🕥");
        shared::notes(&mut sun, [format!("🌅 {}", clock(data, &now["sunrise"], "%H:%M")), format!("🌇 {}", clock(data, &now["sunset"], "%H:%M"))]);
        let mut sections = vec![ui::section(&format!("Current ({})", ui::text(data, "place")), vec![current, sun])];
        for (title, rows) in [("Hourly Forecast", hourly), ("Daily Forecast", daily)] {
            if !rows.is_empty() {
                sections.push(ui::section(title, rows));
            }
        }
        sections
    };
    let root = shared::search_list(&query, "Search a city or coordinates", children);
    shared::finish(view, state, "Weather", root)
}

fn details(state: &mut Value, target: &Value) -> Option<Value> {
    let data = state["result"]["data"].clone();
    let kind = target[0].as_str()?;
    let point = match kind {
        "current" => &data["current"],
        _ => data[kind].get(target[1].as_u64()? as usize)?,
    };
    let units = Units { imperial: data["units"] == "imperial" };
    let degree = units.degree();
    let temperatures = match kind {
        "daily" => [("Morning", "morn"), ("Day", "day"), ("Evening", "eve"), ("Night", "night")]
            .map(|(title, key)| format!("{title} {} {degree}", exact(&point["temp"][key])))
            .to_vec(),
        _ => vec![format!("{} {degree}", exact(&point["temp"]))],
    };
    let mut lines = vec![
        ("Condition", icon(point), vec![condition(point).to_owned()]),
        ("Temperature", json!("🌡️"), temperatures),
        ("Humidity", json!("💧"), vec![format!("{} %", exact(&point["humidity"]))]),
        ("Pressure", json!("📈"), vec![format!("{} hPa", exact(&point["pressure"]))]),
        ("Wind", json!("💨"), vec![units.wind(point, 1)]),
        ("UV Index", json!("☀️"), vec![exact(&point["uvi"])]),
        ("Dew Point", json!("🌫️"), vec![format!("{} {degree}", exact(&point["dew_point"]))]),
    ];
    if kind != "hourly" {
        lines.push(("Sunrise", json!("🌅"), vec![clock(&data, &point["sunrise"], "%H:%M")]));
        lines.push(("Sunset", json!("🌇"), vec![clock(&data, &point["sunset"], "%H:%M")]));
    }
    let title = match kind {
        "current" => "Current Weather".into(),
        "hourly" => clock(&data, &point["dt"], "%A, %H:%M"),
        _ => clock(&data, &point["dt"], "%A %-d. %B"),
    };
    let mut view = ui::View::default();
    let rows = lines.into_iter().enumerate().map(|(index, (title, icon, texts))| {
        let copy = view.action("Copy", "copy", texts.join(", "));
        let mut row = ui::list_item(&index.to_string(), title, "", None, vec![copy]);
        row["props"]["icon"] = icon;
        shared::notes(&mut row, texts);
        row
    });
    let rows: Vec<Value> = rows.collect();
    let back = view.callback("back", Value::Null);
    let root = ui::node("List", json!({"backActionId": back, "searchBarPlaceholder": "Filter"}), rows);
    Some(shared::finish(view, state, &title, root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        RUN | SEARCH => {
            *state = json!({"query": shared::term(ui::text(payload, "searchText"))});
            if op == SEARCH {
                shared::pause().await;
            }
            ("refresh".to_owned(), Value::Null)
        }
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    match verb.as_str() {
        "refresh" => {
            let typed = ui::text(state, "query").to_owned();
            let query = if typed.is_empty() { shared::term(ui::text(&payload["preferences"], "defaultquery")) } else { typed };
            state["result"] = match query.is_empty() {
                false => shared::outcome(fetch(payload, &query).await),
                // Without a key the first screen says so, before anything is typed.
                true => shared::secret(payload, "apikey", "OpenWeatherMap", "openweathermap.org").map_or_else(|p| shared::outcome(Err(p)), |_| Value::Null),
            };
        }
        "details" => {
            if let Some(reply) = details(state, &data) {
                return Ok(reply);
            }
        }
        _ => {}
    }
    Ok(show(state, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_are_told_from_names() {
        assert_eq!(coordinates("51.5, -0.12"), Some((51.5, -0.12)));
        for name in ["London", "London,GB", "91,0", "0,181", "1,2,3", "NaN,1", ",", "Париж,ФР"] {
            assert_eq!(coordinates(name), None, "{name}");
        }
    }

    #[test]
    fn numbers_are_shown_in_the_chosen_units() {
        let point = json!({"wind_speed": 10, "wind_deg": 350});
        assert_eq!(Units { imperial: false }.wind(&point, 0), "36 km/h ↓");
        assert_eq!(Units { imperial: true }.wind(&point, 1), "10 mph ↓");
        assert_eq!(Units { imperial: true }.wind(&json!({}), 1), "- mph");
        assert_eq!([0.0, 45.0, 90.0, 337.4, -90.0, 720.0].map(arrow), ["↓", "↙", "←", "↘", "→", "↓"]);
        assert_eq!([fixed(-0.2, 0), fixed(1.50, 2), fixed(100.0, 0), fixed(7.0, 2)], ["0", "1.5", "100", "7"]);
    }

    #[test]
    fn counts_come_from_the_settings() {
        for (text, expected) in [("5", 5), ("0", 0), ("-2", 0), ("", 3), ("x", 3), ("2.9", 2), ("NaN", 3)] {
            assert_eq!(count(&json!({"preferences": {"n": text}}), "n", 3), expected, "{text}");
        }
    }

    #[test]
    fn times_are_those_of_the_place() {
        let data = json!({"offset": 19800});
        assert_eq!(clock(&data, &json!(1_766_534_400), "%A %-d. %B %H:%M"), "Wednesday 24. December 05:30");
        assert_eq!(clock(&data, &json!(i64::MAX), "%H"), "-");
        assert_eq!(clock(&data, &json!(null), "%H"), "-");
        assert_eq!(icon(&json!({"weather": [{"icon": "../x"}]})), "⛅");
    }
}
