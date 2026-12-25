//! Workouts, routes, clubs and totals of Strava, with the user's own Strava application, and a pace
//! calculator that needs no sign-in.
use crate::{
    files,
    kit::{self, text, After, App, Fact, Fault, Page, Row, View},
    oauth::{self, Client, Provider},
    secrets,
    tokens::{Account, Session},
    tray::{self, Menu, Source},
};
use chrono::{Datelike, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://www.strava.com/api/v3";
const TOKEN: &str = "https://www.strava.com/oauth/token";
const APPS: &str = "https://www.strava.com/settings/api";
const REDIRECT: &str = "http://localhost/strava";
const PROVIDER: Provider = Provider {
    account: Account { vault: "strava", service: "Strava", renew },
    authorize: "https://www.strava.com/oauth/authorize",
    token: TOKEN,
    scope: "read,read_all,activity:read_all,activity:write",
    proof: false,
};
const PAGE: usize = 30;
const STORE: &str = "calculator";
const MILE: f64 = 1609.344;
const PRESETS: [(&str, f64, f64); 2] = [("Marathon", 42.195, 26.219), ("Half-Marathon", 21.0975, 13.1095)];
/// The sport types of the Strava API.
const SPORTS: [&str; 57] = [
    "AlpineSki", "BackcountrySki", "Badminton", "Basketball", "Canoeing", "Cricket", "Crossfit", "Dance", "EBikeRide", "Elliptical",
    "EMountainBikeRide", "Golf", "GravelRide", "Handcycle", "HighIntensityIntervalTraining", "Hike", "HybridRacing", "IceSkate", "InlineSkate", "Kayaking",
    "Kitesurf", "MountainBikeRide", "NordicSki", "Padel", "PhysicalTherapy", "Pickleball", "Pilates", "Racquetball", "Ride", "RockClimbing",
    "RollerSki", "Rowing", "Run", "Sail", "Skateboard", "Snowboard", "Snowshoe", "Soccer", "Squash", "StairStepper",
    "StandUpPaddling", "Surfing", "Swim", "TableTennis", "Tennis", "TrailRun", "Velomobile", "VirtualRide", "VirtualRow", "VirtualRun",
    "Volleyball", "Walk", "WeightTraining", "Wheelchair", "Windsurf", "Workout", "Yoga",
];

fn renew(saved: &Value) -> Request {
    oauth::renewal(TOKEN, saved, &[])
}

// ---------------------------------------------------------------- numbers as text

fn distance(meters: f64, metric: bool) -> String {
    if metric { format!("{:.1} km", meters / 1000.0) } else { format!("{:.2} mi", meters / MILE) }
}

fn climb(meters: f64, metric: bool) -> String {
    if metric { format!("{meters:.0} m") } else { format!("{:.0} ft", meters * 3.28084) }
}

fn clock(seconds: f64) -> String {
    // Far above anything a person does, so nothing is cut off.
    let seconds = seconds.clamp(0.0, 1e9) as u64;
    format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// Runs are measured in time for a distance, everything else in speed.
fn speed(sport: &str, meters: f64, metric: bool) -> String {
    if meters <= 0.0 {
        return String::new();
    }
    if sport.contains("Run") {
        let pace = (if metric { 1000.0 } else { MILE } / meters).min(359_999.0) as u64;
        return format!("{}:{:02} min/{}", pace / 60, pace % 60, if metric { "km" } else { "mi" });
    }
    if metric { format!("{:.1} km/h", meters * 3.6) } else { format!("{:.1} mph", meters * 3600.0 / MILE) }
}

/// "EBikeRide" as "E-Bike Ride".
fn sport_name(sport: &str) -> String {
    let (start, rest) = if sport.starts_with("EBike") || sport.starts_with("EMountain") { ("E-", sport.get(1..).unwrap_or_default()) } else { ("", sport) };
    let mut out = String::from(start);
    for (index, c) in rest.chars().enumerate() {
        if index > 0 && c.is_uppercase() {
            out.push(' ');
        }
        out.push(c);
    }
    ui::clean_line(&out, 60)
}

fn sport_icon(sport: &str) -> &'static str {
    let icons = [("Run", "🏃"), ("Ride", "🚴"), ("Swim", "🏊"), ("Hike", "🥾"), ("Walk", "🚶"), ("Ski", "⛷️"), ("Yoga", "🧘")];
    icons.iter().find(|(part, _)| sport.contains(part)).map_or("🏋️", |(_, icon)| icon)
}

/// Strava writes local times as if they were UTC.
fn local(raw: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(raw.trim_end_matches('Z'), "%Y-%m-%dT%H:%M:%S").ok()
}

fn day(date: NaiveDate, today: NaiveDate) -> String {
    match today.signed_duration_since(date).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => date.format("%A").to_string(),
        _ => date.format("%-d %b").to_string(),
    }
}

/// The special kind of a workout, with its color.
fn kind(sport: &str, number: Option<u64>) -> Option<(String, &'static str)> {
    let ride = sport.contains("Ride") || matches!(sport, "Velomobile" | "Handcycle");
    let (label, color) = match number? {
        1 if sport.contains("Run") => ("Race", "red"),
        2 if sport.contains("Run") => ("Long Run", "blue"),
        3 if sport.contains("Run") => ("Workout", "orange"),
        11 if ride => ("Race", "red"),
        12 if ride => ("Workout", "orange"),
        _ => return None,
    };
    Some((label.into(), color))
}

// ---------------------------------------------------------------- the calculator

