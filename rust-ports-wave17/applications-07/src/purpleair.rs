//! PurpleAir: the air quality at chosen sensors and at the nearest one. The API key goes into a
//! header. The read keys of private sensors can only be given in the address, says the service.
use crate::kit::{self, array, text, After, App, Call, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.purpleair.com/v1/sensors";
const FIELDS: &str = "name,humidity,temperature,pm2.5,pm2.5_10minute,pm2.5_30minute,pm2.5_60minute,pm2.5_6hour,pm2.5_24hour,pm2.5_1week,location_type,latitude,longitude";
const TIMES: [(&str, &str); 6] = [
    ("pm2.5_10minute", "AQI - 10 Minutes"),
    ("pm2.5_30minute", "AQI - 30 Minutes"),
    ("pm2.5_60minute", "AQI - 60 Minutes"),
    ("pm2.5_6hour", "AQI - 6 Hours"),
    ("pm2.5_24hour", "AQI - 24 Hours"),
    ("pm2.5_1week", "AQI - 1 Week"),
];
const HOUR: i64 = 3_600_000;
const SERVICE: &str = "PurpleAir";
const HEALTH: [(f64, i64, &str, &str, &str); 7] = [
    // Above this amount of dust; where the band starts; its name; the colour; what it means.
    (350.5, 401, "⚫ Hazardous", "primary-text", ">300: Health warning of emergency conditions: everyone is more likely to be affected with 24 hours of exposure."),
    (250.5, 301, "💀 Hazardous", "primary-text", ">300: Health warning of emergency conditions: everyone is more likely to be affected with 24 hours of exposure."),
    (150.5, 201, "🟤 Very Unhealthy", "purple", "201-300: Health alert: The risk of health effects is increased for everyone with 24 hours of exposure."),
    (55.5, 151, "🔴 Unhealthy", "red", "151-200: Some members of the general public may experience health effects with 24 hours of exposure; members of sensitive groups may experience more serious health effects."),
    (35.5, 101, "🟠 Unhealthy for Sensitive Groups", "orange", "101-150: Members of sensitive groups may experience health effects with 24 hours of exposure. The general public is less likely to be affected."),
    (12.1, 51, "🟡 Moderate", "yellow", "51-100: Air quality is acceptable. However, there may be a risk for some people with 24 hours of exposure, particularly those who are unusually sensitive to air pollution."),
    (0.0, 0, "🟢 Good", "green", "0-50: Air quality is satisfactory, and air pollution poses little or no risk with 24 hours of exposure."),
];

/// The correction of the EPA for these sensors, from the dust and the humidity they report.
fn corrected(dust: f64, humidity: f64) -> f64 {
    let damp = 0.0862 * humidity;
    if dust < 0.0 {
        dust
    } else if dust < 30.0 {
        0.524 * dust - damp + 5.75
    } else if dust < 50.0 {
        let share = dust / 20.0 - 1.5;
        (0.786 * share + 0.524 * (1.0 - share)) * dust - damp + 5.75
    } else if dust < 210.0 {
        0.786 * dust - damp + 5.75
    } else if dust < 260.0 {
        let share = dust / 50.0 - 4.2;
        (0.69 * share + 0.786 * (1.0 - share)) * dust - damp * (1.0 - share) + 2.966 * share + 5.75 * (1.0 - share) + 8.84e-4 * dust.powi(2) * share
    } else {
        2.966 + 0.69 * dust + 8.84e-4 * dust.powi(2)
    }
}

/// The air quality index and the band it lies in, if the corrected value is on the scale at all.
fn quality(dust: f64, humidity: f64) -> (i64, Option<usize>) {
    let dust = corrected(dust, humidity);
    let Some(band) = HEALTH.iter().position(|(above, ..)| if *above == 0.0 { dust >= 0.0 } else { dust > *above }) else {
        return (0, None);
    };
    // The end of each band, in dust and in the index.
    let (top, high) = [(500.4, 500.0), (350.4, 400.0), (250.4, 300.0), (150.4, 200.0), (55.4, 150.0), (35.4, 100.0), (12.0, 50.0)][band];
    let (bottom, low) = (HEALTH[band].0, HEALTH[band].1 as f64);
    (((high - low) / (top - bottom) * (dust - bottom) + low + 0.5).floor() as i64, Some(band))
}

fn far(from: (f64, f64), to: (f64, f64)) -> f64 {
    let (a, b) = (from.0.to_radians(), to.0.to_radians());
    let (up, along) = ((b - a) / 2.0, (to.1 - from.1).to_radians() / 2.0);
    let part = up.sin().powi(2) + a.cos() * b.cos() * along.sin().powi(2);
    2.0 * 6371.0 * part.sqrt().atan2((1.0 - part).sqrt())
}

/// The sensors of an answer, which is a table: `fields` names the columns of `data`.
fn sensors(answer: &Value) -> Result<Vec<Value>, Fault> {
    let (Some(fields), Some(rows)) = (answer["fields"].as_array(), answer["data"].as_array()) else {
        return Err(kit::unreadable(SERVICE));
    };
    let place = |name: &str| fields.iter().position(|field| field == name);
    let one = |row: &Value| {
        let id = &row[place("sensor_index").unwrap_or(0)];
        let id = id.as_u64().map(|id| id.to_string()).or_else(|| id.as_str().map(str::to_owned))?;
        let number = |name: &str| place(name).and_then(|at| row[at].as_f64());
        // The sensors sit in a warm housing: they report 8 °F too much and 4 % too little.
        let humidity = (number("humidity").unwrap_or_default() + 4.0).max(0.0);
        let report = |name: &str| number(name).map(|dust| json!(quality(dust, humidity)));
        let name = place("name").and_then(|at| row[at].as_str()).unwrap_or("Unknown");
        Some(json!({
            "id": id, "name": ui::clean_line(name, 200), "place": number("location_type"), "at": [number("latitude"), number("longitude")],
            "humidity": number("humidity").map(|_| humidity), "temperature": number("temperature").map(|heat| heat - 8.0),
            "now": report("pm2.5"), "times": TIMES.map(|(name, _)| report(name)),
        }))
    };
    Ok(rows.iter().take(5000).filter_map(one).collect())
}

fn degrees(sensor: &Value, celsius: bool) -> String {
    match sensor["temperature"].as_f64() {
        Some(heat) if celsius => format!("{:.1}°C", (heat - 32.0) * 5.0 / 9.0),
        Some(heat) => format!("{heat:.1}°F"),
        None => "No data".into(),
    }
}

fn humidity(sensor: &Value) -> String {
    sensor["humidity"].as_f64().map_or_else(|| "No data".into(), |humidity| format!("{humidity}%"))
}

fn band(report: &Value) -> Option<&'static (f64, i64, &'static str, &'static str, &'static str)> {
    report[1].as_u64().and_then(|band| HEALTH.get(band as usize))
}

