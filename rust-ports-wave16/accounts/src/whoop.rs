//! Recovery, sleep, strain and workouts from WHOOP, with the user's own WHOOP application.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    oauth::{self, Client, Provider},
    secrets,
    tokens::{Account, Session},
};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.prod.whoop.com/developer/v2";
const TOKEN: &str = "https://api.prod.whoop.com/oauth/oauth2/token";
const APPS: &str = "https://developer-dashboard.whoop.com";
const REDIRECT: &str = "https://localhost/whoop";
const PROVIDER: Provider = Provider {
    account: Account { vault: "whoop", service: "WHOOP", renew },
    authorize: "https://api.prod.whoop.com/oauth/oauth2/auth",
    token: TOKEN,
    scope: "read:recovery read:cycles read:workout read:sleep read:profile read:body_measurement offline",
    proof: false,
};
const SEPARATOR: &str = "  ·  ";
const HOUR: f64 = 3_600_000.0;

fn renew(saved: &Value) -> Request {
    oauth::renewal(TOKEN, saved, &[("scope", "offline")])
}

async fn records(session: &mut Session<'_>, path: &str, limit: usize) -> Result<Vec<Value>, Fault> {
    let url = format!("{API}/{path}?limit={limit}");
    let answer = session.read(|token| Request::get(url.as_str()).bearer(token)).await?;
    Ok(answer["records"].as_array().cloned().unwrap_or_default())
}

// ---------------------------------------------------------------- numbers as text

fn score(record: &Value, name: &str) -> Option<f64> {
    kit::number(&record["score"][name])
}

fn rounded(value: Option<f64>, unit: &str) -> String {
    value.map(|value| format!("{value:.0}{unit}")).unwrap_or_default()
}

fn calories(record: &Value) -> Option<f64> {
    score(record, "kilojoule").map(|energy| energy * 0.239_006)
}

fn duration(milliseconds: f64) -> String {
    let minutes = (milliseconds.max(0.0) / 60_000.0).round() as i64;
    if minutes >= 60 { format!("{} h {:02} min", minutes / 60, minutes % 60) } else { format!("{minutes} min") }
}

/// A part of a whole in percent and as time. A whole of zero has no parts.
fn share(part: f64, whole: f64) -> String {
    if whole > 0.0 { format!("{:.0}%{SEPARATOR}{}", part / whole * 100.0, duration(part)) } else { String::new() }
}

fn span(record: &Value) -> String {
    let start = kit::moment(text(record, "start"), "%H:%M");
    if start.is_empty() {
        return start;
    }
    let end = kit::moment(text(record, "end"), "%H:%M");
    format!("{start} – {}", if end.is_empty() { "now" } else { &end })
}

fn day(record: &Value) -> String {
    kit::moment(text(record, "start"), "%-d %b, %a")
}

fn color(recovery: f64) -> &'static str {
    match recovery {
        value if value >= 67.0 => "green",
        value if value >= 34.0 => "yellow",
        _ => "red",
    }
}

fn circle(recovery: f64) -> &'static str {
    match color(recovery) {
        "green" => "🟢",
        "yellow" => "🟡",
        _ => "🔴",
    }
}

fn distance(meters: Option<f64>, imperial: bool) -> String {
    let Some(meters) = meters.filter(|meters| *meters > 0.0) else { return String::new() };
    if imperial { format!("{:.2} mi", meters / 1609.344) } else { format!("{:.2} km", meters / 1000.0) }
}

fn height(meters: Option<f64>, imperial: bool) -> String {
    let Some(meters) = meters else { return String::new() };
    if imperial { format!("{:.0} ft", meters * 3.28084) } else { format!("{meters:.0} m") }
}

/// WHOOP needs some time after waking up or training before it has a score.
fn waiting(record: &Value) -> &'static str {
    match text(record, "score_state") {
        "PENDING_SCORE" => "WHOOP is still working on this score",
        "UNSCORABLE" => "WHOOP has too little data for a score",
        _ => "",
    }
}

fn summary(cycle: &Value, recovery: &Value, sleep: &Value, preferences: &Value) -> String {
    let recovered = score(recovery, "recovery_score");
    let parts = [
        ("recovery", recovered.map(|value| format!("{} {value:.0}% Recovery", circle(value)))),
        ("strain", score(cycle, "strain").map(|value| format!("{value:.1} Strain"))),
        ("sleepPerformance", score(sleep, "sleep_performance_percentage").map(|value| format!("{value:.0}% Sleep"))),
        ("calories", calories(cycle).map(|value| format!("{} Cal", kit::grouped(value)))),
        ("rhr", score(recovery, "resting_heart_rate").map(|value| format!("{value:.0} RHR"))),
        ("hrv", score(recovery, "hrv_rmssd_milli").map(|value| format!("{value:.0} HRV"))),
    ];
    let hidden = |name: &str| preferences[name] == "hide" || (name == "hrv" && preferences[name].is_null());
    let shown: Vec<String> = parts.into_iter().filter(|(name, _)| !hidden(name)).filter_map(|(_, part)| part).collect();
    shown.join(SEPARATOR)
}