/// Seconds in a time such as "1:02:03", "45:10", "1h 5m" or "25", which are minutes.
fn seconds(raw: &str) -> Option<f64> {
    let raw = raw.trim().to_lowercase().replace(',', ".");
    if raw.len() > 40 {
        return None;
    }
    if raw.contains(':') {
        let parts: Vec<u32> = raw.split(':').map(|part| part.parse().ok().filter(|_| part.len() <= 2)).collect::<Option<_>>()?;
        return match parts[..] {
            [h, m, s] if m < 60 && s < 60 => Some(f64::from(h * 3600 + m * 60 + s)),
            // Two parts are minutes and seconds when they cannot be a time of day.
            [m, s] if m >= 24 && s < 60 => Some(f64::from(m * 60 + s)),
            [h, m] if m < 60 => Some(f64::from(h * 3600 + m * 60)),
            _ => None,
        };
    }
    let mut total = 0.0;
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let number: f64 = rest.get(..end)?.parse().ok()?;
        rest = rest.get(end..)?.trim_start();
        let end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        total += number * match rest.get(..end)?.trim() {
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
            "" | "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            _ => return None,
        };
        rest = rest.get(end..)?;
    }
    (total > 0.0 && total < 3.6e6).then_some(total)
}

/// Seconds of a pace such as "5:30", "5min" or "5.5".
fn pace(raw: &str) -> Option<f64> {
    match raw.trim().split_once(':') {
        Some((minutes, seconds)) => {
            let part = |raw: &str| raw.parse::<u32>().ok().filter(|_| raw.len() <= 2);
            Some(f64::from(part(minutes)? * 60 + part(seconds).filter(|s| *s < 60)?)).filter(|pace| *pace > 0.0)
        }
        None => seconds(raw),
    }
}

fn amount(raw: &str) -> Option<f64> {
    raw.trim().replace(',', ".").parse().ok().filter(|n: &f64| n.is_finite() && *n > 0.0 && *n < 1e5)
}

/// Name of the result and the result itself.
fn calculate(calc: &Value, metric: bool) -> (&'static str, Option<String>) {
    let preset = PRESETS.iter().find(|(name, ..)| *name == text(calc, "preset"));
    let distance = preset.map(|(_, km, mi)| if metric { *km } else { *mi }).or_else(|| amount(text(calc, "distance")));
    let unit = if metric { "km" } else { "mi" };
    if text(calc, "mode") == "time" {
        return ("Required Time", distance.zip(pace(text(calc, "pace"))).map(|(distance, pace)| clock(distance * pace)));
    }
    ("Calculated Pace", distance.zip(seconds(text(calc, "time"))).map(|(distance, time)| format!("{} /{unit}", clock(time / distance))))
}

fn calculator(screen: &Value, metric: bool, view: &mut View) -> Page {
    let calc = &screen["calc"];
    let unit = if metric { "km" } else { "mi" };
    let (mode, preset) = (if text(calc, "mode") == "time" { "time" } else { "pace" }, text(calc, "preset"));
    let mut presets = vec![json!(["", "Other Distance"])];
    presets.extend(PRESETS.iter().map(|(name, km, mi)| json!([name, format!("{name} ({} {unit})", if metric { km } else { mi })])));
    let mut fields = vec![
        kit::field("Dropdown", "mode", "Calculate", screen, json!(mode), json!({"options": [["pace", "Pace"], ["time", "Time from Pace"]], "value": mode, "actionId": kit::live(view, "mode")})),
        kit::field("Dropdown", "preset", "Distance", screen, json!(preset), json!({"options": presets, "value": preset, "actionId": kit::live(view, "preset")})),
    ];
    let mut input = |id: &str, title: &str, hint: &str| fields.push(kit::field("TextField", id, title, screen, json!(text(calc, id)), json!({"placeholder": hint, "actionId": kit::live(view, id)})));
    if preset.is_empty() {
        input("distance", &format!("Distance in {unit}"), "10");
    }
    if mode == "pace" {
        input("time", "Time", "1:02:03, 25min or 5h4m23s");
    } else {
        input("pace", "Target Pace", "5:30, 5min or 5");
    }
    let (title, result) = calculate(calc, metric);
    fields.push(kit::describe(title, result.as_deref().unwrap_or("Fill in the fields above")));
    let actions = result.map(|result| kit::copy(view, "Copy Result", &result, "Result Copied")).into_iter().collect();
    Page::new("Calculate Time or Pace", kit::form(fields, actions))
}

// ---------------------------------------------------------------- requests

/// Strava refuses applications that it has not approved or whose owner has no subscription.
fn explain(fault: Fault) -> Fault {
    if !fault.message.contains("HTTP 402") && !fault.message.contains("HTTP 403") {
        return fault;
    }
    let message = "Strava denied access to your application. Look at its state in the API settings of Strava, and check that your Strava subscription is active. Then sign out and in again if the problem stays.";
    Fault::setup("Strava Denied Access", message, Some(("Open Strava API Settings", APPS)))
}

async fn get(session: &mut Session<'_>, path: &str) -> Result<Value, Fault> {
    let url = format!("{API}{path}");
    session.read(|token| Request::get(url.as_str()).bearer(token)).await.map_err(explain)
}

async fn athlete(session: &mut Session<'_>) -> Result<String, Fault> {
    let id = kit::id(&get(session, "/athlete").await?["id"]);
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) { Err(Fault::titled("No Profile", "Strava did not say who is signed in. Try again later.")) } else { Ok(id) }
}

