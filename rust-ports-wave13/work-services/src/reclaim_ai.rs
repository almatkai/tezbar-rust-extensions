//! Reclaim: the calendar menu, today's events, tasks, and scheduling links.
mod events;

use crate::{
    shared::{self, list, plain, ACTION, RUN},
    tray::Menu,
};
use chrono::{DateTime, Duration, Local, NaiveTime};
use events::{plan, APP};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const KEYS: &str = "https://app.reclaim.ai/settings/developer";
const DEFAULT_API: &str = "https://api.app.reclaim.ai/api";
const SEARCH: &str = "extension:search-text-changed";
/// Reclaim plans in blocks of 15 minutes.
const BLOCK: i64 = 15;
const ROWS: usize = 150;
const PRIORITIES: [(&str, &str); 4] =
    [("P1", "Critical"), ("P2", "High Priority"), ("P3", "Medium Priority"), ("P4", "Low Priority")];
const SNOOZES: [(&str, &str); 8] = [
    ("FROM_NOW_15M", "15 Minutes"),
    ("FROM_NOW_30M", "30 Minutes"),
    ("FROM_NOW_1H", "1 Hour"),
    ("FROM_NOW_2H", "2 Hours"),
    ("FROM_NOW_4H", "4 Hours"),
    ("TOMORROW", "Until Tomorrow"),
    ("IN_TWO_DAYS", "2 Days"),
    ("NEXT_WEEK", "1 Week"),
];

// ---------------------------------------------------------------- service

struct Api {
    token: String,
    base: String,
}

impl Api {
    fn new(prefs: &Value) -> Option<Self> {
        let token = ui::text(prefs, "apiToken").trim().to_owned();
        let base = ui::text(prefs, "apiUrl").trim().trim_end_matches('/');
        let base = if base.is_empty() { DEFAULT_API } else { base }.to_owned();
        (!token.is_empty()).then_some(Self { token, base })
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let mut request =
            web::Request::new(method, format!("{}{path}", self.base)).bearer(&self.token);
        // Only for an address the user typed as http.
        request.allow_http = self.base.starts_with("http://");
        if let Some(body) = body {
            request.body = web::Body::Json(body);
        }
        let reply = request.header("Accept", "application/json").send().await?;
        if reply.ok() {
            return if reply.body.is_empty() { Ok(Value::Null) } else { reply.json() };
        }
        let told = reply.json().map(|b| ui::text(&b, "message").to_owned()).unwrap_or_default();
        Err(match reply.status {
            401 | 403 => "Reclaim rejected the API key. Check it in the extension settings.".into(),
            400..=499 if reply.status != 429 && !told.is_empty() => shared::scrub(&told, &self.token),
            _ => reply.success().err().unwrap_or_default(),
        })
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        self.call(Method::GET, path, None).await
    }

    async fn rows(&self, path: &str) -> Result<Vec<Value>, String> {
        match self.get(path).await? {
            Value::Array(rows) => Ok(rows),
            _ => Err("Reclaim sent an unexpected answer".into()),
        }
    }

    async fn post(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        self.call(Method::POST, path, body).await
    }

    async fn user(&self) -> Result<Value, String> {
        let user = self.get("/users/current").await?;
        if user.is_object() {
            Ok(user)
        } else {
            Err("Reclaim sent an unexpected answer".into())
        }
    }

    async fn events(&self, days: i64) -> Result<Vec<Value>, String> {
        let today = Local::now().date_naive();
        let end = today + Duration::days(days);
        let path = format!("/events?sourceDetails=true&start={today}&end={end}&allConnected=true");
        Ok(events::without_copies(self.rows(&path).await?))
    }
}

/// Reclaim 2.0 keeps tasks in a simpler pool with its own addresses.
fn is_assistant(user: &Value) -> bool {
    user["features"]["assistant"]["enabled"] == true
}

fn has_priorities(user: &Value) -> bool {
    is_assistant(user) || user["features"]["scheduler"].as_i64().unwrap_or(14) > 14
}

fn day_clock(user: &Value) -> bool {
    user["settings"]["format24HourTime"] == true
}

// ---------------------------------------------------------------- durations

/// "1h 30m", "1.5h", "2 days" or "90" (minutes).
fn minutes(text: &str) -> Option<i64> {
    let text = text.trim().to_lowercase().replace(',', ".");
    if text.is_empty() || text.len() > 60 {
        return None;
    }
    if let Ok(minutes) = text.parse::<u32>() {
        return Some(i64::from(minutes)).filter(|m| *m > 0);
    }
    let mut total = 0.0;
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let value: f64 = rest[..end].parse().ok()?;
        let tail = rest[end..].trim_start();
        let end = tail.find(|c: char| !c.is_alphabetic()).unwrap_or(tail.len());
        total += value
            * match &tail[..end] {
                "m" | "min" | "mins" | "minute" | "minutes" => 1.0,
                "h" | "hr" | "hrs" | "hour" | "hours" => 60.0,
                "d" | "day" | "days" => 1440.0,
                "w" | "wk" | "week" | "weeks" => 10_080.0,
                _ => return None,
            };
        rest = tail[end..].trim_start();
    }
    (1.0..1e7).contains(&total).then(|| total.round() as i64)
}

fn duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

fn blocks(text: &str, what: &str) -> Result<i64, String> {
    minutes(text)
        .filter(|m| m % BLOCK == 0)
        .map(|m| m / BLOCK)
        .ok_or_else(|| format!("{what} must be a multiple of 15 minutes, like 45m or 1h 30m"))
}

fn stamp(at: DateTime<Local>) -> String {
    at.format("%Y-%m-%d %H:%M").to_string()
}

// ---------------------------------------------------------------- calendar

