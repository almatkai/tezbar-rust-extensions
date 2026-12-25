//! Cron: a month at a glance with week numbers and a clock, and a page for each day.
use crate::{
    kit::{self, Panel, Step, View},
    task::{self, Fault},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, Weekday};
use serde_json::{json, Value};
use std::fmt::Write;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const STORE: &str = "view";
const DENSITIES: [(&str, f64); 3] = [("compact", 16. / 9.), ("normal", 4. / 3.), ("comfortable", 1.)];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

// ---- Numbers as pictures ----
//
// Tezbar draws SVG without fonts, so digits are made of strokes. The font settings change the strokes.

type Stroke = &'static [(f64, f64)];

/// The strokes of a character in a cell 4 wide and 6 high.
fn strokes(c: char) -> &'static [Stroke] {
    match c {
        '0' => &[&[(0., 1.2), (1.2, 0.), (2.8, 0.), (4., 1.2), (4., 4.8), (2.8, 6.), (1.2, 6.), (0., 4.8), (0., 1.2)]],
        '1' => &[&[(0.8, 1.3), (2.3, 0.), (2.3, 6.)]],
        '2' => &[&[(0., 1.3), (1.1, 0.), (2.9, 0.), (4., 1.1), (4., 2.1), (0., 6.), (4., 6.)]],
        '3' => &[&[(0., 0.9), (1.1, 0.), (2.9, 0.), (4., 1.), (4., 2.), (2.9, 2.9), (1.5, 2.9), (2.9, 2.9), (4., 3.9), (4., 5.), (2.9, 6.), (1.1, 6.), (0., 5.1)]],
        '4' => &[&[(3., 6.), (3., 0.), (0., 4.3), (4., 4.3)]],
        '5' => &[&[(3.7, 0.), (0.5, 0.), (0.2, 2.7), (2.8, 2.4), (4., 3.5), (4., 4.9), (2.9, 6.), (1., 6.), (0., 5.2)]],
        '6' => &[&[(3.7, 0.8), (2.8, 0.), (1.2, 0.), (0., 1.2), (0., 4.8), (1.2, 6.), (2.8, 6.), (4., 4.8), (4., 3.6), (2.8, 2.5), (1.2, 2.5), (0., 3.6)]],
        '7' => &[&[(0., 0.), (4., 0.), (1.5, 6.)]],
        '8' => &[&[(1.2, 2.9), (0.2, 2.), (0.2, 0.9), (1.2, 0.), (2.8, 0.), (3.8, 0.9), (3.8, 2.), (2.8, 2.9), (1.2, 2.9), (0., 4.), (0., 5.), (1.2, 6.), (2.8, 6.), (4., 5.), (4., 4.), (2.8, 2.9)]],
        '9' => &[&[(0.3, 5.2), (1.2, 6.), (2.8, 6.), (4., 4.8), (4., 1.2), (2.8, 0.), (1.2, 0.), (0., 1.2), (0., 2.4), (1.2, 3.5), (2.8, 3.5), (4., 2.4)]],
        'A' => &[&[(0., 6.), (2., 0.), (4., 6.)], &[(0.8, 3.8), (3.2, 3.8)]],
        'M' => &[&[(0., 6.), (0., 0.), (2., 3.4), (4., 0.), (4., 6.)]],
        'P' => &[&[(0., 6.), (0., 0.), (2.9, 0.), (4., 1.), (4., 2.3), (2.9, 3.3), (0., 3.3)]],
        _ => &[],
    }
}

/// What the serif and the monospace style add.
fn ornament(family: &str, c: char) -> &'static [Stroke] {
    match (family, c) {
        ("serif", '1') => &[&[(1.2, 6.), (3.4, 6.)]],
        ("serif", '2') => &[&[(4., 6.), (4., 5.1)]],
        ("serif", '4') => &[&[(2., 6.), (4., 6.)]],
        ("serif", '5') => &[&[(3.7, 0.), (3.8, -0.5)]],
        ("serif", '7') => &[&[(0., 0.), (0., 0.9)]],
        ("serif", 'A' | 'M') => &[&[(-0.6, 6.), (0.6, 6.)], &[(3.4, 6.), (4.6, 6.)]],
        ("serif", 'P') => &[&[(-0.6, 6.), (0.8, 6.)], &[(-0.6, 0.), (0., 0.)]],
        ("monospace", '0') => &[&[(1.2, 4.3), (2.8, 1.7)]],
        ("monospace", '1') => &[&[(0.6, 6.), (4., 6.)]],
        _ => &[],
    }
}

