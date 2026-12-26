//! Weather Forecast: finds places and shows what MET Norway expects there, as a graph or as tables.
use crate::{
    cache,
    kit::{self, text, After, App, Fault, Page, Row, View},
    yr_met::{self, Point},
    yr_places::{self, position, wish, Wish},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Days, Local, NaiveDate, Timelike};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "favorites";
const LIST: &str = "favorites";
const CREDIT: &str = "*Weather and sun times: [MET Norway](https://www.met.no/en) (CC BY 4.0), as on [Yr](https://www.yr.no/en). Places: © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright). Times are those of this computer.*";

struct Weather {
    imperial: bool,
    twelve: bool,
    wind: bool,
    sun: bool,
}

/// A character for MET Norway's symbol code.
fn sign(symbol: &str) -> &'static str {
    let has = |word: &str| symbol.contains(word);
    let night = has("_night");
    match () {
        () if symbol.is_empty() => "🌡️",
        () if has("thunder") => "⛈️",
        () if has("sleet") || has("snow") => "🌨️",
        () if has("rain") => if has("showers") { "🌦️" } else { "🌧️" },
        () if has("fog") => "🌫️",
        () if has("partlycloudy") => "🌤️",
        () if has("cloudy") => "☁️",
        () if has("fair") => if night { "🌙" } else { "🌤️" },
        () if has("clearsky") => if night { "🌙" } else { "☀️" },
        () => "🌡️",
    }
}

/// Where the wind comes from, with an arrow that flies along with it.
fn direction(from: f64) -> &'static str {
    const NAMES: [&str; 8] = ["↓ N", "↙ NE", "← E", "↖ SE", "↑ S", "↗ SW", "→ W", "↘ NW"];
    NAMES[(from.rem_euclid(360.0) / 45.0).round() as usize % 8]
}

fn day_title(day: NaiveDate) -> String {
    day.format("%A, %b %-d").to_string()
}

/// The lowest and the highest of some numbers.
fn span(numbers: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    numbers.fold(None, |span, n| Some(span.map_or((n, n), |(low, high): (f64, f64)| (low.min(n), high.max(n)))))
}

/// Night, morning, afternoon and evening of every day, as far as the forecast has them.
fn quarters(points: &[Point], today: NaiveDate) -> Vec<Point> {
    let mut kept: Vec<Point> = vec![];
    for day in (0..yr_places::DAYS).filter_map(|n| today.checked_add_days(Days::new(n))) {
        for hour in [3_u32, 9, 15, 21] {
            let used = kept.last().map(|point| point.time);
            let near = |point: &&Point| Some(point.time) != used && point.time.date_naive() == day && point.time.hour().abs_diff(hour) <= 3;
            if let Some(point) = points.iter().filter(near).min_by_key(|point| point.time.hour().abs_diff(hour)) {
                kept.push(point.clone());
            }
        }
    }
    kept
}

/// The points of a day with one neighbor on each side, so that the line reaches both edges.
fn one_day(points: &[Point], day: NaiveDate) -> Vec<Point> {
    let inside = |point: &Point| point.time.date_naive() == day;
    let (Some(first), Some(last)) = (points.iter().position(inside), points.iter().rposition(inside)) else { return vec![] };
    points[first.saturating_sub(1)..=(last + 1).min(points.len() - 1)].to_vec()
}

struct Sun {
    rise: Option<DateTime<Local>>,
    set: Option<DateTime<Local>>,
}

fn sun(raw: &Value) -> Sun {
    let time = |value: &Value| value.as_i64().and_then(yr_met::local);
    Sun { rise: time(&raw[0]), set: time(&raw[1]) }
}

