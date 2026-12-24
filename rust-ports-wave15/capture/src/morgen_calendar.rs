//! Events and tasks of a Morgen account.
use crate::clock::{self, Now};
use crate::shared::{self, Failure, ACTION, REFRESH, RUN};
use chrono::{DateTime, Days, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Instant;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;
use tokio::task::JoinSet;

const API: &str = "https://api.morgen.so/v3";
const KEYS: &str = "https://platform.morgen.so/developers-api";
const PRIORITIES: [(&str, &str); 10] = [
    ("0", "None"),
    ("1", "1 (Highest)"),
    ("2", "2"),
    ("3", "3 (High)"),
    ("4", "4"),
    ("5", "5 (Medium)"),
    ("6", "6"),
    ("7", "7 (Low)"),
    ("8", "8"),
    ("9", "9 (Lowest)"),
];
/// Morgen allows few requests per quarter of an hour, so what the app asks for by itself is
/// answered from memory for this long.
const FRESH_MS: i64 = 60_000;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let route = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &route {
        if let Some(reply) = shared::common(ctx, verb, data).await {
            return reply;
        }
    }
    let title = match command {
        "create-event" => "Create Event",
        "create-task" => "Create Task",
        "tasks" => "Tasks",
        _ => "Events",
    };
    let key = match shared::key(payload, "apiKey", "Morgen API key") {
        Ok(key) => key,
        Err(problem) => {
            *state = json!({});
            let text = format!("{problem}\n\nMorgen shows the key on its developer page. Your plan has to include API access.");
            return Ok(shared::setup(state, title, &text, Some(KEYS)));
        }
    };
    match (op, route) {
        (RUN, _) => {
            *state = json!({"days": "14"});
            open(command, title, &key, state).await
        }
        (REFRESH, _) => {
            // An open form, detail screen or finished form is not disturbed.
            let age = Utc::now().timestamp_millis() - state["loaded"].as_i64().unwrap_or_default();
            if state["still"] == true || (state["error"].is_null() && age < FRESH_MS) {
                return Ok(sdk::unchanged());
            }
            open(command, title, &key, state).await
        }
        (ACTION, Some((verb, data))) => {
            let call = Call { ctx, key: &key, payload };
            act(call, command, title, &verb, &data, state).await
        }
        _ => Ok(sdk::unchanged()),
    }
}

struct Call<'a> {
    ctx: &'a ExtensionContext,
    key: &'a str,
    payload: &'a Value,
}

async fn open(command: &str, title: &str, key: &str, state: &mut Value) -> CoreResult {
    state["still"] = json!(false);
    match command {
        "create-event" => event_form(key, state, title).await,
        "create-task" => Ok(task_form(state)),
        "tasks" => {
            load_tasks(key, state).await;
            Ok(draw_tasks(state))
        }
        _ => {
            load_events(key, state).await;
            Ok(draw_events(state))
        }
    }
}

async fn act(call: Call<'_>, command: &str, title: &str, verb: &str, data: &Value, state: &mut Value) -> CoreResult {
    let done = match verb {
        "days" => {
            state["days"] = json!(shared::changed(call.payload));
            return open(command, title, call.key, state).await;
        }
        "back" => {
            state["still"] = json!(false);
            return Ok(if command == "tasks" { draw_tasks(state) } else { draw_events(state) });
        }
        "create-event" => return create_event(&call, state).await,
        "create-task" => return create_task(&call, state).await,
        "view-event" => return Ok(show_event(state, &find(state, "events", data)?)),
        "edit-event" => return Ok(edit_event(state, &find(state, "events", data)?)),
        "view-task" => return Ok(show_task(state, &find(state, "tasks", data)?)),
        "edit-task" => return Ok(edit_task(state, &find(state, "tasks", data)?)),
        "save-event" => save_event(&call, data).await?,
        "save-task" => save_task(&call, data).await?,
        "delete-event" => delete_event(&call, &find(state, "events", data)?).await?,
        "delete-task" => delete_task(&call, &find(state, "tasks", data)?).await?,
        "complete" => {
            write(call.key, "/tasks/close", json!({"id": data["id"]})).await?;
            Some("Task completed")
        }
        "again" => return open(command, title, call.key, state).await,
        // Refresh and Check Again.
        _ => {
            forget_calendars();
            return open(command, title, call.key, state).await;
        }
    };
    let Some(done) = done else { return Ok(sdk::unchanged()) };
    let reply = open(command, title, call.key, state).await?;
    Ok(shared::with_toast(reply, true, done))
}

/// The entry an action was made for. After a refresh it can be gone.
fn find(state: &Value, list: &str, data: &Value) -> Result<Value, String> {
    let same = |entry: &&Value| entry["id"] == data["id"] && entry["account"] == data["account"];
    let found = shared::list(&state[list]).iter().find(same).cloned();
    found.ok_or_else(|| "This entry is no longer in the list. Refresh to see the current one.".into())
}

// ---------------------------------------------------------------- service

