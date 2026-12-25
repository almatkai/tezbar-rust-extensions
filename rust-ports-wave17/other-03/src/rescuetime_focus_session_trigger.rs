//! RescueTime: focus sessions, today's summary, the feeds of an account, and two forms that write to it.
use crate::kit::{self, After, App, Fault, Row, View};
use chrono::Local;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://www.rescuetime.com/anapi";
const SITE: &str = "https://www.rescuetime.com";
const SERVICE: &str = "RescueTime";
/// RescueTime wants fewer than 255 characters.
const LONGEST_TEXT: usize = 254;
const MOST_ROWS: usize = 500;
const SLOW: &str = "The RescueTime app can take up to a minute to show it.";

const CATEGORIES: [(&str, &str, &str); 11] = [
    ("utilities", "⚙️", "Utilities"),
    ("software_development", "💻", "Software Development"),
    ("design_and_composition", "🎨", "Design & Composition"),
    ("uncategorized", "🗄️", "Uncategorized"),
    ("news", "📰", "News"),
    ("shopping", "🛍️", "Shopping"),
    ("communication_and_scheduling", "📬", "Communication & Scheduling"),
    ("business", "💼", "Business"),
    ("reference_and_learning", "🎓", "Reference & Learning"),
    ("entertainment", "🍿", "Entertainment"),
    ("social_networking", "📸", "Social Networking"),
];

fn key(payload: &Value) -> Result<&str, Fault> {
    kit::key(payload, "APIkey").ok_or_else(|| {
        let fault = Fault::setup("API Key Missing", "Create a key on the RescueTime page \"Setup and Manage Your API Keys\" and enter it in the extension settings.");
        fault.link("Create a Key", "https://www.rescuetime.com/anapi/manage")
    })
}

/// The answer as JSON. RescueTime answers a wrong key with HTTP 400 and the reason in the text.
fn judge(reply: &web::Reply) -> Result<Value, Fault> {
    if reply.status == 401 || (reply.status == 400 && reply.text().contains("key not found")) {
        let fault = Fault::setup("API Key Not Accepted", "RescueTime does not know this key. Copy it again into the extension settings.");
        return Err(fault.link("Manage Keys", "https://www.rescuetime.com/anapi/manage"));
    }
    if reply.status == 403 {
        return Err(Fault::titled("Not in Your Plan", "RescueTime refused this. Focus sessions, alerts and highlights need a paid RescueTime plan."));
    }
    kit::judge(reply, SERVICE)
}

async fn get(payload: &Value, path: &str, query: &str) -> Result<Value, Fault> {
    let url = format!("{API}/{path}?key={}{query}", sdk::encode_component(key(payload)?));
    judge(&web::Request::get(url).send().await?)
}

/// Changes something in the account. This is sent once, whatever happens.
async fn send(request: web::Request) -> Result<(), Fault> {
    let reply = request.send().await;
    let reply = reply.map_err(|_| Fault::titled("No Answer from RescueTime", "It may have worked or not. Look at RescueTime before you try again."))?;
    if reply.ok() { Ok(()) } else { judge(&reply).map(|_| ()) }
}

/// A number of minutes from a setting or a field; `usual` when it is empty.
fn minutes(raw: &str, usual: u32) -> Option<u32> {
    let raw = raw.trim();
    if raw.is_empty() { Some(usual) } else { raw.parse().ok().filter(|minutes| (1..=1440).contains(minutes)) }
}

async fn focus(payload: &Value, start: bool) -> Result<String, Fault> {
    let key = sdk::encode_component(key(payload)?);
    if !start {
        send(web::Request::new(reqwest::Method::POST, format!("{API}/end_focustime?key={key}"))).await?;
        return Ok(format!("Focus session ended. {SLOW}"));
    }
    let raw = kit::text(&payload["preferences"], "defaultFocusDuration");
    if raw.trim() == "-1" {
        // RescueTime reads this as "until the end of the day".
        send(web::Request::new(reqwest::Method::POST, format!("{API}/start_focustime?key={key}&duration=-1"))).await?;
        return Ok(format!("Focus session started until the end of the day. {SLOW}"));
    }
    let duration = minutes(raw, 25);
    let duration = duration.ok_or_else(|| Fault::setup("Duration Not Usable", "The default focus duration in the extension settings must be a number of minutes."))?;
    send(web::Request::new(reqwest::Method::POST, format!("{API}/start_focustime?key={key}&duration={duration}"))).await?;
    Ok(format!("Focus session of {duration} minutes started. {SLOW}"))
}

