//! Surfs Up: wind, weather and waves at surf spots for three days, from the text page of Windguru.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    net::Service,
    pinned,
};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Models with a fine grid come first, whatever their place on the page.
const PREFERRED: &[&str] = &["Zephr-HD 3 km", "Zephr-HD 3.3 km", "AROME 1.3 km", "UKV 2 km", "ICON 7 km", "HRDPS 2.5 km", "HRW 3 km", "HRRR 3 km"];
const WEATHER: &[&str] = &[
    "WRF 27 km", "GDPS 15 km", "ICON 13 km", "RAP 13 km", "GFS 13 km", "NAM 12 km", "WRF 12 km", "WRF 9 km", "ICON 7 km", "HARMONIE 5 km", "HRW-ARW 3 km", "HRW-FV3 3 km", "Zephr-HD 5 km",
    "HRW 3 km", "Zephr-HD 3.3 km", "WRF 3 km", "Zephr-HD 3 km", "HRRR 3 km", "NAM 3 km", "Zephr-HD 2.7 km", "Zephr-HD 2.6 km", "AROME 2.5 km", "HARM-FI 2.5 km", "HARM-NL 2.5 km", "HRDPS 2.5 km",
    "ICON 2.2", "UKV 2 km", "Zephr-HD 2 km", "AROME 1.3 km",
];
const WAVES: &[&str] = &["GDWPS 25 km", "GWAM 27 km", "EWAM 5 km", "GFS-Wave 9 km", "GFS-Wave 16 km", "GFS-Wave 25 km"];

/// The columns of the page and what they are called here.
const WEATHER_ROWS: &[(&str, &str)] = &[("WSPD", "Wind speed"), ("GUST", "Wind gusts"), ("WDIRN", "Wind direction"), ("TMP", "Temperature")];
const WAVE_ROWS: &[(&str, &str)] = &[
    ("HTSGW", "Wave height"),
    ("WADIRN", "Wave direction"),
    ("PERPW", "Peak wave period"),
    ("SWELL1", "Height of the main swell"),
    ("SWDIRN1", "Swell direction"),
    ("SWPER1", "Swell period"),
];
const DAYS: [(&str, &str); 3] = [("today", "Today"), ("tomorrow", "Tomorrow"), ("after", "the Day After Tomorrow")];

/// The table of one forecast model.
#[derive(Debug, Default, PartialEq)]
struct Model {
    name: String,
    columns: Vec<String>,
    units: Vec<String>,
    /// How many hours the clock at the spot is ahead of UTC.
    ahead: f64,
    hours: Vec<Hour>,
}

#[derive(Debug, PartialEq)]
struct Hour {
    /// As on the page: `Fri 25.`
    day: String,
    number: u32,
    hour: String,
    values: Vec<String>,
}

impl Model {
    fn place(&self, column: &str) -> Option<usize> {
        self.columns.iter().position(|name| name == column)
    }

    /// `12 knots`, or a dash.
    fn value(&self, hour: Option<&Hour>, column: &str) -> String {
        let found = self.place(column).and_then(|place| Some((hour?.values.get(place)?, self.units.get(place)?)));
        match found.filter(|(value, _)| *value != "-") {
            Some((value, unit)) if unit.starts_with("dir") => value.clone(),
            Some((value, unit)) => format!("{value} {unit}"),
            None => "-".into(),
        }
    }
}

/// One line of a table: ` Fri 25. 06h   12   16`.
fn hour(line: &str, width: usize) -> Option<Hour> {
    let mut words = line.split_whitespace();
    let (day, date, hour) = (words.next()?, words.next()?, words.next()?.strip_suffix('h')?);
    let number = date.strip_suffix('.')?.parse().ok().filter(|number| (1..=31).contains(number))?;
    let hour = hour.parse::<u32>().ok().filter(|hour| *hour < 24)?;
    let values: Vec<String> = words.take(width).map(|word| ui::clean_line(word, 20)).collect();
    (day.len() <= 12 && values.len() == width).then(|| Hour { day: format!("{day} {date}"), number, hour: format!("{hour:02}"), values })
}