fn request(method: reqwest::Method, path: &str, key: &str) -> Request {
    Request::new(method, format!("{API}{path}"))
        .header("Authorization", format!("ApiKey {key}"))
        .header("Accept", "application/json")
        .timeout(15)
}

fn explain(mut failure: Failure) -> Failure {
    if failure.status == 403 {
        failure.text =
            "Morgen refused access. Your plan may not include the API, or a connected calendar has to be connected again.".into();
    }
    failure
}

async fn read(key: String, path: String) -> Result<Value, String> {
    let request = request(reqwest::Method::GET, &path, &key).limit(16 * 1024 * 1024);
    let answer = shared::fetch(request, "Morgen", &[&key]).await.map_err(explain)?;
    Ok(answer["data"].clone())
}

async fn write(key: &str, path: &str, body: Value) -> Result<Value, String> {
    let request = request(reqwest::Method::POST, path, key).body(tezbar_port_kit::web::Body::Json(body));
    let answer = shared::fetch(request, "Morgen", &[key]).await.map_err(explain).map_err(|failure| failure.notice())?;
    Ok(answer["data"].clone())
}

/// The calendars of the last five minutes: (key, time, calendars).
static CALENDARS: Mutex<Option<(String, Instant, Vec<Value>)>> = Mutex::new(None);

fn forget_calendars() {
    *CALENDARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

async fn calendars(key: &str) -> Result<Vec<Value>, String> {
    if let Some((owner, at, found)) = &*CALENDARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) {
        if owner == key && at.elapsed().as_secs() < 300 {
            return Ok(found.clone());
        }
    }
    let answer = read(key.to_owned(), "/calendars/list".into()).await?;
    let found = answer["calendars"].as_array().ok_or("Morgen sent an answer that could not be read. Try again later.")?;
    let found: Vec<Value> = found.iter().filter_map(slim_calendar).collect();
    *CALENDARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((key.to_owned(), Instant::now(), found.clone()));
    Ok(found)
}

fn slim_calendar(calendar: &Value) -> Option<Value> {
    let (id, account) = (ui::text(calendar, "id"), ui::text(calendar, "accountId"));
    if id.is_empty() || account.is_empty() {
        return None;
    }
    let own = ui::text(&calendar["morgen.so:metadata"], "overrideName");
    let name = [own, ui::text(calendar, "name"), "Calendar"].into_iter().find(|name| !name.is_empty())?;
    let rights = &calendar["myRights"];
    Some(json!({
        "id": id,
        "account": account,
        "name": ui::clean_line(name, 200),
        "service": ui::clean_line(ui::text(calendar, "integrationId"), 50),
        "read": rights["mayReadItems"] != false,
        "all": rights["mayWriteAll"] == true,
        "own": rights["mayWriteOwn"] == true,
    }))
}

// ---------------------------------------------------------------- events

/// The right to write one's own events covers events of this account and events nobody owns.
fn may_change(calendar: &Value, event: &Value) -> bool {
    if calendar["all"] == true {
        return true;
    }
    let Some(people) = event["participants"].as_object().filter(|_| calendar["own"] == true) else {
        return false;
    };
    let mut owners = people.values().filter(|person| person["roles"]["owner"] == true).peekable();
    owners.peek().is_none() || owners.any(|owner| owner["accountOwner"] == true)
}

/// Minutes of an ISO 8601 duration such as `PT1H30M` or `P2D`.
fn minutes(duration: &str) -> i64 {
    let (mut total, mut number, mut time) = (0i64, 0i64, false);
    for character in duration.chars() {
        let unit = match character {
            '0'..='9' => {
                number = number.saturating_mul(10).saturating_add(i64::from(character as u32 - '0' as u32));
                continue;
            }
            'T' => {
                time = true;
                continue;
            }
            'W' => 7 * 24 * 60,
            'D' => 24 * 60,
            'H' => 60,
            'M' if time => 1,
            _ => 0,
        };
        total = total.saturating_add(number.saturating_mul(unit));
        number = 0;
    }
    // Longer than a year is a damaged value, and adding it to a date could overflow.
    total.min(366 * 24 * 60)
}

fn iso_duration(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (hours, 0) => format!("PT{hours}H"),
        (0, rest) => format!("PT{rest}M"),
        (hours, rest) => format!("PT{hours}H{rest}M"),
    }
}

fn spoken(minutes: i64) -> String {
    let parts = [(minutes / 1440, "d"), (minutes % 1440 / 60, "h"), (minutes % 60, "min")];
    let parts: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n} {unit}")).collect();
    parts.join(" ")
}

