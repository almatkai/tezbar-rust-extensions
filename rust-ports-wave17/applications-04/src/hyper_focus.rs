//! Hyper Focus, a macOS service that blocks distracting apps and pages on a schedule. It listens on
//! port 9029 of this Mac.
use crate::kit::{self, array, icon, line, text, After, App, Fault, Row, View, Why};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "http://localhost:9029";
const SITE: &str = "https://github.com/iloveitaly/hyper-focus";
/// The choices of the original. Few on purpose: a long pause defeats the point.
const PAUSES: [i64; 4] = [1, 5, 10, 15];
const OVERRIDES: [i64; 6] = [15, 30, 45, 60, 120, 180];

struct Focus;

async fn ask(path: &str, body: Option<Value>) -> Result<Value, Fault> {
    let url = format!("{API}{path}");
    let sent = match body {
        Some(body) => kit::write(Request::post(url, body).allow_http().timeout(5)).await,
        None => Request::get(url).allow_http().timeout(5).send().await,
    };
    let reply = sent.map_err(|error| {
        if error.contains("may still") {
            return Fault::titled("Hyper Focus Did Not Answer", error);
        }
        Fault::titled("Hyper Focus Is Not Running", "Hyper Focus is a separate program for macOS. Install it and start its service, then refresh.").link("Open the Hyper Focus Website", SITE)
    })?;
    let answer = kit::judge(&reply, "Hyper Focus")?;
    if answer["status"] == "error" || answer["error"].is_string() {
        let reason = [text(&answer, "message"), text(&answer, "error")].into_iter().find(|reason| !reason.is_empty()).unwrap_or("no reason given");
        let message = if reason == "blocked" { "The pause limit of the current schedule is used up.".to_owned() } else { format!("It said: {}", ui::clean_line(reason, 200)) };
        return Err(Fault::titled("Hyper Focus Refused", message));
    }
    Ok(answer)
}

fn until(status: &Value) -> Option<DateTime<Utc>> {
    let seconds = status["until"].as_f64().filter(|seconds| *seconds > 0.0 && *seconds < 1e11)?;
    DateTime::from_timestamp(seconds as i64, 0)
}

fn clock(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%I:%M %p").to_string()
}