/// Temperature as a line, precipitation as an area, midnight and the sun as upright lines. The app
/// draws no text inside a picture, so what belongs to it is written below.
fn graph(points: &[Point], suns: &[Sun]) -> Option<String> {
    let (width, height, edge) = (800.0, 280.0, 12.0);
    let (first, last) = (points.first()?.time, points.last()?.time);
    let length = (last - first).num_seconds() as f64;
    let (low, high) = span(points.iter().filter_map(|point| point.temperature))?;
    if points.len() < 2 || length <= 0.0 {
        return None;
    }
    let x = |time: DateTime<Local>| edge + (time - first).num_seconds() as f64 / length * (width - 2.0 * edge);
    let spread = (high - low).max(1.0);
    let y = |value: f64| height - edge - (value - low) / spread * (height - 2.0 * edge);
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">");
    let mut upright = |time: DateTime<Local>, color: &str, dashes: &str| {
        if time > first && time < last {
            svg += &format!("<path d=\"M{:.1} 0V{height}\" stroke=\"{color}\" stroke-width=\"1.5\"{dashes}/>", x(time));
        }
    };
    let mut day = first.date_naive();
    while let Some(next) = day.succ_opt().filter(|next| *next <= last.date_naive()) {
        if let Some(midnight) = next.and_hms_opt(0, 0, 0).and_then(|time| time.and_local_timezone(Local).earliest()) {
            upright(midnight, "#8a8a8a", "");
        }
        day = next;
    }
    for sun in suns {
        let dashes = " stroke-dasharray=\"5 5\"";
        sun.rise.into_iter().for_each(|time| upright(time, "#e3b341", dashes));
        sun.set.into_iter().for_each(|time| upright(time, "#db6d28", dashes));
    }
    if low < 0.0 && high > 0.0 {
        svg += &format!("<path d=\"M0 {:.1}H{width}\" stroke=\"#8a8a8a\" stroke-opacity=\"0.6\"/>", y(0.0));
    }
    // Light rain has to look light: the scale never ends below two millimeters.
    let most = points.iter().filter_map(|point| point.rain).fold(2.0, f64::max);
    let mut area = format!("M{edge} {height}");
    for pair in points.windows(2) {
        let top = height - pair[0].rain.unwrap_or(0.0).max(0.0) / most * height * 0.45;
        area += &format!("L{:.1} {top:.1}L{:.1} {top:.1}", x(pair[0].time), x(pair[1].time));
    }
    svg += &format!("<path d=\"{area}L{:.1} {height}Z\" fill=\"#4a8df8\" fill-opacity=\"0.45\"/>", x(last));
    let line: Vec<String> = points.iter().filter_map(|point| Some(format!("{:.1} {:.1}", x(point.time), y(point.temperature?)))).collect();
    svg += &format!("<path d=\"M{}\" fill=\"none\" stroke=\"#e5534b\" stroke-width=\"3\" stroke-linejoin=\"round\"/></svg>", line.join("L"));
    Some(format!("![Temperature and precipitation](data:image/svg+xml;base64,{})", STANDARD.encode(svg)))
}

impl Weather {
    fn degrees(&self, celsius: f64) -> String {
        let (value, unit) = if self.imperial { (celsius * 9.0 / 5.0 + 32.0, "°F") } else { (celsius, "°C") };
        format!("{}{unit}", value.round() as i64)
    }

    fn speed(&self, meters: f64) -> String {
        if self.imperial { format!("{:.1} mph", meters * 2.236_936) } else { format!("{meters:.1} m/s") }
    }

    fn amount(&self, millimeters: f64) -> String {
        if self.imperial { format!("{:.2} in", millimeters / 25.4) } else { format!("{millimeters:.1} mm") }
    }

    fn clock(&self, time: DateTime<Local>) -> String {
        time.format(if self.twelve { "%-I:%M %p" } else { "%H:%M" }).to_string()
    }

    /// The weather in one line, for a notice.
    fn sentence(&self, point: &Point) -> String {
        let mut parts = vec![format!("{} {}", sign(&point.symbol), point.temperature.map_or_else(|| "no temperature".into(), |t| self.degrees(t)))];
        parts.extend(point.wind.map(|wind| format!("wind {}", self.speed(wind)) + &point.from.map(|from| format!(" from {}", direction(from))).unwrap_or_default()));
        parts.extend(point.rain.map(|rain| format!("precipitation {}", self.amount(rain))));
        parts.join(" · ")
    }