async fn show_calendar(api: &Api, state: &mut Value) -> Result<Value, String> {
    let (found, user, habits) = tokio::join!(api.events(7), api.user(), api.rows("/smart-habits"));
    let (found, user, habits) = (found?, user?, habits.unwrap_or_default());
    let now = Local::now();
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut children = vec![];
    let mut index = 0;
    for (title, events) in events::sections(&found, now) {
        let mut rows = vec![];
        for event in events.into_iter().take(ROWS) {
            let Some(span) = events::span(event) else { continue };
            let mut ids: Vec<String> = events::steps(event, &user, &habits, &api.base, now)
                .into_iter()
                .map(|step| view.action(step.title, step.verb, step.data))
                .collect();
            let name = events::title(event);
            let task = plain(&event["assist"]["taskId"]);
            if event["reclaimManaged"] == true
                && event["assist"]["eventType"] == "TASK_ASSIGNMENT"
                && !task.is_empty()
            {
                let data = json!({"kind": "snooze", "id": task, "title": name});
                ids.push(view.action("Snooze Task", "pick", data));
            }
            ids.push(refresh.clone());
            let clock = day_clock(&user);
            let hours = format!("{} to {}", events::clock(span.start, clock), events::clock(span.end, clock));
            let mut item = ui::list_item(&format!("e-{index}"), &name, &hours, None, ids);
            let busy = if event["free"] == true { "free" } else { "busy" };
            let far = events::distance(span.start, now);
            item["props"]["accessories"] = json!([{"text": far}, {"tag": busy}]);
            rows.push(item);
            index += 1;
        }
        children.push(ui::section(title, rows));
    }
    if children.is_empty() {
        let ids = [refresh, view.action("Open Reclaim", "open", APP)];
        children.push(ui::empty("List.EmptyView", "Nothing today or tomorrow", "Your calendar is free.", &ids));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your events"}), children);
    Ok(shared::finish(view, state, "My Calendar", root))
}

// ---------------------------------------------------------------- tasks

fn status_name(status: &str) -> String {
    match status {
        "IN_PROGRESS" => "In Progress".into(),
        "SCHEDULED" => "Scheduled".into(),
        "NEW" => "New".into(),
        "COMPLETE" => "Complete".into(),
        "CANCELLED" => "Cancelled".into(),
        "ARCHIVED" => "Done".into(),
        other => ui::clean_line(&other.replace('_', " "), 60),
    }
}

fn status_order(status: &str) -> usize {
    ["IN_PROGRESS", "SCHEDULED", "NEW", "COMPLETE", "CANCELLED", "ARCHIVED"]
        .iter()
        .position(|s| *s == status)
        .unwrap_or(9)
}

fn priority_name(value: &str) -> &'static str {
    match value {
        "P1" => "Critical",
        "P2" => "High",
        "P3" => "Medium",
        _ => "Low",
    }
}

fn task_accessories(task: &Value, priorities: bool) -> Vec<Value> {
    let done = task["status"] == "ARCHIVED" || task["completed"] == true;
    let mut out = vec![];
    if !done && task["atRisk"] == true {
        out.push(json!({"tag": "At risk"}));
    }
    if priorities {
        if task["onDeck"] == true {
            out.push(json!({"tag": "Up Next"}));
        }
        if let Some(priority) = task["priority"].as_str() {
            out.push(json!({"text": priority_name(priority)}));
        }
    }
    let snoozed = shared::local(ui::text(task, "snoozeUntil")).filter(|at| *at > Local::now());
    if let Some(at) = snoozed.filter(|_| !done) {
        out.push(json!({"text": format!("Snoozed to {}", at.format("%b %-d, %H:%M"))}));
    }
    let chunks = |key: &str| task[key].as_i64().filter(|n| *n > 0).map(|n| duration(n * BLOCK));
    if done {
        out.extend(chunks("timeChunksSpent").map(|t| json!({"text": format!("{t} spent")})));
    } else {
        out.extend(chunks("timeChunksRemaining").map(|t| json!({"text": format!("{t} left")})));
    }
    if let Some(at) = shared::local(ui::text(task, "due")) {
        out.push(json!({"tag": format!("Due {}", at.format("%b %-d, %H:%M"))}));
    }
    out
}

fn classic_actions(view: &mut ui::View, task: &Value, priorities: bool) -> Vec<String> {
    let id = plain(&task["id"]);
    let title = ui::clean_line(ui::text(task, "title"), 200);
    let path = shared::segment(&id);
    let link = format!("{APP}/tasks/{path}");
    if task["status"] == "ARCHIVED" {
        return vec![
            view.action("Open Task in Browser", "open", link),
            view.action("Mark Incomplete", "plan", plan(format!("/planner/unarchive/task/{path}"), "Task is open again")),
        ];
    }
    let pick = |kind: &str| json!({"kind": kind, "id": id, "title": title, "due": task["due"]});
    let mut ids = vec![
        view.action("Mark as Done", "plan", plan(format!("/planner/done/task/{path}"), "Task done")),
        view.action("Add Time", "pick", pick("time")),
        view.action("Snooze Task", "pick", pick("snooze")),
        view.action("Set Due Date", "pick", pick("due")),
    ];
    if priorities {
        ids.push(view.action("Change Priority", "pick", pick("priority")));
        let next = task["onDeck"] != true;
        let label = if next { "Send to Up Next" } else { "Remove from Up Next" };
        let done = if next { "Task is up next" } else { "Task is no longer up next" };
        ids.push(view.action(label, "patch", json!({"id": id, "body": {"onDeck": next}, "done": done})));
    }
    ids.push(view.action("Open Task in Browser", "open", link));
    ids
}

/// "RECLAIM:96304" is addressed as "96304".
fn pool_id(task: &Value) -> String {
    let id = plain(&task["id"]);
    id.split_once(':').map(|(_, id)| id.to_owned()).unwrap_or(id)
}

fn pool_actions(view: &mut ui::View, task: &Value) -> Vec<String> {
    let done = task["completed"] == true;
    let link = web::safe_link(ui::text(&task["link"], "url")).unwrap_or_else(|| format!("{APP}/planner"));
    let (label, message) =
        if done { ("Mark Incomplete", "Task is open again") } else { ("Mark as Done", "Task done") };
    let data = json!({"id": pool_id(task), "body": {"completed": !done}, "done": message});
    let mut ids =
        vec![view.action(label, "pool", data), view.action("Open Task in Browser", "open", link)];
    if done {
        ids.reverse();
    }
    ids
}