fn number(report: &Value) -> String {
    report[0].as_i64().map_or_else(|| "No data".into(), |number| number.to_string())
}

fn wording(report: &Value) -> &'static str {
    band(report).map_or("Unknown", |band| band.2)
}

/// Asks PurpleAir. The answer costs the user points, so only a busy service is asked again.
async fn ask(preferences: &Value, query: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
    let key = kit::key(preferences, "api_key", "PurpleAir API key")?;
    let address = kit::address(API, query);
    let reply = kit::read(|| Request::get(address.as_str()).header("X-API-Key", key.as_str())).await?;
    match reply.status {
        401 | 403 => Err(Fault::setup("Key Not Accepted", "PurpleAir did not accept the API key. Check it in the extension settings; it has to be a read key of the API, not the read key of a sensor.")),
        402 => Err(Fault::titled("No Points Left", "The API key has no points left. Add some on develop.purpleair.com.")),
        400 => Err(Fault::setup("Request Not Accepted", "PurpleAir did not accept the sensor indices or their read keys. Check them in the extension settings.")),
        _ => sensors(&kit::judge(reply, SERVICE)?),
    }
}

/// The outdoor sensor nearest to where the internet connection seems to be. Kept for an hour.
async fn nearest(call: Call<'_>) -> Result<Option<Value>, Fault> {
    let saved = sdk::read_store(call.ctx, "nearest").await?;
    let fresh = saved["time"].as_i64().is_some_and(|time| (0..HOUR).contains(&kit::now().saturating_sub(time)));
    if fresh && saved["sensor"].is_object() {
        return Ok(Some(saved["sensor"].clone()));
    }
    let place = kit::judge(kit::read(|| Request::get("https://ipwho.is/")).await?, "The location service")?;
    let part = |name: &str, most: f64| place[name].as_f64().filter(|part| part.abs() <= most && place["success"] == true);
    let (Some(north), Some(east)) = (part("latitude", 90.0), part("longitude", 180.0)) else {
        return Err("Your location could not be found".into());
    };
    let edge = |value: f64| format!("{value:.4}");
    let query = [
        ("fields", FIELDS), ("nwlng", &edge(east - 0.1)), ("nwlat", &edge(north + 0.1)), ("selng", &edge(east + 0.1)), ("selat", &edge(north - 0.1)),
        ("max_age", "3600"), ("location_type", "0"),
    ];
    let all = ask(call.preferences(), &query).await?;
    let away = |sensor: &Value| match (sensor["at"][0].as_f64(), sensor["at"][1].as_f64()) {
        (Some(up), Some(along)) => far((north, east), (up, along)),
        _ => f64::INFINITY,
    };
    let Some(sensor) = all.into_iter().min_by(|a, b| away(a).total_cmp(&away(b))) else { return Ok(None) };
    let keep = json!({"time": kit::now(), "sensor": sensor});
    sdk::update_store(call.ctx, "nearest", move |store| {
        *store = keep;
        Ok(())
    })
    .await?;
    Ok(Some(sensor))
}

