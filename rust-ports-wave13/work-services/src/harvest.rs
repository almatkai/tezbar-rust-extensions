//! Harvest: the day's timesheet, a form for entries, favorites, and the running timer.
mod time;

use crate::{
    shared::{self, list, plain, ACTION, RUN},
    tray::{self, Menu},
};
use chrono::{Duration, Local, NaiveDate, NaiveTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const API: &str = "https://api.harvestapp.com/v2";
const TOKENS: &str = "https://id.getharvest.com/developers";
const FAVORITES: &str = "favorites";
const LAST: &str = "last-project";
const PAGES: usize = 40;
const STATUS_FILE: &str = "currentTimer.json";

// ---------------------------------------------------------------- service

struct Api {
    token: String,
    account: String,
}

/// The user's id and company, kept in memory for one account.
static ACCOUNT: Mutex<Option<(String, String, Value, Value)>> = Mutex::const_new(None);

impl Api {
    fn new(prefs: &Value) -> Option<Self> {
        let read = |name: &str| ui::text(prefs, name).trim().to_owned();
        let api = Self { token: read("token"), account: read("accountID") };
        (!api.token.is_empty() && !api.account.is_empty()).then_some(api)
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let mut request = web::Request::new(method, format!("{API}{path}"))
            .bearer(&self.token)
            .header("Harvest-Account-Id", self.account.as_str());
        if let Some(body) = body {
            request.body = web::Body::Json(body);
        }
        let reply = request.send().await?;
        if reply.ok() {
            return if reply.body.is_empty() { Ok(Value::Null) } else { reply.json() };
        }
        let body = reply.json().unwrap_or_default();
        let told = [ui::text(&body, "message"), ui::text(&body, "error_description")]
            .into_iter()
            .find(|m| !m.is_empty())
            .unwrap_or_default();
        Err(match reply.status {
            401 => "Harvest rejected the token or the account ID. Check both in the extension settings.".into(),
            429 => match body["retry_after"].as_u64() {
                Some(wait) => format!("Harvest is limiting requests. Try again in {wait} seconds."),
                None => reply.success().err().unwrap_or_default(),
            },
            400..=499 if !told.is_empty() => shared::scrub(told, &self.token),
            _ => reply.success().err().unwrap_or_default(),
        })
    }

    async fn pages(&self, path: &str, query: &str, key: &str) -> Result<Vec<Value>, String> {
        let mut all = vec![];
        for page in 1..=PAGES {
            let body = self.call(Method::GET, &format!("{path}?{query}&page={page}"), None).await?;
            let rows = body[key].as_array().ok_or("Harvest sent an unexpected answer")?;
            all.extend(rows.iter().cloned());
            if body["next_page"].is_null() {
                return Ok(all);
            }
        }
        Err("Harvest returned too many results to show".into())
    }

    /// The user's id and the company settings.
    async fn account(&self) -> Result<(String, Value), String> {
        let mut known = ACCOUNT.lock().await;
        if let Some((token, account, id, company)) = known.as_ref() {
            if *token == self.token && *account == self.account {
                return Ok((plain(id), company.clone()));
            }
        }
        let (me, company) = tokio::join!(
            self.call(Method::GET, "/users/me", None),
            self.call(Method::GET, "/company", None)
        );
        let (me, company) = (me?, company?);
        if plain(&me["id"]).is_empty() {
            return Err("Harvest sent an unexpected answer".into());
        }
        *known = Some((self.token.clone(), self.account.clone(), me["id"].clone(), company.clone()));
        Ok((plain(&me["id"]), company))
    }

    async fn entries(&self, user: &str, day: NaiveDate) -> Result<Vec<Value>, String> {
        let user = shared::segment(user);
        self.pages("/time_entries", &format!("user_id={user}&from={day}&to={day}"), "time_entries").await
    }

    /// The running entry of any day: a timer that passed midnight belongs to yesterday.
    async fn running(&self, user: &str) -> Result<Option<Value>, String> {
        let query = format!("user_id={}&is_running=true", shared::segment(user));
        Ok(self.pages("/time_entries", &query, "time_entries").await?.into_iter().next())
    }

    async fn change(&self, id: &str, verb: &str) -> Result<Value, String> {
        let path = format!("/time_entries/{}/{verb}", shared::segment(id));
        self.call(Method::PATCH, &path, None).await
    }

    /// Stops the running timer, if there is one.
    async fn stop_running(&self) -> Result<Option<Value>, String> {
        let (user, _) = self.account().await?;
        let Some(entry) = self.running(&user).await? else { return Ok(None) };
        self.change(&plain(&entry["id"]), "stop").await?;
        Ok(Some(entry))
    }

    async fn projects(&self) -> Result<Vec<Value>, String> {
        self.pages("/users/me/project_assignments", "is_active=true", "project_assignments").await
    }

    /// Stops the running timer and starts a new one.
    async fn start_new(&self, body: Value) -> Result<Value, String> {
        let stopped = self.stop_running().await?.is_some();
        self.call(Method::POST, "/time_entries", Some(body)).await.map_err(|error| {
            if stopped {
                format!("The running timer was stopped, but the new one did not start. {error}")
            } else {
                error
            }
        })
    }
}

fn hours_minutes(prefs: &Value, company: &Value) -> bool {
    match ui::text(prefs, "timeFormat") {
        "hours_minutes" => true,
        "decimal" => false,
        _ => company["time_format"] == "hours_minutes",
    }
}

fn name(entry: &Value, part: &str) -> String {
    ui::clean_line(ui::text(&entry[part], "name"), 200)
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

// ---------------------------------------------------------------- timesheet

fn sort(entries: &mut [Value], order: &str) {
    let Some((key, direction)) = order.split_once('-') else { return };
    let field = if key == "created" { "created_at" } else { "updated_at" };
    entries.sort_by_key(|entry| (shared::local(ui::text(entry, field)), entry["is_running"] == true));
    if direction == "desc" {
        entries.reverse();
    }
}

struct Sheet<'a> {
    day: NaiveDate,
    today: NaiveDate,
    task_first: bool,
    hours_minutes: bool,
    general: &'a [String],
}

fn entry_row(view: &mut ui::View, entry: &Value, sheet: &Sheet) -> Value {
    let id = plain(&entry["id"]);
    let running = entry["is_running"] == true;
    let (project, task, client) = (name(entry, "project"), name(entry, "task"), name(entry, "client"));
    let notes = ui::clean_line(ui::text(entry, "notes"), 500);
    let mut ids = vec![];
    if running {
        ids.push(view.action("Stop Timer", "stop", id.as_str()));
    } else if sheet.day == sheet.today {
        ids.push(view.action("Start Timer", "start", id.as_str()));
    }
    if sheet.day != sheet.today {
        ids.push(view.action("Start on Today", "today", entry.clone()));
        if !running {
            let title = format!("Start on {}", sheet.day.format("%A"));
            ids.push(view.action(&title, "start", id.as_str()));
        }
    }
    ids.push(view.action("Edit Time Entry", "edit", entry.clone()));
    ids.push(view.action("Duplicate Time Entry", "duplicate", entry.clone()));
    let label = format!("{project}, {task}");
    let delete = view.action("Delete Time Entry", "delete", json!({"id": id, "label": label}));
    shared::destructive(view, &delete);
    ids.push(delete);
    ids.extend(sheet.general.iter().cloned());
    let (title, other) = if sheet.task_first { (&task, &project) } else { (&project, &task) };
    let mut item = ui::list_item(&format!("e-{id}"), title, &notes, None, ids);
    let amount = time::format(time::hours(entry, Utc::now()), sheet.hours_minutes);
    let mut accessories = vec![json!({"text": other}), json!({"text": client})];
    if running {
        accessories.push(json!({"tag": "Running"}));
    }
    accessories.push(json!({"tag": amount}));
    item["props"]["accessories"] = json!(accessories);
    item["props"]["keywords"] = json!([notes, client, other]);
    item
}

fn sheet_day(state: &Value) -> NaiveDate {
    shared::typed_day(ui::text(state, "day")).unwrap_or_else(today)
}

async fn show_sheet(api: &Api, payload: &Value, state: &mut Value) -> Result<Value, String> {
    let (user, company) = api.account().await?;
    let day = sheet_day(state);
    let today = today();
    let (entries, running) = tokio::join!(api.entries(&user, day), api.running(&user));
    let (mut entries, running) = (entries?, running?);
    let order = shared::pref(payload, "sortBy");
    sort(&mut entries, if order.is_empty() { "updated-desc" } else { &order });
    let earlier = running
        .filter(|r| day == today && !entries.iter().any(|entry| entry["id"] == r["id"]));

    let mut view = ui::View::default();
    let mut general = vec![view.action("New Time Entry", "new", Value::Null)];
    shared::shortcut(&mut view, &general[0], "n", &["cmd"]);
    let site = web::safe_link(ui::text(&company, "base_uri"))
        .map_or_else(|| "https://www.getharvest.com".into(), |base| format!("{}/time/week", base.trim_end_matches('/')));
    general.push(view.action("Open Harvest Website", "open", site));
    general.push(view.action("Previous Day", "day", (day - Duration::days(1)).to_string()));
    general.push(view.action("Next Day", "day", (day + Duration::days(1)).to_string()));
    if day != today {
        general.push(view.action("Back to Today", "day", today.to_string()));
    }
    general.push(view.action("Refresh", "refresh", Value::Null));

    let hours_minutes = hours_minutes(&payload["preferences"], &company);
    let sheet = Sheet {
        day,
        today,
        task_first: shared::pref(payload, "titleDisplay") == "task",
        hours_minutes,
        general: &general,
    };
    let mut children = vec![];
    if let Some(entry) = earlier {
        let since = shared::typed_day(ui::text(&entry, "spent_date"))
            .map_or_else(|| "an earlier day".into(), |d| shared::day_name(d, today));
        let row = entry_row(&mut view, &entry, &sheet);
        children.push(ui::section(&format!("Still running from {since}"), vec![row]));
    }
    let title = format!("{}'s Timesheet", shared::day_name(day, today));
    if entries.is_empty() && children.is_empty() {
        children.push(ui::empty(
            "List.EmptyView",
            "No time entries",
            &format!("Nothing is tracked for {}.", shared::day_name(day, today).to_lowercase()),
            &general,
        ));
    } else {
        let total = time::format(time::total(&entries, Utc::now()), hours_minutes);
        let rows = entries.iter().map(|entry| entry_row(&mut view, entry, &sheet)).collect();
        let mut section = ui::section(&format!("{}: {total}", shared::day_name(day, today)), rows);
        section["props"]["subtitle"] = json!(total);
        children.push(section);
    }
    let mut props = json!({"searchBarPlaceholder": "Filter time entries", "actionIds": general});
    if state["home"] == "favorites" {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let root = ui::node("List", props, children);
    Ok(shared::finish(view, state, &title, root))
}

// ---------------------------------------------------------------- entry and favorite form

/// The form for a new entry, an edited one, or a copy.
fn form_for(entry: Option<&Value>, day: NaiveDate, keep_id: bool, hours_minutes: bool) -> Value {
    let Some(entry) = entry else {
        return json!({"kind": "entry", "spent_date": day.to_string()});
    };
    let hours = time::format(time::hours(entry, Utc::now()), hours_minutes);
    json!({
        "kind": "entry",
        "id": if keep_id { json!(plain(&entry["id"])) } else { Value::Null },
        "running": entry["is_running"],
        "project_id": plain(&entry["project"]["id"]),
        "project_name": name(entry, "project"),
        "task_id": plain(&entry["task"]["id"]),
        "task_name": name(entry, "task"),
        "notes": ui::text(entry, "notes"),
        "hours": hours,
        "hours_shown": hours,
        "started_time": ui::text(entry, "started_time"),
        "ended_time": ui::text(entry, "ended_time"),
        "spent_date": if keep_id { entry["spent_date"].clone() } else { json!(day.to_string()) },
    })
}

/// Project options by client, both in alphabetical order.
fn project_options(projects: &[Value], form: &Value, with_client: bool) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<(String, String)>)> = vec![];
    for assignment in projects {
        let client = name(assignment, "client");
        let project = &assignment["project"];
        let code = ui::clean_line(ui::text(project, "code"), 60);
        let mut title = name(assignment, "project");
        if !code.is_empty() {
            title = format!("[{code}] {title}");
        }
        if with_client {
            title = format!("{client}: {title}");
        }
        let row = (plain(&project["id"]), title);
        match groups.iter_mut().find(|(name, _)| *name == client) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((client, vec![row])),
        }
    }
    groups.sort_by_key(|(client, _)| client.to_lowercase());
    let mut sections: Vec<Value> = groups
        .into_iter()
        .map(|(client, mut rows)| {
            rows.sort_by_key(|(_, title)| title.to_lowercase());
            let rows = rows.iter().map(|(id, title)| shared::option(id, title)).collect();
            ui::node("Form.Dropdown.Section", json!({"title": client}), rows)
        })
        .collect();
    // An entry can belong to a project the user is no longer assigned to.
    let own = ui::text(form, "project_id");
    if !own.is_empty() && !projects.iter().any(|p| plain(&p["project"]["id"]) == own) {
        sections.insert(0, shared::option(own, ui::text(form, "project_name")));
    }
    sections
}