fn duration(minutes: i64) -> String {
    let (count, unit) = if minutes >= 60 { (minutes / 60, "hour") } else { (minutes, "minute") };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// The first row, and whether there is anything to pause.
fn summary(status: &Value, now: DateTime<Utc>) -> (Value, bool) {
    // The service keeps the end of a pause after it has passed.
    let ahead = |key: &str| until(&status[key]).filter(|time| *time > now);
    let (pause, forced, planned) = (ahead("pause"), ahead("override"), until(&status["schedule"]));
    let name = |key: &str| Some(line(&status[key], "name")).filter(|name| !name.is_empty()).unwrap_or_else(|| "unnamed schedule".into());
    let (glyph, tint, title, subtitle) = if let Some(time) = pause {
        ("pause", "orange", "Focus is paused".to_owned(), format!("paused until {}", clock(time)))
    } else if let Some(time) = forced {
        ("star", "green", format!("Focusing with “{}”", name("override")), format!("override until {}", clock(time)))
    } else if let Some(time) = planned {
        ("calendar", "green", format!("Planned focus with “{}”", name("schedule")), format!("scheduled until {}", clock(time)))
    } else {
        ("circle", "#8E8E93", "No focus schedule is active".to_owned(), String::new())
    };
    let row = json!({"glyph": glyph, "tint": tint, "title": title, "subtitle": subtitle});
    (row, forced.is_some() || planned.is_some())
}

impl App for Focus {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "home"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, _why: Why) -> Result<(), Fault> {
        match text(screen, "kind") {
            "home" => {
                let (row, active) = summary(&ask("/status", None).await?, Utc::now());
                screen["summary"] = row;
                screen["active"] = json!(active);
            }
            "schedules" => {
                let schedules = ask("/schedules", None).await?;
                let usable = array(&schedules).iter().filter(|item| item["schedule_only"] != true && !text(item, "name").is_empty()).take(200);
                screen["schedules"] = usable.map(|item| json!({"name": item["name"], "description": line(item, "description")})).collect();
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let refresh = kit::refresh(view);
        let mut rows = vec![];
        let mut row = |id: &str, title: &str, subtitle: &str, icon: Value, actions: Vec<String>| {
            rows.push(Row { id, title, subtitle, icon, actions, ..Row::default() }.build());
        };
        let title = match text(screen, "kind") {
            "pause" => {
                for minutes in PAUSES {
                    let act = view.action("Pause", "pause", minutes);
                    row(&minutes.to_string(), &duration(minutes), "", icon("pause", "orange"), vec![act]);
                }
                "Pause"
            }
            "minutes" => {
                for minutes in OVERRIDES {
                    let act = view.action("Override", "override", minutes);
                    row(&minutes.to_string(), &duration(minutes), text(screen, "name"), icon("clock", "green"), vec![act]);
                }
                "Set Override"
            }
            "schedules" => {
                for (index, item) in array(&screen["schedules"]).iter().enumerate() {
                    let act = view.action("Set Override", "push", json!({"kind": "minutes", "name": item["name"]}));
                    row(&index.to_string(), text(item, "name"), text(item, "description"), icon("star", "green"), vec![act, refresh.clone()]);
                }
                if rows.is_empty() {
                    rows.push(ui::empty("List.EmptyView", "No Schedules", "The configuration has no schedule that can be used as an override.", std::slice::from_ref(&refresh)));
                }
                "Override"
            }
            _ => {
                let summary = &screen["summary"];
                row("summary", text(summary, "title"), text(summary, "subtitle"), icon(text(summary, "glyph"), text(summary, "tint")), vec![refresh.clone()]);
                if screen["active"] == true {
                    let act = view.action("Show Options", "push", json!({"kind": "pause"}));
                    row("pause", "Pause", "pause the focus session", icon("pause", "orange"), vec![act, refresh.clone()]);
                }
                let act = view.action("Schedule Override", "push", json!({"kind": "schedules"}));
                row("override", "Override", "use another schedule for a while", icon("clock", "green"), vec![act, refresh.clone()]);
                let actions = vec![view.action("Show Configuration in Finder", "reveal", Value::Null), view.action("Reload Configuration", "reload", Value::Null), refresh.clone()];
                row("configure", "Configure", "change the focus schedules", icon("gear", "#8E8E93"), actions);
                "Hyper Focus"
            }
        };
        (title.into(), kit::list(rows, json!({"actionIds": [refresh]})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let minutes = data.as_i64().unwrap_or(0);
        let end = Utc::now().timestamp() + minutes * 60;
        match verb {
            "pause" => {
                ask("/pause", Some(json!({"until": end}))).await?;
                Ok(After::Home("Focus Paused".into(), format!("For {}", duration(minutes))))
            }
            "override" => {
                ask("/override", Some(json!({"name": screen["name"], "until": end}))).await?;
                Ok(After::Home(format!("Using “{}”", line(screen, "name")), format!("For {}", duration(minutes))))
            }
            "reload" => {
                ask("/reload", Some(json!({}))).await?;
                Ok(After::Home("Configuration Reloaded".into(), String::new()))
            }
            "reveal" => {
                let folder = kit::home().map(|home| home.join(".config").join("focus")).filter(|folder| folder.is_dir());
                let folder = folder.ok_or_else(|| Fault::titled("No Configuration Yet", "The folder .config/focus in your home folder does not exist. Hyper Focus reads its schedules from there."))?;
                ui::checked(ctx.host("host.shell.reveal", json!({"path": folder.to_string_lossy()})).await?, "Finder could not show the folder")?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Focus, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_thing_that_applies_is_shown() {
        let now = DateTime::from_timestamp(1_000_000, 0).unwrap();
        let title = |status: Value| {
            let (row, active) = summary(&status, now);
            (row["title"].as_str().unwrap().to_owned(), active)
        };
        let schedule = json!({"name": "Work", "until": 1_000_500});
        assert_eq!(title(json!({"pause": {"until": 1_000_100}, "schedule": schedule})), ("Focus is paused".into(), true));
        assert_eq!(title(json!({"pause": {"until": 999_999}, "override": {"name": "Deep", "until": 1_000_100.5}, "schedule": schedule})), ("Focusing with “Deep”".into(), true));
        assert_eq!(title(json!({"pause": {"until": null}, "schedule": schedule})), ("Planned focus with “Work”".into(), true));
        assert_eq!(title(json!({})), ("No focus schedule is active".into(), false));
        assert_eq!(title(json!({"pause": {"until": 1e300}, "schedule": {"until": "x"}})), ("No focus schedule is active".into(), false));
    }

    #[test]
    fn durations_read_well() {
        assert_eq!([1, 5, 60, 120].map(duration), ["1 minute", "5 minutes", "1 hour", "2 hours"]);
    }
}