async fn show_tasks(api: &Api, state: &mut Value) -> Result<Value, String> {
    let user = api.user().await?;
    let assistant = is_assistant(&user);
    let path = if assistant {
        "/reclaim-tasks"
    } else {
        "/tasks?instances=true&status=NEW&status=SCHEDULED&status=COMPLETE&status=ARCHIVED&status=IN_PROGRESS"
    };
    let mut tasks = api.rows(path).await?;
    let want_done = state["filter"] == "DONE";
    tasks.retain(|task| {
        let done = if assistant { task["completed"] == true } else { task["status"] == "ARCHIVED" };
        done == want_done && task["deleted"] != true
    });
    let total = tasks.len();
    if want_done && !assistant {
        tasks.sort_by_key(|task| std::cmp::Reverse(shared::local(ui::text(task, "due"))));
    }
    tasks.sort_by_key(|task| if assistant { 0 } else { status_order(ui::text(task, "status")) });
    tasks.truncate(ROWS);

    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let filter = view.dropdown(
        "Which tasks",
        if want_done { "DONE" } else { "OPEN" },
        "filter",
        [("OPEN", "Open"), ("DONE", "Done")].into_iter(),
    );
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for (index, task) in tasks.iter().enumerate() {
        let mut ids = if assistant {
            pool_actions(&mut view, task)
        } else {
            classic_actions(&mut view, task, has_priorities(&user))
        };
        ids.push(refresh.clone());
        let name = ui::clean_line(ui::text(task, "title"), 300);
        let mut item = ui::list_item(&format!("t-{index}"), &name, "", None, ids);
        item["props"]["accessories"] = json!(task_accessories(task, has_priorities(&user)));
        let notes = if assistant { "description" } else { "notes" };
        item["props"]["keywords"] = json!([shared::shorten(ui::text(task, notes), 300)]);
        let group = if assistant { String::new() } else { status_name(ui::text(task, "status")) };
        match sections.last_mut() {
            Some((title, rows)) if *title == group => rows.push(item),
            _ => sections.push((group, vec![item])),
        }
    }
    let mut children: Vec<Value> = sections
        .into_iter()
        .map(|(title, rows)| {
            let title = if title.is_empty() { if want_done { "Done" } else { "Open" }.into() } else { title };
            ui::section(&format!("{title}: {}", rows.len()), rows)
        })
        .collect();
    if total > ROWS {
        let note = format!("Showing the first {ROWS} of {total} tasks");
        let ids = vec![view.action("Open Reclaim", "open", format!("{APP}/tasks")), refresh.clone()];
        children.push(ui::section("More", vec![ui::list_item("more", &note, "", None, ids)]));
    }
    if children.is_empty() {
        let title = if want_done { "No finished tasks" } else { "No open tasks" };
        children.push(ui::empty("List.EmptyView", title, "Create one with Create Task or Quick Task.", &[refresh]));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search tasks", "searchBarAccessory": filter}),
        children,
    );
    Ok(shared::finish(view, state, "Search Tasks", root))
}

/// The choices behind "Add Time", "Snooze Task", "Change Priority" and "Set Due Date".
fn show_picker(state: &mut Value) -> Value {
    let pick = state["pick"].clone();
    let title = ui::text(&pick, "title").to_owned();
    let id = plain(&pick["id"]);
    let path = shared::segment(&id);
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    if pick["kind"] == "due" {
        let ids = [view.submit("Set Due Date", "due", json!(id))];
        let current = shared::local(ui::text(&pick, "due")).map(stamp).unwrap_or_default();
        let fields = vec![
            ui::node("Form.Description", json!({"title": "Task", "text": title}), vec![]),
            shared::required(shared::input("Form.DatePicker", "due", "Due", &current, "YYYY-MM-DD HH:MM")),
        ];
        let root = ui::node("Form", json!({"actionIds": ids, "backActionId": back}), fields);
        return shared::finish(view, state, "Set Due Date", root);
    }
    let (heading, choices): (&str, Vec<(String, &str, Value)>) = match ui::text(&pick, "kind") {
        "time" => (
            "Add Time",
            [(15, "15 Minutes"), (30, "30 Minutes"), (60, "1 Hour"), (120, "2 Hours"), (240, "4 Hours")]
                .into_iter()
                .map(|(minutes, label)| {
                    let path = format!("/planner/add-time/task/{path}?minutes={minutes}");
                    (label.to_owned(), "plan", plan(path, &format!("Added {}", duration(minutes))))
                })
                .collect(),
        ),
        "priority" => (
            "Change Priority",
            PRIORITIES
                .iter()
                .map(|(value, label)| {
                    let data = json!({"id": id, "body": {"priority": value}, "done": "Priority changed"});
                    ((*label).to_owned(), "patch", data)
                })
                .collect(),
        ),
        _ => (
            "Snooze Task",
            SNOOZES
                .iter()
                .map(|(value, label)| {
                    let path = format!("/planner/task/{path}/snooze?snoozeOption={value}&relativeFrom=null");
                    ((*label).to_owned(), "plan", plan(path, "Task snoozed"))
                })
                .collect(),
        ),
    };
    let rows = choices
        .into_iter()
        .enumerate()
        .map(|(index, (label, verb, data))| {
            let ids = vec![view.action(heading, verb, data)];
            ui::list_item(&format!("c-{index}"), &label, "", None, ids)
        })
        .collect();
    let children = vec![ui::section(&title, rows)];
    let root = ui::node("List", json!({"searchBarPlaceholder": heading, "backActionId": back}), children);
    shared::finish(view, state, heading, root)
}

// ---------------------------------------------------------------- task form

fn evening(day: chrono::NaiveDate) -> Option<DateTime<Local>> {
    shared::on_wall(day.and_time(NaiveTime::from_hms_opt(18, 0, 0)?))
}