/// The indices from the settings, in their order.
fn indices(raw: &str) -> Result<Vec<String>, Fault> {
    let mut all: Vec<String> = vec![];
    for one in raw.split(',').map(str::trim).filter(|one| !one.is_empty()) {
        if one.len() > 12 || !one.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Fault::setup("Sensor Not Valid", "A sensor index is a number, such as 12345. Check the list in the extension settings."));
        }
        if !all.iter().any(|known| known == one) {
            all.push(one.to_owned());
        }
    }
    if all.is_empty() { Err(Fault::setup("No Sensor Yet", "Please add at least one sensor index in the extension settings.")) } else { Ok(all) }
}

struct PurpleAir;

impl PurpleAir {
    fn row(&self, sensor: &Value, id: &str, celsius: bool, view: &mut View) -> Value {
        let report = &sensor["now"];
        let tint = band(report).map_or("secondary-text", |band| band.3);
        let glyph = if ["green", "yellow"].contains(&tint) { "✓" } else if tint == "secondary-text" { "○" } else { "!" };
        let place = match sensor["place"].as_f64() {
            Some(0.0) => "Outside",
            Some(1.0) => "Inside",
            _ => "",
        };
        let row = Row {
            id,
            title: text(sensor, "name"),
            subtitle: &format!("AQI: {} - {}", number(report), wording(report)),
            icon: kit::icon(if tint == "primary-text" { "‼" } else { glyph }, tint),
            accessories: vec![kit::note(place), kit::note(format!("Temp: {}", degrees(sensor, celsius))), kit::note(format!("Humidity: {}", humidity(sensor)))],
            actions: vec![view.action("View Details", "push", json!({"sensor": sensor})), kit::refresh(view, "Refresh")],
            ..Default::default()
        };
        row.build()
    }

