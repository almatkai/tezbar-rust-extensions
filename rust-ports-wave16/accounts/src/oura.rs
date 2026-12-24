//! Scores and measurements of an Oura ring, with the user's own Oura application.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    oauth::{self, Client, Provider},
    secrets,
    tokens::{Account, Session},
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Days, Local, NaiveDate};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.ouraring.com/v2/usercollection";
const TOKEN: &str = "https://api.ouraring.com/oauth/token";
const APPS: &str = "https://cloud.ouraring.com/oauth/applications";
const REDIRECT: &str = "http://localhost/oura";
const PROVIDER: Provider = Provider {
    account: Account { vault: "oura", service: "Oura", renew },
    authorize: "https://cloud.ouraring.com/oauth/authorize",
    token: TOKEN,
    scope: "email personal daily heartrate tag workout session spo2",
    proof: true,
};
const READINESS: [(&str, &str); 8] = [
    ("previous_night", "Previous Night"), ("sleep_balance", "Sleep Balance"), ("previous_day_activity", "Previous Day Activity"),
    ("activity_balance", "Activity Balance"), ("body_temperature", "Body Temperature"), ("resting_heart_rate", "Resting Heart Rate"),
    ("hrv_balance", "HRV Balance"), ("recovery_index", "Recovery Index"),
];
const SLEEP: [(&str, &str); 7] = [
    ("total_sleep", "Total Sleep"), ("efficiency", "Efficiency"), ("timing", "Timing"), ("latency", "Latency"),
    ("restfulness", "Restfulness"), ("deep_sleep", "Deep Sleep"), ("rem_sleep", "REM Sleep"),
];
const ACTIVITY: [(&str, &str); 6] = [
    ("recovery_time", "Recovery Time"), ("stay_active", "Stay Active"), ("meet_daily_targets", "Meet Daily Targets"),
    ("training_frequency", "Training Frequency"), ("training_volume", "Training Volume"), ("move_every_hour", "Move Every Hour"),
];

fn renew(saved: &Value) -> Request {
    oauth::renewal(TOKEN, saved, &[])
}

// ---------------------------------------------------------------- numbers as text

fn whole(value: &Value) -> Option<String> {
    kit::number(value).map(kit::grouped)
}

fn or_none(value: Option<String>) -> String {
    value.unwrap_or_else(|| "N/A".into())
}

fn distance(meters: f64, metric: bool) -> String {
    let feet = meters * 3.28084;
    match (metric, meters.abs()) {
        (true, size) if size >= 1000.0 => format!("{:.1} km", meters / 1000.0),
        (true, _) => format!("{meters:.0} m"),
        (false, size) if size >= 1609.344 / 10.0 => format!("{:.1} mi", meters / 1609.344),
        (false, _) => format!("{feet:.0} ft"),
    }
}

fn weight(kilograms: f64, metric: bool) -> String {
    if metric { format!("{kilograms:.1} kg") } else { format!("{:.1} lb", kilograms * 2.204_62) }
}

fn height(meters: f64, metric: bool) -> String {
    if metric {
        return format!("{meters:.2} m");
    }
    let inches = (meters / 0.0254).round();
    format!("{:.0} ft {:.0} in", (inches / 12.0).floor(), inches.rem_euclid(12.0))
}

fn minutes(seconds: &Value) -> String {
    let Some(seconds) = kit::number(seconds) else { return "N/A".into() };
    let minutes = (seconds.max(0.0) / 60.0).round() as i64;
    if minutes >= 60 { format!("{} h {:02} min", minutes / 60, minutes % 60) } else { format!("{minutes} min") }
}

fn color(score: Option<f64>) -> &'static str {
    match score {
        Some(score) if score >= 85.0 => "green",
        Some(score) if score >= 70.0 => "blue",
        Some(score) if score >= 60.0 => "yellow",
        Some(_) => "red",
        None => "secondary",
    }
}