/// What the list shows of a workout or route. Maps are large and are left out.
fn compact(entry: &Value) -> Value {
    let Some(entry) = entry.as_object() else { return Value::Null };
    const LONG: [&str; 6] = ["map", "map_urls", "segments", "waypoints", "start_latlng", "end_latlng"];
    entry.iter().filter(|(name, _)| !LONG.contains(&name.as_str())).map(|(name, value)| (name.clone(), value.clone())).collect::<serde_json::Map<_, _>>().into()
}

/// Adds the next page to what the screen has.
async fn page(session: &mut Session<'_>, what: &str, screen: &mut Value) -> Result<(), Fault> {
    if text(screen, "athlete").is_empty() {
        screen["athlete"] = json!(athlete(session).await?);
    }
    let next = screen["page"].as_u64().unwrap_or(0) + 1;
    let answer = get(session, &format!("/athletes/{}/{what}?page={next}&per_page={PAGE}", text(screen, "athlete"))).await?;
    let found = kit::array(&answer);
    screen["left"] = json!(found.len() >= PAGE && next < 30);
    let mut rows = kit::array(&screen["rows"]).to_vec();
    rows.extend(found.iter().map(compact).filter(Value::is_object));
    (screen["rows"], screen["page"]) = (Value::Array(rows), json!(next));
    Ok(())
}

/// Takes over a changed client ID or secret from the settings. Another client needs a new sign-in.
async fn follow(ctx: &ExtensionContext, id: &str, secret: &str) -> Result<(), String> {
    let saved = secrets::load(ctx, PROVIDER.account.vault).await?;
    if id.is_empty() || secret.is_empty() || (text(&saved, "client") == id && text(&saved, "secret") == secret) || text(&saved, "client").is_empty() {
        return Ok(());
    }
    let (id, secret) = (id.to_owned(), secret.to_owned());
    secrets::update(ctx, PROVIDER.account.vault, move |saved| {
        if text(saved, "client") != id {
            for name in ["access", "refresh", "until"] {
                saved[name] = Value::Null;
            }
        }
        saved["client"] = json!(id);
        saved["secret"] = json!(secret);
        Ok(())
    })
    .await
}

// ---------------------------------------------------------------- a new activity

/// A form value as the API wants it, or the fields that are wrong.
fn activity(values: &Value, metric: bool) -> Result<Value, Vec<(&'static str, String)>> {
    let value = |name: &str| text(values, name).trim();
    let mut wrong = vec![];
    if value("name").is_empty() {
        wrong.push(("name", "Enter a name".to_owned()));
    }
    if !SPORTS.contains(&value("sportType")) {
        wrong.push(("sportType", "Choose a sport".into()));
    }
    let date = value("date").trim_end_matches('Z').replace('T', " ");
    let date = date.split('.').next().unwrap_or_default();
    let formats = ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"];
    let start = formats.iter().find_map(|format| NaiveDateTime::parse_from_str(date, format).ok()).or_else(|| Some(date.parse::<NaiveDate>().ok()?.and_time(NaiveTime::default())));
    if start.is_none() {
        wrong.push(("date", "Write the start as 2026-03-05 14:30".into()));
    }
    let parts: Option<Vec<u32>> = value("duration").split(':').map(|part| part.parse().ok().filter(|_| part.len() <= 2)).collect();
    let duration = match parts.as_deref() {
        Some([h, m, s]) if *m < 60 && *s < 60 && h + m + s > 0 => Some(h * 3600 + m * 60 + s),
        _ => {
            wrong.push(("duration", "Write the duration as hh:mm:ss".into()));
            None
        }
    };
    let distance = amount(value("distance"));
    if distance.is_none() && !value("distance").is_empty() {
        wrong.push(("distance", "Enter a number above 0, or leave this empty".into()));
    }
    let (Some(start), Some(duration), true) = (start, duration, wrong.is_empty()) else { return Err(wrong) };
    let mut body = json!({
        "name": ui::clean_line(value("name"), 250), "sport_type": value("sportType"), "start_date_local": start.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "elapsed_time": duration, "description": ui::bounded(value("description"), 10_000),
        "trainer": u8::from(values["isTrainer"] == true), "commute": u8::from(values["isCommute"] == true),
    });
    if let Some(distance) = distance {
        body["distance"] = json!(distance * if metric { 1000.0 } else { MILE });
    }
    Ok(body)
}

fn activity_form(screen: &Value, metric: bool, view: &mut View) -> Page {
    let actions = vec![view.submit("Create Activity", "create", Value::Null), view.action("Open Settings", "settings", Value::Null), kit::danger(view, "Sign Out", "sign-out", Value::Null)];
    let mut sports = vec![json!(["", "Choose a sport"])];
    sports.extend(SPORTS.iter().map(|sport| json!([sport, sport_name(sport)])));
    let now = Local::now().format("%Y-%m-%d %H:%M").to_string();
    let field = |kind: &str, id: &str, title: &str, default: Value, extra: Value| kit::field(kind, id, title, screen, default, extra);
    let fields = vec![
        field("TextField", "name", "Name", json!(""), json!({"placeholder": "Morning run", "required": true})),
        field("Dropdown", "sportType", "Sport", json!(""), json!({"options": sports})),
        field("DatePicker", "date", "Start", json!(now), json!({"placeholder": "2026-03-05 14:30", "required": true})),
        field("TextField", "duration", "Duration", json!(""), json!({"placeholder": "hh:mm:ss", "required": true})),
        field("TextField", "distance", if metric { "Distance in km" } else { "Distance in mi" }, json!(""), json!({"placeholder": "Optional"})),
        field("TextArea", "description", "Description", json!(""), json!({"placeholder": "Optional"})),
        field("Checkbox", "isTrainer", "", json!(false), json!({"label": "On a trainer"})),
        field("Checkbox", "isCommute", "", json!(false), json!({"label": "Commute"})),
    ];
    Page::new("Create Activity", kit::form(fields, actions))
}

