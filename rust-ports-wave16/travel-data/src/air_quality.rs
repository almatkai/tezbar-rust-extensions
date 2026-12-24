//! Air Quality: the index of one city or station from the World Air Quality Index project, as a
//! list and in the menu bar.
use crate::{
    shared::{self, list, Problem, ACT, RUN},
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "aqicn.org/data-platform/token";

struct Level {
    /// The highest index of this level.
    limit: f64,
    name: &'static str,
    color: &'static str,
    meaning: &'static str,
}

const fn level(limit: f64, name: &'static str, color: &'static str, meaning: &'static str) -> Level {
    Level { limit, name, color, meaning }
}

const HAZARDOUS: Level = level(f64::INFINITY, "Hazardous", "red", "A health alert: stay indoors if you can.");
const LEVELS: [Level; 5] = [
    level(50.0, "Good", "green", "The air is clean enough for everyone."),
    level(100.0, "Moderate", "yellow", "Acceptable, but very sensitive people may notice it."),
    level(150.0, "Unhealthy for Sensitive Groups", "orange", "Children, older people and people with lung or heart disease may feel it."),
    level(200.0, "Unhealthy", "red", "Anyone may feel it, sensitive people more strongly."),
    level(300.0, "Very Unhealthy", "red", "A health warning: everyone is likely to be affected."),
];

fn rate(index: f64) -> &'static Level {
    LEVELS.iter().find(|level| index <= level.limit).unwrap_or(&HAZARDOUS)
}

/// The station part of the address, from a name, an aqicn.org page or an id such as `@1234`.
fn station(raw: &str) -> String {
    let text: String = raw.to_lowercase().split_whitespace().collect();
    let mut name = text.as_str();
    for prefix in ["https://", "http://", "aqicn.org/", "city/", "station/"] {
        name = name.strip_prefix(prefix).unwrap_or(name);
    }
    let parts: Vec<String> = name
        .split('/')
        .filter(|part| !matches!(*part, "" | "." | ".."))
        .map(|part| sdk::encode_component(&part.replace('@', "A")))
        .collect();
    if parts.is_empty() { "here".into() } else { parts.join("/") }
}

async fn fetch(preferences: &Value) -> Result<Value, Problem> {
    let payload = json!({"preferences": preferences});
    let token = shared::secret(&payload, "apiToken", "World Air Quality Index", SITE)?;
    let base = format!("https://api.waqi.info/feed/{}/", station(ui::text(preferences, "city")));
    let reply = web::Request::get(shared::address(&base, &[("token", token)])).send().await?;
    read(shared::answer(reply, token)?, token)
}

fn read(mut answer: Value, token: &str) -> Result<Value, Problem> {
    let Some(answer) = answer.as_object_mut() else {
        return Err("The World Air Quality Index sent an answer this extension cannot read".into());
    };
    let data = answer.remove("data").unwrap_or_default();
    if answer.get("status").is_some_and(|status| status == "ok") && data["city"].is_object() {
        return Ok(data);
    }
    let said = answer.get("msg").and_then(Value::as_str).or(data.as_str()).or(data["msg"].as_str());
    let said = ui::clean_line(&said.unwrap_or("no reason given").replace(token, "***"), 200);
    let lower = said.to_lowercase();
    Err(if lower.contains("key") {
        Problem::key("The World Air Quality Index rejected your API token. Check it in the extension settings.")
    } else if lower.contains("station") {
        Problem::key("This city or station is unknown. Check it in the extension settings: a name, an aqicn.org address or an id such as @1234.")
    } else {
        Problem::from(format!("The World Air Quality Index says: {said}"))
    })
}

/// The days after `today`: name and average index.
fn forecast(data: &Value, today: NaiveDate) -> Vec<(String, f64)> {
    let day = |record: &Value| {
        let date = NaiveDate::parse_from_str(ui::text(record, "day"), "%Y-%m-%d").ok()?;
        let average = shared::num(&record["avg"])?;
        (date > today).then(|| (date.format("%A, %B %-d").to_string(), average))
    };
    list(&data["forecast"]["daily"]["pm25"]).iter().filter_map(day).take(30).collect()
}

fn updated(data: &Value) -> String {
    let time = DateTime::parse_from_rfc3339(ui::text(&data["time"], "iso"));
    time.map_or_else(|_| "unknown".into(), |time| shared::ago(time.to_utc(), Utc::now()))
}

fn city(data: &Value) -> String {
    ui::clean_line(ui::text(&data["city"], "name"), 200)
}

fn dot(index: f64) -> Value {
    json!({"source": "Circle", "tintColor": rate(index).color})
}