/// Only what the screens show, with the times in the user's zone.
fn slim_event(event: &Value, calendars: &[Value], now: &Now) -> Option<Value> {
    // Morgen also lists its scheduled tasks as events; they belong to the task list.
    if !event["morgen.so:metadata"]["taskId"].is_null() {
        return None;
    }
    let calendar = calendars.iter().find(|c| c["id"] == event["calendarId"] && c["account"] == event["accountId"]);
    let (wall, _) = clock::typed(ui::text(event, "start"), now.zone)?;
    let zone = ui::text(event, "timeZone").parse::<Tz>().unwrap_or(now.zone);
    let whole_day = event["showWithoutTime"] == true;
    let start = if whole_day { wall } else { clock::at(zone, wall).with_timezone(&now.zone).naive_local() };
    let length = minutes(ui::text(event, "duration"));
    let mut about = ui::bounded(ui::text(event, "description"), 20_000);
    if ui::text(event, "descriptionContentType").contains("html") {
        about = shared::strip_html(&about);
    }
    Some(json!({
        "id": event["id"],
        "account": event["accountId"],
        "calendar": event["calendarId"],
        "place": calendar.map(|c| ui::text(c, "name")).unwrap_or("Calendar"),
        "title": Some(ui::clean_line(ui::text(event, "title"), 500)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled event".into()),
        "about": about,
        "start": clock::field(start),
        "end": clock::field(start + Duration::minutes(length)),
        "length": length,
        "wholeDay": whole_day,
        "repeats": !ui::text(event, "masterEventId").is_empty(),
        "change": calendar.is_some_and(|calendar| may_change(calendar, event)),
    }))
}

async fn load_events(key: &str, state: &mut Value) {
    state["events"] = json!([]);
    state["warning"] = Value::Null;
    state["error"] = Value::Null;
    let now = Now::read();
    let days = ui::text(state, "days").parse::<u64>().ok().filter(|days| [7, 14, 30].contains(days)).unwrap_or(14);
    let known = match calendars(key).await {
        Ok(found) => found,
        Err(reason) => return state["error"] = json!(reason),
    };
    let known: Vec<Value> = known.into_iter().filter(|calendar| calendar["read"] == true).collect();
    let (from, until) = window(&now, days);
    let mut accounts: Vec<(&str, Vec<&str>)> = vec![];
    for calendar in &known {
        let (account, id) = (ui::text(calendar, "account"), ui::text(calendar, "id"));
        match accounts.iter_mut().find(|(name, _)| *name == account) {
            Some((_, ids)) => ids.push(id),
            None => accounts.push((account, vec![id])),
        }
    }
    let mut running = JoinSet::new();
    for (account, ids) in accounts {
        let part = sdk::encode_component;
        let path = format!(
            "/events/list?accountId={}&calendarIds={}&start={}&end={}",
            part(account),
            part(&ids.join(",")),
            part(&from),
            part(&until)
        );
        running.spawn(read(key.to_owned(), path));
    }
    let (mut events, mut failed, mut reason) = (vec![], 0, String::new());
    while let Some(done) = running.join_next().await {
        match done.unwrap_or_else(|_| Err("Loading was interrupted.".into())) {
            Ok(answer) => {
                events.extend(shared::list(&answer["events"]).iter().filter_map(|event| slim_event(event, &known, &now)));
            }
            Err(text) => (failed, reason) = (failed + 1, text),
        }
    }
    // The text form of a time sorts in the order of time.
    events.sort_by(|a, b| (ui::text(a, "start"), ui::text(a, "title")).cmp(&(ui::text(b, "start"), ui::text(b, "title"))));
    if failed > 0 && events.is_empty() {
        state["error"] = json!(reason);
    } else if failed > 0 {
        let accounts = if failed == 1 { "One account".to_owned() } else { format!("{failed} accounts") };
        state["warning"] = json!(format!("{accounts} could not be loaded. {reason}"));
    }
    state["events"] = json!(events);
    state["loaded"] = json!(Utc::now().timestamp_millis());
}

/// From midnight today until midnight after `days` days.
fn window(now: &Now, days: u64) -> (String, String) {
    let midnight = |day: NaiveDate| {
        let at: DateTime<Utc> = clock::at(now.zone, day.and_time(NaiveTime::MIN)).with_timezone(&Utc);
        at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
    };
    let today = now.today();
    (midnight(today), midnight(today.checked_add_days(Days::new(days)).unwrap_or(today)))
}

fn wall(event: &Value, name: &str) -> Option<NaiveDateTime> {
    Some(clock::typed(ui::text(event, name), Tz::UTC)?.0)
}

fn day_name(day: NaiveDate, today: NaiveDate) -> String {
    let name = day.format("%A, %B %-d").to_string();
    match (day - today).num_days() {
        0 => format!("Today · {name}"),
        1 => format!("Tomorrow · {name}"),
        _ => name,
    }
}

/// "14:30 to 15:30", with the date when an event does not end on the day it starts.
fn hours(event: &Value) -> String {
    let (Some(start), Some(end)) = (wall(event, "start"), wall(event, "end")) else { return String::new() };
    if event["wholeDay"] == true {
        let last = (end - Duration::minutes(1)).max(start).date();
        return if last == start.date() { "All day".into() } else { format!("Until {}", last.format("%a, %b %-d")) };
    }
    if start.date() == end.date() {
        format!("{} to {}", start.format("%H:%M"), end.format("%H:%M"))
    } else {
        format!("{} to {}", start.format("%b %-d, %H:%M"), end.format("%b %-d, %H:%M"))
    }
}

fn draw_events(state: &mut Value) -> Value {
    let today = Now::read().today();
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut groups: Vec<(NaiveDate, Vec<Value>)> = vec![];
    for event in shared::list(&state["events"]) {
        // An event that began earlier and still runs belongs to today.
        let day = wall(event, "start").map_or(today, |at| at.date().max(today));
        let row = event_row(&mut view, event, &refresh);
        match groups.iter_mut().find(|(known, _)| *known == day) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((day, vec![row])),
        }
    }
    groups.sort_by_key(|(day, _)| *day);
    let mut children: Vec<Value> = groups.into_iter().map(|(day, rows)| ui::section(&day_name(day, today), rows)).collect();
    if let Some(warning) = state["warning"].as_str() {
        let row = ui::list_item("warning", "Some events are missing", warning, None, vec![refresh.clone()]);
        children.push(ui::section("Accounts", vec![row]));
    }
    if children.is_empty() {
        let (title, text) = match state["error"].as_str() {
            Some(reason) => ("Could not load events", reason),
            None => ("No upcoming events", "Choose a longer time range, or check the calendars connected in Morgen."),
        };
        let ids = [refresh, view.action("Open Settings", "settings", Value::Null)];
        children.push(ui::empty("List.EmptyView", title, text, &ids));
    }
    let mut root = node("List", json!({"searchBarPlaceholder": "Search upcoming events"}), children);
    let ranges = [("7", "Next 7 Days"), ("14", "Next 14 Days"), ("30", "Next 30 Days")];
    root["props"]["searchBarAccessory"] = view.dropdown("Time Range", ui::text(state, "days"), "days", ranges.into_iter());
    view.finish(state, "Events", root)
}

