//! The scheduled automations of Orca.
use super::cli::{call, change, folder};
use crate::kit::{self, array, fact, line, note, tag, text, After, Fault, Page, Row, View};
use crate::places;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;

/// A schedule rule (RFC 5545) in words. One with a part that is not known here is shown as it is,
/// because leaving that part out would change its meaning.
fn schedule(rule: &str) -> String {
    let rule = rule.trim();
    worded(&rule.to_uppercase()).unwrap_or_else(|| rule.to_owned())
}

fn worded(rule: &str) -> Option<String> {
    let mut parts: Vec<(&str, &str)> = rule.split(';').filter(|part| !part.trim().is_empty()).map(|part| part.split_once('=').map(|(key, value)| (key.trim(), value.trim()))).collect::<Option<_>>()?;
    let mut take = |key: &str| parts.iter().position(|(known, _)| *known == key).map(|at| parts.remove(at).1);
    let kind = take("FREQ")?;
    let number = |raw: Option<&str>| raw.map(str::parse::<u32>).transpose().ok();
    let every = number(take("INTERVAL"))?.unwrap_or(1);
    let minute = if kind == "MINUTELY" { None } else { number(take("BYMINUTE"))? };
    let hour = if matches!(kind, "MINUTELY" | "HOURLY") { None } else { number(take("BYHOUR"))? };
    let day = if kind == "MONTHLY" { number(take("BYMONTHDAY"))? } else { None };
    let names = if kind == "WEEKLY" { take("BYDAY") } else { None };
    if !parts.is_empty() || every == 0 || minute.is_some_and(|m| m > 59) || hour.is_some_and(|h| h > 23) {
        return None;
    }
    let minute = minute.unwrap_or(0);
    let time = hour.map(|hour| format!(" at {hour:02}:{minute:02}")).unwrap_or_default();
    let often = |once: &str, unit: &str| if every == 1 { once.to_owned() } else { format!("Every {every} {unit}") };
    Some(match kind {
        "MINUTELY" => often("Every minute", "minutes"),
        "HOURLY" if minute > 0 => format!("{} at :{minute:02}", often("Hourly", "hours")),
        "HOURLY" => often("Hourly", "hours"),
        "DAILY" => often("Daily", "days") + &time,
        "WEEKLY" => match (names, every) {
            (Some("MO,TU,WE,TH,FR"), 1) => format!("Weekdays{time}"),
            (Some("SA,SU"), 1) => format!("Weekends{time}"),
            (Some(names), _) => {
                let names: Option<Vec<&str>> = names.split(',').map(weekday).collect();
                let names = names?.join(", ");
                if every == 1 { format!("{names}{time}") } else { format!("Every {every} weeks ({names}){time}") }
            }
            (None, _) => often("Weekly", "weeks") + &time,
        },
        "MONTHLY" => format!("{}{}{time}", often("Monthly", "months"), day.map(|day| format!(" on day {day}")).unwrap_or_default()),
        _ => return None,
    })
}

fn weekday(code: &str) -> Option<&'static str> {
    let days = [("MO", "Mon"), ("TU", "Tue"), ("WE", "Wed"), ("TH", "Thu"), ("FR", "Fri"), ("SA", "Sat"), ("SU", "Sun")];
    days.iter().find(|(known, _)| *known == code.trim()).map(|(_, name)| *name)
}

fn either<'a>(one: &'a Value, other: &'a Value, key: &str) -> &'a str {
    let found = text(one, key).trim();
    if found.is_empty() { text(other, key).trim() } else { found }
}

/// What is shown of an automation. `usage` tells about its last run.
fn automation(raw: &Value, usage: &Value) -> Option<Value> {
    let id = text(raw, "id").trim();
    if id.is_empty() {
        return None;
    }
    let (choice, other) = (&raw["launchPreferences"], &raw["launchSetup"]["launchPreferences"]);
    let path = text(&raw["runContext"], "path").trim();
    let target = match (text(&raw["bot"], "botId"), text(&raw["sourceContext"]["providerIdentity"], "repo")) {
        ("", "") if !path.is_empty() => folder(path),
        ("", "") => either(&raw["runContext"], raw, "projectId"),
        ("", repo) => repo,
        // Orca names the bot only by its id.
        _ => "Bot",
    };
    let rule = text(raw, "rrule").trim();
    let when = match rule {
        "" if !array(&raw["on"]).is_empty() => "Event-triggered".into(),
        "" if raw["once"].is_object() => "One-time".into(),
        "" => "Manual".into(),
        rule => schedule(rule),
    };
    let name = text(raw, "name").trim();
    let mode = text(raw, "workspaceMode").trim();
    let session = if mode.is_empty() { String::new() } else { format!("{mode} · {}", if raw["reuseSession"] == true { "reuse" } else { "fresh" }) };
    Some(json!({
        "id": id, "name": line(if name.is_empty() { "Untitled Automation" } else { name }), "prompt": kit::plain(text(raw, "prompt"), 40_000),
        "precheck": kit::plain(text(&raw["precheck"], "command").trim(), 8000), "enabled": raw["enabled"] != false, "agent": text(raw, "agentId").trim(),
        "model": either(choice, other, "model"), "effort": either(&choice["options"], &other["options"], "effort"),
        "surface": either(raw, &raw["launchSetup"], "surface"), "when": when, "zone": text(raw, "timezone").trim(),
        "next": raw["nextRunAt"], "last": if raw["lastRunAt"].is_number() { &raw["lastRunAt"] } else { &usage["lastRunAt"] },
        "status": text(usage, "lastRunStatus").trim(), "target": target, "path": path, "session": session,
    }))
}