// ---------------------------------------------------------------- rows

fn biometrics(cycle: &Value, recoveries: &[Value], sleeps: &[Value], actions: &[String]) -> Value {
    let none = Value::Null;
    let recovery = recoveries.iter().find(|recovery| !cycle["id"].is_null() && recovery["cycle_id"] == cycle["id"]).unwrap_or(&none);
    let wanted = kit::id(&recovery["sleep_id"]);
    let sleep = sleeps.iter().find(|sleep| !wanted.is_empty() && kit::id(&sleep["id"]) == wanted).unwrap_or(&none);
    let recovered = score(recovery, "recovery_score");
    let strain = score(cycle, "strain").map(|value| format!("{value:.1}")).unwrap_or_default();
    let stage = |name: &str| kit::number(&sleep["score"]["stage_summary"][name]).unwrap_or_default();
    let need = |name: &str| kit::number(&sleep["score"]["sleep_needed"][name]).unwrap_or_default();
    let (bed, awake) = (stage("total_in_bed_time_milli"), stage("total_awake_time_milli"));
    let (deep, rem) = (stage("total_slow_wave_sleep_time_milli"), stage("total_rem_sleep_time_milli"));
    let needed = ["baseline_milli", "need_from_sleep_debt_milli", "need_from_recent_strain_milli", "need_from_recent_nap_milli"].map(need).iter().sum::<f64>();
    let time = |value: f64| if value > 0.0 { duration(value) } else { String::new() };
    let facts = [
        ("Cycle", span(cycle)),
        ("Recovery", rounded(recovered, "%")),
        ("Strain", strain.clone()),
        ("Calories", calories(cycle).map(|value| format!("{} Cal", kit::grouped(value))).unwrap_or_default()),
        ("Resting Heart Rate", rounded(score(recovery, "resting_heart_rate"), " bpm")),
        ("Heart Rate Variability", rounded(score(recovery, "hrv_rmssd_milli"), " ms")),
        ("Blood Oxygen", rounded(score(recovery, "spo2_percentage"), "%")),
        (if sleep["nap"] == true { "Nap" } else { "Sleep" }, span(sleep)),
        ("Sleep Performance", rounded(score(sleep, "sleep_performance_percentage"), "%")),
        ("Asleep", time(bed - awake)),
        ("Sleep Needed", time(needed)),
        ("Awake", share(awake, bed)),
        ("Light", share(stage("total_light_sleep_time_milli"), bed)),
        ("Deep", share(deep, bed)),
        ("REM", share(rem, bed)),
        ("Restorative Sleep", share(deep + rem, bed)),
        ("Time in Bed", time(bed)),
        ("Wake Events", if bed > 0.0 { format!("{:.1} per hour", stage("disturbance_count") / (bed / HOUR)) } else { String::new() }),
        ("Respiratory Rate", score(sleep, "respiratory_rate").map(|value| format!("{value:.1} per minute")).unwrap_or_default()),
        ("Note", [waiting(recovery), waiting(cycle)].into_iter().find(|note| !note.is_empty()).unwrap_or_default().to_owned()),
    ];
    let title = day(cycle);
    let mut accessories = vec![];
    if let Some(value) = recovered {
        accessories.push(kit::tag(format!("{value:.0}%"), color(value)));
    }
    accessories.push(kit::tag(strain, "blue"));
    let id = kit::id(&cycle["id"]);
    let mut item = Row { id: &id, title: if title.is_empty() { "Unknown Day" } else { &title }, icon: kit::icon("heart", recovered.map_or("secondary", color)), accessories, actions: actions.to_vec(), ..Row::default() }.build();
    kit::aside(&mut item, "", &facts);
    item
}