    fn tags(&self, point: &Point, sun: &Sun) -> Vec<Value> {
        let mut tags = vec![];
        let mut add = |text: String| tags.push(kit::tag(text, "secondary-text"));
        point.rain.into_iter().for_each(|rain| add(format!("☔ {}", self.amount(rain))));
        if let Some(wind) = point.wind.filter(|wind| *wind > 0.0) {
            add(format!("💨 {}", self.speed(wind)));
            if let Some(from) = point.from.filter(|_| self.wind) {
                add(direction(from).into());
            }
        }
        if self.sun {
            sun.rise.into_iter().for_each(|time| add(format!("🌅 {}", self.clock(time))));
            sun.set.into_iter().for_each(|time| add(format!("🌇 {}", self.clock(time))));
        }
        tags
    }

    /// Range of temperatures, most precipitation, sun times and the age of the forecast.
    fn overview(&self, points: &[Point], sun: Option<&Sun>, updated: Option<DateTime<Local>>) -> String {
        let mut parts = vec![];
        if let Some((low, high)) = span(points.iter().filter_map(|point| point.temperature)) {
            parts.push(format!("🌡️ {} to {}", self.degrees(low), self.degrees(high)));
        }
        if let Some((_, most)) = span(points.iter().filter_map(|point| point.rain)) {
            parts.push(format!("🌧️ up to {}", self.amount(most)));
        }
        if let Some(sun) = sun.filter(|sun| self.sun && (sun.rise.is_some() || sun.set.is_some())) {
            let time = |time: Option<DateTime<Local>>| time.map_or_else(|| "none".into(), |time| self.clock(time));
            parts.push(format!("🌅 {} 🌇 {}", time(sun.rise), time(sun.set)));
        }
        if let Some(updated) = updated {
            parts.push(format!("🕒 Updated {} {}", updated.format("%b %-d,"), self.clock(updated)));
        }
        parts.join(" • ")
    }

    /// One table per day.
    fn tables(&self, points: &[Point], quarters: bool) -> String {
        let mut out = String::new();
        let mut day = None;
        for point in points {
            let date = point.time.date_naive();
            if day != Some(date) {
                day = Some(date);
                out += &format!("\n### {}\n\n", day_title(date));
                out += if self.wind { "| Time | | Temp | Wind | From | Precip |\n|---|---|---|---|---|---|\n" } else { "| Time | | Temp | Wind | Precip |\n|---|---|---|---|---|\n" };
            }
            let part = ["Night", "Morning", "Afternoon", "Evening"][(point.time.hour() / 6) as usize % 4];
            let mut cells = vec![
                if quarters { part.to_owned() } else { self.clock(point.time) }, sign(&point.symbol).into(),
                point.temperature.map(|t| self.degrees(t)).unwrap_or_default(), point.wind.map(|wind| self.speed(wind)).unwrap_or_default(),
            ];
            if self.wind {
                cells.push(point.from.map(direction).unwrap_or_default().into());
            }
            cells.push(point.rain.map(|rain| self.amount(rain)).unwrap_or_default());
            out += &format!("| {} |\n", cells.join(" | "));
        }
        out
    }

    /// What the picture cannot say itself: its colors, its scale and a few values along the way.
    fn legend(&self, points: &[Point], suns: bool) -> String {
        let (low, high) = span(points.iter().filter_map(|point| point.temperature)).unwrap_or_default();
        let most = points.iter().filter_map(|point| point.rain).fold(2.0, f64::max);
        let mut out = format!("Red line: temperature, {} at the bottom and {} at the top. Blue: precipitation, full height would be {}. Gray lines: midnight.", self.degrees(low), self.degrees(high), self.amount(most / 0.45));
        if suns {
            out += " Dashed lines: sunrise (yellow) and sunset (orange).";
        }
        let step = points.len().div_ceil(8).max(1);
        let few: Vec<&Point> = points.iter().step_by(step).collect();
        let row = |cell: &dyn Fn(&Point) -> String| format!("| {} |\n", few.iter().map(|point| cell(point)).collect::<Vec<_>>().join(" | "));
        out += "\n\n";
        out += &row(&|point| format!("{} {}", point.time.format("%a"), self.clock(point.time)));
        out += &row(&|_| "---".into());
        out += &row(&|point| format!("{} {}", sign(&point.symbol), point.temperature.map(|t| self.degrees(t)).unwrap_or_default()));
        out
    }