/// The account's defaults, overruled by what the interpreter understood.
fn new_form(user: &Value, title: &str, details: &Value, schemes: &[Value], now: DateTime<Local>) -> Value {
    let defaults = &user["features"]["taskSettings"]["defaults"];
    let understood = details["durationTimeChunks"].as_i64().filter(|n| *n > 0);
    let length = |key: &str| {
        let chunks = understood.or_else(|| defaults[key].as_i64().filter(|n| *n > 0)).unwrap_or(1);
        duration(chunks.clamp(1, 10_000) * BLOCK)
    };
    let days = defaults["dueInDays"].as_i64().filter(|n| (1..=3650).contains(n));
    let delay = defaults["delayedStartInMinutes"].as_i64().filter(|n| (1..=525_600).contains(n));
    let due = shared::local(ui::text(details, "due"))
        .or_else(|| evening(now.date_naive() + Duration::days(days?)));
    let start = shared::local(ui::text(details, "snoozeUntil"))
        .or_else(|| Some(now + Duration::minutes(delay?)));
    let personal = details["personal"] == true;
    let scheme = schemes
        .iter()
        .find(|s| personal && s["policyType"] == "PERSONAL")
        .or(schemes.first())
        .map(|s| plain(&s["id"]))
        .unwrap_or_default();
    json!({
        "title": title,
        "priority": "P2",
        "timeNeeded": length("timeChunksRequired"),
        "durationMin": length("minChunkSize"),
        "durationMax": length("maxChunkSize"),
        "timePolicy": scheme,
        "snoozeUntil": start.map(stamp).unwrap_or_default(),
        "due": due.map(stamp).unwrap_or_default(),
        "notes": "",
        "onDeck": defaults["onDeck"] == true,
    })
}

/// Hours a task can use: working hours first, then personal, then the rest.
fn usable_schemes(mut all: Vec<Value>) -> Vec<Value> {
    all.retain(|s| list(&s["features"]).iter().any(|f| f == "TASK_ASSIGNMENT"));
    all.sort_by_key(|s| match ui::text(s, "title") {
        "Working Hours" => 0,
        "Personal Hours" => 1,
        _ => 2,
    });
    all
}

async fn show_form(api: &Api, state: &mut Value) -> Result<Value, String> {
    if state["user"].is_null() {
        state["user"] = api.user().await?;
    }
    let user = state["user"].clone();
    let assistant = is_assistant(&user);
    if !assistant && state["schemes"].is_null() {
        state["schemes"] = Value::Array(usable_schemes(api.rows("/timeschemes").await?));
    }
    let schemes = state["schemes"].clone();
    let schemes = list(&schemes);
    if state["form"].is_null() {
        let draft = state["draft"].take();
        state["form"] = new_form(&user, ui::text(&draft, "title"), &draft["details"], schemes, Local::now());
    }
    let form = state["form"].clone();
    let text = |key: &str| ui::text(&form, key);
    let mut view = ui::View::default();
    let ids = [view.submit("Create Task", "create", Value::Null)];
    let input = |id: &str, title: &str, hint: &str| shared::input("Form.TextField", id, title, text(id), hint);
    let date = |id: &str, title: &str| shared::input("Form.DatePicker", id, title, text(id), "YYYY-MM-DD HH:MM");
    let mut fields = vec![shared::required(input("title", "Title", "What needs doing"))];
    if has_priorities(&user) {
        let options = PRIORITIES.map(|(value, title)| (value.to_owned(), title.to_owned()));
        fields.push(shared::choice("priority", "Priority", text("priority"), None, options));
    }
    fields.push(shared::required(input("timeNeeded", "Time Needed", "1h 30m")));
    if !assistant {
        fields.push(shared::required(input("durationMin", "Shortest Session", "30m")));
        fields.push(shared::required(input("durationMax", "Longest Session", "2h")));
        let options: Vec<(String, String)> = schemes
            .iter()
            .map(|s| (plain(&s["id"]), ui::clean_line(ui::text(s, "title"), 120)))
            .collect();
        fields.push(shared::choice("timePolicy", "Hours", text("timePolicy"), None, options));
    }
    fields.push(date("snoozeUntil", "Start After"));
    fields.push(date("due", "Due"));
    fields.push(shared::input("Form.TextArea", "notes", "Notes", text("notes"), "Optional"));
    if !assistant && has_priorities(&user) {
        fields.push(ui::node(
            "Form.Checkbox",
            json!({"id": "onDeck", "title": "Up Next", "label": "Work on this first",
                   "defaultValue": form["onDeck"] == true}),
            vec![],
        ));
    }
    let mut props = json!({"actionIds": ids});
    if state["home"] == "quick" {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let root = ui::node("Form", props, fields);
    Ok(shared::finish(view, state, "Create Task", root))
}

fn optional_time(form: &Value, key: &str, what: &str) -> Result<Option<String>, String> {
    match ui::text(form, key).trim() {
        "" => Ok(None),
        text => shared::typed_moment(text)
            .map(|at| Some(shared::iso(at)))
            .ok_or_else(|| format!("Enter \"{what}\" as YYYY-MM-DD HH:MM")),
    }
}

/// The request for the form: its path and body.
fn task_request(form: &Value, user: &Value, schemes: &[Value]) -> Result<(&'static str, Value), String> {
    let title = ui::text(form, "title").trim();
    if title.is_empty() {
        return Err("Enter a title".into());
    }
    let needed = blocks(ui::text(form, "timeNeeded"), "Time needed")?;
    let start = optional_time(form, "snoozeUntil", "Start After")?;
    let due = optional_time(form, "due", "Due")?;
    let notes = ui::text(form, "notes");
    let mut body;
    let path = if is_assistant(user) {
        body = json!({"title": title, "estimateMinutes": needed * BLOCK, "priority": form["priority"]});
        if !notes.trim().is_empty() {
            body["description"] = json!(notes);
        }
        for (key, value) in [("startDate", start), ("dueDate", due)] {
            if let Some(value) = value {
                body[key] = json!(value);
            }
        }
        "/reclaim-tasks"
    } else {
        let shortest = blocks(ui::text(form, "durationMin"), "The shortest session")?;
        let longest = blocks(ui::text(form, "durationMax"), "The longest session")?;
        if shortest > longest {
            return Err("The shortest session is longer than the longest one".into());
        }
        let chosen = plain(&form["timePolicy"]);
        let scheme = schemes.iter().find(|s| plain(&s["id"]) == chosen).ok_or("Choose the hours for this task")?;
        let work = scheme["taskCategory"] == "WORK";
        let private = user["features"]["taskSettings"]["defaults"]["alwaysPrivate"] == true;
        body = json!({
            "eventCategory": if work { "WORK" } else { "PERSONAL" },
            "timeSchemeId": scheme["id"],
            "title": title,
            "timeChunksRequired": needed,
            "minChunkSize": shortest,
            "maxChunkSize": longest,
            "notes": notes,
            "alwaysPrivate": private,
        });
        if has_priorities(user) {
            body["priority"] = form["priority"].clone();
            body["onDeck"] = json!(form["onDeck"] == true);
        }
        for (key, value) in [("snoozeUntil", start), ("due", due)] {
            if let Some(value) = value {
                body[key] = json!(value);
            }
        }
        "/tasks"
    };
    Ok((path, body))
}

async fn create(ctx: &ExtensionContext, api: &Api, state: &mut Value) -> Result<Value, String> {
    let (path, body) = task_request(&state["form"], &state["user"], list(&state["schemes"]))?;
    let created = api.post(path, Some(body)).await?;
    let link = if is_assistant(&state["user"]) {
        web::safe_link(ui::text(&created["link"], "url"))
    } else {
        let id = plain(&created["id"]);
        (!id.is_empty()).then(|| format!("{APP}/tasks/{}", shared::segment(&id)))
    };
    // The task exists now: a clipboard problem must not look like a failed save.
    let copied = match &link {
        Some(link) => ui::copy_text(ctx, link, "").await.is_ok(),
        None => false,
    };
    let title = ui::clean_line(ui::text(&state["form"], "title"), 200);
    state["form"] = Value::Null;
    state["screen"] = json!("created");
    let mut view = ui::View::default();
    let mut ids = vec![];
    if let Some(link) = &link {
        ids.push(view.action("Open Task in Browser", "open", link.as_str()));
        ids.push(view.action("Copy Task Link", "copy", link.as_str()));
    }
    ids.push(view.action("Create Another Task", "another", Value::Null));
    let note = if copied { "Its link is in your clipboard." } else { "Reclaim plans it into your calendar." };
    let markdown = format!("# Task created\n\n**{}**\n\n{note}", ui::escape_markdown(&title));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    let reply = shared::finish(view, state, "Create Task", root);
    Ok(shared::with_toast(reply, true, "Task created", ""))
}

// ---------------------------------------------------------------- quick task

fn show_quick(state: &mut Value) -> Value {
    let query = ui::clean_line(ui::text(state, "query"), 1000);
    let mut view = ui::View::default();
    let mut children = vec![];
    let plans = list(&state["plans"]).to_vec();
    if !plans.is_empty() {
        let rows = plans
            .iter()
            .enumerate()
            .map(|(index, plan)| {
                let details = &plan["planDetails"];
                let title = ui::clean_line(ui::text(details, "title"), 300);
                let mut parts = vec![];
                if let Some(chunks) = details["durationTimeChunks"].as_i64().filter(|n| (1..=10_000).contains(n)) {
                    parts.push(duration(chunks * BLOCK));
                }
                if let Some(due) = shared::local(ui::text(details, "due")) {
                    parts.push(format!("due {}", due.format("%b %-d, %H:%M")));
                }
                let data = json!({"title": title, "details": details});
                let ids = vec![view.action("Review and Create", "draft", data)];
                ui::list_item(&format!("p-{index}"), &title, &parts.join(", "), None, ids)
            })
            .collect();
        children.push(ui::section("Understood as", rows));
    }
    if query.is_empty() {
        children.push(ui::empty(
            "List.EmptyView",
            "Describe a task",
            "For example: Prepare the board slides for 4h by Monday 10am. Then press Enter.",
            &[],
        ));
    } else {
        let ids = vec![
            view.action("Read This Text", "interpret", Value::Null),
            view.action("Fill In by Hand", "draft", json!({"title": query, "details": {}})),
        ];
        let row = ui::list_item("query", &shared::shorten(&query, 200), "Let Reclaim read this text", None, ids);
        children.push(ui::section("Your text", vec![row]));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Task, how long, and by when", "filtering": false,
               "__hasServerSearch": true}),
        children,
    );
    shared::finish(view, state, "Quick Task", root)
}

