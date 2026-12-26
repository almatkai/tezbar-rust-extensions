//! Beeminder goals and their datapoints. A datapoint can decide about money, so it is shown before
//! it is sent, is sent once, and carries an id by which Beeminder recognises it.
//!
//! Beeminder takes the personal token only as a parameter: in the address for reading, in the body
//! for sending. The address is never shown; the kit leaves addresses out of every message.
use crate::{kit::{self, array, text, After, App, Fault, Page, Row, View}, net::{self, address, part, Service}};
use serde_json::{json, Value};
use std::{sync::atomic::{AtomicBool, Ordering}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const PINS: &str = "pins";
const LOOK: &str = "You can send this form again: Beeminder recognises the datapoint and does not count it twice.";

/// Set when the goals have to be fetched once more, because Beeminder needs a moment after a datapoint.
static AGAIN: AtomicBool = AtomicBool::new(false);

struct Beeminder;

fn reason(answer: &Value) -> Option<String> {
    let errors = &answer["errors"];
    let said = errors["message"].as_str().or(errors[0].as_str()).or(errors.as_str()).or(answer["error"].as_str())?;
    Some(said.to_owned())
}

struct Access {
    base: String,
    user: String,
    service: Service,
}

impl Access {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let token = kit::token(payload, "beeminderApiToken", "Personal Auth Token", "Copy your personal auth token from the account settings of Beeminder into the extension settings.")?;
        let user = kit::pref(payload, "beeminderUsername");
        if user.is_empty() {
            return Err(Fault::setup("Beeminder Username Needed", "Enter your Beeminder username in the extension settings."));
        }
        let base = format!("https://www.beeminder.com/api/v1/users/{}/goals", part(&user));
        Ok(Self { base, user, service: Service { name: "Beeminder", reason, secret: token } })
    }

    async fn goals(&self) -> Result<Vec<Value>, Fault> {
        let answer = self.service.read(|| web::Request::get(address(&self.base, &[("auth_token", &self.service.secret)]))).await?;
        if !answer["errors"].is_null() {
            return Err(Fault::setup("Not Accepted", "Beeminder did not accept the token. Check it in the extension settings."));
        }
        let goals = answer.as_array().ok_or_else(|| self.service.strange())?;
        Ok(goals.iter().filter(|goal| !text(goal, "slug").is_empty()).map(brief).collect())
    }
}

/// Only what the list shows. A goal comes with its whole history.
fn brief(goal: &Value) -> Value {
    json!({
        "slug": kit::line(text(goal, "slug")),
        "title": kit::line(text(goal, "title")),
        "pledge": goal["pledge"].as_f64(),
        "baremin": kit::line(&kit::id(&goal["baremin"])),
        "units": kit::line(text(goal, "gunits")),
        "safebuf": goal["safebuf"].as_f64(),
        "losedate": goal["losedate"].as_f64(),
        "rate": goal["rate"].as_f64(),
        "runits": text(goal, "runits"),
        "delta": goal["delta"].as_f64(),
        "last": goal["last_datapoint"]["value"].as_f64(),
        "lastAt": goal["last_datapoint"]["timestamp"].as_f64(),
    })
}

/// How many days the goal is above its line; not finite for a goal that asks for nothing.
fn days_above(goal: &Value) -> f64 {
    let rate = goal["rate"].as_f64().unwrap_or(0.0);
    let daily = match text(goal, "runits") {
        "y" => rate / 365.0,
        "m" => rate / 30.0,
        "w" => rate / 7.0,
        "h" => rate * 24.0,
        _ => rate,
    };
    (goal["delta"].as_f64().unwrap_or(f64::NAN) / daily + 1.0).floor()
}