// ---------------------------------------------------------------- the menu

pub struct Totals;

/// What the menu may know: nothing secret, because it is kept in a readable file.
fn menu_settings(preferences: &Value) -> Value {
    json!({"distance_unit": text(preferences, "distance_unit"), "primary_sport": text(preferences, "primary_sport"), "primary_stat": text(preferences, "primary_stat")})
}

/// Midnight before the Monday of this week.
fn monday(today: NaiveDate) -> i64 {
    let first = today.checked_sub_days(Days::new(u64::from(today.weekday().num_days_from_monday()))).unwrap_or(today);
    Local.from_local_datetime(&first.and_time(NaiveTime::default())).earliest().map_or(0, |start| start.timestamp())
}

fn menu(stats: &Value, week: &Value, athlete: &str, preferences: &Value) -> Menu {
    let metric = preferences["distance_unit"] != "mi";
    let sport = Some(text(preferences, "primary_sport")).filter(|sport| matches!(*sport, "Ride" | "Swim")).unwrap_or("Run");
    let sum = |period: &str, sport: &str| -> f64 {
        if period == "week" {
            return kit::array(week).iter().filter(|one| text(one, "type") == sport).filter_map(|one| kit::number(&one["distance"])).sum();
        }
        kit::number(&stats[format!("{period}_{}_totals", sport.to_lowercase())]["distance"]).unwrap_or(0.0)
    };
    let periods = [("week", "week", "This Week"), ("recent", "recent", "Last 4 Weeks"), ("ytd", "year", "This Year"), ("all", "all", "All Time")];
    let chosen = periods.iter().find(|(_, value, _)| *value == text(preferences, "primary_stat")).unwrap_or(&periods[1]);
    let mut menu = Menu::named(&format!("Strava: {sport}, {}", chosen.2.to_lowercase()));
    menu.title = distance(sum(chosen.0, sport), metric);
    let profile = json!({"open": format!("https://www.strava.com/athletes/{athlete}")});
    for (period, _, title) in periods {
        menu.label(title);
        for one in ["Run", "Ride", "Swim"] {
            let total = sum(period, one);
            if total > 0.0 || one == sport {
                menu.action(&format!("{} {one}: {}", sport_icon(one), distance(total, metric)), profile.clone());
            }
        }
    }
    menu
}

impl Source for Totals {
    const KEY: &'static str = "menubar-totals";
    const NAME: &'static str = "Workouts Totals";
    const EVERY: Duration = Duration::from_secs(12 * 3600);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else {
            let mut menu = Menu::named("Strava: not connected");
            menu.label("Strava is not connected");
            menu.command("Connect Strava", "workouts");
            return Ok(Some(menu));
        };
        let athlete = athlete(&mut session).await?;
        let stats = get(&mut session, &format!("/athletes/{athlete}/stats")).await?;
        let after = monday(Local::now().date_naive());
        let week = get(&mut session, &format!("/athletes/{athlete}/activities?page=1&per_page=100&after={after}")).await?;
        Ok(Some(menu(&stats, &week, &athlete, preferences)))
    }

    async fn clicked(ctx: &ExtensionContext, _: &Value, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, text(data, "open")).await.map(|_| ())
    }
}

// ---------------------------------------------------------------- screens

struct Strava<'a> {
    command: &'a str,
    client: &'a str,
    secret: &'a str,
    metric: bool,
}

fn sign_in_form(screen: &Value, view: &mut View) -> Page {
    let actions = vec![view.submit("Open Strava Sign-In", "sign-in", Value::Null), view.action("Open Strava API Settings", "open", APPS), view.action("Open Settings", "settings", Value::Null)];
    let redirect = [text(screen, "redirect"), REDIRECT].into_iter().find(|address| !address.is_empty()).unwrap_or_default();
    let fields = vec![
        kit::describe("Connect Strava", "In the API settings of Strava, set the Authorization Callback Domain of your application to localhost. Then sign in."),
        kit::field("TextField", "redirect", "Redirect Address", screen, json!(redirect), json!({"required": true, "info": "Its domain must be the callback domain of your application. The page does not have to exist."})),
    ];
    Page::new("Connect Strava", kit::form(fields, actions))
}