fn reference(entry: &Value) -> Value {
    json!({"id": entry["id"], "account": entry["account"]})
}

fn event_row(view: &mut View, event: &Value, refresh: &str) -> Value {
    let mut ids = vec![view.action("View Event", "view-event", reference(event))];
    if event["change"] == true {
        let edit = view.action("Edit Event", "edit-event", reference(event));
        shared::shortcut(view, &edit, "e", &["cmd"]);
        let delete = view.action("Delete Event", "delete-event", reference(event));
        shared::destructive(view, &delete);
        ids.extend([edit, delete]);
    }
    ids.push(refresh.to_owned());
    let id = format!("{}:{}", shared::plain(&event["account"]), shared::plain(&event["id"]));
    let mut row = ui::list_item(&id, ui::text(event, "title"), ui::text(event, "place"), Some(&hours(event)), ids);
    row["props"]["icon"] = json!("Calendar");
    row
}

fn show_event(state: &mut Value, event: &Value) -> Value {
    state["still"] = json!(true);
    let mut view = View::default();
    let back = view.action("Back to Events", "back", Value::Null);
    if event["change"] == true {
        view.action("Edit Event", "edit-event", reference(event));
        let delete = view.action("Delete Event", "delete-event", reference(event));
        shared::destructive(&mut view, &delete);
    }
    let day = wall(event, "start").map(|at| at.format("%A, %B %-d, %Y").to_string()).unwrap_or_default();
    let rows = [
        shared::label("Day", &day),
        shared::label("Time", &hours(event)),
        shared::label("Duration", &spoken(event["length"].as_i64().unwrap_or_default())),
        shared::label("Calendar", ui::text(event, "place")),
        shared::label("Repeats", if event["repeats"] == true { "Yes" } else { "" }),
    ];
    let mut root = shared::detail(page(event), rows.into_iter().flatten().collect());
    root["props"]["backActionId"] = json!(back);
    view.finish(state, "Event", root)
}

fn page(entry: &Value) -> String {
    let about = ui::text(entry, "about");
    let about = if about.trim().is_empty() { "*No description*".to_owned() } else { ui::escape_markdown(about) };
    format!("# {}\n\n{about}", ui::escape_markdown(ui::text(entry, "title")))
}

fn edit_event(state: &mut Value, event: &Value) -> Value {
    state["still"] = json!(true);
    let mut view = View::default();
    view.submit("Save Event", "save-event", event.clone());
    let back = view.action("Back Without Saving", "back", Value::Null);
    let mut fields = vec![
        shared::required(shared::input("Form.TextField", "title", "Title", ui::text(event, "title"), "")),
        shared::input("Form.TextArea", "description", "Description", ui::text(event, "about"), "Optional"),
    ];
    if event["repeats"] == true {
        fields.push(shared::note("This event repeats. Only this one date is changed."));
    }
    view.finish(state, "Edit Event", node("Form", json!({"backActionId": back}), fields))
}