    fn forecast(&self, screen: &Value, view: &mut View) -> Page {
        let place = &screen["place"];
        let name = text(place, "name");
        let all = yr_met::points(&screen["forecast"]);
        let today = Local::now().date_naive();
        let day: Option<NaiveDate> = text(screen, "day").parse().ok();
        let nine = day.is_none() && screen["view"] == "nine";
        let points = match day {
            Some(day) => one_day(&all, day),
            None if nine => quarters(&all, today),
            None => all.iter().take_while(|point| point.time <= Local::now() + chrono::TimeDelta::hours(48)).cloned().collect(),
        };
        let suns: Vec<Sun> = kit::array(&screen["suns"]).iter().map(sun).collect();
        let span = day.map_or_else(|| if nine { "9-Day Summary".to_owned() } else { "48-Hour Forecast".to_owned() }, day_title);
        let updated = screen["forecast"]["updated"].as_i64().and_then(yr_met::local);
        let mut body = format!("# {}\n\n**{span}**\n\n{}\n\n", ui::escape_markdown(name), self.overview(&points, suns.first(), updated));
        let table = screen["table"] == true;
        if points.is_empty() {
            body += "MET Norway has no values for this time.\n\n";
        } else if table {
            body += &self.tables(&points, nine);
        } else {
            let shown = if nine || !self.sun { &[][..] } else { &suns[..] };
            match graph(&points, shown) {
                Some(picture) => body += &format!("{picture}\n\n{}", self.legend(&points, !shown.is_empty())),
                None => body += &self.tables(&points, nine),
            }
        }
        body += &format!("\n\n{CREDIT}");
        let mut ids = vec![];
        if day.is_some() || !nine {
            ids.push(view.action("Show 9-Day Summary", "view", "nine"));
            kit::key(view, &["cmd"], "9");
        }
        if day.is_some() || nine {
            ids.push(view.action("Show 48-Hour Forecast", "view", "two"));
            kit::key(view, &["cmd"], "4");
        }
        ids.push(view.action(if table { "Show Graph" } else { "Show Data Table" }, "table", !table));
        kit::key(view, &["cmd"], if table { "g" } else { "d" });
        ids.push(favorite_action(view, place, screen["favorite"] == true));
        ids.push(kit::refresh(view));
        Page::new(name, kit::detail(&body, vec![], ids))
    }

    fn place_actions(&self, view: &mut View, place: &Value, day: Option<NaiveDate>, favorite: bool) -> Vec<String> {
        let open = |day: Value| json!({"kind": "forecast", "place": place, "view": "two", "day": day});
        let mut ids = vec![];
        if let Some(day) = day {
            ids.push(view.action(&format!("Show Weather for {}", day_title(day)), "push", open(json!(day.to_string()))));
        }
        ids.push(view.action("Open Forecast", "push", open(Value::Null)));
        ids.push(view.action("Show Current Weather", "current", place.clone()));
        ids.push(favorite_action(view, place, favorite));
        ids
    }