/// The forecast tables in the text of a page.
fn models(page: &str) -> Vec<Model> {
    let start = page.find("<pre>").map_or(0, |at| at + 5);
    let body = page.get(start..).unwrap_or_default().split("</pre>").next().unwrap_or_default();
    let mut found: Vec<Model> = vec![];
    for line in body.lines().take(20_000) {
        if let Some((name, _)) = line.split_once("(init:") {
            found.push(Model { name: ui::clean_line(name, 80), ..Model::default() });
            continue;
        }
        let Some(model) = found.last_mut() else { continue };
        let mut words = line.split_whitespace();
        if model.columns.is_empty() {
            if words.next() == Some("Date") {
                model.columns = words.map(str::to_owned).take(40).collect();
            }
        } else if model.units.is_empty() {
            if let Some(zone) = words.next().and_then(|word| word.strip_prefix("(UTC")?.strip_suffix(')')) {
                model.ahead = zone.parse::<f64>().ok().filter(|hours| hours.abs() <= 15.0).unwrap_or(0.0);
                model.units = words.map(str::to_owned).collect();
            }
        } else {
            model.hours.extend(hour(line, model.columns.len()));
        }
    }
    found.retain(|model| !model.hours.is_empty());
    found
}

/// The model for the weather and the one for the waves. A model that the lists do not know yet is
/// better than none.
fn choose(models: &[Model]) -> (Option<&Model>, Option<&Model>) {
    let named = |names: &[&str]| models.iter().find(|model| names.contains(&model.name.as_str()));
    let with = |column: &str| models.iter().find(|model| model.place(column).is_some());
    (named(PREFERRED).or_else(|| named(WEATHER)).or_else(|| with("WSPD")), named(WAVES).or_else(|| with("HTSGW")))
}

/// The date at the spot, `later` days from now.
fn date(model: &Model, later: i64, now: chrono::DateTime<Utc>) -> Option<NaiveDate> {
    #[allow(clippy::cast_possible_truncation)]
    let ahead = Duration::try_minutes((model.ahead * 60.0) as i64)?;
    now.naive_utc().checked_add_signed(ahead)?.date().checked_add_signed(Duration::try_days(later)?)
}

fn table(out: &mut String, title: &str, model: Option<&Model>, hour: Option<&Hour>, rows: &[(&str, &str)]) {
    let Some(model) = model else { return };
    out.push_str(&format!("\n| **{title}** | {} |\n| --- | --- |\n", ui::escape_markdown(&model.name)));
    for (column, label) in rows {
        out.push_str(&format!("| {label} | {} |\n", ui::escape_markdown(&model.value(hour, column))));
    }
}

/// One day as Markdown.
fn describe(spot: &str, day: usize, weather: &Model, waves: Option<&Model>, now: chrono::DateTime<Utc>) -> String {
    let (_, name) = DAYS[day.min(2)];
    let wanted = date(weather, i64::try_from(day).unwrap_or(0), now).map(|date| date.day());
    let hours: Vec<&Hour> = weather.hours.iter().filter(|hour| Some(hour.number) == wanted).take(24).collect();
    let mut out = format!("# {}: {name}\n", ui::escape_markdown(spot));
    let Some(first) = hours.first() else {
        out.push_str("\nWindguru has no hours for this day at the moment.");
        return out;
    };
    out.push_str(&format!("\n{}, in the time of the spot\n", ui::escape_markdown(&first.day)));
    if waves.is_none() {
        out.push_str("\nWindguru has no forecast of the waves for this spot.\n");
    }
    for hour in hours {
        out.push_str(&format!("\n## {}:00\n", hour.hour));
        table(&mut out, "Weather", Some(weather), Some(hour), WEATHER_ROWS);
        // The hours of the two models need not be the same.
        let wave = waves.and_then(|model| model.hours.iter().find(|wave| (wave.number, &wave.hour) == (hour.number, &hour.hour)));
        table(&mut out, "Waves", waves, wave, WAVE_ROWS);
    }
    out
}