fn workout(record: &Value, imperial: bool, actions: &[String]) -> Value {
    let at = |name: &str| DateTime::parse_from_rfc3339(text(record, name)).map(|time| time.timestamp_millis() as f64).ok();
    let whole = at("start").zip(at("end")).map_or(0.0, |(start, end)| end - start);
    let zone = |name: &str| share(kit::number(&record["score"]["zone_durations"][name]).unwrap_or_default(), whole);
    let strain = score(record, "strain").map(|value| format!("{value:.1}")).unwrap_or_default();
    let sport = kit::title_case(text(record, "sport_name"));
    let sport = if sport.is_empty() { "Workout".to_owned() } else { sport };
    let facts = [
        ("Time", span(record)),
        ("Strain", strain.clone()),
        ("Average Heart Rate", rounded(score(record, "average_heart_rate"), " bpm")),
        ("Highest Heart Rate", rounded(score(record, "max_heart_rate"), " bpm")),
        ("Calories", calories(record).map(|value| format!("{} Cal", kit::grouped(value))).unwrap_or_default()),
        ("Duration", if whole > 0.0 { duration(whole) } else { String::new() }),
        ("Zone 5 (90–100%)", zone("zone_five_milli")),
        ("Zone 4 (80–90%)", zone("zone_four_milli")),
        ("Zone 3 (70–80%)", zone("zone_three_milli")),
        ("Zone 2 (60–70%)", zone("zone_two_milli")),
        ("Zone 1 (50–60%)", zone("zone_one_milli")),
        ("Zone 0 (0–50%)", zone("zone_zero_milli")),
        ("Distance", distance(score(record, "distance_meter"), imperial)),
        ("Climbed", height(score(record, "altitude_gain_meter"), imperial)),
        ("Height Difference", height(score(record, "altitude_change_meter"), imperial)),
        ("Note", waiting(record).to_owned()),
    ];
    let id = kit::id(&record["id"]);
    let title = [day(record), sport].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(SEPARATOR);
    let mut item = Row { id: &id, title: &title, icon: kit::icon("heartbeat", "red"), accessories: vec![kit::tag(strain, "blue")], actions: actions.to_vec(), ..Row::default() }.build();
    kit::aside(&mut item, "", &facts);
    item
}

// ---------------------------------------------------------------- screens

struct Whoop<'a> {
    command: &'a str,
    imperial: bool,
}

fn sign_in_form(screen: &Value, view: &mut View) -> Page {
    let help = "WHOOP gives access only to registered applications, and registering one is free. Create an application in the WHOOP developer dashboard, choose all read scopes, add the redirect address below, and enter its details here.";
    let actions = vec![view.submit("Open WHOOP Sign-In", "sign-in", Value::Null), view.action("Open Developer Dashboard", "open", APPS)];
    let app = &screen["app"];
    let redirect = [text(app, "redirect"), REDIRECT].into_iter().find(|address| !address.is_empty()).unwrap_or_default();
    let fields = vec![
        kit::describe("Connect WHOOP", help),
        kit::field("TextField", "client", "Client ID", screen, json!(text(app, "client")), json!({"required": true})),
        kit::field("PasswordField", "clientSecret", "Client Secret", screen, json!(""), json!({"required": true})),
        kit::field("TextField", "redirect", "Redirect Address", screen, json!(redirect), json!({"required": true, "info": "Exactly as in your WHOOP application. The page does not have to exist."})),
    ];
    Page::new("Connect WHOOP", kit::form(fields, actions))
}