    fn detail(&self, sensor: &Value, celsius: bool, view: &mut View) -> Page {
        let (name, report) = (text(sensor, "name"), &sensor["now"]);
        let place = match sensor["place"].as_f64() {
            Some(0.0) => "Outside",
            Some(1.0) => "Inside",
            _ => "Unknown",
        };
        let markdown = format!("The AQI for {} is: {} - {}\n\n{}", ui::escape_markdown(name), number(report), wording(report), band(report).map_or(String::new(), |band| ui::escape_markdown(band.4)));
        let mut facts = vec![
            Fact::label("Station Name", name),
            Fact::label("AQI", number(report)),
            Fact::label("Description", wording(report)),
            Fact::label("Location Type", place),
            Fact::label("Temperature", degrees(sensor, celsius)),
            Fact::label("Humidity", humidity(sensor)),
        ];
        facts.extend(TIMES.iter().zip(array(&sensor["times"])).map(|((_, title), report)| Fact::label(title, number(report))));
        let actions = vec![view.action("Open PurpleAir Map", "open", "https://map.purpleair.com"), view.action("Change Station ID", "settings", Value::Null)];
        Page::new(name, kit::detail(&markdown, facts, actions))
    }
}

impl App for PurpleAir {
    fn home(&self, _call: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if screen["sensor"].is_object() {
            return Ok(());
        }
        let preferences = call.preferences();
        let wanted = indices(text(preferences, "sensor_index"))?;
        let keys: Vec<_> = text(preferences, "read_keys").split(',').map(str::trim).filter(|key| !key.is_empty()).collect();
        let (show, keys) = (wanted.join(","), keys.join(","));
        let mut query = vec![("show", show.as_str()), ("fields", FIELDS)];
        if !keys.is_empty() {
            query.push(("read_keys", &keys));
        }
        let near = async { if preferences["show_nearest"] == false { Ok(None) } else { nearest(call).await } };
        let (own, near) = tokio::join!(ask(preferences, &query), near);
        let own = own?;
        let missing: Vec<_> = wanted.iter().filter(|id| !own.iter().any(|sensor| sensor["id"] == id.as_str())).collect();
        screen["missing"] = json!(missing);
        // One sensor opens by itself; its list, with the nearest one, is behind it.
        screen["alone"] = json!(wanted.len() == 1 && own.len() == 1 && screen["alone"].is_null());
        screen["own"] = json!(own);
        // The list is worth showing without the nearest sensor.
        screen["trouble"] = near.as_ref().err().map(|fault| json!(fault.message)).unwrap_or_default();
        screen["nearest"] = near.ok().flatten().unwrap_or_default();
        Ok(())
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        let celsius = call.preferences()["use_celsius"] == true;
        if screen["sensor"].is_object() {
            return self.detail(&screen["sensor"], celsius, view);
        }
        let own = array(&screen["own"]);
        if let (true, Some(sensor)) = (screen["alone"] == true, own.first()) {
            let mut page = self.detail(sensor, celsius, view);
            page.root["props"]["backActionId"] = json!(view.callback("list", Value::Null));
            return page;
        }
        let mut rows = vec![];
        if screen["nearest"].is_object() {
            rows.push(self.row(&screen["nearest"], "nearest", celsius, view));
        } else if let Some(trouble) = screen["trouble"].as_str() {
            let actions = vec![kit::refresh(view, "Try Again")];
            rows.push(Row { id: "nearest", title: "Nearest sensor not found", subtitle: trouble, icon: kit::icon("!", "secondary-text"), actions, ..Default::default() }.build());
        }
        rows.extend(own.iter().map(|sensor| self.row(sensor, text(sensor, "id"), celsius, view)));
        for id in array(&screen["missing"]).iter().filter_map(Value::as_str) {
            let actions = vec![
                view.action("Open Extension Settings", "settings", Value::Null),
                view.action("Learn About Read Keys", "open", "https://community.purpleair.com/t/making-api-calls-with-the-purpleair-api/180"),
            ];
            let row = Row {
                id: &format!("missing-{id}"),
                title: &format!("Sensor {id}"),
                subtitle: "Private Sensor needs a specific Read Key",
                icon: kit::icon("×", "red"),
                accessories: vec![kit::note("Missing Data"), kit::tag("Add Read Key", "red")],
                actions,
                ..Default::default()
            };
            rows.push(row.build());
        }
        Page::new("PurpleAir Sensors", kit::list(rows, json!({"filtering": true, "searchBarPlaceholder": "Search sensors"})))
    }