/// The colour for a number of days, and the sign of the same colour.
fn color(days: f64, rainbow: bool) -> (&'static str, &'static str) {
    let steps: &[(f64, (&str, &str))] = if rainbow {
        &[(1.0, ("red", "🔴")), (2.0, ("orange", "🟠")), (3.0, ("yellow", "🟡")), (7.0, ("green", "🟢")), (14.0, ("blue", "🔵"))]
    } else {
        &[(1.0, ("red", "🔴")), (2.0, ("orange", "🟠")), (3.0, ("blue", "🔵"))]
    };
    let top = if rainbow || !days.is_finite() { ("purple", "🟣") } else { ("green", "🟢") };
    if !days.is_finite() {
        return top;
    }
    steps.iter().find(|(limit, _)| days < *limit).map_or(top, |(_, color)| *color)
}

/// `0d5h12m`: whole days, and on the last day also the time that is left.
fn time_left(goal: &Value, now: f64) -> String {
    let days = goal["safebuf"].as_f64().unwrap_or(0.0);
    let mut out = format!("{days}d");
    if days < 1.0 {
        let minutes = ((goal["losedate"].as_f64().unwrap_or(now) - now) / 60.0).floor().max(0.0);
        let (hours, minutes) = ((minutes / 60.0).floor() % 24.0, minutes % 60.0);
        if hours > 0.0 {
            out.push_str(&format!("{hours}h"));
        }
        if minutes > 0.0 {
            out.push_str(&format!("{minutes}m"));
        }
    }
    out
}

/// Pinned goals first; then, if wanted, the ones with the fewest days above the line.
fn order(goals: &mut [Value], pins: &[Value], by_days: bool) {
    goals.sort_by(|a, b| {
        let pinned = |goal: &Value| pins.contains(&goal["slug"]);
        let days = |goal: &Value| if by_days { Some(days_above(goal)).filter(|days| days.is_finite()).unwrap_or(f64::MAX) } else { 0.0 };
        // A goal that is no longer pinned goes back to where Beeminder has it.
        pinned(b).cmp(&pinned(a)).then(days(a).total_cmp(&days(b))).then(a["place"].as_u64().cmp(&b["place"].as_u64()))
    });
}

fn midnight() -> f64 {
    use chrono::Timelike;
    let now = chrono::Local::now();
    now.timestamp() as f64 - f64::from(now.num_seconds_from_midnight())
}

async fn pins(ctx: &ExtensionContext) -> Value {
    // Without the list nothing is pinned; the goals are shown all the same.
    let kept = sdk::read_store(ctx, PINS).await.unwrap_or_default();
    json!(array(&kept["goals"]))
}

/// Lets the app ask again a little later; see `AGAIN`.
fn look_again(ctx: &ExtensionContext) {
    let later = ctx.clone();
    let _ = ctx.spawn(async move {
        tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 50 } else { 2000 })).await;
        AGAIN.store(true, Ordering::Relaxed);
        let _ = later.invalidate();
    });
}

impl App for Beeminder {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let access = Access::new(payload)?;
        if screen["goal"].is_string() {
            if screen["request"].is_null() {
                let mut bytes = [0_u8; 16];
                getrandom::fill(&mut bytes).map_err(|_| "The datapoint got no number of its own. Try again.")?;
                screen["request"] = json!(bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
            }
            return Ok(());
        }
        let mut goals = access.goals().await?;
        for (place, goal) in goals.iter_mut().enumerate() {
            goal["place"] = json!(place);
        }
        let pins = pins(ctx).await;
        order(&mut goals, array(&pins), kit::on(payload, "sortByDaysAboveLine"));
        screen["rainbow"] = json!(kit::pref(payload, "colorProgression") == "rainbow");
        screen["above"] = json!(kit::on(payload, "showDaysAboveLine"));
        screen["byDays"] = json!(kit::on(payload, "sortByDaysAboveLine"));
        screen["user"] = json!(access.user);
        screen["pins"] = pins;
        screen["rows"] = json!(goals);
        Ok(())
    }