async fn save_event(call: &Call<'_>, event: &Value) -> Result<Option<&'static str>, String> {
    let mut body = json!({"id": event["id"], "accountId": event["account"], "calendarId": event["calendar"]});
    let title = shared::typed(call.payload, "title");
    if title.is_empty() {
        return Err("Enter a title for the event".into());
    }
    let about = shared::typed(call.payload, "description");
    let (new_title, new_about) = (title != ui::text(event, "title"), about != ui::text(event, "about").trim());
    if new_title {
        body["title"] = json!(title);
    }
    // An unchanged description is left out, so its formatting in the calendar survives.
    if new_about {
        body["description"] = json!(about);
        body["descriptionContentType"] = json!("text/plain");
    }
    if new_title || new_about {
        write(call.key, "/events/update", body).await?;
    }
    Ok(Some("Event saved"))
}

async fn delete_event(call: &Call<'_>, event: &Value) -> Result<Option<&'static str>, String> {
    if event["change"] != true {
        return Err("You may not delete this event".into());
    }
    let what = if event["repeats"] == true {
        "Only this date of the repeating event is deleted."
    } else {
        "It is removed from the connected calendar as well."
    };
    let question = format!("Delete “{}”?", shared::shorten(ui::text(event, "title"), 80));
    if !shared::confirm(call.ctx, &question, what, "Delete Event").await? {
        return Ok(None);
    }
    let body = json!({"id": event["id"], "accountId": event["account"], "calendarId": event["calendar"]});
    write(call.key, "/events/delete", body).await?;
    Ok(Some("Event deleted"))
}

async fn event_form(key: &str, state: &mut Value, title: &str) -> CoreResult {
    let found = match calendars(key).await {
        Ok(found) => found,
        Err(reason) => {
            state["error"] = json!(reason);
            return Ok(shared::failed(state, title, &reason, false));
        }
    };
    let writable: Vec<(String, String)> = found
        .iter()
        .filter(|calendar| calendar["all"] == true || calendar["own"] == true)
        .map(|calendar| {
            let service = ui::text(calendar, "service");
            let tail = if service.is_empty() { String::new() } else { format!(" · {service}") };
            (json!([calendar["account"], calendar["id"]]).to_string(), format!("{}{tail}", ui::text(calendar, "name")))
        })
        .collect();
    if writable.is_empty() {
        let text = "Morgen has no calendar you may write to. Connect one in the Morgen app first.";
        state["error"] = json!(text);
        return Ok(shared::failed(state, title, text, false));
    }
    state["error"] = Value::Null;
    state["still"] = json!(true);
    let now = Now::read();
    let hour = now.local().naive_local().date().and_time(NaiveTime::MIN)
        + Duration::hours(i64::from(chrono::Timelike::hour(&now.local())) + 1);
    let lengths: Vec<(String, String)> =
        [15, 30, 45, 60, 90, 120, 180, 240].iter().map(|m| (m.to_string(), format!("{m} minutes"))).collect();
    let first = writable[0].0.clone();
    let mut view = View::default();
    view.submit("Create Event", "create-event", Value::Null);
    let fields = vec![
        shared::required(shared::input("Form.TextField", "title", "Title", "", "Team meeting")),
        shared::choice("calendar", "Calendar", &first, None, &writable),
        shared::required(shared::input("Form.DatePicker", "start", "Start", &clock::field(hour), "2026-03-05 14:30")),
        shared::checkbox("allDay", "All-day event", false),
        shared::info(shared::choice("duration", "Duration", "60", None, &lengths), "Not used for all-day events."),
        shared::input("Form.TextArea", "description", "Description", "", "Optional"),
        shared::note(&format!("Times are in your computer's time zone, {}.", now.zone.name())),
    ];
    Ok(view.finish(state, title, node("Form", json!({}), fields)))
}

fn new_event(payload: &Value, now: &Now) -> Result<Value, String> {
    let title = shared::typed(payload, "title");
    if title.is_empty() {
        return Err("Enter a title for the event".into());
    }
    let calendar: Value = serde_json::from_str(&shared::typed(payload, "calendar")).unwrap_or_default();
    if !calendar[0].is_string() || !calendar[1].is_string() {
        return Err("Choose a calendar".into());
    }
    let (start, timed) = clock::typed(&shared::typed(payload, "start"), now.zone)
        .ok_or("Enter the start as a date and time, for example 2026-03-05 14:30")?;
    let whole_day = payload["formValues"]["allDay"] == true;
    if !timed && !whole_day {
        return Err("Add the time to the start, for example 2026-03-05 14:30, or choose All-day event".into());
    }
    let length = shared::typed(payload, "duration").parse::<i64>().ok().filter(|m| (1..=10_080).contains(m)).unwrap_or(60);
    // A time that clocks skip in spring would be refused, so it goes through the zone once.
    let start = if whole_day { start.date().and_time(NaiveTime::MIN) } else { clock::at(now.zone, start).naive_local() };
    let mut event = json!({
        "accountId": calendar[0],
        "calendarId": calendar[1],
        "title": title,
        "start": start.format("%Y-%m-%dT%H:%M:%S").to_string(),
        "duration": if whole_day { "P1D".to_owned() } else { iso_duration(length) },
        "timeZone": if whole_day { Value::Null } else { json!(now.zone.name()) },
        "showWithoutTime": whole_day,
    });
    let about = shared::typed(payload, "description");
    if !about.is_empty() {
        event["description"] = json!(about);
    }
    Ok(event)
}

async fn create_event(call: &Call<'_>, state: &mut Value) -> CoreResult {
    let event = new_event(call.payload, &Now::read())?;
    write(call.key, "/events/create", event.clone()).await?;
    *state = json!({"still": true});
    let when = ui::text(&event, "start").replace('T', " ");
    let when = if event["showWithoutTime"] == true { when.get(..10) } else { when.get(..16) }.unwrap_or_default().to_owned();
    let text = format!("# Event created\n\n**{}**, {when}", ui::escape_markdown(ui::text(&event, "title")));
    Ok(shared::done(state, "Event created", &text, &[("Create Another Event", "again", Value::Null)]))
}

// ---------------------------------------------------------------- tasks

fn slim_task(task: &Value) -> Option<Value> {
    let id = ui::text(task, "id");
    if id.is_empty() || task["deleted"] == true {
        return None;
    }
    let mut about = ui::bounded(ui::text(task, "description"), 20_000);
    if ui::text(task, "descriptionContentType").contains("html") {
        about = shared::strip_html(&about);
    }
    Some(json!({
        "id": id,
        "title": Some(ui::clean_line(ui::text(task, "title"), 500)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled task".into()),
        "about": about,
        "due": wall(task, "due").map(clock::field),
        "length": minutes(ui::text(task, "estimatedDuration")),
        "priority": task["priority"].as_u64().unwrap_or_default().min(9),
        "progress": ui::clean_line(ui::text(task, "progress"), 50),
    }))
}

async fn load_tasks(key: &str, state: &mut Value) {
    state["tasks"] = json!([]);
    state["error"] = Value::Null;
    match read(key.to_owned(), "/tasks/list?limit=100".into()).await {
        Ok(answer) => {
            let mut tasks: Vec<Value> = shared::list(&answer["tasks"]).iter().filter_map(slim_task).collect();
            tasks.sort_by_key(|task| (task["due"].is_null(), ui::text(task, "due").to_owned()));
            state["tasks"] = json!(tasks);
            state["loaded"] = json!(Utc::now().timestamp_millis());
        }
        Err(reason) => state["error"] = json!(reason),
    }
}

/// The due date in words. A due time of midnight means the day itself.
fn due(task: &Value, today: NaiveDate) -> String {
    let Some(at) = wall(task, "due") else { return String::new() };
    let day = match (at.date() - today).num_days() {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        -1 => "Yesterday".to_owned(),
        -300..=300 => at.format("%a, %b %-d").to_string(),
        _ => at.format("%b %-d, %Y").to_string(),
    };
    if at.time() == NaiveTime::MIN { day } else { format!("{day}, {}", at.format("%H:%M")) }
}

fn draw_tasks(state: &mut Value) -> Value {
    let today = Now::read().today();
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for task in shared::list(&state["tasks"]) {
        let edit = view.action("Edit Task", "edit-task", reference(task));
        shared::shortcut(&mut view, &edit, "e", &["cmd"]);
        let delete = view.action("Delete Task", "delete-task", reference(task));
        shared::destructive(&mut view, &delete);
        let ids = vec![
            view.action("Complete Task", "complete", reference(task)),
            view.action("View Task", "view-task", reference(task)),
            edit,
            delete,
            refresh.clone(),
        ];
        let about = shared::shorten(ui::text(task, "about"), 100);
        let mut row = ui::list_item(ui::text(task, "id"), ui::text(task, "title"), &about, None, ids);
        row["props"]["icon"] = json!("Circle");
        let mut marks = vec![];
        if let Some(priority) = task["priority"].as_u64().filter(|priority| (1..=4).contains(priority)) {
            marks.push(json!({"tag": format!("P{priority}")}));
        }
        if !task["due"].is_null() {
            marks.push(json!({"text": due(task, today)}));
        }
        row["props"]["accessories"] = json!(marks);
        rows.push(row);
    }
    if rows.is_empty() {
        let (title, text) = match state["error"].as_str() {
            Some(reason) => ("Could not load tasks", reason),
            None => ("No open tasks", "Tasks you add in Morgen appear here, up to 100 of them."),
        };
        let ids = [refresh, view.action("Open Settings", "settings", Value::Null)];
        rows.push(ui::empty("List.EmptyView", title, text, &ids));
    }
    let root = node("List", json!({"searchBarPlaceholder": "Search Morgen tasks"}), rows);
    view.finish(state, "Tasks", root)
}

fn priority_name(task: &Value) -> &'static str {
    let index = task["priority"].as_u64().unwrap_or_default() as usize;
    PRIORITIES.get(index).map_or("", |(_, name)| name)
}

fn show_task(state: &mut Value, task: &Value) -> Value {
    state["still"] = json!(true);
    let mut view = View::default();
    view.action("Complete Task", "complete", reference(task));
    view.action("Edit Task", "edit-task", reference(task));
    let back = view.action("Back to Tasks", "back", Value::Null);
    let delete = view.action("Delete Task", "delete-task", reference(task));
    shared::destructive(&mut view, &delete);
    let status = ui::text(task, "progress").replace('-', " ");
    let rows = [
        shared::label("Due", if task["due"].is_null() { "No date" } else { ui::text(task, "due") }),
        shared::label("Estimated Time", &spoken(task["length"].as_i64().unwrap_or_default())),
        shared::label("Priority", priority_name(task)),
        shared::label("Status", &status),
    ];
    let mut root = shared::detail(page(task), rows.into_iter().flatten().collect());
    root["props"]["backActionId"] = json!(back);
    view.finish(state, "Task", root)
}

fn edit_task(state: &mut Value, task: &Value) -> Value {
    state["still"] = json!(true);
    let mut view = View::default();
    view.submit("Save Task", "save-task", task.clone());
    let back = view.action("Back Without Saving", "back", Value::Null);
    let priority = task["priority"].as_u64().unwrap_or_default().to_string();
    let fields = vec![
        shared::required(shared::input("Form.TextField", "title", "Title", ui::text(task, "title"), "")),
        shared::input("Form.TextArea", "description", "Description", ui::text(task, "about"), "Optional"),
        shared::choice("priority", "Priority", &priority, None, &shared::options(PRIORITIES)),
    ];
    view.finish(state, "Edit Task", node("Form", json!({"backActionId": back}), fields))
}

fn typed_priority(payload: &Value) -> u64 {
    shared::typed(payload, "priority").parse().ok().filter(|priority| *priority <= 9).unwrap_or(0)
}

async fn save_task(call: &Call<'_>, task: &Value) -> Result<Option<&'static str>, String> {
    let title = shared::typed(call.payload, "title");
    if title.is_empty() {
        return Err("Enter a title for the task".into());
    }
    let (about, priority) = (shared::typed(call.payload, "description"), typed_priority(call.payload));
    let mut body = json!({"id": task["id"]});
    if title != ui::text(task, "title") {
        body["title"] = json!(title);
    }
    if about != ui::text(task, "about").trim() {
        body["description"] = json!(about);
    }
    if task["priority"] != priority {
        body["priority"] = json!(priority);
    }
    if body != json!({"id": task["id"]}) {
        write(call.key, "/tasks/update", body).await?;
    }
    Ok(Some("Task saved"))
}

async fn delete_task(call: &Call<'_>, task: &Value) -> Result<Option<&'static str>, String> {
    let question = format!("Delete “{}”?", shared::shorten(ui::text(task, "title"), 80));
    if !shared::confirm(call.ctx, &question, "Its subtasks are deleted from Morgen too.", "Delete Task").await? {
        return Ok(None);
    }
    write(call.key, "/tasks/delete", json!({"id": task["id"]})).await?;
    Ok(Some("Task deleted"))
}

fn task_form(state: &mut Value) -> Value {
    *state = json!({"still": true});
    let mut view = View::default();
    view.submit("Create Task", "create-task", Value::Null);
    let mut lengths = vec![("none".to_owned(), "None".to_owned())];
    lengths.extend([15, 30, 60, 90, 120, 180, 240].iter().map(|m| (m.to_string(), format!("{m} minutes"))));
    let priorities = [("0", "None"), ("1", "Highest"), ("3", "High"), ("5", "Medium"), ("7", "Low"), ("9", "Lowest")];
    let due = shared::input("Form.DatePicker", "due", "Due", "", "2026-03-05 or 2026-03-05 14:30");
    let fields = vec![
        shared::required(shared::input("Form.TextField", "title", "Title", "", "Review the proposal")),
        shared::input("Form.TextArea", "description", "Description", "", "Optional"),
        shared::info(due, "Optional. The time may be left out."),
        shared::choice("duration", "Estimated Time", "none", None, &lengths),
        shared::choice("priority", "Priority", "0", None, &shared::options(priorities)),
        shared::note("The task is created in Morgen itself, not in a connected task app."),
    ];
    view.finish(state, "Create Task", node("Form", json!({}), fields))
}

fn new_task(payload: &Value, now: &Now) -> Result<Value, String> {
    let title = shared::typed(payload, "title");
    if title.is_empty() {
        return Err("Enter a title for the task".into());
    }
    let mut task = json!({"title": title, "priority": typed_priority(payload)});
    let about = shared::typed(payload, "description");
    if !about.is_empty() {
        task["description"] = json!(about);
    }
    let due = shared::typed(payload, "due");
    if !due.is_empty() {
        let (at, _) = clock::typed(&due, now.zone).ok_or("Enter the due date like 2026-03-05 or 2026-03-05 14:30")?;
        task["due"] = json!(at.format("%Y-%m-%dT%H:%M:%S").to_string());
        task["timeZone"] = json!(now.zone.name());
    }
    if let Some(length) = shared::typed(payload, "duration").parse().ok().filter(|m| (1..=10_080).contains(m)) {
        task["estimatedDuration"] = json!(iso_duration(length));
    }
    Ok(task)
}

async fn create_task(call: &Call<'_>, state: &mut Value) -> CoreResult {
    let task = new_task(call.payload, &Now::read())?;
    write(call.key, "/tasks/create", task.clone()).await?;
    *state = json!({"still": true});
    let text = format!("# Task created\n\n**{}** is in your Morgen tasks.", ui::escape_markdown(ui::text(&task, "title")));
    Ok(shared::done(state, "Task created", &text, &[("Create Another Task", "again", Value::Null)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Now {
        let utc = DateTime::parse_from_rfc3339("2026-03-05T10:00:00Z").unwrap().with_timezone(&Utc);
        Now { utc, zone: Tz::Europe__Berlin }
    }

    #[test]
    fn durations_are_read_and_written() {
        for (text, expected) in [("PT1H30M", 90), ("P2D", 2880), ("P1DT2H", 1560), ("P1W", 10_080), ("", 0), ("час", 0), ("P1M", 0)] {
            assert_eq!(minutes(text), expected, "{text}");
        }
        assert_eq!(minutes("P99999999999999999999D"), 366 * 24 * 60);
        assert_eq!([iso_duration(60), iso_duration(45), iso_duration(90)], ["PT1H", "PT45M", "PT1H30M"]);
        assert_eq!(spoken(1530), "1 d 1 h 30 min");
    }

    #[test]
    fn event_times_move_into_the_users_zone() {
        let event = json!({"id": "e", "accountId": "a", "calendarId": "c", "title": "Звонок", "start": "2026-03-05T09:00:00",
            "timeZone": "America/New_York", "duration": "PT1H", "description": "<p>a &amp; b</p>", "descriptionContentType": "text/html"});
        let shown = slim_event(&event, &[], &now()).unwrap();
        assert_eq!((&shown["start"], &shown["end"]), (&json!("2026-03-05 15:00"), &json!("2026-03-05 16:00")));
        assert_eq!((hours(&shown), &shown["about"], &shown["change"]), ("15:00 to 16:00".into(), &json!("a & b"), &json!(false)));
        let days = json!({"id": "e", "start": "2026-03-05T00:00:00", "duration": "P3D", "showWithoutTime": true, "timeZone": "Asia/Tokyo"});
        assert_eq!(hours(&slim_event(&days, &[], &now()).unwrap()), "Until Sat, Mar 7");
        assert_eq!(slim_event(&json!({"start": "never"}), &[], &now()), None);
        assert_eq!(slim_event(&json!({"start": "2026-03-05T00:00:00", "morgen.so:metadata": {"taskId": "t"}}), &[], &now()), None);
    }

    #[test]
    fn rights_decide_what_can_be_changed() {
        let person = |owner: bool, me: bool| json!({"participants": {"p": {"accountOwner": me, "roles": {"owner": owner}}}});
        let (all, own, none) = (json!({"all": true}), json!({"own": true}), json!({}));
        assert!(may_change(&all, &json!({})));
        assert!(may_change(&own, &person(true, true)) && may_change(&own, &person(false, false)));
        assert!(!may_change(&own, &person(true, false)) && !may_change(&own, &json!({})));
        assert!(!may_change(&none, &person(true, true)));
    }

    #[test]
    fn the_window_starts_at_local_midnight() {
        // Clocks go forward in Berlin on 29 March, so the end is an hour earlier in UTC.
        assert_eq!(window(&now(), 30), ("2026-03-04T23:00:00Z".into(), "2026-04-03T22:00:00Z".into()));
    }

    #[test]
    fn new_events_say_what_is_missing() {
        let given = |start: &str, whole: bool| {
            new_event(&json!({"formValues": {"title": "T", "calendar": "[\"a\",\"c\"]", "start": start, "duration": "90", "allDay": whole}}), &now())
        };
        let event = given("2026-03-29 02:30", false).unwrap();
        assert_eq!((&event["start"], &event["duration"], &event["timeZone"]), (&json!("2026-03-29T03:30:00"), &json!("PT1H30M"), &json!("Europe/Berlin")));
        let event = given("2026-03-05", true).unwrap();
        assert_eq!((&event["start"], &event["duration"], &event["timeZone"]), (&json!("2026-03-05T00:00:00"), &json!("P1D"), &Value::Null));
        assert!(given("2026-03-05", false).unwrap_err().contains("Add the time"));
        assert!(given("скоро", false).is_err());
    }

    #[test]
    fn due_dates_read_naturally() {
        let today = now().today();
        let shown = |at: &str| due(&json!({"due": at}), today);
        assert_eq!([shown("2026-03-05 00:00"), shown("2026-03-06 09:30"), shown("2028-01-01 00:00")], ["Today", "Tomorrow, 09:30", "Jan 1, 2028"]);
        assert_eq!(due(&json!({"due": null}), today), "");
    }
}