/// The start of the workout list. `days` comes from the launcher.
fn first_day(days: &str, today: NaiveDate) -> Result<NaiveDate, Fault> {
    let days = match days.trim() {
        "" => Some(0),
        raw => raw.parse::<u64>().ok().filter(|days| *days <= 365),
    };
    days.and_then(|days| today.checked_sub_days(Days::new(days)))
        .ok_or_else(|| Fault::titled("Check the Number of Days", "Enter a whole number from 0 to 365, such as 7."))
}

// ---------------------------------------------------------------- requests

async fn get(session: &mut Session<'_>, path: &str, range: Option<(NaiveDate, NaiveDate)>) -> Result<Value, Fault> {
    let mut url = format!("{API}/{path}");
    if let Some((from, to)) = range {
        url = kit::address(&url, &[("start_date", &from.to_string()), ("end_date", &to.to_string())]);
    }
    session.read(|token| Request::get(url.as_str()).bearer(token)).await
}

/// The day's record, or null when the ring was not synced yet.
fn latest(answer: Value) -> Value {
    answer["data"].as_array().and_then(|days| days.last()).cloned().unwrap_or_default()
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// Readiness, sleep and activity of today.
async fn scores(session: &mut Session<'_>) -> Result<[Value; 3], Fault> {
    let day = today();
    let readiness = latest(get(session, "daily_readiness", Some((day, day))).await?);
    let sleep = latest(get(session, "daily_sleep", Some((day, day))).await?);
    Ok([readiness, sleep, activity(session).await?])
}

async fn activity(session: &mut Session<'_>) -> Result<Value, Fault> {
    let day = today();
    // Oura leaves the end day of this one out.
    let answer = get(session, "daily_activity", Some((day, day.succ_opt().unwrap_or(day)))).await?;
    let records = answer["data"].as_array().cloned().unwrap_or_default();
    let wanted = json!(day.to_string());
    Ok(records.iter().find(|record| record["day"] == wanted).or(records.first()).cloned().unwrap_or_default())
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

// ---------------------------------------------------------------- the menu

pub struct Scores;

/// What the menu may know: nothing secret, because it is kept in a readable file.
fn menu_settings(preferences: &Value) -> Value {
    json!({"unit_measurement": text(preferences, "unit_measurement"), "showScoresInTitle": preferences["showScoresInTitle"] != false})
}

fn menu(records: &[Value; 3], preferences: &Value) -> Menu {
    let [readiness, sleep, activity] = records;
    let metric = preferences["unit_measurement"] == "metric";
    let numbers: Vec<String> = [readiness, sleep, activity].iter().filter_map(|record| whole(&record["score"])).collect();
    let mut menu = Menu::named("Oura: readiness, sleep and activity");
    if !numbers.is_empty() {
        let line = numbers.join(" · ");
        menu.tooltip = format!("Oura: {line}");
        if preferences["showScoresInTitle"] != false {
            menu.title = line;
        }
    }
    menu.label("Scores");
    menu.command(&format!("Readiness: {}", or_none(whole(&readiness["score"]))), "readiness");
    menu.command(&format!("Sleep: {}", or_none(whole(&sleep["score"]))), "sleep");
    menu.command(&format!("Activity: {}", or_none(whole(&activity["score"]))), "activity");
    menu.label("Today");
    menu.command(&format!("Steps: {}", or_none(whole(&activity["steps"]))), "activity");
    let walked = kit::number(&activity["equivalent_walking_distance"]).map(|meters| distance(meters, metric));
    menu.command(&format!("Distance: {}", or_none(walked)), "activity");
    menu
}

impl Source for Scores {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "Oura Menu Bar";
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else {
            let mut menu = Menu::named("Oura: not connected");
            menu.label("Oura is not connected");
            menu.command("Connect Oura", "index");
            return Ok(Some(menu));
        };
        Ok(Some(menu(&scores(&mut session).await?, preferences)))
    }

    async fn clicked(_: &ExtensionContext, _: &Value, _: &Value) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------- screens

struct Oura<'a> {
    command: &'a str,
    client: &'a str,
    secret: &'a str,
    metric: bool,
}

impl App for Oura<'_> {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": self.command, "days": payload["argumentValues"]["days"]})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "code" {
            return Ok(());
        }
        if self.client.is_empty() || self.secret.is_empty() {
            let message = "Oura gives access only to registered applications, and registering one is free. Create an application in the Oura cloud, then enter its client ID and secret in the extension settings.";
            return Err(Fault::setup("Add Your Oura Application", message, Some(("Open Oura Applications", APPS))));
        }
        follow(ctx, self.client, self.secret).await?;
        let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else {
            screen["signedOut"] = json!(true);
            screen["redirect"] = secrets::load(ctx, PROVIDER.account.vault).await?["redirect"].take();
            return Ok(());
        };
        screen["signedOut"] = json!(false);
        let day = today();
        let weeks = day.checked_sub_days(Days::new(14)).unwrap_or(day);
        screen["data"] = match self.command {
            "readiness" => latest(get(&mut session, "daily_readiness", Some((day, day))).await?),
            "sleep" => latest(get(&mut session, "daily_sleep", Some((day, day))).await?),
            "activity" => activity(&mut session).await?,
            "resilience" => get(&mut session, "daily_resilience", Some((weeks, day))).await?["data"].clone(),
            "stress" => get(&mut session, "daily_stress", Some((weeks, day))).await?["data"].clone(),
            "workouts" => {
                let from = first_day(&kit::show(&screen["days"]), day)?;
                get(&mut session, "workout", Some((from, day.succ_opt().unwrap_or(day)))).await?["data"].clone()
            }
            _ => get(&mut session, "personal_info", None).await?,
        };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "code" {
            return oauth::code_form(PROVIDER.account.service, screen, view);
        }
        if screen["signedOut"] == true {
            return sign_in_form(screen, view);
        }
        let data = &screen["data"];
        let actions = Actions { metric: self.metric, ids: vec![kit::refresh(view), view.action("Open Settings", "settings", Value::Null), kit::danger(view, "Sign Out", "sign-out", Value::Null)] };
        let (title, rows) = match self.command {
            "readiness" => ("Readiness", actions.contributors("Readiness Score", data, &READINESS)),
            "sleep" => ("Sleep", actions.contributors("Sleep Score", data, &SLEEP)),
            "activity" => ("Activity", self.activity(data, &actions)),
            "resilience" => ("Resilience", actions.resilience(data)),
            "stress" => ("Stress", actions.stress(data)),
            "workouts" => ("Workouts", self.workouts(data, &actions)),
            _ => ("Personal Info", self.person(data, &actions)),
        };
        let rows = if rows.is_empty() {
            let hint = if self.command == "workouts" { "Oura has no workouts for these days. Run the command with a number of days to look further back." } else { "Open the Oura app to sync your ring, then refresh." };
            vec![ui::empty("List.EmptyView", &format!("No {title} Data"), hint, &actions.ids)]
        } else {
            rows
        };
        Page::new(title, kit::list(rows, json!({})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => {
                let redirect = text(&payload["formValues"], "redirect").trim().to_owned();
                if !oauth::redirect_fits(&redirect, &["https", "http"]) {
                    return Err(kit::invalid(screen, payload, &[("redirect", "Enter the full address, starting with http:// or https://".into())]));
                }
                if !oauth::printable(self.client) || !oauth::printable(self.secret) {
                    return Err(Fault::titled("Check the Settings", "The client ID or secret contains spaces or other characters that do not belong there."));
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
                if !kit::confirm(ctx, "Sign out of Oura?", "The saved sign-in is deleted from this computer.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                secrets::remove(ctx, PROVIDER.account.vault).await?;
                *screen = json!({"kind": self.command, "days": screen["days"].take()});
                tray::wake();
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn sign_in_form(screen: &Value, view: &mut View) -> Page {
    let actions = vec![view.submit("Open Oura Sign-In", "sign-in", Value::Null), view.action("Open Oura Applications", "open", APPS), view.action("Open Settings", "settings", Value::Null)];
    let redirect = [text(screen, "redirect"), REDIRECT].into_iter().find(|address| !address.is_empty()).unwrap_or_default();
    let fields = vec![
        kit::describe("Connect Oura", "Add the redirect address below to your application in the Oura cloud, then sign in. An address you added before works too."),
        kit::field("TextField", "redirect", "Redirect Address", screen, json!(redirect), json!({"required": true, "info": "Exactly as in your Oura application. The page does not have to exist."})),
    ];
    Page::new("Connect Oura", kit::form(fields, actions))
}

/// The actions every row has, and the rows made with them.
struct Actions {
    metric: bool,
    ids: Vec<String>,
}

impl Actions {
    fn row(&self, title: &str, subtitle: &str, icon: Value, accessories: Vec<Value>) -> Value {
        Row { id: title, title, subtitle, icon, accessories, actions: self.ids.clone(), ..Row::default() }.build()
    }

    /// A score and what it is made of.
    fn contributors(&self, title: &str, record: &Value, parts: &[(&str, &str)]) -> Vec<Value> {
        if !record.is_object() {
            return vec![];
        }
        let score = kit::number(&record["score"]);
        let mut rows = vec![self.row(title, &or_none(whole(&record["score"])), kit::icon("star", color(score)), vec![])];
        if let Some(change) = kit::number(&record["temperature_deviation"]) {
            rows.push(self.row("Temperature Deviation", &if self.metric { format!("{change:+.1} °C") } else { format!("{:+.1} °F", change * 1.8) }, kit::icon("temperature", "orange"), vec![]));
        }
        rows.push(ui::section("Contributors, out of 100", self.parts(record, parts)));
        rows
    }

    fn parts(&self, record: &Value, parts: &[(&str, &str)]) -> Vec<Value> {
        let contributors = &record["contributors"];
        parts.iter().map(|(name, title)| self.row(title, &or_none(whole(&contributors[name])), kit::icon("circle", color(kit::number(&contributors[name]))), vec![])).collect()
    }

    fn resilience(&self, days: &Value) -> Vec<Value> {
        let part = |day: &Value, title: &str, name: &str, color: &str| {
            let value = kit::number(&day["contributors"][name]).map_or("N/A".into(), |value| format!("{value:.0}"));
            kit::tag(format!("{title} {value}"), color)
        };
        kit::array(days)
            .iter()
            .rev()
            .map(|day| {
                let tags = vec![part(day, "Sleep", "sleep_recovery", "blue"), part(day, "Daytime", "daytime_recovery", "green"), part(day, "Stress", "stress", "yellow")];
                self.row(&date(text(day, "day")), &kit::title_case(text(day, "level")), kit::icon("shield", "green"), tags)
            })
            .collect()
    }

    fn stress(&self, days: &Value) -> Vec<Value> {
        kit::array(days)
            .iter()
            .rev()
            .map(|day| {
                let tags = vec![kit::tag(format!("Stress {}", minutes(&day["stress_high"])), "red"), kit::tag(format!("Recovery {}", minutes(&day["recovery_high"])), "green")];
                self.row(&date(text(day, "day")), &kit::title_case(text(day, "day_summary")), kit::icon("heartbeat", "red"), tags)
            })
            .collect()
    }
}

fn date(raw: &str) -> String {
    raw.parse::<NaiveDate>().map_or_else(|_| ui::clean_line(raw, 40), |day| day.format("%-d %b %Y, %a").to_string())
}

fn length(workout: &Value) -> i64 {
    let at = |name: &str| DateTime::parse_from_rfc3339(text(workout, name)).ok();
    at("start_datetime").zip(at("end_datetime")).map_or(0, |(start, end)| (end - start).num_minutes().max(0))
}

impl Oura<'_> {
    fn person(&self, person: &Value, actions: &Actions) -> Vec<Value> {
        let number = |name: &str| kit::number(&person[name]);
        let facts = [
            ("Age", whole(&person["age"]), "person"),
            ("Weight", number("weight").map(|value| weight(value, self.metric)), "gauge"),
            ("Height", number("height").map(|value| height(value, self.metric)), "ruler"),
            ("Biological Sex", Some(kit::title_case(text(person, "biological_sex"))).filter(|sex| !sex.is_empty()), "person"),
            ("Email", Some(text(person, "email").to_owned()).filter(|email| !email.is_empty()), "envelope"),
        ];
        facts.into_iter().map(|(title, value, icon)| actions.row(title, &or_none(value), kit::icon(icon, "blue"), vec![])).collect()
    }

    fn activity(&self, record: &Value, actions: &Actions) -> Vec<Value> {
        if !record.is_object() {
            return vec![];
        }
        let times = |parts: [(&str, &str, &str); 3]| parts.map(|(title, name, color)| kit::tag(format!("{title} {}", minutes(&record[name])), color)).to_vec();
        let count = |title: &str, name: &str| kit::tag(format!("{title} {}", or_none(whole(&record[name]))), "green");
        let far = |name: &str| or_none(kit::number(&record[name]).map(|meters| distance(meters, self.metric)));
        let goal = kit::number(&record["meters_to_target"]).map(|left| if left <= 0.0 { format!("Reached, {} more", distance(-left, self.metric)) } else { format!("{} to go", distance(left, self.metric)) });
        let score = kit::number(&record["score"]);
        vec![
            actions.row("Activity Score", &or_none(whole(&record["score"])), kit::icon("star", color(score)), vec![count("Steps", "steps"), count("Active Cal", "active_calories"), count("Total Cal", "total_calories")]),
            actions.row("Movement", "", kit::icon("heartbeat", "red"), times([("High", "high_activity_time", "green"), ("Medium", "medium_activity_time", "yellow"), ("Low", "low_activity_time", "purple")])),
            actions.row("Rest", "", kit::icon("moon", "blue"), times([("Resting", "resting_time", "secondary"), ("Sitting", "sedentary_time", "secondary"), ("Not Worn", "non_wear_time", "secondary")])),
            actions.row("Walking Distance", &far("equivalent_walking_distance"), kit::icon("footprints", "green"), vec![]),
            actions.row("Distance Goal", &or_none(goal), kit::icon("flag", "orange"), vec![]),
            ui::section("Contributors, out of 100", actions.parts(record, &ACTIVITY)),
        ]
    }

    fn workouts(&self, list: &Value, actions: &Actions) -> Vec<Value> {
        let list = kit::array(list);
        if list.is_empty() {
            return vec![];
        }
        let sum = |name: &str| list.iter().filter_map(|workout| kit::number(&workout[name])).sum::<f64>();
        let time: i64 = list.iter().map(length).sum();
        let total = vec![kit::tag(distance(sum("distance"), self.metric), "green"), kit::tag(format!("{} Cal", kit::grouped(sum("calories"))), "green")];
        let mut rows = vec![actions.row("Total", &format!("{time} min in {} workouts", list.len()), kit::icon("bar-chart", "blue"), total)];
        for (index, workout) in list.iter().rev().take(kit::ROWS).enumerate() {
            let intensity = text(workout, "intensity");
            let tint = match intensity {
                "easy" => "green",
                "moderate" => "yellow",
                "hard" => "red",
                _ => "blue",
            };
            let mut tags = vec![kit::tag(kit::title_case(intensity), tint)];
            tags.extend(kit::number(&workout["distance"]).filter(|meters| *meters > 0.0).map(|meters| kit::tag(distance(meters, self.metric), "green")));
            tags.extend(whole(&workout["calories"]).map(|calories| kit::tag(format!("{calories} Cal"), "green")));
            tags.push(kit::tag(ui::clean_line(text(workout, "label"), 60), "secondary"));
            let title = format!("{} – {}", kit::title_case(text(workout, "activity")), date(text(workout, "day")));
            let mut row = actions.row(&title, &format!("{} min", length(workout)), kit::icon("heart", tint), tags);
            row["props"]["id"] = json!(format!("w{index}"));
            rows.push(row);
        }
        rows
    }
}

async fn summary(ctx: &ExtensionContext, metric: bool) -> Result<String, Fault> {
    let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else {
        return Err(Fault::titled("Oura Is Not Connected", "Open Get Oura Personal Info once to sign in."));
    };
    let [readiness, sleep, activity] = scores(&mut session).await?;
    let score = |record: &Value| or_none(whole(&record["score"]));
    let walked = kit::number(&activity["equivalent_walking_distance"]).map(|meters| distance(meters, metric));
    Ok(format!("Readiness {} · Sleep {} · Activity {} · Steps {} · {}", score(&readiness), score(&sleep), score(&activity), or_none(whole(&activity["steps"])), or_none(walked)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let (client, secret) = (text(preferences, "client_id").trim(), text(preferences, "client_secret").trim());
    let metric = preferences["unit_measurement"] == "metric";
    if !matches!(command, "summary" | "menu-bar") {
        return kit::serve(&Oura { command, client, secret, metric }, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    follow(ctx, client, secret).await?;
    if command == "menu-bar" {
        return tray::enable::<Scores>(ctx, &menu_settings(preferences)).await;
    }
    Ok(sdk::no_view(&summary(ctx, metric).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_follow_the_setting() {
        assert_eq!((distance(5432.0, true), distance(999.0, true), distance(5432.0, false), distance(10.0, false)), ("5.4 km".into(), "999 m".into(), "3.4 mi".into(), "33 ft".into()));
        assert_eq!((weight(70.0, true), weight(70.0, false)), ("70.0 kg".into(), "154.3 lb".into()));
        assert_eq!((height(1.8, true), height(1.8, false), height(1.8288, false)), ("1.80 m".into(), "5 ft 11 in".into(), "6 ft 0 in".into()));
        assert_eq!((minutes(&json!(3900)), minutes(&json!(90)), minutes(&Value::Null)), ("1 h 05 min".into(), "2 min".into(), "N/A".into()));
    }

    #[test]
    fn days_are_checked() {
        let today: NaiveDate = "2026-03-01".parse().unwrap();
        assert_eq!(first_day("", today).unwrap(), today);
        assert_eq!(first_day(" 1 ", today).unwrap().to_string(), "2026-02-28");
        for bad in ["-1", "366", "week", "семь", "99999999999999999999999"] {
            assert!(first_day(bad, today).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_menu_shows_what_is_known() {
        let records = [json!({"score": 81}), Value::Null, json!({"score": 70, "steps": 12345, "equivalent_walking_distance": 9000})];
        let shown = menu(&records, &json!({"unit_measurement": "metric"}));
        assert_eq!((shown.title.as_str(), shown.tooltip.as_str()), ("81 · 70", "Oura: 81 · 70"));
        assert_eq!(menu(&records, &json!({"showScoresInTitle": false})).title, "");
        assert_eq!(menu(&[Value::Null, Value::Null, Value::Null], &json!({})).title, "");
        let kept = menu_settings(&json!({"client_id": "i", "client_secret": "s", "unit_measurement": "metric"}));
        assert_eq!(kept, json!({"unit_measurement": "metric", "showScoresInTitle": true}));
    }

    #[test]
    fn a_workout_has_a_length() {
        let workout = |end: &str| json!({"start_datetime": "2026-03-01T10:00:00+01:00", "end_datetime": end});
        assert_eq!((length(&workout("2026-03-01T10:45:00+01:00")), length(&workout("2026-03-01T09:00:00+01:00")), length(&workout("скоро"))), (45, 0, 0));
        assert_eq!((date("2026-03-01"), date("скоро")), ("1 Mar 2026, Sun".into(), "скоро".into()));
        assert_eq!(latest(json!({"data": [1, 2]})), 2);
        assert_eq!(latest(json!({})), Value::Null);
    }
}