impl App for Whoop<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "code" {
            return Ok(());
        }
        let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else {
            let saved = secrets::load(ctx, PROVIDER.account.vault).await?;
            screen["signedOut"] = json!(true);
            screen["app"] = json!({"client": text(&saved, "client"), "redirect": text(&saved, "redirect")});
            return Ok(());
        };
        screen["signedOut"] = json!(false);
        if self.command == "workouts" {
            screen["workouts"] = json!(records(&mut session, "activity/workout", 25).await?);
            return Ok(());
        }
        screen["cycles"] = json!(records(&mut session, "cycle", 25).await?);
        screen["recoveries"] = json!(records(&mut session, "recovery", 25).await?);
        screen["sleeps"] = json!(records(&mut session, "activity/sleep", 25).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "code" {
            return oauth::code_form(PROVIDER.account.service, screen, view);
        }
        if screen["signedOut"] == true {
            return sign_in_form(screen, view);
        }
        let actions = [kit::refresh(view), kit::danger(view, "Sign Out", "sign-out", Value::Null)];
        let (title, rows): (&str, Vec<Value>) = if self.command == "workouts" {
            ("Workouts", kit::array(&screen["workouts"]).iter().map(|record| workout(record, self.imperial, &actions)).collect())
        } else {
            let (recoveries, sleeps) = (kit::array(&screen["recoveries"]), kit::array(&screen["sleeps"]));
            ("Biometrics", kit::array(&screen["cycles"]).iter().map(|cycle| biometrics(cycle, recoveries, sleeps, &actions)).collect())
        };
        if rows.is_empty() {
            let empty = ui::empty("List.EmptyView", &format!("No {title}"), "WHOOP has no data yet. Open the WHOOP app to sync your strap, then refresh.", &actions);
            return Page::new(title, kit::list(vec![empty], json!({})));
        }
        Page::new(title, kit::list(rows, json!({"isShowingDetail": true})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => {
                let typed = |name: &str| text(&payload["formValues"], name).trim().to_owned();
                let client = Client { id: typed("client"), secret: typed("clientSecret"), redirect: typed("redirect") };
                let mut errors = vec![];
                for (name, value) in [("client", &client.id), ("clientSecret", &client.secret)] {
                    if !oauth::printable(value) {
                        errors.push((name, "Paste it from your WHOOP application".to_owned()));
                    }
                }
                if !oauth::redirect_fits(&client.redirect, &["https", "whoop"]) {
                    errors.push(("redirect", "Enter the full address, starting with https:// or whoop://".to_owned()));
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                oauth::begin(ctx, &PROVIDER, client).await
            }
            "connect" => oauth::finish(ctx, &PROVIDER, payload, screen).await,
            "sign-out" => {
                if !kit::confirm(ctx, "Sign out of WHOOP?", "The saved sign-in and the details of your application are deleted from this computer.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                secrets::remove(ctx, PROVIDER.account.vault).await?;
                // Nothing that was typed or loaded stays on the screen.
                *screen = self.home(payload);
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

async fn overview(ctx: &ExtensionContext, preferences: &Value) -> Result<String, Fault> {
    let Some(mut session) = Session::open(ctx, PROVIDER.account).await? else {
        return Err(Fault::titled("WHOOP Is Not Connected", "Open Biometrics once to sign in."));
    };
    let mut latest = vec![];
    for path in ["cycle", "recovery", "activity/sleep"] {
        latest.push(records(&mut session, path, 1).await?.into_iter().next().unwrap_or_default());
    }
    let line = summary(&latest[0], &latest[1], &latest[2], preferences);
    Ok(if line.is_empty() { "WHOOP has no scores to show yet".into() } else { line })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command != "overview" {
        let app = Whoop { command, imperial: preferences["units"] == "imperial" };
        return kit::serve(&app, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Ok(sdk::no_view(&overview(ctx, preferences).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_shares() {
        assert_eq!((duration(0.0), duration(59.0 * 60_000.0), duration(3.0 * HOUR + 300_000.0), duration(-5.0)), ("0 min".into(), "59 min".into(), "3 h 05 min".into(), "0 min".into()));
        assert_eq!((share(HOUR, 4.0 * HOUR), share(1.0, 0.0)), ("25%  ·  1 h 00 min".into(), String::new()));
    }

    #[test]
    fn distances_follow_the_units() {
        assert_eq!((distance(Some(5000.0), false), distance(Some(1609.344), true), distance(Some(0.0), true)), ("5.00 km".into(), "1.00 mi".into(), String::new()));
        assert_eq!((height(Some(100.0), true), height(Some(-3.2), false), height(None, false)), ("328 ft".into(), "-3 m".into(), String::new()));
    }

    #[test]
    fn the_overview_leaves_out_what_is_hidden_or_missing() {
        let cycle = json!({"score": {"strain": 12.345, "kilojoule": 8288.3}});
        let recovery = json!({"score": {"recovery_score": 44, "resting_heart_rate": 51, "hrv_rmssd_milli": 62.4}});
        let sleep = json!({"score": {"sleep_performance_percentage": 88}});
        assert_eq!(summary(&cycle, &recovery, &sleep, &json!({})), "🟡 44% Recovery  ·  12.3 Strain  ·  88% Sleep  ·  1,981 Cal  ·  51 RHR");
        assert_eq!(summary(&cycle, &recovery, &Value::Null, &json!({"recovery": "hide", "calories": "hide", "hrv": "show"})), "12.3 Strain  ·  51 RHR  ·  62 HRV");
        assert_eq!(summary(&Value::Null, &Value::Null, &Value::Null, &json!({})), "");
        assert_eq!((color(67.0), color(34.0), color(33.0)), ("green", "yellow", "red"));
    }

    #[test]
    fn unscored_records_are_shown_without_numbers() {
        let item = biometrics(&json!({"id": 1, "score_state": "PENDING_SCORE"}), &[json!({"cycle_id": 2})], &[json!({})], &[]);
        assert_eq!(item["props"]["title"], "Unknown Day");
        let shown = item["children"][0].to_string();
        assert!(shown.contains("still working") && !shown.contains("NaN") && !shown.contains('%'), "{shown}");
        assert_eq!(workout(&json!({"sport_name": "бег"}), false, &[])["props"]["title"], "Бег");
    }
}