fn usage<'a>(answer: &'a Value, id: &str) -> &'a Value {
    array(&answer["items"]).iter().find(|item| text(item, "automationId") == id).map_or(&Value::Null, |item| &item["usageSummary"])
}

fn automations(answer: &Value) -> Vec<Value> {
    let mut rows: Vec<Value> = array(&answer["automations"]).iter().filter_map(|raw| automation(raw, usage(answer, text(raw, "id")))).collect();
    rows.sort_by_cached_key(|row| (row["enabled"] != true, text(row, "name").to_lowercase()));
    rows
}

pub async fn load(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    if screen["view"] == "automations" {
        screen["rows"] = automations(&call(payload, &["automations", "list"]).await?).into();
        return Ok(());
    }
    // Only the list knows about the last run.
    let id = text(&screen["row"], "id");
    let show = ["automations", "show", id];
    let (shown, listed) = tokio::join!(call(payload, &show), call(payload, &["automations", "list"]));
    if let Some(row) = automation(&shown?["automation"], usage(&listed?, id)) {
        screen["row"] = row;
    }
    Ok(())
}

fn status_color(status: &str) -> &'static str {
    match status {
        "completed" => kit::GREEN,
        "failed" | "error" => kit::RED,
        "running" | "queued" | "dispatching" => kit::BLUE,
        _ => kit::GRAY,
    }
}

fn until(at: i64) -> String {
    match (at - kit::now()) / 60_000 {
        ..=0 => "due now".into(),
        minutes @ 1..=59 => format!("in {minutes}m"),
        minutes @ 60..=1439 => format!("in {}h", minutes / 60),
        minutes => format!("in {}d", minutes / 1440),
    }
}

fn at(row: &Value, key: &str) -> Option<i64> {
    row[key].as_i64().filter(|at| *at > 0)
}

fn next(row: &Value) -> Option<i64> {
    at(row, "next").filter(|_| row["enabled"] == true)
}

fn story(row: &Value, room: usize) -> String {
    let prompt = text(row, "prompt").trim();
    let mut parts = vec![if prompt.is_empty() { "*No prompt.*".to_owned() } else { format!("**Prompt**\n\n{}", super::spoken(&kit::plain(prompt, room))) }];
    if !text(row, "precheck").is_empty() {
        parts.push(format!("**Precheck**\n\n{}", kit::code(text(row, "precheck"), room)));
    }
    parts.join("\n\n---\n\n")
}

fn facts(row: &Value) -> Vec<(String, String)> {
    let zone = text(row, "zone");
    let when = text(row, "when");
    // Times are those of this computer, also when the schedule has another time zone.
    let next = next(row).map(|at| format!("{} ({})", until(at), kit::clock(at))).unwrap_or_default();
    let last = at(row, "last").map(|at| format!("{} ({})", kit::ago(at), kit::clock(at))).unwrap_or_default();
    let last = [text(row, "status"), &last].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    vec![
        fact("Status", if row["enabled"] == true { "Enabled" } else { "Disabled" }),
        fact("Schedule", if zone.is_empty() { when.to_owned() } else { format!("{when} ({zone})") }),
        fact("Next Run", next),
        fact("Last Run", last),
        fact("Target", text(row, "target")),
        fact("Path", places::short(text(row, "path"))),
        fact("Agent", text(row, "agent")),
        fact("Model", text(row, "model")),
        fact("Effort", text(row, "effort")),
        fact("Surface", text(row, "surface")),
        fact("Session", text(row, "session")),
        fact("Automation ID", text(row, "id")),
    ]
}