impl Strava<'_> {
    fn facts(&self, one: &Value) -> Vec<Fact> {
        let number = |name: &str| kit::number(&one[name]).filter(|value| *value != 0.0);
        let label = |title, value: Option<String>| Fact::Label(title, value.unwrap_or_default());
        let sport = sport(one);
        let fast = |name: &str| number(name).map(|meters| speed(sport, meters, self.metric));
        let count = |name: &str, word: &str, color| number(name).map(|value| (format!("{value:.0} {word}"), color));
        let mut tags: Vec<_> = kind(sport, one["workout_type"].as_u64()).into_iter().collect();
        tags.extend((one["commute"] == true).then(|| ("Commute".into(), "green")));
        tags.extend((one["trainer"] == true).then(|| ("Trainer".into(), "purple")));
        let (moving, elapsed) = (number("moving_time"), number("elapsed_time"));
        let stats = [count("kudos_count", "kudos", "orange"), count("achievement_count", "achievements", "yellow"), count("pr_count", "PRs", "purple")];
        vec![
            Fact::Label("Name", text(one, "name").into()),
            Fact::Label("Sport", sport_name(sport)),
            Fact::Label("Description", text(one, "description").into()),
            Fact::Tags("Tags", tags),
            Fact::Line,
            label("Distance", number("distance").map(|meters| distance(meters, self.metric))),
            label(if sport.contains("Run") { "Average Pace" } else { "Average Speed" }, fast("average_speed")),
            label(if sport.contains("Run") { "Best Pace" } else { "Top Speed" }, fast("max_speed")),
            label("Average Power", number("average_watts").map(|value| format!("{value} W"))),
            label("Weighted Average Power", number("weighted_average_watts").map(|value| format!("{value} W"))),
            label("Average Cadence", number("average_cadence").map(|value| format!("{value:.0} rpm"))),
            label("Elevation Gain", number("total_elevation_gain").map(|meters| climb(meters, self.metric))),
            label("Highest Point", kit::number(&one["elev_high"]).map(|meters| climb(meters, self.metric))),
            label("Lowest Point", kit::number(&one["elev_low"]).map(|meters| climb(meters, self.metric))),
            Fact::Line,
            label("Start", local(text(one, "start_date_local")).map(|at| at.format("%-d %b %Y, %H:%M").to_string())),
            label("Moving Time", moving.filter(|_| moving != elapsed).map(clock)),
            label("Elapsed Time", elapsed.map(clock)),
            Fact::Line,
            label("Average Heart Rate", number("average_heartrate").map(|value| format!("{value:.0} bpm"))),
            label("Highest Heart Rate", number("max_heartrate").map(|value| format!("{value:.0} bpm"))),
            label("Relative Effort", number("suffer_score").map(|value| format!("{value:.0}"))),
            label("Energy", number("kilojoules").map(|value| format!("{value} kJ"))),
            Fact::Line,
            Fact::Tags("Stats", stats.into_iter().flatten().collect()),
        ]
    }

    fn shared(&self, view: &mut View) -> Vec<String> {
        vec![kit::refresh(view), view.action("Open Settings", "settings", Value::Null), kit::danger(view, "Sign Out", "sign-out", Value::Null)]
    }

    fn workouts(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let shared = self.shared(view);
        let today = Local::now().date_naive();
        let mut months: Vec<(String, Vec<Value>)> = vec![];
        for one in kit::array(&screen["rows"]) {
            let id = kit::id(&one["id"]);
            let link = format!("https://www.strava.com/activities/{id}");
            let mut actions = vec![view.action("View on Strava", "open", link.as_str())];
            if kit::number(&one["distance"]).is_some_and(|meters| meters > 0.0) {
                actions.push(view.action("View Splits", "push", json!({"kind": "splits", "id": id, "title": text(one, "name")})));
            }
            actions.push(kit::copy(view, "Copy Strava Link", &link, "Link Copied"));
            actions.extend_from_slice(&shared);
            let at = local(text(one, "start_date_local"));
            let when = at.map(|at| day(at.date(), today)).unwrap_or_default();
            let mut row = Row { id: &id, title: text(one, "name"), icon: json!(sport_icon(sport(one))), accessories: vec![kit::note(when)], keywords: vec![sport_name(sport(one))], actions, ..Row::default() }.build();
            kit::aside(&mut row, "", self.facts(one));
            let month = at.map_or("Without a Date".into(), |at| at.format("%B %Y").to_string());
            match months.last_mut().filter(|(name, _)| *name == month) {
                Some((_, rows)) => rows.push(row),
                None => months.push((month, vec![row])),
            }
        }
        if months.is_empty() {
            return vec![ui::empty("List.EmptyView", "No Workouts", "Workouts that you record or add on Strava appear here.", &shared)];
        }
        months.into_iter().map(|(month, rows)| ui::section(&month, rows)).collect()
    }

    fn routes(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let shared = self.shared(view);
        let mut rows = vec![];
        for one in kit::array(&screen["rows"]) {
            let id = [kit::id(&one["id_str"]), kit::id(&one["id"])].into_iter().find(|id| !id.is_empty()).unwrap_or_default();
            let link = format!("https://www.strava.com/routes/{id}");
            let sport = match one["type"].as_u64() {
                Some(1) => "Ride",
                Some(2) => "Run",
                Some(3) => "Walk",
                Some(4) => "Hike",
                Some(5) => "TrailRun",
                Some(6) => "GravelRide",
                Some(7) => "MountainBikeRide",
                _ => "Workout",
            };
            let file = |ending: &str| json!({"id": id, "name": text(one, "name"), "ending": ending});
            let mut actions = vec![view.action("View on Strava", "open", link.as_str()), view.action("Edit Route", "open", format!("{link}/edit")), kit::copy(view, "Copy Strava Link", &link, "Link Copied")];
            actions.push(view.action("Download GPX", "export", file("gpx")));
            actions.push(view.action("Download TCX", "export", file("tcx")));
            actions.extend_from_slice(&shared);
            let number = |name: &str| kit::number(&one[name]).filter(|value| *value > 0.0);
            let far = number("distance").map(|meters| distance(meters, self.metric)).unwrap_or_default();
            let author = format!("{} {}", text(&one["athlete"], "firstname"), text(&one["athlete"], "lastname"));
            let made = chrono::DateTime::parse_from_rfc3339(text(one, "created_at")).map(|at| at.with_timezone(&Local).format("%-d %b %Y, %H:%M").to_string());
            let facts = vec![
                Fact::Label("Name", text(one, "name").into()),
                Fact::Label("Sport", sport_name(sport)),
                Fact::Label("Author", author),
                Fact::Line,
                Fact::Label("Distance", far.clone()),
                Fact::Label("Elevation Gain", number("elevation_gain").map(|meters| climb(meters, self.metric)).unwrap_or_default()),
                Fact::Label("Estimated Moving Time", number("estimated_moving_time").map(clock).unwrap_or_default()),
                Fact::Line,
                Fact::Label("Created", made.unwrap_or_default()),
            ];
            let mut row = Row { id: &id, title: text(one, "name"), icon: json!(sport_icon(sport)), accessories: vec![kit::note(far)], keywords: vec![sport_name(sport)], actions, ..Row::default() }.build();
            kit::aside(&mut row, &ui::escape_markdown(&ui::bounded(text(one, "description"), 5000)), facts);
            rows.push(row);
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Routes", "Routes that you draw or save on Strava appear here.", &shared));
        }
        rows
    }

    fn clubs(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let shared = self.shared(view);
        let row = |club: &Value| {
            let id = kit::id(&club["id"]);
            let link = format!("https://www.strava.com/clubs/{id}");
            let mut actions = vec![view.action("Open Leaderboard", "open", format!("{link}/leaderboard")), view.action("Open Club", "open", link.as_str()), kit::copy(view, "Copy Club Link", &link, "Link Copied")];
            actions.extend_from_slice(&shared);
            let members = kit::number(&club["member_count"]).map(|count| format!("{} members", kit::grouped(count))).unwrap_or_default();
            Row { id: &id, title: text(club, "name"), subtitle: text(club, "localized_sport_type"), icon: json!("🏆"), accessories: vec![kit::note(text(club, "city")), kit::note(members)], actions, ..Row::default() }.build()
        };
        let rows: Vec<Value> = kit::array(&screen["rows"]).iter().map(row).collect();
        if rows.is_empty() {
            return vec![ui::empty("List.EmptyView", "No Clubs", "Clubs that you join on Strava appear here.", &shared)];
        }
        vec![ui::section("Your clubs. Strava shows their leaderboards only on its website.", rows)]
    }

    fn splits(&self, screen: &Value, view: &mut View) -> Page {
        let actions = vec![view.action("View on Strava", "open", format!("https://www.strava.com/activities/{}", text(screen, "id")))];
        let splits = kit::array(&screen["splits"]);
        let pace = |split: &Value| kit::number(&split["average_speed"]).unwrap_or(0.0).max(0.0);
        let best = splits.iter().map(pace).fold(0.0, f64::max);
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(text(screen, "title")));
        if splits.is_empty() {
            markdown += "Strava has no splits for this workout.";
        } else {
            markdown += "| Split | Average | | Climb |\n|---|---|---|---|\n";
        }
        for (index, split) in splits.iter().enumerate() {
            let share = if best > 0.0 { (pace(split) / best * 10.0).round() as usize } else { 0 };
            let up = kit::number(&split["elevation_difference"]).unwrap_or(0.0);
            let far = distance(kit::number(&split["distance"]).unwrap_or(0.0), self.metric);
            markdown += &format!("| {} ({far}) | {} | {} | {} {} |\n", index + 1, speed(text(screen, "sport"), pace(split), self.metric), "█".repeat(share.min(10)), if up < 0.0 { "↓" } else { "↑" }, climb(up.abs(), self.metric));
        }
        Page::new("Splits", kit::detail(&markdown, vec![], actions))
    }
}