async fn interpret(api: &Api, state: &mut Value) -> Result<(), String> {
    let query = ui::text(state, "query").trim().to_owned();
    if query.is_empty() {
        return Err("Type what you want to do first".into());
    }
    let body = json!({"message": query, "category": "task"});
    let reply = api.post("/interpreter/message", Some(body)).await?;
    let plans: Vec<Value> = list(&reply["interpretedPlans"])
        .iter()
        .filter(|p| !ui::text(&p["planDetails"], "title").is_empty())
        .take(20)
        .cloned()
        .collect();
    if plans.is_empty() {
        return Err("Reclaim found no task in that text. Use Fill In by Hand instead.".into());
    }
    state["plans"] = Value::Array(plans);
    Ok(())
}

// ---------------------------------------------------------------- scheduling links

async fn show_links(api: &Api, state: &mut Value) -> Result<Value, String> {
    let (links, groups, user) =
        tokio::join!(api.rows("/scheduling-link"), api.rows("/scheduling-link/group"), api.user());
    let (links, groups, user) = (links?, groups?, user?);
    let share = user["features"]["schedulingLinks"]["shareTimesEnabled"] == true;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut row = |link: &Value, group: usize| {
        let id = plain(&link["id"]);
        let segment = |key: &str| shared::segment(ui::text(link, key));
        let url = format!("{APP}/m/{}/{}", segment("pageSlug"), segment("slug"));
        let personal = if share {
            let page = format!("{APP}/quick-forms/scheduling-links/{}/available-times", shared::segment(&id));
            view.action("Personalize and Share", "open", page)
        } else {
            view.action("Create One-Off Link", "derive", id.as_str())
        };
        let ids = vec![
            view.action("Copy Link", "copy", url.as_str()),
            personal,
            view.action("Open in Browser", "open", url.as_str()),
            refresh.clone(),
        ];
        let organizers = list(&link["organizers"]);
        let names: Vec<String> =
            organizers.iter().map(|o| ui::clean_line(ui::text(&o["organizer"], "name"), 100)).collect();
        let lengths: Vec<String> =
            list(&link["durations"]).iter().filter_map(Value::as_i64).map(duration).collect();
        let policy = organizers
            .iter()
            .find(|o| !user["id"].is_null() && plain(&o["organizer"]["userId"]) == plain(&user["id"]))
            .map(|o| ui::text(o, "timePolicyType"));
        let hours = match policy {
            None | Some("") => "Unknown",
            Some("WORK") => "Working Hours",
            Some("MEETING") => "Meeting Hours",
            Some("PERSONAL") => "Personal Hours",
            Some(_) => "Custom Hours",
        };
        let mut rows = vec![
            shared::label("Hours", hours),
            shared::label("Organizers", &names.join(", ")),
            shared::label("Duration", &lengths.join(", ")),
        ];
        if link["priority"] == "HIGH" {
            rows.push(shared::label("Priority", "High Priority"));
        }
        if link["enabled"] == false {
            rows.push(shared::label("Status", "Turned off"));
        }
        rows.push(shared::label("Link", &url));
        let title = ui::clean_line(ui::text(link, "title"), 200);
        let about = ui::escape_markdown(&ui::bounded(ui::text(link, "description"), 4000));
        let mut item = ui::list_item(&format!("l-{group}-{id}"), &title, "", None, ids);
        item["children"] = json!([shared::pane(&about, rows)]);
        item
    };
    let mut children = vec![];
    for (index, group) in groups.iter().enumerate() {
        let members = list(&group["linkIds"]);
        let rows: Vec<Value> =
            links.iter().filter(|l| members.contains(&l["id"])).take(ROWS).map(|l| row(l, index)).collect();
        if !rows.is_empty() {
            children.push(ui::section(&ui::clean_line(ui::text(group, "name"), 120), rows));
        }
    }
    let grouped = |link: &&Value| groups.iter().any(|g| list(&g["linkIds"]).contains(&link["id"]));
    let rest: Vec<Value> =
        links.iter().filter(|l| !grouped(l)).take(ROWS).map(|l| row(l, groups.len())).collect();
    if !rest.is_empty() {
        children.push(ui::section("Other", rest));
    }
    let detail = !children.is_empty();
    if !detail {
        let ids = [refresh, view.action("Open Reclaim", "open", format!("{APP}/scheduling-links"))];
        children.push(ui::empty("List.EmptyView", "No scheduling links", "Create one in Reclaim first.", &ids));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search scheduling links", "isShowingDetail": detail}),
        children,
    );
    Ok(shared::finish(view, state, "Scheduling Links", root))
}