/// The actions that a row and its page share.
fn shared(row: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![view.action("Run Now", "run", json!({"id": row["id"], "name": row["name"]}))];
    kit::shortcut(view, &["cmd", "shift"], "r");
    if !text(row, "prompt").trim().is_empty() {
        ids.push(kit::copy(view, "Copy Prompt", text(row, "prompt"), "Prompt copied"));
    }
    ids.push(kit::copy(view, "Copy Automation ID", text(row, "id"), "ID copied"));
    kit::shortcut(view, &["cmd", "shift"], "c");
    ids.push(kit::refresh(view));
    ids
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    if screen["view"] == "automation" {
        let row = &screen["row"];
        let actions = shared(row, view);
        return Page::new(text(row, "name"), kit::detail(&story(row, 60_000), &facts(row), actions));
    }
    let detail = screen["detail"] == true;
    let (rows, more) = kit::matching(screen, |row| ["name", "target", "path", "agent", "model", "when"].map(|key| text(row, key)).join(" "));
    let room = kit::room(rows.len()) / 2;
    let build = |row: &Value| {
        let mut actions = vec![view.action("Inspect Automation", "push", json!({"view": "automation", "row": row})), super::toggle(detail, view)];
        actions.extend(shared(row, view));
        let enabled = row["enabled"] == true;
        let (mut subtitle, mut accessories) = (String::new(), vec![]);
        if !detail {
            subtitle = [text(row, "target"), text(row, "when")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            accessories = vec![tag(text(row, "status"), status_color(text(row, "status"))), tag(text(row, "agent"), kit::GRAY), note(next(row).map(until).unwrap_or_default())];
        }
        let icon = kit::tinted(if enabled { "●" } else { "○" }, if enabled { kit::BLUE } else { kit::GRAY });
        let mut item = Row { id: text(row, "id"), title: text(row, "name"), subtitle: &subtitle, icon, accessories, actions }.build();
        if detail {
            kit::aside(&mut item, &story(row, room), &facts(row));
        }
        (if enabled { "Enabled" } else { "Disabled" }.to_owned(), item)
    };
    let built: Vec<(String, Value)> = rows.into_iter().map(build).collect();
    let children = kit::sections(built);
    let none = children.is_empty();
    let ids = [view.action("Open Orca", "app", Value::Null), kit::refresh(view)];
    let children = kit::rows_or(children, "No Automations", "No automation matches. New ones are made in Orca.", &ids);
    let mut props = kit::searched("Search automations", screen, more);
    props["isShowingDetail"] = json!(detail && !none);
    Page::new("Orca Automations", kit::list(children, props))
}

pub async fn run(ctx: &ExtensionContext, data: &Value, payload: &Value) -> Result<After, Fault> {
    let name = text(data, "name");
    if !kit::confirm(ctx, &format!("Run “{name}” now?"), "Orca starts this automation right away, besides its schedule.", "Run Now").await? {
        return Ok(After::Stay);
    }
    change(payload, &["automations", "run", text(data, "id")]).await?;
    Ok(After::Changed("Automation Started".into(), name.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_are_put_into_words() {
        for (rule, words) in [
            ("FREQ=DAILY;BYHOUR=16;BYMINUTE=30", "Daily at 16:30"),
            ("freq=weekly;byday=mo,tu,we,th,fr;byhour=9", "Weekdays at 09:00"),
            ("FREQ=WEEKLY;BYDAY=SA,SU", "Weekends"),
            ("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH;BYHOUR=8;BYMINUTE=5", "Every 2 weeks (Mon, Thu) at 08:05"),
            ("FREQ=WEEKLY", "Weekly"),
            ("FREQ=HOURLY;BYMINUTE=15", "Hourly at :15"),
            ("FREQ=MINUTELY;INTERVAL=10", "Every 10 minutes"),
            ("FREQ=MONTHLY;BYMONTHDAY=3;BYHOUR=0", "Monthly on day 3 at 00:00"),
            // Anything else stays what it is.
            ("FREQ=DAILY;BYDAY=MO", "FREQ=DAILY;BYDAY=MO"),
            ("FREQ=DAILY;BYHOUR=9,17", "FREQ=DAILY;BYHOUR=9,17"),
            ("FREQ=WEEKLY;BYDAY=1MO", "FREQ=WEEKLY;BYDAY=1MO"),
            ("FREQ=YEARLY", "FREQ=YEARLY"),
            ("Every Day", "Every Day"),
        ] {
            assert_eq!(schedule(rule), words);
        }
    }

    #[test]
    fn automations_are_read_with_their_last_run() {
        let answer = json!({
            "automations": [
                {"id": "2", "name": "Отчёт", "enabled": false, "runContext": {"path": "/srv/app/"}, "rrule": "FREQ=DAILY"},
                {"id": "1", "bot": {"botId": "b"}, "on": ["push"], "launchSetup": {"launchPreferences": {"model": "m", "options": {"effort": "high"}}}, "workspaceMode": "new"},
                {"name": "no id"}, 5,
            ],
            "items": [{"automationId": "1", "usageSummary": {"lastRunStatus": "failed", "lastRunAt": 5}}],
        });
        let rows = automations(&answer);
        assert_eq!(rows.iter().map(|row| text(row, "name")).collect::<Vec<_>>(), ["Untitled Automation", "Отчёт"]);
        assert_eq!(["target", "when", "status", "model", "effort", "session"].map(|key| text(&rows[0], key)), ["Bot", "Event-triggered", "failed", "m", "high", "new · fresh"]);
        assert_eq!((text(&rows[1], "target"), at(&rows[0], "last"), at(&rows[1], "last")), ("app", Some(5), None));
    }
}