    fn home_page(&self, screen: &Value, view: &mut View) -> Page {
        let now = Local::now();
        let typed = text(screen, "query").trim();
        let Wish { place, day } = wish(typed, now.date_naive());
        let favorites = kit::array(&screen["favorites"]);
        let mut sections = vec![];
        let welcome = screen["welcome"].as_bool().unwrap_or(favorites.is_empty());
        let mut general = vec![view.action(if welcome { "Hide Welcome Message" } else { "Show Welcome Message" }, "welcome", !welcome)];
        kit::key(view, &["cmd", "shift"], "w");
        general.push(view.action("Refresh & Clear Cache", "renew", Value::Null));
        kit::key(view, &["cmd"], "r");
        let found = &screen["found"];
        let searched = !typed.is_empty() && text(found, "place") == place.to_lowercase();
        let when = day.map(day_title);
        if searched {
            let mut rows = vec![];
            for spot in kit::array(&found["rows"]) {
                let favorite = favorites.iter().any(|other| other["key"] == spot["key"]);
                let mut ids = self.place_actions(view, spot, day, favorite);
                ids.extend(general.iter().cloned());
                let mark = if favorite { "★ Favorite" } else { "" };
                rows.push(Row { id: text(spot, "key"), title: text(spot, "name"), subtitle: when.as_deref().unwrap_or_default(), icon: json!(text(spot, "sign")), accessories: vec![kit::tag(mark, "#e3b341")], actions: ids }.build());
            }
            if rows.is_empty() {
                let message = format!("OpenStreetMap knows no place called “{}”.", ui::clean_line(&place, 100));
                rows.push(Row { id: "none", title: "No Place Found", subtitle: &message, icon: json!("📍"), actions: general.clone(), ..Row::default() }.build());
            }
            sections.push(ui::section("Places · © OpenStreetMap contributors", rows));
        } else if place.chars().count() >= 3 {
            let title = format!("Search for “{}”", ui::clean_line(&place, 100));
            let mut ids = vec![view.action("Search", "search", place.as_str())];
            ids.extend(general.iter().cloned());
            let subtitle = when.map_or_else(|| "Press Enter to find this place".into(), |when| format!("Press Enter, then see {when}"));
            sections.push(ui::section("", vec![Row { id: "search", title: &title, subtitle: &subtitle, icon: kit::icon("raycast-magnifyingglass", "blue"), actions: ids, ..Row::default() }.build()]));
        }
        let (kept, hidden) = kit::window(&json!({"query": if searched { "" } else { place.as_str() }, "shown": screen["shown"]}), favorites.iter().enumerate(), |(_, spot)| text(spot, "name").to_owned());
        let mut rows = vec![];
        for (index, spot) in kept {
            let weather = &screen["weather"][index];
            let point = yr_met::points(&json!({"series": [weather["now"]]})).into_iter().next();
            let mut ids = self.place_actions(view, spot, day, true);
            if index > 0 {
                ids.push(view.action("Move Up", "move", json!({"key": spot["key"], "up": true})));
                kit::key(view, &["cmd", "shift"], "arrowUp");
            }
            if index + 1 < favorites.len() {
                ids.push(view.action("Move Down", "move", json!({"key": spot["key"], "up": false})));
                kit::key(view, &["cmd", "shift"], "arrowDown");
            }
            ids.extend(general.iter().cloned());
            let (sign, subtitle, accessories) = match &point {
                Some(point) => (sign(&point.symbol), point.temperature.map(|t| self.degrees(t)).unwrap_or_default(), self.tags(point, &sun(&weather["sun"]))),
                None => ("🌡️", text(weather, "trouble").to_owned(), vec![]),
            };
            let id = format!("favorite-{}", text(spot, "key"));
            rows.push(Row { id: &id, title: text(spot, "name"), subtitle: &subtitle, icon: json!(sign), accessories, actions: ids }.build());
        }
        if !rows.is_empty() {
            sections.push(ui::section("Favorites · weather from MET Norway", rows));
        }
        if welcome && typed.is_empty() {
            let mut settings = vec![view.action("Open Settings", "settings", Value::Null)];
            settings.extend(general.iter().cloned());
            let tip = |id: &str, title: &str, subtitle: &str, sign: &str, ids: &[String]| Row { id, title, subtitle, icon: json!(sign), actions: ids.to_vec(), ..Row::default() }.build();
            sections.push(ui::section("Welcome", vec![
                tip("tip-search", "Find a Place", "Type a town, an address or a mountain and press Enter", "🔎", &general),
                tip("tip-day", "Ask for a Day", "“Oslo tomorrow” or “London Friday” opens that day", "📅", &general),
                tip("tip-favorite", "Keep Favorites", "Their weather is shown here as soon as you open the command", "⭐", &general),
                tip("tip-settings", "Choose Units and Clock", "Celsius or Fahrenheit, 24 or 12 hours, wind and sun times", "⚙️", &settings),
            ]));
        }
        if sections.is_empty() {
            let (title, message) = if typed.is_empty() { ("No Favorites Yet", "Type the name of a place to see its weather.") } else { ("Keep Typing", "The search needs at least three characters.") };
            sections.push(ui::empty("List.EmptyView", title, message, &general));
        }
        Page::new("Weather Forecast", kit::searchable("Search for a place, such as Oslo or London Friday", hidden, sections))
    }
}