// ---------------------------------------------------------------- menu

pub async fn menu(prefs: &Value) -> Menu {
    let calendar = json!({"id": "calendar", "title": "Open My Calendar", "commandName": "my-calendar"});
    let line = |text: &str| json!({"id": "state", "title": shared::shorten(text, 100), "enabled": false});
    let mut targets = HashMap::from([("reclaim".to_owned(), ("open".to_owned(), json!(APP)))]);
    let reclaim = json!({"id": "reclaim", "title": "Open Reclaim"});
    let quiet = |text: &str, tooltip: &str, targets| Menu {
        title: String::new(),
        tooltip: tooltip.into(),
        items: vec![line(text), calendar.clone(), reclaim.clone()],
        targets,
    };
    let Some(api) = Api::new(prefs) else {
        return quiet("Open My Calendar to connect Reclaim", "Reclaim is not connected", targets);
    };
    let (found, user, next, habits) = tokio::join!(
        api.events(2),
        api.user(),
        api.get("/moment/next"),
        api.rows("/smart-habits")
    );
    let (found, user) = match (found, user) {
        (Ok(found), Ok(user)) => (found, user),
        (Err(error), _) | (_, Err(error)) => {
            return quiet(&error, "Reclaim could not be reached", targets)
        }
    };
    let habits = habits.unwrap_or_default();
    let now = Local::now();
    let declined = user["settings"]["showDeclinedEvents"] == true;
    let shown: Vec<Value> = found.iter().filter(|e| events::in_menu(e, declined)).cloned().collect();
    // The host accepts 128 items: up to 16 events with their actions fit.
    let count = ui::text(prefs, "upcomingEventsCount").trim().parse::<usize>().ok().filter(|n| *n > 0);
    let count = count.unwrap_or(5).min(12);
    let mut items = vec![];
    for (title, events) in events::sections(&shown, now) {
        let (heading, limit) = match title {
            "Now" => ("Now", 4),
            "Today" => ("Upcoming events", count),
            _ => continue,
        };
        items.push(json!({"id": format!("h-{}", items.len()), "kind": "section", "title": heading}));
        for event in events.into_iter().take(limit) {
            let Some(span) = events::span(event) else { continue };
            let index = items.len();
            let mut children = vec![];
            for (number, step) in events::steps(event, &user, &habits, &api.base, now).into_iter().enumerate() {
                let id = format!("e-{index}-{number}");
                children.push(json!({"id": id, "title": step.title}));
                targets.insert(id, (step.verb.to_owned(), step.data));
            }
            let clock = events::clock(span.start, day_clock(&user));
            let name = shared::shorten(&events::title(event), 60);
            items.push(json!({"id": format!("e-{index}"), "kind": "submenu",
                              "title": format!("{clock}  {name}"), "items": children}));
        }
    }
    let next = match &next {
        Ok(reply) => reply["event"].is_object().then_some(&reply["event"]),
        // Without that answer the next event of the list is the best guess.
        Err(_) => shown
            .iter()
            .filter(|e| events::span(e).is_some_and(|s| s.end > now))
            .min_by_key(|e| shared::local(ui::text(e, "eventStart"))),
    };
    let headline = events::headline(&shown, next, prefs["showNowEvent"] == true, now);
    let (title, tooltip) = match headline {
        Some(event) => {
            let name = events::title(event);
            let start = shared::local(ui::text(event, "eventStart"));
            let current = events::span(event).is_some_and(|s| events::is_now(&s, now));
            let (word, far) = match start {
                Some(start) if !current => ("Next", format!(" {}", events::distance(start, now))),
                _ => ("Now", String::new()),
            };
            (
                format!("{word}: {}{far}", shared::shorten(&name, 18)),
                format!("{word}: {}{far}", shared::shorten(&name, 80)),
            )
        }
        None => ("No upcoming events".into(), "No upcoming events".into()),
    };
    if items.is_empty() {
        items.push(line("Nothing more today"));
    }
    items.extend([json!({"id": "links", "kind": "separator", "title": ""}), calendar, reclaim]);
    Menu { title, tooltip, items, targets }
}