/// "■■□□□□□□□□ 15%"
fn bar(percent: &Value) -> String {
    let value = percent.as_f64().unwrap_or(0.0);
    let steps: String = (0..10u8).map(|step| if value > f64::from(step) * 10.0 { '■' } else { '□' }).collect();
    format!("{steps} {}%", kit::show_or(percent, "0"))
}

fn overview(day: &Value) -> Vec<Vec<String>> {
    [("🤩 All productive hours", "all_productive"), ("😐 All neutral hours", "neutral"), ("😦 All distracting hours", "all_distracting")]
        .map(|(title, name)| vec![title.into(), kit::show_or(&day[format!("{name}_duration_formatted")], "–"), bar(&day[format!("{name}_percentage")])])
        .into()
}

fn breakdown(day: &Value) -> Vec<Vec<String>> {
    let percent = |name: &str| day[format!("{name}_percentage")].as_f64().unwrap_or(0.0);
    let mut sorted = CATEGORIES;
    sorted.sort_by(|a, b| percent(b.0).total_cmp(&percent(a.0)));
    let row = |(name, emoji, title): (&str, &str, &str)| vec![format!("{emoji} {title}"), kit::show_or(&day[format!("{name}_duration_formatted")], "–"), bar(&day[format!("{name}_percentage")])];
    sorted.map(row).into()
}

fn escaped(rows: &[Vec<String>]) -> Vec<Vec<String>> {
    rows.iter().map(|row| row.iter().map(|cell| ui::escape_markdown(cell)).collect()).collect()
}

/// A required or optional text of a form.
fn field(values: &Value, id: &str, name: &str, required: bool) -> Result<String, Fault> {
    let text = ui::bounded(kit::text(values, id).trim(), 5000);
    if text.is_empty() && required {
        return Err(Fault::titled("Something Is Missing", format!("{name} must not be empty.")));
    }
    if text.chars().count() > LONGEST_TEXT {
        return Err(Fault::titled("Text Too Long", format!("{name} must be shorter than 255 characters.")));
    }
    Ok(text)
}

fn highlight(values: &Value, round: &str) -> Result<Value, Fault> {
    let day = kit::text(values, "highlight_date").trim();
    let day = if day.is_empty() { Some(Local::now().date_naive()) } else { kit::typed_day(day) };
    let day = day.ok_or_else(|| Fault::titled("Unknown Date", "Write the date like 2026-12-24."))?;
    Ok(json!({
        "description": field(values, &format!("description-{round}"), "The description", true)?,
        "source": field(values, "source", "The source", false)?, "highlight_date": day.to_string(),
    }))
}

fn offline_time(values: &Value, round: &str) -> Result<Value, Fault> {
    let start = kit::typed_moment(kit::text(values, "start_date")).ok_or_else(|| Fault::titled("Unknown Start Time", "Write the start time like 2026-12-24 18:30."))?;
    let duration = Some(kit::text(values, "duration")).filter(|raw| !raw.trim().is_empty()).and_then(|raw| minutes(raw, 0));
    Ok(json!({
        "activity_name": field(values, &format!("activity_name-{round}"), "The activity name", true)?,
        "activity_details": field(values, &format!("activity_details-{round}"), "The details", false)?,
        "duration": duration.ok_or_else(|| Fault::titled("Duration Not Usable", "Write the duration as a number of minutes, at most 1440."))?,
        "start_time": kit::local(start, "%Y-%m-%d %H:%M:%S"),
    }))
}

struct RescueTime;

impl RescueTime {
    fn today(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let day = &screen["items"][0];
        let mut ids = vec![kit::open(view, "Open RescueTime Dashboard", &format!("{SITE}/dashboard"))];
        let text = if day.is_object() {
            let (overview, breakdown) = (overview(day), breakdown(day));
            let heads = [["Category Overview", "Time", "Percentage"], ["Category Breakdown", "Time", "Percentage"]];
            ids.push(kit::copy(view, "Copy Daily Overview", &kit::table(&heads[0], &overview), "Overview copied"));
            ids.push(kit::copy(view, "Copy Daily Breakdown", &kit::table(&heads[1], &breakdown), "Breakdown copied"));
            let (pulse, time) = (kit::show_or(&day["productivity_pulse"], "–"), kit::show_or(&day["total_duration_formatted"], "–"));
            let title = ui::escape_markdown(&format!("📊 Pulse: {pulse} | 🕑 Time: {time}"));
            format!("# {title}\n\n{}\n{}", kit::table(&heads[0], &escaped(&overview)), kit::table(&heads[1], &escaped(&breakdown)))
        } else {
            "# No Summary Yet\n\nRescueTime has no summary for today. It appears after RescueTime has logged some time and has updated the day.".into()
        };
        ids.push(kit::refresh(view));
        ("RescueTime Today".into(), kit::detail(&text, vec![], ids))
    }

