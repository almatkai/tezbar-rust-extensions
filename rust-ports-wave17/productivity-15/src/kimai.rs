//! Kimai: time entries on the Kimai server of the user, and the hours of today in the menu bar.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use crate::tray::{self, Menu, Wish};
use api::{Api, Entry};
use chrono::{Days, Local, NaiveDate, NaiveDateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod api;

const RECENT: u64 = 14;
const USAGE: &str = "usage";
/// A month. Longer entries are more likely a typing mistake.
const LONGEST: i64 = 31 * 24 * 60;

/// What the server and the menu need from the settings.
fn wish(payload: &Value) -> Wish {
    let all = &payload["preferences"];
    Wish {
        access: json!({"token": all["token"], "email": all["email"], "password": all["password"]}),
        preferences: json!({"protocol": all["protocol"], "domain": all["domain"]}),
    }
}

fn connect(payload: &Value) -> Result<Api, Fault> {
    let wish = wish(payload);
    Api::new(&wish.preferences, &wish.access)
}

fn said(fault: Fault) -> String {
    format!("{}: {}", fault.title, fault.message)
}

/// How often and how recently something was chosen. Half of it is forgotten in ten days.
fn weight(used: &Value, now: i64) -> f64 {
    let days = used["at"].as_i64().map_or(0.0, |at| now.saturating_sub(at).max(0) as f64 / 86_400.0);
    used["count"].as_f64().unwrap_or(0.0) * 0.5_f64.powf(days / 10.0)
}

fn by_use(rows: &mut [Value], usage: &Value, now: i64) {
    let of = |row: &Value| weight(&usage[kit::id(&row["id"])], now);
    rows.sort_by(|a, b| of(b).total_cmp(&of(a)));
}

/// Remembers a choice, so that it is offered first the next time.
async fn used(ctx: &ExtensionContext, project: u64, activity: u64) -> Result<(), String> {
    let edit = move |store: &mut Value| {
        let now = Utc::now().timestamp();
        if !store.is_object() {
            *store = json!({});
        }
        for (kind, id) in [("projects", project), ("activities", activity)] {
            if !store[kind].is_object() {
                store[kind] = json!({});
            }
            let count = weight(&store[kind][id.to_string()], now) + 1.0;
            store[kind][id.to_string()] = json!({"count": count, "at": now});
        }
        Ok(())
    };
    sdk::update_store(ctx, USAGE, edit).await.map(drop)
}

struct Times;

impl App for Times {
    fn home(&self, payload: &Value) -> Value {
        if text(payload, "command") == "log-time" { json!({"form": "log"}) } else { json!({"local": true}) }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "form") == "edit" {
            return Ok(());
        }
        let api = connect(payload)?;
        // The menu bar item may still use older settings. It is not part of this screen.
        let _ = tray::follow(ctx, wish(payload)).await;
        let (projects, activities) = (api.names("projects"), api.names("activities"));
        if text(screen, "form") == "log" {
            let (mut projects, mut activities) = tokio::try_join!(projects, activities)?;
            let usage = sdk::read_store(ctx, USAGE).await.unwrap_or_default();
            let now = Utc::now().timestamp();
            by_use(&mut projects, &usage["projects"], now);
            by_use(&mut activities, &usage["activities"], now);
            if projects.is_empty() || activities.is_empty() {
                let what = if projects.is_empty() { "project" } else { "activity" };
                return Err(Fault::titled("Nothing to Log Time On", format!("Your Kimai shows no {what}. Add one there, then refresh.")));
            }
            // A project chosen before a refresh stays chosen.
            if !projects.iter().any(|one| one["id"] == screen["project"]) {
                screen["project"] = projects.first().map(|one| one["id"].clone()).unwrap_or_default();
            }
            screen["today"] = json!(Local::now().format("%Y-%m-%d").to_string());
            screen["minutes"] = json!(kit::pref(payload, "duration").parse::<u32>().unwrap_or(0).to_string());
            (screen["projects"], screen["activities"]) = (json!(projects), json!(activities));
            return Ok(());
        }
        let today = Local::now().date_naive();
        let first = today.checked_sub_days(Days::new(RECENT)).unwrap_or(today);
        let (projects, activities, entries) = tokio::try_join!(projects, activities, api.since(first))?;
        (screen["projects"], screen["activities"]) = (json!(projects), json!(activities));
        let (running, ended): (Vec<_>, Vec<_>) = entries.iter().partition(|entry| entry.runs());
        screen["rows"] = running.into_iter().chain(ended).map(Entry::json).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "form") {
            "log" => draw_log(screen, view),
            "edit" => draw_edit(screen, view),
            _ => draw_entries(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = text(&payload["formValues"], "value").to_owned();
        match verb {
            "project" => {
                screen["project"] = json!(value.parse::<u64>().ok());
                Ok(After::Redraw)
            }
            "begin" | "end" | "duration" => Ok(if link(screen, verb, &value) { After::Redraw } else { After::Stay }),
            "save" => save(ctx, payload, screen).await,
            "update" => update(payload, screen).await,
            "edit" => {
                let entry = array(&screen["rows"]).iter().find(|row| row["id"] == data).and_then(Entry::read).ok_or_else(Fault::unknown)?;
                Ok(After::Push(json!({
                    "form": "edit", "entry": entry.json(), "projects": screen["projects"], "activities": screen["activities"], "project": entry.project,
                    "begin": api::minutes(&entry.begin), "end": api::minutes(&entry.end), "duration": lasted(&entry),
                })))
            }
            "stop" | "delete" => {
                let entry = array(&screen["rows"]).iter().find(|row| row["id"] == data).and_then(Entry::read).ok_or_else(Fault::unknown)?;
                let what = format!("{}, begun {}", name(&screen["projects"], entry.project, "Project"), api::minutes(&entry.begin));
                let (api, stop) = (connect(payload)?, verb == "stop");
                let (title, button) = if stop { ("Stop This Timer?", "Stop") } else { ("Delete This Time Entry?", "Delete") };
                if !kit::confirm(ctx, title, &what, button).await? {
                    return Ok(After::Stay);
                }
                if stop { api.stop(entry.id).await? } else { api.delete(entry.id).await? }
                tray::wake();
                Ok(After::Changed(if stop { "Stopped the timer" } else { "Deleted the time entry" }.into(), what))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

fn name(rows: &Value, id: u64, kind: &str) -> String {
    let known = array(rows).iter().find(|row| row["id"] == id).map(|row| text(row, "name")).filter(|name| !name.is_empty());
    known.map_or_else(|| format!("{kind} #{id}"), str::to_owned)
}

fn lasted(entry: &Entry) -> String {
    let ends = api::written(&entry.begin).zip(api::written(&entry.end));
    api::hours(ends.map_or(0, |(begin, end)| end.signed_duration_since(begin).num_seconds()))
}

fn draw_entries(screen: &Value, view: &mut View) -> Page {
    let now = Utc::now();
    let entries: Vec<Entry> = array(&screen["rows"]).iter().filter_map(Entry::read).collect();
    let words = |row: &Value| {
        let id = |key: &str| row[key].as_u64().unwrap_or(0);
        format!("{} {} {} {}", name(&screen["projects"], id("project"), "Project"), name(&screen["activities"], id("activity"), "Activity"), text(row, "description"), text(row, "begin").get(..10).unwrap_or_default())
    };
    let (found, more) = kit::matching(screen, words);
    let mut sections: Vec<(Option<NaiveDate>, Vec<Value>)> = vec![];
    for entry in found.into_iter().filter_map(Entry::read) {
        let mut actions = vec![view.action("Edit Time Entry", "edit", entry.id)];
        if entry.runs() {
            actions.push(view.action("Stop Timer", "stop", entry.id));
        }
        actions.push(kit::danger(view, "Delete Time Entry", "delete", entry.id));
        kit::keys(view, &["ctrl"], "x");
        actions.push(kit::refresh(view));
        let mut accessories = if entry.runs() { vec![kit::tag("Running", "green")] } else { vec![] };
        accessories.push(kit::note(api::hours(entry.length(now))));
        let (title, subtitle) = (name(&screen["projects"], entry.project, "Project"), name(&screen["activities"], entry.activity, "Activity"));
        let row = Row { id: &entry.id.to_string(), title: &title, subtitle: &subtitle, icon: kit::glyph(if entry.runs() { "⏱️" } else { "🗓️" }), accessories, actions }.build();
        let day = (!entry.runs()).then(|| entry.day());
        match sections.last_mut().filter(|(last, _)| *last == day) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((day, vec![row])),
        }
    }
    let mut rows = vec![];
    for (day, children) in sections {
        let title = match day {
            None => format!("Running · {} active", entries.iter().filter(|entry| entry.runs()).count()),
            Some(day) => {
                let total: i64 = entries.iter().filter(|entry| !entry.runs() && entry.day() == day).map(|entry| entry.seconds).sum();
                format!("{} · {} total", day.format("%a, %b %-d"), api::hours(total))
            }
        };
        rows.push(ui::section(&title, children));
    }
    let refresh = kit::refresh(view);
    let (title, about) = if entries.is_empty() { ("No Time Entries", "You have not tracked any time in the last two weeks.") } else { ("No Results", "No time entry fits this search.") };
    Page::new("Manage Timesheets", kit::list(kit::rows_or(rows, title, about, &[refresh]), kit::searched("Search time entries", screen, more)))
}

/// The name of the field for the activity. Another project needs another field, because the app keeps
/// what was chosen in a field.
fn activity_field(project: &Value) -> String {
    format!("activity{}", kit::id(project))
}

/// Project, activity and description, as both forms have them. `current` is the entry that is edited.
fn draw_choices(screen: &Value, current: Option<&Entry>, view: &mut View) -> Vec<Value> {
    let option = |row: &Value| json!([kit::id(&row["id"]), text(row, "name")]);
    let mut projects: Vec<Value> = array(&screen["projects"]).iter().map(option).collect();
    let project = &screen["project"];
    let fitting = |row: &&Value| row["project"].is_null() || row["project"] == *project;
    let mut activities: Vec<Value> = array(&screen["activities"]).iter().filter(fitting).map(option).collect();
    let mut chosen = activities.first().map(|first| first[0].clone()).unwrap_or(json!(""));
    if let Some(entry) = current {
        // Kimai leaves out what is hidden by now, but the entry may still belong to it.
        let known = |options: &[Value], id: u64| {
            let id = id.to_string();
            options.iter().any(|one| one[0] == id)
        };
        if !known(&projects, entry.project) {
            projects.insert(0, json!([entry.project.to_string(), format!("Project #{}", entry.project)]));
        }
        if *project == entry.project {
            if !known(&activities, entry.activity) {
                activities.insert(0, json!([entry.activity.to_string(), format!("Activity #{}", entry.activity)]));
            }
            chosen = json!(entry.activity.to_string());
        }
    }
    let live = kit::live(view, "project");
    let about = current.map_or("", |entry| entry.about.as_str());
    vec![
        kit::field("Dropdown", "project", "Project", screen, json!(kit::id(project)), json!({"options": projects, "actionId": live})),
        kit::field("Dropdown", &activity_field(project), "Activity", screen, chosen, json!({"options": activities})),
        kit::field("TextArea", "description", "Description", screen, json!(about), json!({})),
    ]
}

/// The chosen project and activity.
fn choices(payload: &Value, errors: &mut kit::Errors) -> (u64, u64) {
    let mut number = |field: String, error: &str| {
        let chosen = kit::entry(payload, &field).parse::<u64>().ok();
        if chosen.is_none() {
            errors.push((field, error.into()));
        }
        chosen.unwrap_or(0)
    };
    let project = number("project".into(), "Choose a project");
    (project, number(activity_field(&json!(project)), "Choose an activity of this project"))
}

fn draw_log(screen: &Value, view: &mut View) -> Page {
    let mut fields = vec![
        kit::field("DatePicker", "activityDate", "Activity Date", screen, screen["today"].clone(), json!({"placeholder": "2026-03-05 or 2026-03-05 14:30"})),
        kit::input("duration", "Duration (in Minutes)", screen, text(screen, "minutes"), "90"),
        kit::describe("", "Today begins now and another day at 00:00, unless you add a time. Without a duration the timer keeps running."),
    ];
    fields.extend(draw_choices(screen, None, view));
    Page::new("Log Time", kit::form(fields, vec![view.submit("Save", "save", Value::Null), kit::refresh(view)]))
}

/// When an entry begins: a day alone means now if it is today, or its first minute.
fn begins(raw: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    let day = |day: NaiveDate| if day == now.date() { now } else { api::midnight(day) };
    api::typed(raw).or_else(|| NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").ok().filter(|at| api::sensible(*at)).map(day))
}

/// Minutes to log. Nothing or 0 starts a timer.
fn minutes(raw: &str) -> Option<i64> {
    if raw.is_empty() {
        return Some(0);
    }
    raw.bytes().all(|b| b.is_ascii_digit()).then_some(raw)?.parse().ok().filter(|minutes| *minutes <= LONGEST)
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let mut errors = vec![];
    let begin = begins(kit::entry(payload, "activityDate"), Local::now().naive_local());
    if begin.is_none() {
        errors.push(("activityDate".into(), "Enter a day such as 2026-03-05".into()));
    }
    let minutes = minutes(kit::entry(payload, "duration"));
    if minutes.is_none() {
        errors.push(("duration".into(), format!("Enter whole minutes, at most {LONGEST}")));
    }
    let (project, activity) = choices(payload, &mut errors);
    kit::check(screen, errors)?;
    let (begin, minutes) = begin.zip(minutes).ok_or_else(Fault::unknown)?;
    let begin = without_seconds(begin);
    let end = if minutes > 0 { begin.checked_add_signed(TimeDelta::minutes(minutes)).map(api::sent) } else { None };
    let entry = json!({"begin": api::sent(begin), "end": end, "project": project, "activity": activity, "description": kit::entry(payload, "description")});
    connect(payload)?.save(entry).await?;
    tray::wake();
    // Only the order of the menus depends on it.
    let _ = used(ctx, project, activity).await;
    screen["project"] = Value::Null;
    Ok(After::Done(if end.is_some() { "Saved the time log" } else { "Started the timer" }.into(), name(&screen["projects"], project, "Project")))
}

fn without_seconds(at: NaiveDateTime) -> NaiveDateTime {
    use chrono::Timelike;
    at.with_second(0).and_then(|at| at.with_nanosecond(0)).unwrap_or(at)
}

/// The end and the duration get a new field whenever the other fields change them.
fn numbered(screen: &Value, field: &str) -> String {
    if field == "begin" { field.into() } else { format!("{field}{}", screen["turn"][field].as_u64().unwrap_or(0)) }
}

/// Takes over what was typed and works out the field that depends on it. True when that changed.
fn link(screen: &mut Value, field: &str, value: &str) -> bool {
    screen[field] = json!(value);
    let (begin, end) = (api::typed(text(screen, "begin")), api::typed(text(screen, "end")));
    let (other, new) = if field == "duration" {
        let end = begin.zip(api::span(value)).and_then(|(begin, minutes)| begin.checked_add_signed(TimeDelta::minutes(minutes)));
        ("end", end.map(|end| end.format("%Y-%m-%d %H:%M").to_string()))
    } else {
        let seconds = begin.zip(end).map(|(begin, end)| end.signed_duration_since(begin).num_seconds());
        ("duration", seconds.filter(|seconds| (0..360_000).contains(seconds)).map(api::hours))
    };
    let Some(new) = new.filter(|new| screen[other] != *new) else { return false };
    let mut turn = json!({"end": screen["turn"]["end"].as_u64().unwrap_or(0), "duration": screen["turn"]["duration"].as_u64().unwrap_or(0)});
    turn[other] = json!(turn[other].as_u64().unwrap_or(0).saturating_add(1));
    screen["turn"] = turn;
    screen[other] = json!(new);
    true
}

fn draw_edit(screen: &Value, view: &mut View) -> Page {
    let entry = Entry::read(&screen["entry"]);
    let mut fields = vec![];
    for (field, kind, title, hint) in [("begin", "DatePicker", "Start Time", "2026-03-05 09:00"), ("end", "DatePicker", "End Time", "Leave empty to keep the timer running"), ("duration", "TextField", "Duration", "08:00")] {
        let live = kit::live(view, field);
        fields.push(kit::field(kind, &numbered(screen, field), title, screen, screen[field].clone(), json!({"placeholder": hint, "actionId": live})));
    }
    fields.extend(draw_choices(screen, entry.as_ref(), view));
    Page::new("Edit Time Entry", kit::form(fields, vec![view.submit("Save Changes", "update", Value::Null)]))
}

/// A field that was drawn anew while the form was sent is missing; then the screen knows its value.
fn current(payload: &Value, screen: &Value, field: &str) -> String {
    payload["formValues"][numbered(screen, field)].as_str().unwrap_or(text(screen, field)).trim().to_owned()
}

/// A typed time, or the old one with its seconds if it was not changed.
fn moment(typed: &str, old: &str) -> Option<NaiveDateTime> {
    if !typed.is_empty() && typed == api::minutes(old) { api::written(old) } else { api::typed(typed) }
}

async fn update(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let entry = Entry::read(&screen["entry"]).ok_or_else(Fault::unknown)?;
    let [begin, end, duration] = ["begin", "end", "duration"].map(|field| current(payload, screen, field));
    kit::typed(screen, payload);
    let (from, to) = (moment(&begin, &entry.begin), moment(&end, &entry.end));
    let mut errors = vec![];
    if from.is_none() {
        errors.push((numbered(screen, "begin"), "Enter a start time such as 2026-03-05 09:00".to_owned()));
    }
    if !end.is_empty() && to.is_none() {
        errors.push((numbered(screen, "end"), "Enter an end time such as 2026-03-05 17:00, or nothing".into()));
    }
    if from.zip(to).is_some_and(|(from, to)| to < from) {
        errors.push((numbered(screen, "end"), "The end has to be after the start".into()));
    }
    // An entry of 100 hours or more has a duration that cannot be typed.
    if !duration.is_empty() && duration != lasted(&entry) && api::span(&duration).is_none() {
        errors.push((numbered(screen, "duration"), "Use hours and minutes, for example 08:00".into()));
    }
    let (project, activity) = choices(payload, &mut errors);
    kit::check(screen, errors)?;
    let begin = from.map(api::sent).ok_or_else(Fault::unknown)?;
    let change = json!({"begin": begin, "end": to.map(api::sent), "project": project, "activity": activity, "description": kit::entry(payload, "description")});
    connect(payload)?.update(entry.id, change).await?;
    tray::wake();
    Ok(After::Done("Updated the time entry".into(), name(&screen["projects"], project, "Project")))
}

/// Stops the running timer after a question. `None` when nothing is running.
async fn stop(ctx: &ExtensionContext, api: &Api) -> Result<Option<bool>, Fault> {
    let running = api.running().await?;
    let Some(entry) = running.first() else { return Ok(None) };
    let more = if running.len() > 1 { format!(" It is the first of {} running timers.", running.len()) } else { String::new() };
    let length = api::hours(entry.length(Utc::now()));
    let question = format!("It has been running since {}, which is {length}.{more}", api::minutes(&entry.begin));
    if !kit::confirm(ctx, "Stop the Active Timer?", &question, "Stop").await? {
        return Ok(Some(false));
    }
    api.stop(entry.id).await.map(|()| Some(true))
}

async fn stop_command(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let api = connect(payload).map_err(said)?;
    let _ = tray::follow(ctx, wish(payload)).await;
    Ok(match stop(ctx, &api).await.map_err(said)? {
        None => sdk::no_view("No timer is running"),
        Some(false) => sdk::unchanged(),
        Some(true) => {
            tray::wake();
            sdk::no_view("Stopped the timer")
        }
    })
}

pub struct Hours;

impl tray::Source for Hours {
    const KEY: &'static str = "logged-hours";
    const NAME: &'static str = "Kimai";
    const EVERY: Duration = Duration::from_secs(15 * 60);

    async fn build(_: &ExtensionContext, wish: &Wish) -> Result<Option<Menu>, String> {
        let api = Api::new(&wish.preferences, &wish.access).map_err(said)?;
        let today = Local::now().date_naive();
        let (week, month) = api::starts(today);
        let entries = api.since(week.min(month)).await.map_err(said)?;
        let now = Utc::now();
        let total = |first: NaiveDate| api::hours(entries.iter().filter(|entry| entry.day() >= first).map(|entry| entry.length(now)).sum());
        let mut menu = Menu::named(&format!("Kimai: {} logged today", total(today)));
        menu.title = total(today);
        for (label, first) in [("Today", today), ("This Week", week), ("This Month", month)] {
            menu.label(&format!("{label}: {}", total(first)));
        }
        menu.separator();
        menu.command("Add Time Log", "log-time");
        menu.action("Stop Active Timer", json!({"do": "stop"}));
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, wish: &Wish, _: &Value) -> Result<(), String> {
        let api = Api::new(&wish.preferences, &wish.access).map_err(said)?;
        // The app waits two minutes for the answer to a click. A later answer to the question stops nothing.
        let done = tokio::time::timeout(Duration::from_secs(100), stop(ctx, &api)).await.map_err(|_| "Nobody answered, so the timer keeps running.")?;
        if done.map_err(said)?.is_none() {
            return Err("No timer is running".into());
        }
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("stop-timer", "extension:run-command") => stop_command(ctx, payload).await,
        ("logged-hours", "extension:run-command") => {
            connect(payload).map_err(said)?;
            tray::enable::<Hours>(ctx, wish(payload)).await
        }
        ("stop-timer" | "logged-hours", _) => Ok(sdk::unchanged()),
        _ => kit::serve(&Times, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_alone_means_now_or_its_first_minute() {
        let now = api::typed("2026-03-05 14:07").unwrap();
        assert_eq!(begins("2026-03-05", now), Some(now));
        assert_eq!(begins("2026-03-04", now), api::typed("2026-03-04 00:00"));
        assert_eq!(begins("2026-03-04 9:05", now), api::typed("2026-03-04 09:05"));
        for bad in ["", "today", "2026-02-30", "05.03.2026"] {
            assert_eq!(begins(bad, now), None, "{bad}");
        }
        assert_eq!([minutes(""), minutes("0"), minutes("90"), minutes("-5"), minutes("1.5"), minutes("999999"), minutes("99999999999999999999")], [Some(0), Some(0), Some(90), None, None, None, None]);
    }

    #[test]
    fn end_and_duration_follow_each_other() {
        let mut screen = json!({"begin": "2026-03-05 09:00", "end": "", "duration": "00:00"});
        assert!(!link(&mut screen, "duration", "1:3"));
        assert!(link(&mut screen, "duration", "1:30"));
        assert_eq!((text(&screen, "end"), numbered(&screen, "end"), numbered(&screen, "duration")), ("2026-03-05 10:30", "end1".into(), "duration0".into()));
        assert!(link(&mut screen, "begin", "2026-03-05 10:00"));
        assert_eq!((text(&screen, "duration"), numbered(&screen, "duration")), ("00:30", "duration1".into()));
        assert!(!link(&mut screen, "end", "") && !link(&mut screen, "end", "2026-03-05 09:00"));
        assert_eq!(text(&screen, "duration"), "00:30");
    }

    #[test]
    fn what_was_used_lately_comes_first() {
        let mut rows = vec![json!({"id": 1}), json!({"id": 2}), json!({"id": 3})];
        let day = 86_400;
        by_use(&mut rows, &json!({"3": {"count": 2.0, "at": 0}, "2": {"count": 1.0, "at": 20 * day}, "1": "x"}), 20 * day);
        assert_eq!(rows, [json!({"id": 2}), json!({"id": 3}), json!({"id": 1})]);
        by_use(&mut rows, &Value::Null, 0);
        assert_eq!(rows[0]["id"], 2);
    }

    #[test]
    fn an_unchanged_time_keeps_its_seconds() {
        assert_eq!(moment("2026-03-05 09:00", "2026-03-05T09:00:42+0100").map(api::sent).as_deref(), Some("2026-03-05T09:00:42"));
        assert_eq!(moment("2026-03-05 09:01", "2026-03-05T09:00:42+0100").map(api::sent).as_deref(), Some("2026-03-05T09:01:00"));
        assert_eq!(moment("", ""), None);
    }
}