/// How the settings want the tiles.
struct Look {
    family: String,
    bold: bool,
    icons: String,
    today: String,
    weekend: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Today,
    Weekend,
    Week,
}

/// A colour from the settings: `#rgb`, `#rrggbb` or a common name.
fn colour(raw: &str) -> Option<String> {
    const NAMES: [&str; 20] = [
        "red", "green", "blue", "yellow", "orange", "purple", "magenta", "pink", "cyan", "teal", "brown", "gray", "grey", "black", "white", "gold", "lime", "navy", "violet", "tomato",
    ];
    let raw = raw.trim().to_lowercase();
    let hex = raw.strip_prefix('#').is_some_and(|hex| matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    (hex || NAMES.contains(&raw.as_str())).then_some(raw)
}

impl Look {
    fn read(payload: &Value) -> Self {
        let of = |name| kit::preference(payload, name);
        let theme = match of("customTheme").as_str() {
            "Blue" => Some("#0A84FF"),
            "Green" => Some("#30D158"),
            "Magenta" => Some("#FF375F"),
            "Orange" => Some("#FF9F0A"),
            "Purple" => Some("#BF5AF2"),
            "Red" => Some("#FF453A"),
            "Yellow" => Some("#FFD60A"),
            _ => None,
        };
        Look {
            family: of("fontFamily"),
            bold: of("fontWeight") == "bold",
            icons: of("iconsType"),
            today: colour(&of("fontColorAccent")).unwrap_or_else(|| theme.unwrap_or("#30D158").into()),
            weekend: colour(&of("fontColorAccentWeekend")).unwrap_or_else(|| theme.unwrap_or("#8E8E93").into()),
        }
    }

    fn svg(&self, text: &str, kind: Kind, ratio: f64, dark: bool) -> String {
        let color = match kind {
            Kind::Today => &self.today,
            Kind::Weekend => &self.weekend,
            Kind::Week => if dark { "#8a8a8f" } else { "#666666" },
            Kind::Plain => if dark { "#f2f2f2" } else { "#1d1d1f" },
        };
        let (width, scale) = (24. * ratio, 1.5);
        let mut out = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{:.0}" height="96" viewBox="0 0 {width:.2} 24">"#, 96. * ratio);
        let left = width / 2. - 11.;
        let frame = match self.icons.as_str() {
            _ if text.is_empty() => String::new(),
            "avatar" => format!(r#"<circle cx="{:.2}" cy="12" r="11" fill="{color}" fill-opacity="0.12"/>"#, width / 2.),
            "raycast" => format!(r#"<rect x="{left:.2}" y="1" width="22" height="22" rx="5" fill="none" stroke="{color}" stroke-width="1.2"/>"#),
            _ => String::new(),
        };
        out.push_str(&frame);
        let step = |c: char| if c == '1' && self.family != "monospace" { 4.6 } else { 5.6 };
        let total = text.chars().map(step).sum::<f64>() - 1.6;
        let (mut x, mut path) = (width / 2. - total * scale / 2., String::new());
        for c in text.chars() {
            let shift = if step(c) < 5. { 0.8 } else { 0. };
            for stroke in strokes(c).iter().chain(ornament(&self.family, c)) {
                for (index, (px, py)) in stroke.iter().enumerate() {
                    let _ = write!(path, "{}{:.2} {:.2}", if index == 0 { 'M' } else { 'L' }, x + (px - shift) * scale, 7.5 + py * scale);
                }
            }
            x += step(c) * scale;
        }
        if kind == Kind::Today {
            let _ = write!(path, "M{:.2} 20L{:.2} 20", width / 2. - 5., width / 2. + 5.);
        }
        if !path.is_empty() {
            let _ = write!(out, r#"<path d="{path}" fill="none" stroke="{color}" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round"/>"#, if self.bold { 1.9 } else { 1.2 });
        }
        out.push_str("</svg>");
        out
    }

    fn tile(&self, text: &str, kind: Kind, ratio: f64) -> Value {
        let picture = |dark| format!("data:image/svg+xml;base64,{}", STANDARD.encode(self.svg(text, kind, ratio, dark)));
        json!({"light": picture(false), "dark": picture(true)})
    }
}

fn tile(id: &str, title: &str, picture: Value, actions: &[String]) -> Value {
    ui::node("Grid.Item", json!({"id": id, "title": title, "content": picture, "actionIds": actions}), vec![])
}

// ---- The clock ----

/// The second time zone: its name, and its distance from the local time in hours.
fn second_zone(payload: &Value) -> Option<(String, f64)> {
    let name = kit::line(&kit::preference(payload, "enableTimeSecondary"));
    let hours = kit::preference(payload, "enableTimeSecondaryOffset").replace(',', ".").parse::<f64>().ok()?;
    (!name.is_empty() && hours.abs() <= 48.).then_some((name, hours))
}

fn shifted(now: DateTime<Local>, hours: f64) -> NaiveDateTime {
    let local = now.naive_local();
    local.checked_add_signed(Duration::seconds((hours * 3600.).round() as i64)).unwrap_or(local)
}

/// The parts of a time with what they are called.
fn clock(time: NaiveDateTime, payload: &Value, period: bool) -> Vec<(String, &'static str)> {
    let short = kit::checked(payload, "enableTimeFormat");
    let mut parts = vec![(time.format(if short { "%I" } else { "%H" }).to_string(), "Hours"), (time.format("%M").to_string(), "Minutes")];
    if kit::checked(payload, "enableTimeSeconds") {
        parts.push((time.format("%S").to_string(), "Seconds"));
    }
    if short && period {
        parts.push((time.format("%p").to_string(), "AM/PM"));
    }
    parts
}

fn clock_tiles(prefix: &str, parts: &[(String, &'static str)], look: &Look, ratio: f64, actions: &[String]) -> Vec<Value> {
    parts.iter().map(|(text, name)| tile(&format!("{prefix}-{name}"), name, look.tile(text, Kind::Plain, ratio), actions)).collect()
}

fn time_view(state: &mut Value, payload: &Value, now: DateTime<Local>) -> Value {
    let look = Look::read(payload);
    let titled = kit::checked(payload, "enableTimeTitle");
    let ratio = ratio(&kit::preference(payload, "monthViewMode"));
    let mut sections = vec![ui::section(if titled { "Time" } else { "" }, clock_tiles("local", &clock(now.naive_local(), payload, true), &look, ratio, &[]))];
    if let Some((name, hours)) = second_zone(payload) {
        let parts = clock(shifted(now, hours), payload, true);
        sections.push(ui::section(if titled { &name } else { "" }, clock_tiles("second", &parts, &look, ratio, &[])));
    }
    let columns = if kit::checked(payload, "enableTimeFormat") { 4 } else { 5 };
    let root = ui::node("Grid", json!({"columns": columns, "searchBarPlaceholder": "Time"}), sections);
    kit::finish(state, View::default(), "Time", root)
}

// ---- The month ----

fn ratio(density: &str) -> f64 {
    DENSITIES.iter().find(|(name, _)| *name == density).map_or(DENSITIES[0].1, |(_, ratio)| *ratio)
}

/// The first day of the month on screen.
fn shown_month(state: &Value, today: NaiveDate) -> NaiveDate {
    let screen = kit::top(state);
    let part = |name: &str| screen[name].as_i64();
    let year = part("year").and_then(|year| i32::try_from(year).ok()).unwrap_or(today.year());
    let month = part("month").and_then(|month| u32::try_from(month).ok()).unwrap_or(today.month());
    NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(today)
}

fn show_month(state: &mut Value, year: i64, month: i64) {
    if (1..=9999).contains(&year) && (1..=12).contains(&month) {
        kit::change_top(state, &json!({"year": year, "month": month}));
    }
}

/// The first month whose name contains the typed letters in their order.
fn month_named(typed: &str) -> Option<i64> {
    let fits = |name: &str| {
        let mut letters = name.chars();
        typed.to_lowercase().chars().all(|wanted| letters.any(|letter| letter.eq_ignore_ascii_case(&wanted)))
    };
    let index = MONTHS.iter().position(|name| fits(name)).filter(|_| !typed.is_empty())?;
    i64::try_from(index + 1).ok()
}

/// Goes to the typed month and year, such as "mar 2027" or "3 2027".
fn follow(state: &mut Value, today: NaiveDate) {
    let typed = kit::query(state);
    if typed.is_empty() {
        return show_month(state, today.year().into(), today.month().into());
    }
    let shown = shown_month(state, today);
    let mut words = typed.split_whitespace();
    let first = words.next().unwrap_or_default();
    let month = first.parse::<i64>().ok().filter(|month| (1..=12).contains(month)).or_else(|| month_named(first));
    let year = words.next().and_then(|word| word.parse::<i64>().ok()).filter(|year| (1900..=2100).contains(year));
    show_month(state, year.unwrap_or(shown.year().into()), month.unwrap_or(shown.month().into()));
}

/// The weeks of a month; days of other months are empty.
fn weeks(first: NaiveDate, sunday: bool) -> Vec<[Option<NaiveDate>; 7]> {
    let weekday = first.weekday();
    let before = if sunday { weekday.num_days_from_sunday() } else { weekday.num_days_from_monday() };
    let mut weeks = vec![[None; 7]];
    let mut place = usize::try_from(before).unwrap_or(0);
    for day in first.iter_days().take_while(|day| day.month() == first.month()) {
        if place == 7 {
            weeks.push([None; 7]);
            place = 0;
        }
        if let Some(cell) = weeks.last_mut().and_then(|week| week.get_mut(place)) {
            *cell = Some(day);
        }
        place += 1;
    }
    weeks
}

/// The ISO number of a week, which belongs to its Thursday.
fn week_number(week: &[Option<NaiveDate>; 7]) -> u32 {
    let known = week.iter().flatten().next().copied().unwrap_or_default();
    let thursday = i64::from(known.weekday().num_days_from_sunday());
    // A week that begins on Sunday has the same Thursday as the days after that Sunday.
    known.checked_add_signed(Duration::days(4 - thursday)).unwrap_or(known).iso_week().week()
}

fn full_date(date: NaiveDate) -> String {
    format!("{}, {} {}, {}", date.format("%A"), date.format("%B"), date.day(), date.year())
}

/// The actions of the month. `day` adds what can be done with one day.
fn month_actions(view: &mut View, day: Option<NaiveDate>) -> Vec<String> {
    let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    let mut actions = vec![];
    if let Some(day) = day {
        actions.push(view.act("Show Details", "day", day.to_string()));
    }
    for (title, verb, data, keys) in [
        ("Previous Month", "move", json!(-1), &["["][..]),
        ("Current Month", "today", Value::Null, &["t"]),
        ("Next Month", "move", json!(1), &["]"]),
        ("Previous Year", "move", json!(-12), &["shift", "["]),
        ("Current Year", "this-year", Value::Null, &["shift", "t"]),
        ("Next Year", "move", json!(12), &["shift", "]"]),
    ] {
        let id = view.act(title, verb, data);
        let action = view.actions.iter_mut().find(|action| action["id"] == id.as_str()).and_then(Value::as_object_mut);
        if let (Some(action), Some((key, more))) = (action, keys.split_last()) {
            let modifiers: Vec<&str> = std::iter::once(main).chain(more.iter().copied()).collect();
            action.insert("shortcut".into(), json!({"modifiers": modifiers, "key": key}));
        }
        actions.push(id);
    }
    if let Some(day) = day {
        actions.push(view.act("Copy Date", "copy", format!("{} {}, {} {}", day.format("%A"), day.day(), day.format("%B"), day.year())));
    }
    actions.extend([
        view.act("Change Density", "density", Value::Null),
        view.act("Toggle Week", "toggle", "week"),
        view.act("Toggle Weekdays", "toggle", "names"),
        view.act("Toggle Time", "toggle", "timer"),
        view.act("Open Settings", "settings", Value::Null),
    ]);
    actions
}

/// The title of the window: the user's own, or weather, date and week.
fn heading(payload: &Value, now: NaiveDate) -> String {
    let own = kit::line(&kit::preference(payload, "navTitle"));
    if !own.is_empty() {
        return own;
    }
    let mut parts = vec![];
    if kit::checked(payload, "navWeather") {
        parts.extend(weather_so_far(payload));
    }
    if kit::checked(payload, "navDate") {
        parts.push(full_date(now));
    }
    if kit::checked(payload, "navWeek") {
        parts.push(format!("Week {}", now.iso_week().week()));
    }
    if parts.is_empty() { "Calendar".into() } else { parts.join("   ·   ") }
}

fn month_view(state: &mut Value, payload: &Value, now: DateTime<Local>) -> Value {
    let (screen, look, today) = (kit::top(state), Look::read(payload), now.date_naive());
    let first = shown_month(state, today);
    let on = |name: &str| screen[name] == true;
    let (sunday, ratio) = (kit::preference(payload, "weekFormat") == "sunday", ratio(ui::text(&screen, "density")));
    let mut view = View::default();
    let general = month_actions(&mut view, None);
    let mut sections = vec![];
    if on("timer") && kit::query(state).is_empty() {
        let mut title = String::from("Local time");
        let mut tiles = clock_tiles("local", &clock(now.naive_local(), payload, on("week")), &look, ratio, &general);
        if let Some((name, hours)) = second_zone(payload) {
            title.push_str(&format!("   ·   {name} {hours:+} h"));
            tiles.extend(clock_tiles("second", &clock(shifted(now, hours), payload, on("week")), &look, ratio, &general));
        }
        sections.push(ui::section(if kit::checked(payload, "enableTimeTitle") { &title } else { "" }, tiles));
    }
    let mut tiles = vec![];
    for (index, week) in weeks(first, sunday).iter().enumerate() {
        if on("week") {
            let picture = look.tile(&week_number(week).to_string(), Kind::Week, ratio);
            tiles.push(tile(&format!("week-{index}"), if on("names") { "Week" } else { "" }, picture, &general));
        }
        for (place, day) in week.iter().enumerate() {
            let Some(day) = day else {
                tiles.push(tile(&format!("empty-{index}-{place}"), "", look.tile("", Kind::Plain, ratio), &general));
                continue;
            };
            let kind = match day.weekday() {
                _ if *day == today => Kind::Today,
                Weekday::Sat | Weekday::Sun => Kind::Weekend,
                _ => Kind::Plain,
            };
            let name = if on("names") { day.format("%a").to_string() } else { String::new() };
            let actions = month_actions(&mut view, Some(*day));
            tiles.push(tile(&format!("day-{day}"), &name, look.tile(&day.day().to_string(), kind, ratio), &actions));
        }
    }
    let month = first.format("%B %Y").to_string();
    sections.push(ui::section(if kit::checked(payload, "monthName") { &month } else { "" }, tiles));
    let own = kit::line(&kit::preference(payload, "searchPlaceholder"));
    let hint = if own.is_empty() { format!("{month}, or type a month and a year") } else { own };
    let mut root = ui::node("Grid", json!({"columns": if on("week") { 8 } else { 7 }, "searchBarPlaceholder": hint}), sections);
    if kit::checked(payload, "monthDropdown") {
        let numbers: Vec<String> = (1..=12).map(|number| number.to_string()).collect();
        let options: Vec<(&str, &str)> = numbers.iter().map(String::as_str).zip(MONTHS).collect();
        root["props"]["searchBarAccessory"] = kit::menu(&mut view, "Months", &first.month().to_string(), "month", &options);
    }
    let title = heading(payload, today);
    kit::finish(state, view, &title, root)
}

/// The first screen, as the settings and the last chosen density want it.
async fn month_screen(ctx: &ExtensionContext, op: &str, payload: &Value) -> Value {
    let wanted = kit::preference(payload, "monthViewMode");
    let mut density = wanted.clone();
    if op == "extension:run-command" {
        // The density chosen in the view stays until the setting is changed.
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        if saved["setting"] == wanted.as_str() && saved["density"].is_string() {
            density = ui::text(&saved, "density").to_owned();
        }
    }
    let on = |name| kit::checked(payload, name);
    json!({"screen": "month", "live": true, "q": "", "density": density, "week": on("weekEnable"), "names": on("weekDays"), "timer": on("enableTime")})
}

// ---- Weather, place and holidays ----

async fn weather(format: &str) -> Result<String, String> {
    let text = Request::get(format!("https://wttr.in/?format={format}")).follow().timeout(8).send().await?.success()?.text();
    let text = kit::line(&text);
    // The service also answers with sentences when it cannot help.
    if text.contains('°') && text.chars().count() <= 40 { Ok(text) } else { Err("The weather is not known".into()) }
}

fn weather_so_far(payload: &Value) -> Option<String> {
    task::run(payload)?.snapshot().extra["weather"].as_str().map(str::to_owned)
}

/// The names of the holidays on a day.
fn holidays_on(all: &Value, day: &str) -> Vec<String> {
    let mut names: Vec<String> = kit::list(all).iter().filter(|holiday| holiday["date"] == day).map(|holiday| kit::line(ui::text(holiday, "name"))).collect();
    names.dedup();
    names
}

async fn place() -> Result<(String, String), String> {
    let place = Request::get("https://ipapi.co/json/").timeout(8).json().await?;
    let country = ui::text(&place, "country_code");
    if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err("The location is not known".into());
    }
    Ok((kit::line(ui::text(&place, "city")), country.to_uppercase()))
}

async fn holidays(year: i32, country: &str, day: &str) -> Result<Vec<String>, String> {
    let reply = Request::get(format!("https://date.nager.at/api/v3/PublicHolidays/{year}/{country}")).timeout(8).send().await?;
    // The service knows no holidays of some countries.
    if matches!(reply.status, 204 | 404) {
        return Ok(vec![]);
    }
    Ok(holidays_on(&reply.success()?.json()?, day))
}

/// Finds out what the page of a day shows and keeps it in the screen.
async fn learn(state: &mut Value) {
    let day = ui::text(&kit::top(state), "date").to_owned();
    let year = day.parse::<NaiveDate>().unwrap_or_default().year();
    let known = async {
        let (city, country) = place().await?;
        let names = holidays(year, &country, &day).await;
        Ok::<_, String>((format!("{city}, {country}"), names))
    };
    let (known, weather) = tokio::join!(known, weather("%25t+%25w"));
    let (place, names) = known.unwrap_or_else(|reason| ("Unknown".into(), Err(reason)));
    let problem = names.as_ref().err().map(|reason| format!("The holidays are not known. {reason}"));
    let facts = json!({"place": place, "holidays": names.unwrap_or_default(), "problem": problem, "weather": weather.unwrap_or_else(|_| "Unknown".into())});
    kit::change_top(state, &facts);
}

fn day_view(state: &mut Value, now: DateTime<Local>) -> Value {
    let screen = kit::top(state);
    let date = ui::text(&screen, "date").parse::<NaiveDate>().unwrap_or_default();
    let mut view = View::default();
    let address = format!("https://calendar.google.com/calendar/u/0/r/day/{}/{}/{}", date.year(), date.month(), date.day());
    let mut actions = vec![view.act("Open in Google Calendar", "open", address.as_str())];
    let title = full_date(date);
    let mut markdown = format!("# {title}\n");
    let names: Vec<&str> = kit::list(&screen["holidays"]).iter().filter_map(Value::as_str).collect();
    if !names.is_empty() {
        markdown.push_str("\n## Holidays\n\n");
        markdown.extend(names.iter().map(|name| format!("- {}\n", ui::escape_markdown(name))));
    }
    if let Some(problem) = screen["problem"].as_str() {
        markdown.push_str(&format!("\n{}\n", kit::plain(problem)));
        actions.push(view.act("Try Again", "learn", Value::Null));
    }
    let mut facts = kit::labels("Detail", &[
        ("Time", now.format("%H:%M:%S").to_string()),
        ("Weather", ui::text(&screen, "weather").to_owned()),
        ("Location", ui::text(&screen, "place").to_owned()),
    ]);
    facts.push(ui::node("Detail.Metadata.Link", json!({"title": "Calendars", "text": "Google Calendar", "target": address}), vec![]));
    kit::finish(state, view, &title, kit::detail(&markdown, facts, &actions))
}

// ---- Commands ----

/// What changes by itself on the screen. Without a change it is not drawn again.
fn moving(state: &Value, payload: &Value, now: DateTime<Local>) -> String {
    let screen = kit::top(state);
    let seconds = screen["screen"] == "day" || kit::checked(payload, "enableTimeSeconds");
    let ticks = screen["screen"] != "month" || (screen["timer"] == true && kit::query(state).is_empty());
    let time = match (ticks, seconds) {
        (true, true) => "%F %T",
        (true, false) => "%F %H:%M",
        _ => "%F",
    };
    format!("{} {}", now.format(time), weather_so_far(payload).unwrap_or_default())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "time" { json!({"screen": "time", "live": true}) } else { month_screen(ctx, op, payload).await };
    let step = kit::step(ctx, op, payload, state, root).await?;
    let now = Local::now();
    let today = now.date_naive();
    match step {
        Step::Done(reply) => return Ok(reply),
        Step::Show if op == "extension:refresh-session" && kit::top(state)["moving"] == moving(state, payload, now) => return Ok(sdk::unchanged()),
        Step::Show if op == "extension:search-text-changed" => follow(state, today),
        Step::Show => {}
        Step::Verb(verb, data) => {
            let shown = shown_month(state, today);
            let (year, month) = (i64::from(shown.year()), i64::from(shown.month()));
            match verb.as_str() {
                "move" => {
                    let at = (year * 12 + month - 1).saturating_add(data.as_i64().unwrap_or(0));
                    show_month(state, at.div_euclid(12), at.rem_euclid(12) + 1);
                }
                "today" => show_month(state, today.year().into(), today.month().into()),
                "this-year" => show_month(state, today.year().into(), month),
                "month" => show_month(state, year, kit::chosen(payload).and_then(|text| text.parse().ok()).unwrap_or(month)),
                "toggle" => {
                    let name = data.as_str().unwrap_or_default();
                    let on = kit::top(state)[name] == true;
                    kit::change_top(state, &json!({name: !on}));
                }
                "density" => {
                    let at = DENSITIES.iter().position(|(name, _)| kit::top(state)["density"] == *name).unwrap_or(0);
                    let next = DENSITIES[(at + 1) % DENSITIES.len()].0;
                    let setting = kit::preference(payload, "monthViewMode");
                    sdk::update_store(ctx, STORE, move |saved| {
                        *saved = json!({"density": next, "setting": setting});
                        Ok(())
                    })
                    .await?;
                    kit::change_top(state, &json!({"density": next}));
                }
                "day" => {
                    kit::push(state, json!({"screen": "day", "live": true, "date": data}));
                    learn(state).await;
                }
                "learn" => learn(state).await,
                _ => {}
            }
        }
    }
    if op == "extension:run-command" && command == "index" && kit::checked(payload, "navWeather") && kit::preference(payload, "navTitle").is_empty() {
        task::start(ctx, payload, |_, run| async move {
            run.add("weather", weather("%25t").await?);
            Ok::<(), Fault>(())
        })?;
    }
    let moving = moving(state, payload, now);
    kit::change_top(state, &json!({"moving": moving}));
    Ok(match ui::text(&kit::top(state), "screen") {
        "time" => time_view(state, payload, now),
        "day" => day_view(state, now),
        _ => month_view(state, payload, now),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn months_are_split_into_weeks() {
        let monday = weeks(day(2026, 8, 1), false);
        assert_eq!((monday.len(), monday[0][5], monday[0][4], monday[5][0]), (6, Some(day(2026, 8, 1)), None, Some(day(2026, 8, 31))));
        assert_eq!(monday.iter().flatten().flatten().count(), 31);
        let sunday = weeks(day(2026, 2, 1), true);
        assert_eq!((sunday.len(), sunday[0][0], sunday[3][6]), (4, Some(day(2026, 2, 1)), Some(day(2026, 2, 28))));
        assert_eq!(weeks(day(2028, 2, 1), false).iter().flatten().flatten().count(), 29);
    }

    #[test]
    fn weeks_have_their_iso_number() {
        assert_eq!(week_number(&weeks(day(2027, 1, 1), false)[0]), 53);
        assert_eq!(week_number(&weeks(day(2027, 1, 1), false)[1]), 1);
        assert_eq!(week_number(&weeks(day(2026, 12, 1), false)[4]), 53);
        // Sunday, February 1st, stands in one row with the week 6 that follows it.
        assert_eq!(week_number(&weeks(day(2026, 2, 1), true)[0]), 6);
    }

    #[test]
    fn typing_leads_to_a_month() {
        let today = day(2026, 12, 25);
        let to = |typed: &str| {
            let mut state = json!({"nav": [{"q": typed, "year": 2020, "month": 5}]});
            follow(&mut state, today);
            shown_month(&state, today)
        };
        assert_eq!(to("mar 2027"), day(2027, 3, 1));
        assert_eq!(to("3"), day(2020, 3, 1));
        assert_eq!(to("dc 1800"), day(2020, 12, 1));
        assert_eq!(to("март 2027"), day(2027, 5, 1));
        assert_eq!(to(""), day(2026, 12, 1));
        assert_eq!((month_named("ju"), month_named("jl"), month_named("👋"), month_named("")), (Some(1), Some(7), None, None));
    }

    #[test]
    fn colours_and_zones_from_settings_are_checked() {
        assert_eq!((colour(" #0AF "), colour("Tomato"), colour("#12"), colour("\"/><x")), (Some("#0af".into()), Some("tomato".into()), None, None));
        let zone = |name: &str, hours: &str| second_zone(&json!({"preferences": {"enableTimeSecondary": name, "enableTimeSecondaryOffset": hours}}));
        assert_eq!(zone("Delhi", "4,5"), Some(("Delhi".into(), 4.5)));
        assert!(zone("", "1").is_none() && zone("A", "x").is_none() && zone("A", "NaN").is_none() && zone("A", "1e9").is_none());
    }

    #[test]
    fn pictures_follow_the_settings() {
        let look = |change: Value| Look::read(&json!({"preferences": change}));
        let plain = look(json!({}));
        let svg = plain.svg("10", Kind::Today, 1., false);
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>") && svg.contains("#30D158") && !svg.contains("NaN"));
        for change in [json!({"fontFamily": "serif"}), json!({"fontFamily": "monospace"}), json!({"fontWeight": "bold"}), json!({"iconsType": "avatar"}), json!({"iconsType": "raycast"}), json!({"customTheme": "Red"}), json!({"fontColorAccent": "#123456"})] {
            assert_ne!(look(change.clone()).svg("10", Kind::Today, 1., false), svg, "{change}");
        }
        assert_ne!(plain.svg("7", Kind::Plain, 1., true), plain.svg("7", Kind::Plain, 1., false));
        assert!(!plain.svg("", Kind::Plain, 1., true).contains("path"));
        for c in "0123456789APM".chars() {
            assert!(!strokes(c).is_empty(), "{c}");
        }
    }

    #[test]
    fn the_clock_has_two_notations() {
        let time = day(2026, 1, 2).and_hms_opt(15, 4, 9).unwrap();
        let of = |change: Value| clock(time, &json!({"preferences": change}), true).into_iter().map(|(text, _)| text).collect::<Vec<_>>();
        assert_eq!(of(json!({"enableTimeFormat": true, "enableTimeSeconds": true})), ["03", "04", "09", "PM"]);
        assert_eq!(of(json!({})), ["15", "04"]);
    }

    #[test]
    fn holidays_are_those_of_the_day() {
        let all = json!([{"date": "2026-01-01", "name": "New Year's Day"}, {"date": "2026-01-01", "name": "New Year's Day"}, {"date": "2026-01-02", "name": "x"}]);
        assert_eq!(holidays_on(&all, "2026-01-01"), ["New Year's Day"]);
        assert!(holidays_on(&Value::Null, "2026-01-01").is_empty());
    }
}