    fn feed(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = kit::text(screen, "kind");
        let (title, empty, about) = match kind {
            "focusTimeFeed" => ("FocusTime Feed", "No Focus Sessions Recorded", format!("{SITE}/settings/focustime")),
            "alertsFeed" => ("Alerts Feed", "No Alerts Recorded", format!("{SITE}/browse/goals")),
            _ => ("Daily Highlights", "No Highlights Recorded", format!("{SITE}/browse/highlights")),
        };
        let mut rows = vec![];
        for (index, item) in kit::array(&screen["items"]).iter().take(MOST_ROWS).enumerate() {
            let created = kit::show(&item["created_at"]);
            let date = kit::moment(&item["created_at"]).map(|at| kit::local(at, "%a, %b %-d, %Y, %H:%M")).unwrap_or(created.clone());
            // The day in the time zone of the account, as RescueTime wrote it.
            let day = kit::typed_day(&created).map(|day| day.to_string());
            let description = kit::show(&item["description"]);
            let (title, extra, icon, link) = match kind {
                "focusTimeFeed" => {
                    let length = format!("{} {}", kit::show(&item["duration"]), kit::show(&item["duration_unit"]));
                    (date, length, "clock", kit::open(view, "FocusTime Settings", &about))
                }
                "alertsFeed" => {
                    let id = sdk::encode_component(&kit::show(&item["alert_id"]));
                    let url = day.map_or(about.clone(), |day| format!("{about}/{id}/by/hour/for/the/day/of/{day}"));
                    (description, date, "warning", kit::open(view, "Open Alert/Goal in RescueTime", &url))
                }
                _ => {
                    let url = day.map_or(about.clone(), |day| format!("{about}/for/the/day/of/{day}"));
                    (description, date, "star", kit::open(view, "Open Highlight in RescueTime", &url))
                }
            };
            let actions = vec![link, kit::refresh(view)];
            rows.push(Row { id: &index.to_string(), title: &title, subtitle: "", icon: kit::icon(icon, "blue"), extras: vec![extra], actions }.build());
        }
        if rows.is_empty() {
            let actions = [kit::open(view, "Learn More on RescueTime", &about), kit::refresh(view)];
            rows.push(kit::nothing(screen, empty, "They appear here as soon as RescueTime has some.", &actions));
        }
        (title.into(), kit::collection(screen, rows, json!({})))
    }

    fn highlight_form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let submit = view.submit("Submit Highlight", "highlight", Value::Null);
        let form = vec![
            kit::describe("About Highlights", "A highlight notes what you got done, next to the time that RescueTime logs on its own."),
            kit::field("TextArea", &format!("description-{}", kit::text(screen, "round")), "Highlight Description", json!(""), json!({"placeholder": "Finished the first draft"})),
            kit::field("TextField", "source", "Source", json!(""), json!({"placeholder": "Optional label that groups highlights"})),
            kit::field("DatePicker", "highlight_date", "Highlight Date", screen["day"].clone(), json!({"placeholder": "2026-12-24"})),
        ];
        ("Log Daily Highlight".into(), kit::form(form, vec![submit]))
    }

    fn offline_form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let submit = view.submit("Submit Offline Time", "offline", Value::Null);
        let round = kit::text(screen, "round");
        let form = vec![
            kit::describe("About Offline Time", "Logs time that you spent away from the computer, such as a meeting or a trip."),
            kit::field("TextField", &format!("activity_name-{round}"), "Activity Name", json!(""), json!({"placeholder": "Met a customer"})),
            kit::field("TextArea", &format!("activity_details-{round}"), "Activity Details", json!(""), json!({"placeholder": "Optional"})),
            kit::field("TextField", "duration", "Duration", screen["duration"].clone(), json!({"placeholder": "Minutes"})),
            kit::field("DatePicker", "start_date", "Offline Task Start Time", screen["now"].clone(), json!({"placeholder": "2026-12-24 18:30"})),
        ];
        ("Log Offline Time".into(), kit::form(form, vec![submit]))
    }
}