pub async fn menu_action(prefs: &Value, verb: &str, data: &Value) -> Result<(), String> {
    let api = Api::new(prefs).ok_or("Reclaim is not connected")?;
    if verb == "plan" {
        api.post(ui::text(data, "path"), None).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- commands

const SETUP: &str = "Add your Reclaim API key in the settings. Create one in Reclaim under Settings, \
                     Integrations and API.";

async fn show(api: &Api, state: &mut Value) -> Value {
    let result = match ui::text(state, "screen") {
        "pick" => return show_picker(state),
        "quick" => return show_quick(state),
        "form" => show_form(api, state).await,
        "links" => show_links(api, state).await,
        "tasks" => show_tasks(api, state).await,
        _ => show_calendar(api, state).await,
    };
    result.unwrap_or_else(|error| shared::problem(state, "Could not load Reclaim", &error))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if !matches!(op, RUN | ACTION | SEARCH) {
        return Ok(sdk::unchanged());
    }
    let action = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &action {
        if let Some(done) = shared::common(ctx, verb, data).await {
            return done;
        }
    }
    let Some(api) = Api::new(&payload["preferences"]) else {
        state["screen"] = Value::Null;
        return Ok(shared::setup(state, "Reclaim", SETUP, Some(KEYS)));
    };
    if state["screen"].is_null() {
        let home = match command {
            "quick-task" => "quick",
            "task-form" => "form",
            "scheduling-links" => "links",
            "list-tasks" => "tasks",
            _ => "calendar",
        };
        state["home"] = json!(home);
        state["screen"] = json!(home);
    }
    if command == "quick-task" && op != ACTION {
        let query = ui::bounded(ui::text(payload, "searchText"), 4000);
        if state["query"] != query.as_str() {
            state["plans"] = Value::Null;
        }
        state["query"] = json!(query);
        if op == SEARCH && state["screen"] != "quick" {
            return Ok(sdk::unchanged());
        }
    } else if op == SEARCH {
        return Ok(sdk::unchanged());
    }
    let Some((verb, data)) = action else {
        return Ok(show(&api, state).await);
    };
    let home = state["home"].clone();
    let mut outcome: Option<Result<String, String>> = None;
    let done = || ui::text(&data, "done").to_owned();
    match verb.as_str() {
        "plan" => outcome = Some(api.post(ui::text(&data, "path"), None).await.map(|_| done())),
        "patch" | "pool" => {
            let pool = if verb == "pool" { "reclaim-tasks" } else { "tasks" };
            let path = format!("/{pool}/{}", shared::segment(ui::text(&data, "id")));
            outcome = Some(api.call(Method::PATCH, &path, Some(data["body"].clone())).await.map(|_| done()));
        }
        "due" => {
            let typed = ui::text(&payload["formValues"], "due");
            let Some(due) = shared::typed_moment(typed) else {
                return Ok(ui::toast("Due date not set", "Enter it as YYYY-MM-DD HH:MM", false));
            };
            let path = format!("/tasks/{}", shared::segment(data.as_str().unwrap_or_default()));
            let body = json!({"due": shared::iso(due)});
            match api.call(Method::PATCH, &path, Some(body)).await {
                Ok(_) => outcome = Some(Ok("Due date set".into())),
                // The form stays with what was typed.
                Err(error) => return Ok(ui::toast("Due date not set", &error, false)),
            }
        }
        "pick" => {
            state["pick"] = data.clone();
            state["screen"] = json!("pick");
        }
        "back" => {
            state["screen"] = home.clone();
            state["form"] = Value::Null;
        }
        "filter" => state["filter"] = payload["formValues"]["value"].clone(),
        "interpret" => {
            if let Err(error) = interpret(&api, state).await {
                let reply = show_quick(state);
                return Ok(shared::with_toast(reply, false, "Not understood", &error));
            }
        }
        "draft" => {
            state["draft"] = data.clone();
            state["form"] = Value::Null;
            state["screen"] = json!("form");
        }
        "another" => {
            state["form"] = Value::Null;
            state["plans"] = Value::Null;
            state["screen"] = home.clone();
        }
        "create" => {
            if let Some(values) = payload["formValues"].as_object() {
                for (key, value) in values {
                    state["form"][key] = value.clone();
                }
            }
            return Ok(match create(ctx, &api, state).await {
                Ok(reply) => reply,
                Err(error) => {
                    let form = show(&api, state).await;
                    shared::with_toast(form, false, "Task not created", &error)
                }
            });
        }
        "derive" => {
            let body = json!({"parentId": data});
            let link = api.post("/scheduling-link/derivative", Some(body)).await.and_then(|link| {
                let id = plain(&link["id"]);
                (!id.is_empty())
                    .then(|| format!("{APP}/scheduling-links?personalize={}", shared::segment(&id)))
                    .ok_or_else(|| "Reclaim created no usable link".into())
            });
            return match link {
                Ok(link) => ui::open_url(ctx, &link).await,
                Err(error) => Ok(ui::toast("Could not create the link", &error, false)),
            };
        }
        _ => {}
    }
    if outcome.as_ref().is_some_and(Result::is_ok) && state["screen"] == "pick" {
        state["screen"] = home;
    }
    if outcome.is_some() {
        crate::tray::wake();
    }
    let reply = show(&api, state).await;
    Ok(match outcome {
        None => reply,
        Some(Ok(done)) => shared::with_toast(reply, true, &done, ""),
        Some(Err(error)) => shared::with_toast(reply, false, "Reclaim did not do that", &error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_read_and_written() {
        for (text, expected) in [
            ("90", Some(90)), ("1h 30m", Some(90)), ("1h30m", Some(90)), ("1.5h", Some(90)), ("1,5 h", Some(90)),
            ("45 min", Some(45)), ("2 days", Some(2880)), ("1w", Some(10_080)), ("2 hours", Some(120)),
            ("", None), ("0", None), ("soon", None), ("1h 30", None), ("час", None), ("🎉", None), ("h", None),
            ("-15", None), ("1..5h", None),
        ] {
            assert_eq!(minutes(text), expected, "{text}");
        }
        assert_eq!(minutes(&"1h".repeat(1000)), None);
        for (minutes, text) in [(15, "15m"), (60, "1h"), (105, "1h 45m"), (0, "0m")] {
            assert_eq!(duration(minutes), text);
        }
        assert_eq!(blocks("1h", "x"), Ok(4));
        assert!(blocks("20m", "Time needed").unwrap_err().contains("multiple of 15"));
    }

    fn form() -> Value {
        json!({"title": " Отчёт ", "priority": "P1", "timeNeeded": "1h", "durationMin": "30m",
               "durationMax": "1h", "timePolicy": "s1", "snoozeUntil": "", "due": "2026-03-05 18:00",
               "notes": "n", "onDeck": true})
    }

    #[test]
    fn a_classic_task_uses_blocks_and_hours() {
        let schemes = [json!({"id": "s1", "taskCategory": "PERSONAL"})];
        let user = json!({"features": {"scheduler": 15}});
        let (path, body) = task_request(&form(), &user, &schemes).unwrap();
        assert_eq!(path, "/tasks");
        assert_eq!((&body["timeChunksRequired"], &body["minChunkSize"], &body["maxChunkSize"]), (&json!(4), &json!(2), &json!(4)));
        assert_eq!((&body["eventCategory"], &body["priority"], &body["title"]), (&json!("PERSONAL"), &json!("P1"), &json!("Отчёт")));
        assert!(body.get("snoozeUntil").is_none() && body["due"].is_string());
        let (_, body) = task_request(&form(), &json!({}), &schemes).unwrap();
        assert!(body.get("priority").is_none());
    }

    #[test]
    fn a_pool_task_is_simpler() {
        let user = json!({"features": {"assistant": {"enabled": true}}});
        let (path, body) = task_request(&form(), &user, &[]).unwrap();
        assert_eq!((path, &body["estimateMinutes"]), ("/reclaim-tasks", &json!(60)));
        assert!(body.get("timeSchemeId").is_none() && body["dueDate"].is_string());
        assert_eq!(pool_id(&json!({"id": "RECLAIM:96304"})), "96304");
        assert_eq!(pool_id(&json!({"id": 5})), "5");
    }

    #[test]
    fn mistakes_in_the_form_are_explained() {
        let schemes = [json!({"id": "s1"})];
        for (key, value, part) in [
            ("title", " ", "title"),
            ("timeNeeded", "20m", "multiple"),
            ("durationMin", "2h", "longest"),
            ("due", "friday", "Due"),
            ("timePolicy", "gone", "hours"),
        ] {
            let mut form = form();
            form[key] = json!(value);
            let error = task_request(&form, &json!({}), &schemes).unwrap_err();
            assert!(error.contains(part), "{key}: {error}");
        }
    }

    #[test]
    fn understood_details_overrule_the_defaults() {
        let user = json!({"features": {"taskSettings": {"defaults":
            {"timeChunksRequired": 4, "minChunkSize": 2, "maxChunkSize": 8, "dueInDays": 3, "onDeck": true}}}});
        let schemes = usable_schemes(vec![
            json!({"id": "x", "title": "Focus", "features": ["TASK_ASSIGNMENT"]}),
            json!({"id": "n", "title": "Meetings", "features": []}),
            json!({"id": "p", "title": "Personal Hours", "policyType": "PERSONAL", "features": ["TASK_ASSIGNMENT"]}),
            json!({"id": "w", "title": "Working Hours", "features": ["TASK_ASSIGNMENT"]}),
        ]);
        assert_eq!(schemes.iter().map(|s| ui::text(s, "id")).collect::<Vec<_>>(), ["w", "p", "x"]);
        let now = shared::typed_moment("2026-03-05 09:00").unwrap();
        let plain = new_form(&user, "A", &Value::Null, &schemes, now);
        assert_eq!((&plain["timeNeeded"], &plain["durationMax"], &plain["timePolicy"]), (&json!("1h"), &json!("2h"), &json!("w")));
        assert_eq!((&plain["due"], &plain["snoozeUntil"]), (&json!("2026-03-08 18:00"), &json!("")));
        let details = json!({"durationTimeChunks": 6, "personal": true});
        let told = new_form(&user, "A", &details, &schemes, now);
        assert_eq!((&told["timeNeeded"], &told["durationMin"], &told["timePolicy"]), (&json!("1h 30m"), &json!("1h 30m"), &json!("p")));
        // Nothing configured: one block, no dates.
        let bare = new_form(&Value::Null, "", &Value::Null, &[], now);
        assert_eq!((&bare["timeNeeded"], &bare["due"]), (&json!("15m"), &json!("")));
    }

    #[test]
    fn tasks_show_what_matters() {
        let open = json!({"status": "NEW", "atRisk": true, "onDeck": true, "priority": "P1", "timeChunksRemaining": 6});
        assert_eq!(
            json!(task_accessories(&open, true)),
            json!([{"tag": "At risk"}, {"tag": "Up Next"}, {"text": "Critical"}, {"text": "1h 30m left"}])
        );
        assert_eq!(json!(task_accessories(&open, false)), json!([{"tag": "At risk"}, {"text": "1h 30m left"}]));
        let done = json!({"status": "ARCHIVED", "atRisk": true, "timeChunksSpent": 4});
        assert_eq!(json!(task_accessories(&done, true)), json!([{"text": "1h spent"}]));
        assert!(task_accessories(&json!({}), true).is_empty());
    }
}