/// The spots with their flags, by name.
fn spots(list: &[u8], flags: &[u8]) -> Vec<Value> {
    let flags = String::from_utf8_lossy(flags);
    // Every flag has a line of its own: `"Czech Republic - Lipno": "cz",`
    let flags: Map<String, Value> =
        flags.lines().filter_map(|line| serde_json::from_str::<Map<String, Value>>(&format!("{{{}}}", line.trim().trim_end_matches(','))).ok()).flatten().collect();
    let list: Value = serde_json::from_slice(list).unwrap_or_default();
    let mut rows: Vec<Value> = kit::array(&list)
        .iter()
        .filter_map(|spot| {
            let (id, name) = (spot["id"].as_u64()?, ui::clean_line(text(spot, "location"), 200));
            let flag = flags.get(text(spot, "location")).and_then(Value::as_str).filter(|flag| flag.len() <= 10 && flag.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
            (!name.is_empty()).then(|| json!({"id": id, "name": name, "flag": flag}))
        })
        .collect();
    rows.sort_by(|a, b| text(a, "name").cmp(text(b, "name")));
    rows
}

struct Surf;

impl App for Surf {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let folder = &ctx.paths.data_dir;
        let list = pinned::file(folder, "surfs-up/src/data/spots.json", 512 * 1024, |bytes| serde_json::from_slice::<Vec<Value>>(bytes).is_ok_and(|rows| !rows.is_empty()));
        let flags = pinned::file(folder, "surfs-up/src/data/spotFlags.ts", 512 * 1024, |bytes| bytes.windows(9).any(|part| part == b"spotFlags"));
        // Without the flags the list is still useful.
        let (list, flags) = tokio::join!(list, flags);
        screen["rows"] = spots(&list?, &flags.unwrap_or_default()).into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let forecast = &screen["forecast"];
        let open = forecast.is_object();
        let (found, more) = kit::matching(screen, |spot| format!("{} #{}", text(spot, "name"), spot["id"]));
        let mut rows = vec![];
        for spot in found {
            let ask = |day: usize| json!({"id": spot["id"], "name": spot["name"], "day": day});
            let chosen = open && forecast["id"] == spot["id"];
            let mut actions = vec![view.action("Forecast for Today", "forecast", ask(0))];
            if chosen {
                actions.push(view.action("Forecast for Tomorrow", "forecast", ask(1)));
                actions.push(view.action("Forecast for After Tomorrow", "forecast", ask(2)));
                kit::shortcut(view, &["cmd", "shift"], "enter");
                actions.push(view.action("Close Forecast", "close", Value::Null));
                kit::shortcut(view, &["cmd", "shift", "opt"], "enter");
            }
            actions.push(view.action("Open in Windguru", "open", format!("https://www.windguru.cz/{}", spot["id"])));
            let id = format!("spot-{}", spot["id"]);
            let mut item = Row { id: &id, title: text(spot, "name"), subtitle: &format!("#{}", spot["id"]), icon: kit::glyph("🏄"), actions, ..Row::default() }.build();
            if let Some(flag) = spot["flag"].as_str() {
                item["props"]["icon"] = json!({"source": format!("https://flagicons.lipis.dev/flags/4x3/{flag}.svg"), "mask": "roundedRectangle"});
            }
            if open {
                kit::aside(&mut item, if chosen { text(forecast, "markdown") } else { "Choose *Forecast for Today* to see this spot." }, &[]);
            }
            rows.push(item);
        }
        let again = kit::refresh(view);
        let rows = kit::rows_or(rows, "No Spots Found", "Try a part of the name, a country or the number of the spot at Windguru.", &[again]);
        let mut props = kit::searched("Search for surfing spots", screen, more);
        props["isShowingDetail"] = json!(open);
        Page::new("Spot Forecast", kit::list(rows, props))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "close" {
            screen["forecast"] = Value::Null;
            return Ok(After::Redraw);
        }
        let (true, Some(id), Some(day)) = (verb == "forecast", data["id"].as_u64(), data["day"].as_u64().and_then(|day| usize::try_from(day).ok())) else {
            return Err(Fault::unknown());
        };
        let service = Service { name: "Windguru", reason: |_| None, secret: String::new() };
        let page = service.page(|| web::Request::get(format!("https://micro.windguru.cz/?s={id}&m=all")).timeout(20)).await?;
        let models = models(&page);
        let (weather, waves) = choose(&models);
        let Some(weather) = weather else {
            // The page names the spot also when it has no tables; without that name it is another page.
            let known = page.contains("Windguru forecast");
            let message = if known { "Windguru has no forecast for this spot at the moment." } else { "The page of Windguru looks different from before, so the forecast could not be read." };
            return Err(Fault::titled("No Forecast", message));
        };
        screen["forecast"] = json!({"id": id, "markdown": describe(text(&data, "name"), day, weather, waves, Utc::now())});
        Ok(After::Said("Forecast loaded".into(), "There are actions for today, tomorrow and the day after.".into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Surf, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const PAGE: &str = "<html><pre>\nWindguru forecast\n\nNowhere - Ёж Bay,  lat: 1\n\nNew Model 1 km (init: 2026-01-30 06 UTC)\n\n   Date  WSPD  WDIRN  TMP\n (UTC+2)  knots  dir.  C\n\n Sat 31. 00h  9  N  1\n\n\
        ICON 7 km (init: 2026-01-30 06 UTC)\n\n   Date  WSPD  GUST  WDIRN  TMP\n (UTC+2)  knots  knots  dir.  C\n\n Fri 30. 23h  1  2  N  3\n\n Sat 31. 00h  12  -  ESE  -4\n Sat 31. 01h  13  15  ESE\n Sat 31. 25h  1  1  N  1\n\n Sun 1. 00h  5  6  S  7\n\n\
        GWAM 27 km (init: x)\n  Date  HTSGW  PERPW\n (UTC+2)  m  sec\n Sat 31. 00h  2.2  15\n</pre>";

    #[test]
    fn tables_are_read_and_chosen() {
        let models = models(PAGE);
        assert_eq!(models.iter().map(|model| (model.name.as_str(), model.hours.len())).collect::<Vec<_>>(), [("New Model 1 km", 1), ("ICON 7 km", 3), ("GWAM 27 km", 1)]);
        let (weather, waves) = choose(&models);
        assert_eq!((weather.unwrap().name.as_str(), waves.unwrap().name.as_str()), ("ICON 7 km", "GWAM 27 km"));
        let (weather, waves) = choose(&models[..1]);
        assert_eq!((weather.unwrap().name.as_str(), waves), ("New Model 1 km", None));
        for strange in ["", "<pre>", "no table (init: ", "x (init:\nDate\n(UTC+1)\n", &"(init:\n".repeat(30_000)] {
            assert!(super::models(strange).is_empty());
        }
    }

    #[test]
    fn a_day_is_the_day_at_the_spot() {
        let models = models(PAGE);
        let (weather, waves) = choose(&models);
        // Half past ten in the evening in London is already the next day two hours further east.
        let now = Utc.with_ymd_and_hms(2026, 1, 30, 22, 30, 0).unwrap();
        let today = describe("Ёж_Bay", 0, weather.unwrap(), waves, now);
        assert!(today.starts_with("# Ёж\\_Bay: Today\n") && today.contains("Sat 31\\.") && !today.contains("23:00"), "{today}");
        assert!(today.contains("| Wind speed | 12 knots |\n| Wind gusts | \\- |\n| Wind direction | ESE |\n| Temperature | \\-4 C |"), "{today}");
        assert!(today.contains("| Wave height | 2\\.2 m |\n| Wave direction | \\- |\n| Peak wave period | 15 sec |"), "{today}");
        let tomorrow = describe("x", 1, weather.unwrap(), None, now);
        assert!(tomorrow.contains("5 knots") && tomorrow.contains("no forecast of the waves"), "{tomorrow}");
        assert!(describe("x", 2, weather.unwrap(), waves, now).contains("no hours for this day"));
    }

    #[test]
    fn spots_get_their_flag() {
        let list = r#"[{"id": 2, "location": "B - Žižka"}, {"id": 1, "location": "A \"x\""}, {"id": "3", "location": "C"}, {"id": 4}]"#;
        let flags = "export const spotFlags = {\n  \"B - Žižka\": \"cz\",\n  \"A \\\"x\\\"\": \"../evil\",\n};";
        assert_eq!(spots(list.as_bytes(), flags.as_bytes()), [json!({"id": 1, "name": "A \"x\"", "flag": null}), json!({"id": 2, "name": "B - Žižka", "flag": "cz"})]);
        assert!(spots(b"{", b"").is_empty());
    }
}