    async fn act(&self, _call: Call<'_>, verb: &str, _data: Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "list" {
            screen["alone"] = json!(false);
            return Ok(After::Redraw);
        }
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&PurpleAir, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const WANTED: [(f64, f64, i64, Option<&str>); 17] = [
        (0.0, 0.0, 24, Some("🟢 Good")),
        (0.0, 100.0, 0, None),
        (5.0, 40.0, 21, Some("🟢 Good")),
        (12.3, 54.0, 31, Some("🟢 Good")),
        (29.9, 30.0, 65, Some("🟡 Moderate")),
        (35.0, 44.0, 73, Some("🟡 Moderate")),
        (49.9, 20.0, 120, Some("🟠 Unhealthy for Sensitive Groups")),
        (60.0, 44.0, 135, Some("🟠 Unhealthy for Sensitive Groups")),
        (100.0, 60.0, 163, Some("🔴 Unhealthy")),
        (180.0, 35.0, 197, Some("🔴 Unhealthy")),
        (215.0, 44.0, 223, Some("🟤 Very Unhealthy")),
        (255.0, 44.0, 283, Some("🟤 Very Unhealthy")),
        (259.9, 80.0, 292, Some("🟤 Very Unhealthy")),
        (260.0, 44.0, 292, Some("🟤 Very Unhealthy")),
        (300.0, 10.0, 340, Some("💀 Hazardous")),
        (400.0, 50.0, 447, Some("⚫ Hazardous")),
        (-1.0, 40.0, 0, None),
    ];

    #[test]
    fn the_index_matches_the_original() {
        // The wanted values were computed with the original's own functions.
        for (dust, humidity, wanted, name) in WANTED {
            let (number, band) = quality(dust, humidity);
            assert_eq!((number, band.map(|band| HEALTH[band].2)), (wanted, name), "{dust} {humidity}");
        }
    }

    #[test]
    fn sensors_are_read_from_the_table() {
        let answer = json!({"fields": ["sensor_index", "name", "humidity", "temperature", "pm2.5", "location_type"], "data": [[7, "Roof", 40, 80, 10.0, 0], ["8", null, null, null, null, 1], [null], 5]});
        let all = sensors(&answer).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!((degrees(&all[0], false), degrees(&all[0], true), humidity(&all[0])), ("72.0°F".into(), "22.2°C".into(), "44%".into()));
        assert_eq!((text(&all[1], "id"), text(&all[1], "name"), number(&all[1]["now"]), degrees(&all[1], true)), ("8", "Unknown", "No data".into(), "No data".into()));
        assert!(sensors(&json!({})).is_err() && sensors(&json!([])).is_err() && sensors(&json!({"fields": 1, "data": []})).is_err());
    }

    #[test]
    fn distances_and_indices_are_checked() {
        assert!((far((52.52, 13.405), (48.8566, 2.3522)) - 877.5).abs() < 2.0);
        assert_eq!(far((1.0, 2.0), (1.0, 2.0)), 0.0);
        assert_eq!(indices(" 12, 34,,12 ").unwrap(), ["12", "34"]);
        assert!(indices("").unwrap_err().settings && indices("a").unwrap_err().settings && indices("1&x=2").is_err());
    }
}