fn sport(one: &Value) -> &str {
    [text(one, "sport_type"), text(one, "type")].into_iter().find(|sport| !sport.is_empty()).unwrap_or("Workout")
}

impl App for Strava<'_> {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "code" | "created" => return Ok(()),
            "calculator" => {
                if !screen["calc"].is_object() {
                    // A lost choice only means the usual start.
                    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
                    screen["calc"] = json!({"mode": text(&saved, "mode")});
                }
                return Ok(());
            }
            _ => {}
        }
        if self.client.is_empty() || self.secret.is_empty() {
            let message = "Strava gives access only through an application of your own, and creating one needs a paid Strava subscription. Create it in the API settings of Strava with localhost as the Authorization Callback Domain, then enter its client ID and secret in the extension settings.";
            return Err(Fault::setup("Add Your Strava Application", message, Some(("Open Strava API Settings", APPS))));
        }
        follow(ctx, self.client, self.secret).await?;
        let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else {
            screen["signedOut"] = json!(true);
            screen["redirect"] = secrets::load(ctx, PROVIDER.account.vault).await?["redirect"].take();
            return Ok(());
        };
        screen["signedOut"] = json!(false);
        match text(screen, "kind") {
            "splits" => {
                let answer = get(&mut session, &format!("/activities/{}", text(screen, "id"))).await?;
                screen["sport"] = json!(sport(&answer));
                let splits = &answer[if self.metric { "splits_metric" } else { "splits_standard" }];
                screen["splits"] = kit::array(splits).iter().take(500).cloned().collect();
            }
            "leaderboard" => screen["rows"] = kit::array(&get(&mut session, "/athlete/clubs?page=1&per_page=200").await?).to_vec().into(),
            "createActivity" => {}
            what => {
                let what = if what == "routes" { "routes" } else { "activities" };
                (screen["rows"], screen["page"]) = (json!([]), json!(0));
                page(&mut session, what, screen).await?;
            }
        }
        Ok(())
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["left"] != true {
            return Ok(());
        }
        let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else { return Err(Fault::titled("Signed Out", "Refresh to sign in again.")) };
        page(&mut session, if text(screen, "kind") == "routes" { "routes" } else { "activities" }, screen).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "code" => return oauth::code_form(PROVIDER.account.service, screen, view),
            "calculator" => return calculator(screen, self.metric, view),
            _ if screen["signedOut"] == true => return sign_in_form(screen, view),
            "createActivity" => return activity_form(screen, self.metric, view),
            "splits" => return self.splits(screen, view),
            "created" => {
                let link = format!("https://www.strava.com/activities/{}", text(screen, "id"));
                let actions = vec![view.action("View on Strava", "open", link.as_str()), kit::copy(view, "Copy Strava Link", &link, "Link Copied"), view.action("Create Another", "another", Value::Null)];
                return Page::new("Activity Created", kit::detail(&format!("# Activity Created\n\n{} is now on Strava.", ui::escape_markdown(text(screen, "name"))), vec![], actions));
            }
            _ => {}
        }
        let (title, rows, hint) = match self.command {
            "routes" => ("Routes", self.routes(screen, view), "Search routes"),
            "leaderboard" => ("Weekly Leaderboard", self.clubs(screen, view), "Search clubs"),
            _ => ("Workouts", self.workouts(screen, view), "Search workouts"),
        };
        let detail = self.command != "leaderboard" && !kit::array(&screen["rows"]).is_empty();
        Page::new(title, kit::list(rows, json!({"isShowingDetail": detail, "searchBarPlaceholder": hint, "pagination": {"hasMore": screen["left"] == true}})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => {
                let redirect = text(&payload["formValues"], "redirect").trim().to_owned();
                if !oauth::redirect_fits(&redirect, &["https", "http"]) {
                    return Err(kit::invalid(screen, payload, &[("redirect", "Enter the full address, starting with http:// or https://".into())]));
                }
                if self.client.is_empty() || !self.client.bytes().all(|b| b.is_ascii_digit()) || !oauth::printable(self.secret) {
                    return Err(Fault::titled("Check the Settings", "The client ID of Strava is a number, and the secret has no spaces."));
                }
                kit::typed(screen, payload);
                oauth::begin(ctx, &PROVIDER, Client { id: self.client.into(), secret: self.secret.into(), redirect }).await
            }
            "connect" => {
                let after = oauth::finish(ctx, &PROVIDER, payload, screen).await?;
                tray::wake();
                Ok(after)
            }
            "sign-out" => {
                if !kit::confirm(ctx, "Sign out of Strava?", "The saved sign-in is deleted from this computer.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                secrets::remove(ctx, PROVIDER.account.vault).await?;
                *screen = json!({"kind": self.command});
                tray::wake();
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            "create" => self.create(ctx, payload, screen).await,
            "another" => {
                *screen = json!({"kind": "createActivity"});
                Ok(After::Reload)
            }
            "export" => export(ctx, &data).await,
            "mode" | "preset" | "distance" | "time" | "pace" => {
                let value = ui::clean_line(text(&payload["formValues"], "value"), 100);
                if !screen["calc"].is_object() {
                    screen["calc"] = json!({});
                }
                screen["calc"][verb] = json!(value);
                if verb == "mode" {
                    kit::change(ctx, STORE, move |store| {
                        *store = json!({"mode": value});
                        Ok(())
                    })
                    .await?;
                }
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Strava<'_> {
    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let body = activity(&payload["formValues"], self.metric).map_err(|wrong| kit::invalid(screen, payload, &wrong))?;
        kit::typed(screen, payload);
        let name = text(&body, "name").to_owned();
        let message = format!("{name}\n{}, {}", sport_name(text(&body, "sport_type")), clock(kit::number(&body["elapsed_time"]).unwrap_or(0.0)));
        if !kit::confirm(ctx, "Add this activity to Strava?", &message, "Create Activity").await? {
            return Ok(After::Redraw);
        }
        let Some(session) = Session::open(ctx, PROVIDER.account).await? else { return Err(Fault::titled("Signed Out", "Open the command again to sign in. Nothing was sent.")) };
        let reply = kit::write(Request::post(format!("{API}/activities"), body).bearer(&session.token)).await?;
        let made = kit::judge(reply, PROVIDER.account.service).map_err(explain)?;
        *screen = json!({"kind": "created", "id": kit::id(&made["id"]), "name": name});
        Ok(After::Said("Activity Created".into(), String::new()))
    }
}

async fn export(ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
    let Some(session) = Session::open(ctx, PROVIDER.account).await? else { return Err(Fault::titled("Signed Out", "Refresh to sign in again.")) };
    let ending = text(data, "ending");
    let url = format!("{API}/routes/{}/export_{ending}", text(data, "id"));
    let reply = kit::read(|| Request::get(url.as_str()).bearer(&session.token).limit(20_000_000).timeout(18)).await?;
    if !reply.ok() {
        let status = reply.status;
        kit::judge(reply, PROVIDER.account.service).map_err(explain)?;
        return Err(Fault::titled("No File", format!("Strava answered with HTTP {status}.")));
    }
    if !String::from_utf8_lossy(reply.body.get(..1000).unwrap_or(&reply.body)).trim_start_matches('\u{feff}').trim_start().starts_with('<') {
        return Err(Fault::titled("No File", "Strava sent something that is not a route file."));
    }
    let path = files::save(text(data, "name"), "route", &format!(".{ending}"), reply.body).await?;
    files::reveal(ctx, &path).await?;
    Ok(After::Said(format!("{} Saved to Downloads", ending.to_uppercase()), path.file_name().unwrap_or_default().to_string_lossy().into()))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let (client, secret) = (text(preferences, "strava_client_id").trim(), text(preferences, "strava_client_secret").trim());
    if command != "menubar-totals" {
        let strava = Strava { command, client, secret, metric: preferences["distance_unit"] != "mi" };
        return kit::serve(&strava, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    follow(ctx, client, secret).await?;
    tray::enable::<Totals>(ctx, &menu_settings(preferences)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_follow_the_setting() {
        assert_eq!((distance(10_550.0, true), distance(1609.344, false), climb(100.0, false)), ("10.6 km".into(), "1.00 mi".into(), "328 ft".into()));
        assert_eq!((speed("TrailRun", 3.0, true), speed("Run", 3.0, false), speed("Ride", 10.0, true), speed("Ride", 0.0, true)), ("5:33 min/km".into(), "8:56 min/mi".into(), "36.0 km/h".into(), String::new()));
        assert_eq!((clock(3723.9), clock(-5.0), clock(360_000.0)), ("01:02:03".into(), "00:00:00".into(), "100:00:00".into()));
        assert_eq!((sport_name("EBikeRide"), sport_name("HighIntensityIntervalTraining"), sport_name("Elliptical"), sport_name("")), ("E-Bike Ride".into(), "High Intensity Interval Training".into(), "Elliptical".into(), String::new()));
    }

    #[test]
    fn times_are_read_in_many_forms() {
        for (raw, expected) in [("1:02:03", 3723.0), ("1:30", 5400.0), ("45:10", 2710.0), ("5h4m23s", 18263.0), ("25min", 1500.0), ("25", 1500.0), ("1,5 h", 5400.0), (" 90 S ", 90.0)] {
            assert_eq!(seconds(raw), Some(expected), "{raw}");
        }
        for bad in ["", "abc", "1:99", "1:2:3:4", "5 мин", "-5", "0", "..", "1e9", "99999999999", "٣"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
        assert_eq!((pace("5:30"), pace("5"), pace("5:61"), pace("0:00"), pace("x")), (Some(330.0), Some(300.0), None, None, None));
    }

    #[test]
    fn pace_and_time_are_calculated() {
        let result = |calc: Value, metric| calculate(&calc, metric).1;
        assert_eq!(result(json!({"distance": "10", "time": "50min"}), true).unwrap(), "00:05:00 /km");
        assert_eq!(result(json!({"mode": "time", "preset": "Marathon", "pace": "5:00"}), true).unwrap(), "03:30:58");
        assert_eq!(result(json!({"mode": "time", "preset": "Half-Marathon", "pace": "8"}), false).unwrap(), "01:44:52");
        for calc in [json!({}), json!({"distance": "0", "time": "5"}), json!({"distance": "десять", "time": "5"}), json!({"distance": "5"})] {
            assert_eq!(result(calc, true), None);
        }
    }

    #[test]
    fn dates_and_kinds() {
        let today: NaiveDate = "2026-12-25".parse().unwrap();
        let show = |raw: &str| local(raw).map(|at| day(at.date(), today));
        assert_eq!((show("2026-12-25T23:59:00Z"), show("2026-12-24T01:00:00Z"), show("2026-12-20T01:00:00Z"), show("2026-12-01T01:00:00Z"), show("soon")), (Some("Today".into()), Some("Yesterday".into()), Some("Sunday".into()), Some("1 Dec".into()), None));
        assert_eq!((kind("Run", Some(2)), kind("Ride", Some(1)), kind("GravelRide", Some(11)), kind("Run", None)), (Some(("Long Run".into(), "blue")), None, Some(("Race".into(), "red")), None));
        assert_eq!(monday(today), monday("2026-12-21".parse().unwrap()));
        assert_ne!(monday(today), monday("2026-12-20".parse().unwrap()));
    }

    #[test]
    fn a_new_activity_is_checked() {
        let good = json!({"name": "Бег", "sportType": "Run", "date": "2026-12-25 07:30", "duration": "0:45:10", "distance": "8,5", "isCommute": true});
        let body = activity(&good, true).unwrap();
        assert_eq!((&body["start_date_local"], &body["elapsed_time"], &body["distance"], &body["commute"], &body["trainer"]), (&json!("2026-12-25T07:30:00Z"), &json!(2710), &json!(8500.0), &json!(1), &json!(0)));
        assert_eq!(activity(&json!({}), true).unwrap_err().iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["name", "sportType", "date", "duration"]);
        for (field, value) in [("distance", "-1"), ("distance", "far"), ("duration", "45:10"), ("duration", "0:0:0"), ("date", "завтра"), ("sportType", "Chess")] {
            let mut bad = good.clone();
            bad[field] = json!(value);
            assert_eq!(activity(&bad, true).unwrap_err()[0].0, field);
        }
    }

    #[test]
    fn the_menu_adds_up() {
        let stats = json!({"recent_run_totals": {"distance": 42_000}, "ytd_ride_totals": {"distance": 100_000}});
        let week = json!([{"type": "Run", "distance": 5000}, {"type": "Run", "distance": 5000}, {"type": "Ride"}, 7]);
        assert_eq!(menu(&stats, &week, "1", &json!({})).title, "42.0 km");
        assert_eq!(menu(&stats, &week, "1", &json!({"primary_stat": "week"})).title, "10.0 km");
        assert_eq!(menu(&stats, &week, "1", &json!({"primary_sport": "Ride", "primary_stat": "year", "distance_unit": "mi"})).title, "62.14 mi");
        assert_eq!(menu(&Value::Null, &Value::Null, "", &json!({"primary_sport": "Swim"})).title, "0.0 km");
        assert!(!menu_settings(&json!({"strava_client_secret": "s3cr3t"})).to_string().contains("s3cr3t"));
    }
}