fn tasks_of(projects: &[Value], form: &Value) -> Vec<(String, String)> {
    let own = ui::text(form, "project_id");
    let assignment = projects.iter().find(|p| plain(&p["project"]["id"]) == own);
    let mut tasks: Vec<(String, String)> = list(assignment.map_or(&Value::Null, |a| &a["task_assignments"]))
        .iter()
        .filter(|t| t["is_active"] != false)
        .map(|t| (plain(&t["task"]["id"]), name(t, "task")))
        .collect();
    let task = ui::text(form, "task_id");
    let title = ui::text(form, "task_name");
    if !task.is_empty() && !title.is_empty() && !tasks.iter().any(|(id, _)| id == task) {
        tasks.insert(0, (task.to_owned(), title.to_owned()));
    }
    tasks
}

async fn show_form(
    ctx: &ExtensionContext,
    api: &Api,
    payload: &Value,
    state: &mut Value,
) -> Result<Value, String> {
    let (_, company) = api.account().await?;
    if state["projects"].as_array().is_none() {
        state["projects"] = Value::Array(api.projects().await?);
    }
    let projects = state["projects"].clone();
    let projects = list(&projects);
    let favorite = state["form"]["kind"] == "favorite";
    let editing = !state["form"]["id"].is_null();
    if projects.is_empty() && !editing {
        return Err("Harvest has no project assigned to you yet".into());
    }
    if ui::text(&state["form"], "project_id").is_empty() {
        let last = sdk::read_store(ctx, LAST).await.unwrap_or_default();
        let known = projects.iter().find(|p| plain(&p["project"]["id"]) == ui::text(&last, "projectId"));
        let first = known.is_none().then(|| first_project(projects)).flatten();
        if known.is_some() {
            state["form"]["project_id"] = last["projectId"].clone();
            state["form"]["task_id"] = last["taskId"].clone();
        } else if let Some(first) = first {
            state["form"]["project_id"] = json!(first);
        }
    }
    let tasks = tasks_of(projects, &state["form"]);
    if !tasks.iter().any(|(id, _)| id == ui::text(&state["form"], "task_id")) {
        state["form"]["task_id"] = json!(tasks.first().map(|(id, _)| id.as_str()).unwrap_or_default());
    }
    let form = state["form"].clone();
    let text = |key: &str| ui::text(&form, key);
    let stamps = company["wants_timestamp_timers"] == true;

    let mut view = ui::View::default();
    let pick_project = view.callback("project", Value::Null);
    let pick_task = view.callback("task", Value::Null);
    let submit = match (favorite, editing) {
        (true, true) => "Save Favorite",
        (true, false) => "Add Favorite",
        (false, true) => "Update Time Entry",
        (false, false) => "Save Time Entry",
    };
    let ids = vec![view.submit(submit, "save", Value::Null)];

    let mut fields = vec![];
    let assignment = projects.iter().find(|p| plain(&p["project"]["id"]) == text("project_id"));
    if payload["preferences"]["showClient"] == true {
        let client = assignment.map(|a| name(a, "client")).unwrap_or_default();
        fields.push(ui::node("Form.Description", json!({"title": "Client", "text": client}), vec![]));
    }
    let with_client = payload["preferences"]["showClientInProject"] == true;
    let mut project = shared::choice("project_id", "Project", text("project_id"), Some(&pick_project), []);
    project["children"] = Value::Array(project_options(projects, &form, with_client));
    fields.push(project);
    fields.push(shared::choice("task_id", "Task", text("task_id"), Some(&pick_task), tasks));
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    fields.push(shared::input("Form.TextArea", "notes", "Notes", text("notes"), "Optional"));
    if stamps && !favorite {
        fields.push(shared::input("Form.TextField", "started_time", "Start Time", text("started_time"), "Empty means now"));
        fields.push(shared::input("Form.TextField", "ended_time", "End Time", text("ended_time"), "Empty starts a timer"));
        let hint = "Like 8:30am or 17:45. An end before the start is on the next day.";
        fields.push(ui::node("Form.Description", json!({"title": "", "text": hint}), vec![]));
    } else if !stamps {
        let mut field = shared::input("Form.TextField", "hours", "Duration", text("hours"), "Empty starts a timer");
        if let Some(error) = form["hours_error"].as_str() {
            field["props"]["error"] = json!(error);
        }
        fields.push(field);
        let hint = "Like 1:30, 1.5, 45m, 1h30m, 1h + 15m, since 9am or until 5pm.";
        fields.push(ui::node("Form.Description", json!({"title": "", "text": hint}), vec![]));
    }
    if !favorite {
        fields.push(shared::required(shared::input(
            "Form.DatePicker",
            "spent_date",
            "Date",
            text("spent_date"),
            "YYYY-MM-DD",
        )));
    }
    let title = match (favorite, editing) {
        (true, true) => "Edit Favorite",
        (true, false) => "Add Favorite",
        (false, true) => "Edit Time Entry",
        (false, false) => "New Time Entry",
    };
    let mut props = json!({"actionIds": ids});
    if state["home"] != "form" {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let root = ui::node("Form", props, fields);
    Ok(shared::finish(view, state, title, root))
}

fn first_project(projects: &[Value]) -> Option<String> {
    projects
        .iter()
        .min_by_key(|p| (name(p, "client").to_lowercase(), name(p, "project").to_lowercase()))
        .map(|p| plain(&p["project"]["id"]))
}

/// Harvest reads clock times in the way the company writes them.
fn clock_text(typed: &str, company: &Value) -> Result<Option<(NaiveTime, String)>, String> {
    if typed.trim().is_empty() {
        return Ok(None);
    }
    let time = time::clock(typed).ok_or("Enter times like 8:30am or 17:45")?;
    let text = if company["clock"] == "24h" {
        time.format("%H:%M").to_string()
    } else {
        time.format("%-I:%M%P").to_string()
    };
    Ok(Some((time, text)))
}

struct Prepared {
    body: Value,
    day: NaiveDate,
    /// Minutes of a finished entry; `None` starts a timer.
    minutes: Option<i64>,
}

fn prepare(form: &Value, company: &Value, now: NaiveTime) -> Result<Prepared, String> {
    let number = |key: &str, message: &str| {
        plain(&form[key]).parse::<u64>().map_err(|_| message.to_owned())
    };
    let day = shared::typed_day(ui::text(form, "spent_date")).ok_or("Enter the date as YYYY-MM-DD")?;
    let notes = ui::text(form, "notes").trim();
    let editing = !form["id"].is_null();
    let mut body = json!({
        "project_id": number("project_id", "Choose a project")?,
        "task_id": number("task_id", "Choose a task")?,
        "spent_date": day.to_string(),
    });
    // While editing, empty notes clear the old ones.
    if editing || !notes.is_empty() {
        body["notes"] = json!(notes);
    }
    let mut minutes = None;
    if company["wants_timestamp_timers"] == true {
        let start = clock_text(ui::text(form, "started_time"), company)?;
        let end = clock_text(ui::text(form, "ended_time"), company)?;
        if let Some((_, text)) = &start {
            body["started_time"] = json!(text);
        }
        if let Some((_, text)) = &end {
            body["ended_time"] = json!(text);
        }
        minutes = end.map(|(end, _)| time::between(start.map_or(now, |(start, _)| start), end));
    } else {
        let typed = ui::text(form, "hours").trim();
        let untouched = editing && form["hours"] == form["hours_shown"];
        if !typed.is_empty() {
            let parsed = time::duration(typed, now).ok_or("Enter a duration like 1:30, 1h30m or 45m")?;
            minutes = Some(parsed);
            // The shown value is rounded: sending it back unchanged would alter the entry.
            if !untouched {
                body["hours"] = json!((parsed as f64 / 60.0 * 10_000.0).round() / 10_000.0);
            }
        }
    }
    Ok(Prepared { body, day, minutes })
}

/// `Ok(None)` when the user declined. Otherwise what happened, for the message.
async fn save_entry(
    ctx: &ExtensionContext,
    api: &Api,
    payload: &Value,
    state: &mut Value,
) -> Result<Option<String>, String> {
    let (_, company) = api.account().await?;
    let form = state["form"].clone();
    let ready = prepare(&form, &company, Local::now().time())?;
    let editing = !form["id"].is_null();
    if !editing && ready.minutes.is_none() && ready.day != today() {
        let message = format!(
            "The timer would count on {}, not today. To log finished time, enter a duration instead.",
            ready.day.format("%A, %B %-d"),
        );
        if !shared::confirm(ctx, "Start a timer on another day?", &message, "Start Timer", false).await? {
            return Ok(None);
        }
    }
    let done = if editing {
        let path = format!("/time_entries/{}", shared::segment(&plain(&form["id"])));
        api.call(Method::PATCH, &path, Some(ready.body.clone())).await?;
        "Time entry updated".to_owned()
    } else {
        let entry = api.call(Method::POST, "/time_entries", Some(ready.body.clone())).await?;
        match (entry["is_running"] == true, ready.minutes) {
            (true, _) => "Timer started".into(),
            (false, Some(minutes)) => {
                let format = hours_minutes(&payload["preferences"], &company);
                format!("Time entry created, {}", time::format(minutes as f64 / 60.0, format))
            }
            (false, None) => "Time entry created".into(),
        }
    };
    let last = json!({"projectId": plain(&form["project_id"]), "taskId": plain(&form["task_id"])});
    // Remembering the project is a convenience; the entry is saved either way.
    let _ = sdk::update_store(ctx, LAST, move |store| {
        *store = last;
        Ok(())
    })
    .await;
    state["day"] = json!(ready.day.to_string());
    tray::wake();
    Ok(Some(done))
}

// ---------------------------------------------------------------- favorites

/// Recent and frequent use counts most: a use is worth half after ten days.
fn rank(favorite: &Value, now: i64) -> f64 {
    let score = favorite["score"].as_f64().unwrap_or(0.0);
    let age = (now - favorite["usedAt"].as_i64().unwrap_or(now)).max(0) as f64;
    score * 0.5f64.powf(age / (10.0 * 86_400.0))
}

async fn edit_favorite<F>(ctx: &ExtensionContext, id: &str, change: F) -> Result<(), String>
where
    F: FnOnce(&mut Vec<Value>, Option<usize>) + Send + 'static,
{
    let id = id.to_owned();
    sdk::update_store(ctx, FAVORITES, move |store| {
        let mut all = list(&store["items"]).to_vec();
        let at = all.iter().position(|f| f["id"] == id.as_str());
        change(&mut all, at);
        store["items"] = Value::Array(all);
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn show_favorites(
    ctx: &ExtensionContext,
    api: &Api,
    payload: &Value,
    state: &mut Value,
) -> Result<Value, String> {
    let store = sdk::read_store(ctx, FAVORITES).await?;
    let mut all = list(&store["items"]).to_vec();
    let now = Utc::now().timestamp();
    all.sort_by(|a, b| rank(b, now).total_cmp(&rank(a, now)));
    // Only the format of durations needs the service, so favorites also open offline.
    let company = if all.iter().any(|f| !f["hours"].is_null()) {
        api.account().await.map(|(_, company)| company).unwrap_or_default()
    } else {
        Value::Null
    };
    let format = hours_minutes(&payload["preferences"], &company);
    let task_first = shared::pref(payload, "titleDisplay") == "task";
    let mut view = ui::View::default();
    let add = view.action("Add New Favorite", "favorite", Value::Null);
    let timesheet = view.action("Show Today's Timesheet", "day", today().to_string());
    let rows: Vec<Value> = all
        .iter()
        .take(200)
        .map(|favorite| {
            let id = ui::text(favorite, "id");
            let hours = plain(&favorite["hours"]).parse::<f64>().ok();
            let (project, task) = (ui::text(favorite, "projectName"), ui::text(favorite, "taskName"));
            let client = ui::text(favorite, "clientName");
            let notes = ui::clean_line(ui::text(favorite, "notes"), 500);
            let primary = if hours.is_some() { "Create Time Entry" } else { "Start Timer" };
            let mut ids = vec![
                view.action(primary, "use", id),
                view.action("Edit Favorite", "favorite", favorite.clone()),
                view.action("Reset Ranking", "unrank", id),
            ];
            let delete = view.action("Delete Favorite", "forget", json!({"id": id, "label": project}));
            shared::destructive(&mut view, &delete);
            ids.extend([delete, add.clone(), timesheet.clone()]);
            let (title, other) = if task_first { (task, project) } else { (project, task) };
            let mut item = ui::list_item(&format!("f-{id}"), title, &notes, None, ids);
            let mut accessories = vec![json!({"text": other}), json!({"text": client})];
            if let Some(hours) = hours {
                accessories.push(json!({"tag": time::format(hours, format)}));
            }
            item["props"]["accessories"] = json!(accessories);
            item["props"]["keywords"] = json!([notes, client, other]);
            item
        })
        .collect();
    let children = if rows.is_empty() {
        vec![ui::empty(
            "List.EmptyView",
            "No favorites yet",
            "Save a project and task you often use, then start it from here.",
            &[add.clone(), timesheet],
        )]
    } else {
        vec![ui::section("Favorites", rows)]
    };
    let props = json!({"searchBarPlaceholder": "Filter favorites", "actionIds": [add]});
    let root = ui::node("List", props, children);
    Ok(shared::finish(view, state, "Favorites", root))
}

fn favorite_form(favorite: &Value) -> Value {
    if favorite.is_null() {
        return json!({"kind": "favorite"});
    }
    json!({
        "kind": "favorite",
        "id": favorite["id"],
        "project_id": plain(&favorite["projectId"]),
        "project_name": favorite["projectName"],
        "task_id": plain(&favorite["taskId"]),
        "task_name": favorite["taskName"],
        "notes": favorite["notes"].as_str().unwrap_or_default(),
        "hours": plain(&favorite["hours"]),
    })
}

fn build_favorite(form: &Value, projects: &[Value], id: String) -> Result<Value, String> {
    let project_id = ui::text(form, "project_id");
    let task_id = ui::text(form, "task_id");
    let assignment = projects
        .iter()
        .find(|p| plain(&p["project"]["id"]) == project_id)
        .ok_or("Choose a project you are assigned to")?;
    let (_, task) = tasks_of(projects, form)
        .into_iter()
        .find(|(id, _)| id == task_id)
        .ok_or("Choose a task")?;
    let typed = ui::text(form, "hours").trim();
    let hours = if typed.is_empty() {
        Value::Null
    } else {
        let minutes = time::duration(typed, Local::now().time())
            .filter(|m| *m > 0)
            .ok_or("Enter a duration like 1:30, 1h30m or 45m")?;
        json!((minutes as f64 / 60.0).to_string())
    };
    Ok(json!({
        "id": id,
        "projectId": assignment["project"]["id"],
        "projectName": name(assignment, "project"),
        "taskId": task_id.parse::<u64>().map_err(|_| "Choose a task")?,
        "taskName": task,
        "clientId": assignment["client"]["id"],
        "clientName": name(assignment, "client"),
        "notes": ui::text(form, "notes").trim(),
        "hours": hours,
    }))
}

async fn save_favorite(ctx: &ExtensionContext, state: &Value) -> Result<String, String> {
    let form = &state["form"];
    let editing = form["id"].is_string();
    let id = match form["id"].as_str() {
        Some(id) => id.to_owned(),
        None => Utc::now().timestamp_micros().to_string(),
    };
    let favorite = build_favorite(form, list(&state["projects"]), id.clone())?;
    edit_favorite(ctx, &id, move |all, at| match at {
        Some(at) => {
            let mut favorite = favorite;
            favorite["score"] = all[at]["score"].clone();
            favorite["usedAt"] = all[at]["usedAt"].clone();
            all[at] = favorite;
        }
        None => all.push(favorite),
    })
    .await?;
    Ok(if editing { "Favorite saved" } else { "Favorite added" }.into())
}

/// Returns true when a finished entry was created, false when a timer was started.
async fn use_favorite(ctx: &ExtensionContext, api: &Api, id: &str) -> Result<bool, String> {
    let store = sdk::read_store(ctx, FAVORITES).await?;
    let favorite = list(&store["items"])
        .iter()
        .find(|f| f["id"] == id)
        .ok_or("That favorite no longer exists")?;
    let mut body = json!({
        "project_id": favorite["projectId"],
        "task_id": favorite["taskId"],
        "spent_date": today().to_string(),
    });
    let notes = ui::text(favorite, "notes");
    if !notes.is_empty() {
        body["notes"] = json!(notes);
    }
    let hours = plain(&favorite["hours"]).parse::<f64>().ok();
    match hours {
        Some(hours) => {
            body["hours"] = json!((hours * 10_000.0).round() / 10_000.0);
            api.call(Method::POST, "/time_entries", Some(body)).await?;
        }
        None => {
            api.start_new(body).await?;
        }
    }
    tray::wake();
    let now = Utc::now().timestamp();
    // The ranking is a convenience: the entry exists even when it cannot be stored.
    let _ = edit_favorite(ctx, id, move |all, at| {
        if let Some(favorite) = at.and_then(|at| all.get_mut(at)) {
            favorite["score"] = json!(rank(favorite, now) + 1.0);
            favorite["usedAt"] = json!(now);
        }
    })
    .await;
    Ok(hours.is_some())
}

// ---------------------------------------------------------------- menu

async fn status_file(folder: &str, entry: Option<&Value>) -> Result<(), String> {
    let folder = folder.trim();
    if folder.is_empty() {
        return Ok(());
    }
    if !Path::new(folder).is_absolute() {
        return Err("the status folder needs a full path".into());
    }
    let file = Path::new(folder).join(STATUS_FILE);
    let result = match entry {
        Some(entry) => match tokio::fs::create_dir_all(folder).await {
            Ok(()) => tokio::fs::write(&file, entry.to_string()).await,
            Err(error) => Err(error),
        },
        None => match tokio::fs::remove_file(&file).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    };
    result.map_err(|_| "the status file could not be updated".into())
}

pub async fn menu(prefs: &Value) -> Menu {
    let line = |id: &str, text: &str| json!({"id": id, "title": shared::shorten(text, 100), "enabled": false});
    let timesheet = json!({"id": "timesheet", "title": "View Timesheet", "commandName": "listTimeEntries"});
    let mut targets = HashMap::new();
    let Some(api) = Api::new(prefs) else {
        return Menu {
            title: String::new(),
            tooltip: "Harvest is not connected".into(),
            items: vec![line("state", "Open the timesheet to connect Harvest"), timesheet],
            targets,
        };
    };
    let read = async {
        let (user, company) = api.account().await?;
        Ok::<_, String>((api.running(&user).await?, company))
    };
    let (entry, company) = match read.await {
        Ok(found) => found,
        Err(error) => {
            return Menu {
                title: String::new(),
                tooltip: "Harvest could not be reached".into(),
                items: vec![line("state", &error), timesheet],
                targets,
            }
        }
    };
    let mut items = vec![];
    let (title, tooltip) = match &entry {
        Some(entry) => {
            let label = format!("{}: {}", name(entry, "project"), name(entry, "task"));
            let amount = time::format(time::hours(entry, Utc::now()), hours_minutes(prefs, &company));
            items.push(line("entry", &format!("{amount}  {label}")));
            let notes = ui::clean_line(ui::text(entry, "notes"), 400);
            if !notes.is_empty() {
                items.push(line("notes", &notes));
            }
            items.push(timesheet);
            items.push(json!({"id": "stop", "title": "Stop Timer"}));
            targets.insert("stop".to_owned(), ("stop".to_owned(), json!(plain(&entry["id"]))));
            let shown = prefs["showTimerInMenuBar"] != false;
            (if shown { amount.clone() } else { String::new() }, format!("{amount} {label}"))
        }
        None => {
            items.extend([line("state", "No timer running"), timesheet]);
            (String::new(), "No Harvest timer running".into())
        }
    };
    if let Err(error) = status_file(ui::text(prefs, "statusFolder"), entry.as_ref()).await {
        items.push(line("file", &format!("Note: {error}")));
    }
    Menu { title, tooltip, items, targets }
}

pub async fn menu_action(prefs: &Value, verb: &str, data: &Value) -> Result<(), String> {
    let api = Api::new(prefs).ok_or("Harvest is not connected")?;
    if verb == "stop" {
        api.change(data.as_str().unwrap_or_default(), "stop").await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- commands

const SETUP: &str = "Add your Harvest personal access token and account ID in the settings. Harvest shows \
                     both on its developer page after you create a token.";

async fn stop_command(api: &Api) -> CoreResult {
    let stopped = api.stop_running().await?;
    tray::wake();
    Ok(sdk::no_view(if stopped.is_some() { "Timer stopped" } else { "No timer is running" }))
}

async fn toggle_command(api: &Api) -> CoreResult {
    if api.stop_running().await?.is_some() {
        tray::wake();
        return Ok(sdk::no_view("Timer stopped"));
    }
    let (user, _) = api.account().await?;
    let mut entries = api.entries(&user, today()).await?;
    sort(&mut entries, "updated-desc");
    let Some(entry) = entries.first() else {
        return Ok(sdk::no_view("There is no time entry today to start again"));
    };
    api.change(&plain(&entry["id"]), "restart").await?;
    tray::wake();
    Ok(sdk::no_view(&format!("Timer started: {}", shared::shorten(&name(entry, "project"), 60))))
}

async fn show(ctx: &ExtensionContext, api: &Api, payload: &Value, state: &mut Value) -> Value {
    let result = match ui::text(state, "screen") {
        "form" => show_form(ctx, api, payload, state).await,
        "favorites" => show_favorites(ctx, api, payload, state).await,
        _ => show_sheet(api, payload, state).await,
    };
    result.unwrap_or_else(|error| shared::problem(state, "Could not load Harvest", &error))
}

fn remember(state: &mut Value, payload: &Value) {
    if let Some(values) = payload["formValues"].as_object() {
        for (key, value) in values {
            state["form"][key] = value.clone();
        }
    }
    state["form"]["hours_error"] = Value::Null;
}

async fn save(ctx: &ExtensionContext, api: &Api, payload: &Value, state: &mut Value) -> Value {
    remember(state, payload);
    let favorite = state["form"]["kind"] == "favorite";
    let result = if favorite {
        save_favorite(ctx, state).await.map(Some)
    } else {
        save_entry(ctx, api, payload, state).await
    };
    match result {
        Ok(None) => sdk::unchanged(),
        Ok(Some(done)) => {
            state["screen"] = json!(if favorite { "favorites" } else { "sheet" });
            state["form"] = Value::Null;
            let reply = show(ctx, api, payload, state).await;
            shared::with_toast(reply, true, &done, "")
        }
        Err(error) => {
            if error.starts_with("Enter a duration") {
                state["form"]["hours_error"] = json!(error);
            }
            let reply = show(ctx, api, payload, state).await;
            shared::with_toast(reply, false, "Not saved", &error)
        }
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let run = op == RUN;
    if !run && op != ACTION {
        return Ok(sdk::unchanged());
    }
    let quiet = matches!(command, "stopTimer" | "toggleTimer");
    let action = if run { None } else { ui::route(state, payload) };
    if let Some((verb, data)) = &action {
        if let Some(done) = shared::common(ctx, verb, data).await {
            return done;
        }
    }
    let Some(api) = Api::new(&payload["preferences"]) else {
        if quiet {
            return Err("Add your Harvest token and account ID in the extension settings first".into());
        }
        state["screen"] = Value::Null;
        return Ok(shared::setup(state, "Harvest", SETUP, Some(TOKENS)));
    };
    match command {
        "stopTimer" => return stop_command(&api).await,
        "toggleTimer" => return toggle_command(&api).await,
        _ => {}
    }
    if state["screen"].is_null() {
        let home = match command {
            "new" => "form",
            "listFavorites" => "favorites",
            _ => "sheet",
        };
        state["home"] = json!(home);
        state["screen"] = json!(home);
        if home == "form" {
            state["form"] = form_for(None, today(), false, false);
        }
    }
    let Some((verb, data)) = action else {
        return Ok(show(ctx, &api, payload, state).await);
    };
    let text = data.as_str().unwrap_or_default();
    // What was done, or why it failed. The view after it is loaded again either way.
    let mut outcome: Option<Result<&str, String>> = None;
    match verb.as_str() {
        "refresh" => {
            *ACCOUNT.lock().await = None;
            state["projects"] = Value::Null;
        }
        "day" => {
            state["day"] = data;
            state["screen"] = json!("sheet");
        }
        "back" => {
            let home = if state["home"] == "favorites" { "favorites" } else { "sheet" };
            state["screen"] = json!(home);
            state["form"] = Value::Null;
        }
        "new" => {
            state["form"] = form_for(None, sheet_day(state), false, false);
            state["screen"] = json!("form");
            state["home"] = json!(if state["home"] == "form" { "sheet" } else { ui::text(state, "home") });
        }
        "edit" | "duplicate" => {
            let company = api.account().await.map(|(_, company)| company).unwrap_or_default();
            let format = hours_minutes(&payload["preferences"], &company);
            state["form"] = form_for(Some(&data), sheet_day(state), verb == "edit", format);
            state["screen"] = json!("form");
            state["home"] = json!(if state["home"] == "form" { "sheet" } else { ui::text(state, "home") });
        }
        "favorite" => {
            state["form"] = favorite_form(&data);
            state["screen"] = json!("form");
        }
        "project" | "task" => {
            let key = if verb == "project" { "project_id" } else { "task_id" };
            state["form"][key] = payload["formValues"]["value"].clone();
            if verb == "project" {
                state["form"]["task_id"] = Value::Null;
                state["form"]["task_name"] = Value::Null;
            }
        }
        "save" => return Ok(save(ctx, &api, payload, state).await),
        "start" => outcome = Some(api.change(text, "restart").await.map(|_| "Timer started")),
        "stop" => outcome = Some(api.change(text, "stop").await.map(|_| "Timer stopped")),
        "today" => {
            let mut body = json!({
                "project_id": data["project"]["id"],
                "task_id": data["task"]["id"],
                "spent_date": today().to_string(),
            });
            for key in ["notes", "external_reference"] {
                if !data[key].is_null() {
                    body[key] = data[key].clone();
                }
            }
            outcome = Some(api.start_new(body).await.map(|_| "Timer started"));
            if outcome.as_ref().is_some_and(Result::is_ok) {
                state["day"] = Value::Null;
            }
        }
        "delete" => {
            let message = format!("{}. This cannot be undone.", ui::text(&data, "label"));
            if !shared::confirm(ctx, "Delete this time entry?", &message, "Delete", true).await? {
                return Ok(sdk::unchanged());
            }
            let path = format!("/time_entries/{}", shared::segment(ui::text(&data, "id")));
            outcome = Some(api.call(Method::DELETE, &path, None).await.map(|_| "Time entry deleted"));
        }
        "use" => match use_favorite(ctx, &api, text).await {
            Ok(true) => {
                state["screen"] = json!("sheet");
                state["day"] = Value::Null;
                outcome = Some(Ok("Time entry created"));
            }
            Ok(false) => outcome = Some(Ok("Timer started")),
            Err(error) => outcome = Some(Err(error)),
        },
        "unrank" => {
            let reset = edit_favorite(ctx, text, |all, at| {
                if let Some(favorite) = at.and_then(|at| all.get_mut(at)) {
                    favorite["score"] = json!(0);
                }
            });
            outcome = Some(reset.await.map(|_| "Ranking reset"));
        }
        "forget" => {
            let message = format!("{} is removed from your favorites.", ui::text(&data, "label"));
            if !shared::confirm(ctx, "Delete this favorite?", &message, "Delete", true).await? {
                return Ok(sdk::unchanged());
            }
            let removed = edit_favorite(ctx, ui::text(&data, "id"), |all, at| {
                if let Some(at) = at {
                    all.remove(at);
                }
            });
            outcome = Some(removed.await.map(|_| "Favorite deleted"));
        }
        _ => {}
    }
    let reply = show(ctx, &api, payload, state).await;
    Ok(match outcome {
        None => reply,
        Some(result) => {
            tray::wake();
            match result {
                Ok(done) => shared::with_toast(reply, true, done, ""),
                Err(error) => shared::with_toast(reply, false, "Harvest did not do that", &error),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noon() -> NaiveTime {
        NaiveTime::from_hms_opt(12, 0, 0).unwrap()
    }

    #[test]
    fn a_new_entry_sends_only_what_was_entered() {
        let form = json!({"id": null, "project_id": "5", "task_id": "7", "notes": " ", "hours": "",
                          "spent_date": "2026-03-05"});
        let ready = prepare(&form, &json!({}), noon()).unwrap();
        assert_eq!(ready.body, json!({"project_id": 5, "task_id": 7, "spent_date": "2026-03-05"}));
        assert_eq!(ready.minutes, None);
        let form = json!({"id": null, "project_id": "5", "task_id": "7", "notes": "Отчёт 📊", "hours": "0:20",
                          "spent_date": "2026-03-05"});
        let ready = prepare(&form, &json!({}), noon()).unwrap();
        assert_eq!((ready.body["hours"].clone(), ready.minutes), (json!(0.3333), Some(20)));
        assert_eq!(ready.body["notes"], "Отчёт 📊");
    }

    #[test]
    fn editing_clears_notes_and_keeps_untouched_hours() {
        let mut form = json!({"id": "9", "project_id": "5", "task_id": "7", "notes": "", "hours": "0.33",
                              "hours_shown": "0.33", "spent_date": "2026-03-05"});
        let body = prepare(&form, &json!({}), noon()).unwrap().body;
        assert_eq!(body["notes"], "");
        assert!(body.get("hours").is_none(), "{body}");
        form["hours"] = json!("0.5");
        assert_eq!(prepare(&form, &json!({}), noon()).unwrap().body["hours"], 0.5);
    }

    #[test]
    fn clock_times_follow_the_company_and_pass_midnight() {
        let form = json!({"id": null, "project_id": "5", "task_id": "7", "started_time": "23:00",
                          "ended_time": "1am", "spent_date": "2026-03-05"});
        let twelve = json!({"wants_timestamp_timers": true, "clock": "12h"});
        let ready = prepare(&form, &twelve, noon()).unwrap();
        assert_eq!((&ready.body["started_time"], &ready.body["ended_time"]), (&json!("11:00pm"), &json!("1:00am")));
        assert_eq!(ready.minutes, Some(120));
        let day = json!({"wants_timestamp_timers": true, "clock": "24h"});
        assert_eq!(prepare(&form, &day, noon()).unwrap().body["ended_time"], "01:00");
    }

    #[test]
    fn bad_input_is_explained() {
        let good = json!({"id": null, "project_id": "5", "task_id": "7", "spent_date": "2026-03-05"});
        for (key, value, part) in [
            ("project_id", "", "project"),
            ("task_id", "x", "task"),
            ("spent_date", "soon", "date"),
            ("hours", "много", "duration"),
        ] {
            let mut form = good.clone();
            form[key] = json!(value);
            let error = prepare(&form, &json!({}), noon()).err().unwrap();
            assert!(error.contains(part), "{key}: {error}");
        }
    }

    #[test]
    fn sorting_follows_the_preference() {
        let mut entries = vec![
            json!({"id": 1, "updated_at": "2026-03-05T10:00:00Z", "created_at": "2026-03-05T09:00:00Z"}),
            json!({"id": 2, "updated_at": "2026-03-05T12:00:00+03:00", "created_at": "2026-03-05T08:00:00Z"}),
            json!({"id": 3, "updated_at": "bad", "created_at": "2026-03-05T07:00:00Z"}),
        ];
        let ids = |entries: &[Value]| entries.iter().map(|e| e["id"].as_i64().unwrap()).collect::<Vec<_>>();
        sort(&mut entries, "none");
        assert_eq!(ids(&entries), [1, 2, 3]);
        sort(&mut entries, "updated-desc");
        assert_eq!(ids(&entries), [1, 2, 3]);
        sort(&mut entries, "created-asc");
        assert_eq!(ids(&entries), [3, 2, 1]);
    }

    #[test]
    fn a_project_without_assignment_stays_selectable() {
        let projects = [json!({"project": {"id": 1, "name": "A", "code": "X"}, "client": {"name": "Zed"},
                               "task_assignments": [{"task": {"id": 4, "name": "Dev"}}]})];
        let form = json!({"project_id": "9", "project_name": "Old", "task_id": "8", "task_name": "Gone"});
        let options = project_options(&projects, &form, true);
        assert_eq!(options[0]["props"]["title"], "Old");
        assert_eq!(options[1]["children"][0]["props"]["title"], "Zed: [X] A");
        assert_eq!(tasks_of(&projects, &form), [("8".to_owned(), "Gone".to_owned())]);
        assert_eq!(tasks_of(&projects, &json!({"project_id": "1"})), [("4".to_owned(), "Dev".to_owned())]);
    }

    #[test]
    fn ranking_prefers_recent_use() {
        let now = 100 * 86_400;
        let old = json!({"score": 3.0, "usedAt": now - 30 * 86_400});
        let new = json!({"score": 1.0, "usedAt": now});
        assert!(rank(&new, now) > rank(&old, now));
        assert_eq!(rank(&json!({}), now), 0.0);
    }

    #[test]
    fn favorites_store_decimal_hours() {
        let projects = [json!({"project": {"id": 1, "name": "A"}, "client": {"id": 2, "name": "C"},
                               "task_assignments": [{"task": {"id": 4, "name": "Dev"}}]})];
        let form = json!({"project_id": "1", "task_id": "4", "hours": "1:30", "notes": "x"});
        let favorite = build_favorite(&form, &projects, "f".into()).unwrap();
        assert_eq!((&favorite["hours"], &favorite["taskId"]), (&json!("1.5"), &json!(4)));
        assert!(build_favorite(&json!({"project_id": "1", "task_id": "4", "hours": "x"}), &projects, "f".into()).is_err());
        assert!(build_favorite(&json!({"project_id": "7", "task_id": "4"}), &projects, "f".into()).is_err());
    }

    #[test]
    fn midnight_is_not_noon_in_clock_text() {
        assert_eq!(clock_text("12am", &json!({"clock": "12h"})).unwrap().unwrap().1, "12:00am");
        assert!(clock_text("late", &json!({})).is_err());
        assert_eq!(clock_text("  ", &json!({})), Ok(None));
    }
}