impl App for RescueTime {
    fn home(&self, command: &str, payload: &Value) -> Value {
        let now = Local::now();
        let duration = minutes(kit::text(&payload["preferences"], "defaultOfflineDuration"), 60).unwrap_or(60);
        json!({
            "kind": command, "round": "1", "duration": duration.to_string(),
            "day": now.format("%Y-%m-%d").to_string(), "now": now.format("%Y-%m-%d %H:%M").to_string(),
        })
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let answer = match kit::text(screen, "kind") {
            "rescueTimeToday" => get(payload, "daily_summary_feed", &format!("&date={}", Local::now().format("%Y-%m-%d"))).await?,
            "focusTimeFeed" => get(payload, "focustime_started_feed", "").await?,
            "alertsFeed" => get(payload, "alerts_feed", "&op=status").await?,
            "dailyHighlights" => get(payload, "highlights_feed", "").await?,
            _ => return key(payload).map(|_| ()),
        };
        if !answer.is_array() {
            return Err(kit::unreadable(SERVICE));
        }
        screen["items"] = answer;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "rescueTimeToday" => self.today(screen, view),
            "logDailyHighlight" => self.highlight_form(screen, view),
            "logOfflineTime" => self.offline_form(screen, view),
            _ => self.feed(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (values, round) = (&payload["formValues"], kit::text(screen, "round").to_owned());
        let (path, mut body, said) = match verb {
            "highlight" => ("highlights_post", highlight(values, &round)?, "Highlight submitted to RescueTime"),
            "offline" => ("offline_time_post", offline_time(values, &round)?, "Offline time submitted to RescueTime"),
            _ => return Ok(After::Redraw),
        };
        body["key"] = json!(key(payload)?);
        send(web::Request::post(format!("{API}/{path}"), body)).await?;
        // Fields with a new name are empty again; the others keep what was typed.
        screen["round"] = json!(if round == "1" { "2" } else { "1" });
        Ok(After::Said(said.into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(command, "startFocusTime" | "endFocusTime") {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return Ok(sdk::no_view(&focus(payload, command == "startFocusTime").await?));
    }
    kit::serve(&RescueTime, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_and_tables() {
        assert_eq!(bar(&json!(0)), "□□□□□□□□□□ 0%");
        assert_eq!(bar(&json!(10.5)), "■■□□□□□□□□ 10.5%");
        assert_eq!(bar(&json!(100)), "■■■■■■■■■■ 100%");
        assert_eq!(bar(&json!("x")), "□□□□□□□□□□ x%");
        let day = json!({"news_percentage": 60.5, "news_duration_formatted": "1h", "design_and_composition_percentage": 39.5});
        let rows = breakdown(&day);
        assert_eq!((rows[0][0].as_str(), rows[0][1].as_str(), rows[1][0].as_str()), ("📰 News", "1h", "🎨 Design & Composition"));
        assert_eq!((rows.len(), overview(&Value::Null).len()), (11, 3));
    }

    #[test]
    fn durations() {
        assert_eq!([minutes("", 25), minutes(" 50 ", 25), minutes("0", 25), minutes("25m", 25), minutes("-1", 1), minutes("9999999999", 1)], [Some(25), Some(50), None, None, None, None]);
    }

    #[test]
    fn forms_are_checked() {
        let good = highlight(&json!({"description-1": " Готово 🎉 ", "highlight_date": "2026-12-24T00:00"}), "1").unwrap();
        assert_eq!(good, json!({"description": "Готово 🎉", "source": "", "highlight_date": "2026-12-24"}));
        assert!(highlight(&json!({"description-1": " "}), "1").is_err());
        assert!(highlight(&json!({"description-1": "я".repeat(254)}), "1").is_ok());
        assert!(highlight(&json!({"description-1": "я".repeat(255)}), "1").is_err());
        let values = |duration: &str, start: &str| json!({"activity_name-1": "Trip", "duration": duration, "start_date": start});
        let good = offline_time(&values("45", "2026-12-24 18:30"), "1").unwrap();
        assert_eq!((&good["duration"], &good["start_time"]), (&json!(45), &json!("2026-12-24 18:30:00")));
        for (duration, start) in [("", "2026-12-24 18:30"), ("soon", "2026-12-24 18:30"), ("45", ""), ("45", "now")] {
            assert!(offline_time(&values(duration, start), "1").is_err());
        }
    }
}