fn favorite_action(view: &mut View, place: &Value, favorite: bool) -> String {
    let id = view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", json!({"place": place, "add": !favorite}));
    kit::key(view, if favorite { &["cmd", "shift"] } else { &["cmd"] }, "f");
    id
}

/// The value that holds now: the last one that has begun.
fn current(forecast: &Value) -> Value {
    let now = Local::now().timestamp();
    let rows = kit::array(&forecast["series"]);
    rows.iter().rev().find(|row| row[0].as_i64().is_some_and(|time| time <= now)).or(rows.first()).cloned().unwrap_or_default()
}

fn place_of(value: &Value) -> Result<(f64, f64), Fault> {
    position(value).ok_or_else(|| "This place has no usable coordinates.".into())
}

impl App for Weather {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("home", json!({}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let favorites = kit::entries(ctx, STORE, LIST).await?;
        let today = Local::now().date_naive();
        if screen["kind"] == "home" {
            screen["welcome"] = cache::load(ctx, "view").await["welcome"].take();
            // An entry somebody damaged by hand must not hide the others.
            let favorites: Vec<Value> = favorites.into_iter().filter(|spot| position(spot).is_some()).collect();
            let spots: Vec<(f64, f64)> = favorites.iter().filter_map(position).collect();
            let wanted = if self.sun { spots.iter().map(|(lat, lon)| (*lat, *lon, today)).collect() } else { vec![] };
            let forecasts = yr_met::forecasts(ctx, &spots).await;
            let suns = yr_met::suns(ctx, wanted).await;
            screen["weather"] = forecasts.iter().enumerate().map(|(index, answer)| match answer {
                Ok(forecast) => json!({"now": current(forecast), "sun": suns.get(index)}),
                Err(fault) => json!({"trouble": fault.message}),
            }).collect();
            screen["favorites"] = json!(favorites);
            return Ok(());
        }
        let (lat, lon) = place_of(&screen["place"])?;
        screen["favorite"] = json!(favorites.iter().any(|spot| spot["key"] == screen["place"]["key"]));
        let first = text(screen, "day").parse().unwrap_or(today);
        let days = if screen["day"].is_string() { 1 } else { 3 };
        let wanted = if self.sun { (0..days).filter_map(|n| first.checked_add_days(Days::new(n))).map(|day| (lat, lon, day)).collect() } else { vec![] };
        let forecast = yr_met::forecasts(ctx, &[(lat, lon)]).await.pop().ok_or("No forecast arrived.")?;
        screen["suns"] = json!(yr_met::suns(ctx, wanted).await);
        screen["forecast"] = forecast?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "home" { self.home_page(screen, view) } else { self.forecast(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "search" => {
                let place = data.as_str().unwrap_or_default().to_owned();
                let rows = yr_places::search(&place).await?;
                screen["found"] = json!({"place": place.to_lowercase(), "rows": rows});
            }
            "current" => {
                let forecast = yr_met::forecasts(ctx, &[place_of(&data)?]).await.pop().ok_or("No forecast arrived.")??;
                let point = yr_met::points(&json!({"series": [current(&forecast)]})).pop().ok_or("The forecast is empty.")?;
                return kit::said(text(&data, "name"), self.sentence(&point));
            }
            "view" => {
                screen["view"] = data;
                // Another day range needs other sun times; the forecast itself is there already.
                if screen["day"].take().is_string() {
                    return Ok(After::Reload);
                }
            }
            "table" => screen["table"] = data,
            "welcome" => {
                cache::save(ctx, "view", &json!({"welcome": data})).await;
                screen["welcome"] = data;
            }
            "renew" => {
                screen["found"] = Value::Null;
                return Ok(After::Changed("Weather Refreshed".into(), "New values are loaded as soon as MET Norway publishes them.".into()));
            }
            "favorite" => {
                let (add, place) = (data["add"] == true, data["place"].clone());
                let name = text(&place, "name").to_owned();
                place_of(&place)?;
                kit::edit(ctx, STORE, LIST, move |rows| {
                    rows.retain(|row| row["key"] != place["key"]);
                    if add {
                        rows.push(place);
                    }
                    Ok(())
                }).await?;
                return kit::changed(if add { "Added to Favorites" } else { "Removed from Favorites" }, name);
            }
            _ => {
                kit::edit(ctx, STORE, LIST, move |rows| {
                    let at = rows.iter().position(|row| row["key"] == data["key"]).ok_or("This place is no longer a favorite")?;
                    let to = if data["up"] == true { at.checked_sub(1) } else { Some(at + 1) };
                    if let Some(to) = to.filter(|to| *to < rows.len()) {
                        rows.swap(at, to);
                    }
                    Ok(())
                }).await?;
                return Ok(After::Reload);
            }
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Weather {
        imperial: preferences["units"] == "imperial", twelve: preferences["clockFormat"] == "12h",
        wind: preferences["showWindDirection"] != false, sun: preferences["showSunTimes"] != false,
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn weather(imperial: bool) -> Weather {
        Weather { imperial, twelve: imperial, wind: true, sun: true }
    }

    fn series(hours: i64, step: i64) -> Vec<Point> {
        let start = Local.with_ymd_and_hms(2026, 6, 10, 0, 0, 0).unwrap();
        (0..hours).step_by(step as usize).map(|hour| Point {
            time: start + chrono::TimeDelta::hours(hour), temperature: Some(hour as f64 / 10.0 - 2.0), wind: Some(3.0), from: Some(359.0), symbol: "rain".into(), rain: Some(0.2),
        }).collect()
    }

    #[test]
    fn values_follow_the_units() {
        let (metric, imperial) = (weather(false), weather(true));
        assert_eq!((metric.degrees(-0.4), imperial.degrees(-40.0), metric.speed(3.0), imperial.speed(10.0)), ("0°C".into(), "-40°F".into(), "3.0 m/s".into(), "22.4 mph".into()));
        assert_eq!((metric.amount(1.26), imperial.amount(25.4)), ("1.3 mm".into(), "1.00 in".into()));
        let time = Local.with_ymd_and_hms(2026, 6, 10, 14, 5, 0).unwrap();
        assert_eq!((metric.clock(time), imperial.clock(time)), ("14:05".into(), "2:05 PM".into()));
        assert_eq!((direction(0.0), direction(359.0), direction(225.0), direction(-90.0)), ("↓ N", "↓ N", "↗ SW", "→ W"));
        assert_eq!((sign("clearsky_night"), sign("lightrainshowers_day"), sign("heavysnowandthunder"), sign("новое")), ("🌙", "🌦️", "⛈️", "🌡️"));
    }

    #[test]
    fn days_are_cut_out() {
        let points = series(60, 1);
        let day = points[0].time.date_naive();
        assert_eq!((one_day(&points, day).len(), one_day(&points, day.succ_opt().unwrap()).len(), one_day(&points, NaiveDate::MIN).len()), (25, 26, 0));
        // Values every six hours, as at the end of a forecast.
        let sparse = quarters(&series(9 * 24, 6), day);
        assert_eq!((sparse.len(), sparse[1].time.hour()), (36, 6));
        assert!(quarters(&[], NaiveDate::MAX).is_empty());
    }

    #[test]
    fn a_graph_needs_two_values() {
        let points = series(48, 1);
        let suns = [Sun { rise: Some(points[5].time), set: None }];
        let picture = graph(&points, &suns).unwrap();
        let svg = String::from_utf8(STANDARD.decode(picture.split_once("base64,").unwrap().1.trim_end_matches(')')).unwrap()).unwrap();
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>") && svg.contains("dasharray") && !svg.contains("NaN"));
        assert!(graph(&points[..1], &[]).is_none() && graph(&[], &[]).is_none());
        let mut empty = points[..3].to_vec();
        empty.iter_mut().for_each(|point| point.temperature = None);
        assert!(graph(&empty, &[]).is_none());
        let app = weather(false);
        assert_eq!(app.tables(&points, false).matches("###").count(), 2);
        assert!(app.legend(&points, true).contains("Dashed") && app.overview(&points, suns.first(), None).contains("🌅 05:00 🌇 none"));
    }
}