    async fn tick(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> bool {
        // A failure here changes nothing: the goals from just before are still on screen.
        screen["local"] == true && AGAIN.swap(false, Ordering::Relaxed) && self.load(ctx, payload, screen).await.is_ok()
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if let Some(goal) = screen["goal"].as_str() {
            let hint = screen["last"].as_f64().map_or(format!("Enter datapoint for {goal}"), |last| format!("Last datapoint: {last}"));
            let fields = vec![kit::input("dataPoint", "Datapoint", screen, "", &hint), kit::input("comment", "Comment", screen, "Sent from Tezbar 🐝", "")];
            return Page::new(format!("Add a datapoint for goal \"{goal}\""), kit::form(fields, vec![view.submit("Submit", "send", Value::Null)]));
        }
        let (rainbow, today, now) = (screen["rainbow"] == true, midnight(), chrono::Utc::now().timestamp() as f64);
        let again = kit::refresh(view);
        let (goals, more) = kit::matching(screen, |goal| format!("{} {}", text(goal, "slug"), text(goal, "title")));
        let rows = goals.into_iter().map(|goal| {
            let slug = text(goal, "slug");
            let (above, safe) = (days_above(goal), goal["safebuf"].as_f64().unwrap_or(0.0));
            let pinned = array(&screen["pins"]).contains(&goal["slug"]);
            let mut accessories = vec![];
            if pinned {
                accessories.push(kit::note("📌"));
            }
            accessories.push(kit::note(format!("{} {} due", text(goal, "baremin"), text(goal, "units")).trim()));
            accessories.push(kit::tag(time_left(goal, now), color(safe, rainbow).0));
            if screen["above"] == true && above.is_finite() {
                accessories.push(kit::tag(format!("{above}d delta"), color(above, rainbow).0));
            }
            accessories.push(kit::note(color(if screen["byDays"] == true { above } else { safe }, rainbow).1));
            let actions = vec![
                view.action("Enter Datapoint", "push", json!({"goal": slug, "last": goal["last"]})),
                view.action("Open Goal in Beeminder", "open", format!("https://www.beeminder.com/{}/{}", part(text(screen, "user")), part(slug))),
                again.clone(),
                view.action(if pinned { "Unpin Goal" } else { "Pin Goal" }, "pin", slug),
            ];
            if let Some(action) = view.actions.last_mut() {
                action["shortcut"] = json!({"modifiers": ["cmd", "shift"], "key": "p"});
            }
            let done = goal["lastAt"].as_f64().is_some_and(|at| at >= today);
            let pledged = goal["pledge"].as_f64().map(|pledge| format!("Pledged ${pledge}")).unwrap_or_default();
            Row { id: slug, title: slug, subtitle: &pledged, icon: if done { kit::glyph("✓") } else { Value::Null }, accessories, actions }.build()
        });
        let rows = kit::rows_or(rows.collect(), "No Goals Found", "Goals of your Beeminder account appear here.", std::slice::from_ref(&again));
        Page::new("Beeminder Goals", kit::list(rows, kit::searched("Search goals", screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "pin" => {
                let slug = data.clone();
                let edit = move |kept: &mut Value| {
                    let mut goals = array(&kept["goals"]).to_vec();
                    match goals.iter().position(|goal| *goal == slug) {
                        Some(at) => drop(goals.remove(at)),
                        None => goals.push(slug),
                    }
                    *kept = json!({"goals": goals});
                    Ok(())
                };
                let kept = sdk::update_store(ctx, PINS, edit).await?;
                let pins = json!(array(&kept["goals"]));
                if let Some(rows) = screen["rows"].as_array_mut() {
                    order(rows, array(&pins), kit::on(payload, "sortByDaysAboveLine"));
                }
                screen["pins"] = pins;
                Ok(After::Redraw)
            }
            "send" => {
                let access = Access::new(payload)?;
                kit::typed(screen, payload);
                let (value, comment) = (kit::entry(payload, "dataPoint").to_owned(), kit::entry(payload, "comment").to_owned());
                let error = match value.parse::<f64>() {
                    Ok(number) if number.is_finite() => None,
                    _ if value.is_empty() => Some("A datapoint is needed"),
                    _ => Some("This has to be a number"),
                };
                kit::check(screen, error.map(|error| ("dataPoint".to_owned(), error.to_owned())).into_iter().collect())?;
                let goal = text(screen, "goal").to_owned();
                let question = format!("Goal: {goal}\nValue: {value}\nComment: {}\n\nBeeminder counts it at once.", if comment.is_empty() { "none" } else { &comment });
                if !kit::confirm(ctx, "Send this datapoint?", &question, "Send").await? {
                    return Ok(After::Stay);
                }
                let fields = [("auth_token", access.service.secret.as_str()), ("value", &value), ("comment", &comment), ("requestid", text(screen, "request"))];
                let form = fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
                let request = web::Request::new(reqwest::Method::POST, format!("{}/{}/datapoints.json", access.base, part(&goal))).body(web::Body::Form(form));
                let reply = request.send().await.map_err(|error| net::unsure(&error, LOOK))?;
                // It arrived with an earlier attempt that got no answer.
                if !reply.text().to_lowercase().contains("duplicate datapoint") {
                    let answer = access.service.settled(&reply, LOOK)?;
                    if !answer["errors"].is_null() {
                        return Err(Fault::titled("Not Accepted", format!("Beeminder: {}", kit::line(&reason(&answer).unwrap_or_else(|| "It gave no reason.".into())))));
                    }
                }
                look_again(ctx);
                Ok(After::Done("Datapoint submitted".into(), format!("{value} for {goal}")))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Beeminder, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_above_the_line_follow_the_unit_of_the_rate() {
        let days = |rate: f64, unit: &str, delta: f64| days_above(&json!({"rate": rate, "runits": unit, "delta": delta}));
        assert_eq!([days(1.0, "d", 2.5), days(7.0, "w", 2.5), days(30.0, "m", 0.0), days(365.0, "y", -1.5), days(1.0, "h", 48.0)], [3.0, 3.0, 1.0, -1.0, 3.0]);
        assert!(!days(0.0, "d", 3.0).is_finite() && !days(0.0, "d", 0.0).is_finite() && !days_above(&json!({})).is_finite());
    }

    #[test]
    fn colours_change_at_their_steps() {
        let names = |rainbow| [0.0, 1.0, 2.0, 3.0, 7.0, 14.0, f64::NAN].map(|days| color(days, rainbow).0);
        assert_eq!(names(false), ["red", "orange", "blue", "green", "green", "green", "purple"]);
        assert_eq!(names(true), ["red", "orange", "yellow", "green", "blue", "purple", "purple"]);
    }

    #[test]
    fn the_last_day_shows_hours_and_minutes() {
        let left = |safe: f64, seconds: f64| time_left(&json!({"safebuf": safe, "losedate": 1000.0 + seconds}), 1000.0);
        assert_eq!([left(3.0, 9e5), left(0.0, 7500.0), left(0.0, 3600.0), left(0.0, 300.0), left(0.0, -50.0)], ["3d", "0d2h5m", "0d1h", "0d5m", "0d"]);
        assert_eq!(time_left(&json!({}), 1.0), "0d");
    }

    #[test]
    fn pinned_goals_come_first() {
        let goal = |slug: &str, delta: f64, rate: f64| json!({"slug": slug, "delta": delta, "rate": rate});
        let mut goals = vec![goal("a", 9.0, 1.0), goal("none", 1.0, 0.0), goal("b", 1.0, 1.0), goal("я", 5.0, 1.0)];
        let slugs = |goals: &[Value]| goals.iter().map(|goal| text(goal, "slug").to_owned()).collect::<Vec<_>>();
        order(&mut goals, &[json!("я")], false);
        assert_eq!(slugs(&goals), ["я", "a", "none", "b"]);
        order(&mut goals, &[], true);
        assert_eq!(slugs(&goals), ["b", "я", "a", "none"]);
    }

    #[test]
    fn beeminder_words_its_errors_in_several_ways() {
        assert_eq!(reason(&json!({"errors": {"message": "No such user"}})).as_deref(), Some("No such user"));
        assert_eq!(reason(&json!({"errors": ["bad"]})).as_deref(), Some("bad"));
        assert_eq!(reason(&json!({"errors": "bad"})).as_deref(), Some("bad"));
        assert_eq!(reason(&json!([])), None);
    }
}