fn show(state: &mut Value) -> Value {
    if !state["result"]["data"].is_object() {
        let title = if state["result"]["key"] == true { "Check the settings" } else { "Could not load the air quality" };
        return shared::failure(state, "Air Quality", title);
    }
    let data = state["result"]["data"].clone();
    let mut view = ui::View::default();
    let actions = [view.action("Open in Browser", "open", ui::text(&data["city"], "url")), view.action("Refresh", "refresh", Value::Null)];
    let row = |id: &str, title: &str, subtitle: &str| ui::list_item(id, title, subtitle, None, actions.to_vec());
    // A station that has just started, or is broken, reports "-".
    let index = shared::num(&data["aqi"]);
    let mut now = row("aqi", "AQI", &index.map_or_else(|| "no reading now".into(), |index| index.to_string()));
    if let Some(index) = index {
        now["props"]["icon"] = dot(index);
        shared::notes(&mut now, [rate(index).meaning.to_owned(), rate(index).name.to_owned()]);
    }
    let mut children = vec![now, row("station", "Station", &city(&data)), row("updated", "Last Updated", &updated(&data))];
    let mut days: Vec<Value> = vec![];
    for (position, (day, average)) in forecast(&data, Local::now().date_naive()).into_iter().enumerate() {
        let mut item = row(&format!("day-{position}"), &day, &format!("AQI: {average}"));
        item["props"]["icon"] = dot(average);
        shared::notes(&mut item, [rate(average).name.to_owned()]);
        days.push(item);
    }
    if days.is_empty() {
        days.push(row("day-none", "This station has no forecast", ""));
    }
    children.push(ui::section("Forecast", days));
    let mut sources = vec![];
    for (position, source) in list(&data["attributions"]).iter().take(20).enumerate() {
        let (name, url) = (ui::clean_line(ui::text(source, "name"), 200), ui::text(source, "url"));
        let open = vec![view.action("Open in Browser", "open", url)];
        sources.push(ui::list_item(&format!("source-{position}"), &name, &ui::clean_line(url, 200), None, open));
    }
    if !sources.is_empty() {
        children.push(ui::section("Data From", sources));
    }
    shared::finish(view, state, "Air Quality", ui::node("List", json!({"searchBarPlaceholder": "Filter"}), children))
}

fn menu(data: &Value, today: NaiveDate) -> Menu {
    const OPEN: &str = "show-air-quality";
    let index = shared::num(&data["aqi"]);
    let title = index.map_or_else(|| "-".into(), |index| index.to_string());
    let name = index.map_or("No reading now", |index| rate(index).name);
    let mut menu = Menu::named(&title, &format!("AQI {title}, {name}: {}", city(data)));
    menu.command(&format!("AQI {title}: {name}"), OPEN);
    menu.separator();
    menu.label("City/Station");
    menu.command(&city(data), OPEN);
    let days = forecast(data, today);
    if !days.is_empty() {
        menu.separator();
        menu.label("Forecast");
        for (day, average) in days {
            menu.command(&format!("{day}: {average} ({})", rate(average).name), OPEN);
        }
    }
    menu.separator();
    menu.label(&format!("Measured {}", updated(data)));
    menu
}

pub struct Index;

impl Source for Index {
    const KEY: &'static str = "air-quality-menu";
    const NAME: &'static str = "Air Quality";
    const EVERY: Duration = if cfg!(feature = "fixture-network") { Duration::from_millis(500) } else { Duration::from_secs(300) };

    async fn build(preferences: &Value) -> Result<Menu, String> {
        let data = fetch(preferences).await.map_err(|problem| problem.text)?;
        Ok(menu(&data, Local::now().date_naive()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == "air-quality-menu" {
        if op != RUN {
            return Ok(sdk::unchanged());
        }
        shared::secret(payload, "apiToken", "World Air Quality Index", SITE).map_err(|problem| problem.text)?;
        return tray::enable::<Index>(ctx, preferences).await;
    }
    let (verb, data) = match op {
        RUN => ("refresh".to_owned(), Value::Null),
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    if verb == "refresh" {
        tray::learn(ctx, preferences).await;
        *state = json!({"result": shared::outcome(fetch(preferences).await)});
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_is_named_in_four_ways() {
        let cases = [
            ("", "here"),
            (" / ", "here"),
            ("New York", "newyork"),
            ("@1234", "A1234"),
            ("https://aqicn.org/city/beijing/us-embassy/", "beijing/us-embassy"),
            ("https://aqicn.org/station/@472264/", "A472264"),
            ("рига?a=1#b", "%D1%80%D0%B8%D0%B3%D0%B0%3Fa%3D1%23b"),
            ("../../x", "x"),
        ];
        for (raw, expected) in cases {
            assert_eq!(station(raw), expected, "{raw}");
        }
    }

    #[test]
    fn levels_change_after_their_limit() {
        let names = [0.0, 50.0, 50.5, 100.0, 101.0, 151.0, 201.0, 301.0, 9999.0].map(|index| rate(index).name);
        let expected = ["Good", "Good", "Moderate", "Moderate", "Unhealthy for Sensitive Groups", "Unhealthy", "Very Unhealthy", "Hazardous", "Hazardous"];
        assert_eq!(names, expected);
    }

    #[test]
    fn the_menu_has_the_coming_days() {
        let days = json!([{"day": "2026-12-24", "avg": 5}, {"day": "2026-12-25", "avg": 149}, {"day": "x", "avg": 1}, {"day": "2026-12-26"}]);
        let data = json!({"aqi": 166, "city": {"name": "Shanghai"}, "forecast": {"daily": {"pm25": days}}});
        let menu = menu(&data, NaiveDate::from_ymd_opt(2026, 12, 24).unwrap());
        assert_eq!((menu.title.as_str(), menu.tooltip.as_str()), ("166", "AQI 166, Unhealthy: Shanghai"));
        let friday = "Friday, December 25: 149 (Unhealthy for Sensitive Groups)";
        assert_eq!(menu.titles(), ["AQI 166: Unhealthy", "City/Station", "Shanghai", "Forecast", friday, "Measured unknown"]);
    }

    #[test]
    fn refusals_say_what_to_change() {
        let refusal = |data: Value| read(json!({"status": "error", "data": data}), "tok").unwrap_err();
        assert!(refusal(json!("Invalid key")).key && refusal(json!("Unknown station")).text.contains("station is unknown"));
        assert_eq!(refusal(json!("Over quota tok")).text, "The World Air Quality Index says: Over quota ***");
        assert!(read(json!({"status": "ok", "data": {"status": "error", "msg": "Unknown ID"}}), "tok").unwrap_err().text.contains("Unknown ID"));
        assert!(read(json!([]), "tok").is_err() && read(json!({"status": "ok"}), "tok").is_err());
    }
}
