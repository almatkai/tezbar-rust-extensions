//! Projects, to-dos and meetings in Basecamp, with an application that the user registers there.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, Timelike, Utc};
use reqwest::Method;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod api;
mod markup;

use api::{address, id, Basecamp, SIGN_IN};

/// Longest description or comment that is kept for a screen.
const LONG: usize = 15_000;

async fn signed_in<'a>(ctx: &'a ExtensionContext, preferences: &'a Value) -> Result<Basecamp<'a>, Fault> {
    let hint = || Fault::titled("Not Signed In", "Open the command View All Basecamps to sign in to Basecamp.");
    Basecamp::open(ctx, preferences).await?.ok_or_else(hint)
}

/// An id that a screen or the private file holds, checked again before it goes into an address.
fn part(holder: &Value, name: &str) -> Result<String, Fault> {
    id(&holder[name]).ok_or_else(|| Fault::titled("Nothing Chosen", "This entry is no longer valid. Go back and choose it again."))
}

// ---------------------------------------------------------------- what is kept of the answers

fn names(people: &Value) -> Vec<String> {
    kit::array(people).iter().map(|person| kit::show(&person["name"])).filter(|name| !name.is_empty()).collect()
}

fn todo_list(raw: &Value) -> Option<Value> {
    Some(json!({"id": id(&raw["id"])?, "title": kit::show(&raw["title"]), "done": kit::show(&raw["completed_ratio"]), "url": kit::show(&raw["app_url"])}))
}

fn todo(raw: &Value) -> Option<Value> {
    let state = kit::show(&raw["status"]);
    let state = if raw["completed"] == true { "Completed" } else if state == "active" { "Active" } else { &state };
    Some(json!({
        "id": id(&raw["id"])?, "title": kit::show(&raw["title"]), "done": raw["completed"] == true, "state": state,
        "due": kit::show(&raw["due_on"]), "starts": kit::show(&raw["starts_on"]), "created": kit::when(&raw["created_at"]),
        "list": kit::show(&raw["parent"]["title"]), "list_url": kit::show(&raw["parent"]["app_url"]),
        "by": kit::show(&raw["creator"]["name"]), "company": kit::show(&raw["creator"]["company"]["name"]),
        "people": names(&raw["assignees"]), "watchers": names(&raw["completion_subscribers"]),
        "comments": raw["comments_count"].as_u64().unwrap_or(0), "clients": raw["visible_to_clients"] == true,
        "url": kit::show(&raw["app_url"]), "comments_url": kit::show(&raw["comments_url"]),
        "text": ui::bounded(&markup::to_markdown(text(raw, "description")), LONG),
    }))
}

fn comment(raw: &Value) -> Option<Value> {
    Some(json!({
        "id": id(&raw["id"])?, "by": kit::show(&raw["creator"]["name"]), "created": kit::when(&raw["created_at"]),
        "text": ui::bounded(&markup::to_markdown(text(raw, "content")), LONG),
    }))
}

// ---------------------------------------------------------------- dates and people of the forms

/// A day that was typed or picked.
fn day(raw: &str) -> Option<NaiveDate> {
    let raw = raw.trim();
    let moment = DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Local).date_naive());
    moment.ok().or_else(|| NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok())
}

/// A moment that was typed or picked, in the time of this computer.
fn moment(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.to_utc());
    }
    let formats = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"];
    let at = formats.iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())?;
    at.and_local_timezone(Local).earliest().map(|at| at.to_utc())
}

/// The ids of the names chosen in a field.
fn chosen_people(payload: &Value, field: &str, people: &Value) -> Result<Vec<u64>, String> {
    let known = kit::array(people);
    let find = |name: &Value| known.iter().find(|person| person[1] == *name).and_then(|person| person[0].as_str()?.parse().ok());
    let chosen = kit::array(&payload["formValues"][field]);
    chosen.iter().map(|name| find(name).ok_or_else(|| "Choose the people again".to_owned())).collect()
}

/// Field names contain the project, so people chosen in one project do not stay in the next one.
fn slot(screen: &Value, name: &str) -> String {
    format!("{name}-{}", text(screen, "project"))
}

fn people_field(screen: &Value, name: &str, title: &str) -> Value {
    let options: Vec<Value> = kit::array(&screen["people"]).iter().map(|person| json!([person[1], person[1]])).collect();
    kit::field("TagPicker", &slot(screen, name), title, screen, json!([]), json!({"options": options}))
}

fn todo_fields(screen: &Value, notify: bool) -> Vec<Value> {
    vec![
        kit::field("TextField", "title", "Title", screen, json!(""), json!({"placeholder": "What is to be done?"})),
        people_field(screen, "assignees", "Assigned to"),
        kit::field("Checkbox", "notify", "", screen, json!(notify), json!({"label": "Tell them about the assignment"})),
        people_field(screen, "watchers", "When Done, Notify"),
        kit::field("DatePicker", "due", "Due On", screen, json!(""), json!({"type": "date", "placeholder": "2026-12-31, or empty"})),
        kit::field("TextArea", "notes", "Notes", screen, json!(""), json!({"placeholder": "Details, with **Markdown**"})),
    ]
}

/// The body of a new to-do, or the fields that are wrong.
fn new_todo(payload: &Value, screen: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let title = kit::typed(payload, "title");
    if title.is_empty() {
        errors.push(("title", "Title is required".to_owned()));
    }
    let due = kit::typed(payload, "due");
    let due_on = day(&due);
    if !due.is_empty() && due_on.is_none() {
        errors.push(("due", "Write the day as 2026-12-31".to_owned()));
    }
    let mut people = |name: &str| {
        chosen_people(payload, &slot(screen, name), &screen["people"]).unwrap_or_else(|error| {
            errors.push(("title", error));
            vec![]
        })
    };
    let (assignees, watchers) = (people("assignees"), people("watchers"));
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut body = Map::from_iter([("content".to_owned(), json!(title))]);
    let notes = kit::typed_text(payload, "notes");
    if !notes.is_empty() {
        body.insert("description".into(), json!(markup::to_html(&notes)));
    }
    if let Some(due_on) = due_on {
        body.insert("due_on".into(), json!(due_on.to_string()));
    }
    if !assignees.is_empty() {
        body.insert("assignee_ids".into(), json!(assignees));
        body.insert("notify".into(), json!(kit::ticked(payload, "notify")));
    }
    if !watchers.is_empty() {
        body.insert("completion_subscriber_ids".into(), json!(watchers));
    }
    Ok(Value::Object(body))
}

/// The body of a new meeting, or the fields that are wrong.
fn new_meeting(payload: &Value, screen: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let title = kit::typed(payload, "summary");
    if title.is_empty() {
        errors.push(("summary", "Title is required".to_owned()));
    }
    let all_day = screen["all_day"] == true;
    let mut times = [String::new(), String::new()];
    if all_day {
        match day(&kit::typed(payload, "day")) {
            // Basecamp wants the same day as start and end.
            Some(day) => times = [day.to_string(), day.to_string()],
            None => errors.push(("day", "Write the day as 2026-12-31".to_owned())),
        }
    } else {
        let [start, end] = ["start", "end"].map(|name| moment(&kit::typed(payload, name)));
        for (name, at) in [("start", start), ("end", end)] {
            if at.is_none() {
                errors.push((name, "Write the time as 2026-12-31 14:30".to_owned()));
            }
        }
        if let (Some(start), Some(end)) = (start, end) {
            if end < start {
                errors.push(("end", "The end is before the start".to_owned()));
            }
            times = [start, end].map(|at| at.to_rfc3339_opts(SecondsFormat::Secs, true));
        }
    }
    let people = chosen_people(payload, &slot(screen, "participants"), &screen["people"]).unwrap_or_else(|error| {
        errors.push(("summary", error));
        vec![]
    });
    if !errors.is_empty() {
        return Err(errors);
    }
    let [starts_at, ends_at] = times;
    let mut body = Map::from_iter([("summary".to_owned(), json!(title)), ("starts_at".into(), json!(starts_at)), ("ends_at".into(), json!(ends_at)), ("all_day".into(), json!(all_day))]);
    let notes = kit::typed_text(payload, "description");
    if !notes.is_empty() {
        body.insert("description".into(), json!(markup::to_html(&notes)));
    }
    if !people.is_empty() {
        body.insert("participant_ids".into(), json!(people));
        body.insert("notify".into(), json!(kit::ticked(payload, "notify")));
    }
    Ok(Value::Object(body))
}

// ---------------------------------------------------------------- menus that depend on each other

/// The menus of the two forms: name in the screen, title, and the list with their entries.
const MENUS: [(&str, &str, &str); 4] = [("account", "Account", "accounts"), ("project", "Project", "projects"), ("list", "To-Do List", "lists"), ("schedule", "Schedule", "schedules")];

/// The entry of the private file with the last choices of a form.
fn memory(screen: &Value) -> &'static str {
    if screen["kind"] == "meeting" { "meeting-form" } else { "todo-form" }
}

/// `wanted` when the list has it, or else its only entry.
fn settled(rows: &[Value], wanted: &Value) -> Value {
    let known = rows.iter().find(|row| row["id"] == *wanted);
    known.or(rows.first().filter(|_| rows.len() == 1)).map_or(json!(""), |row| row["id"].clone())
}

/// Fetches the lists below the chosen account or project, and chooses what was chosen last time.
async fn fill(api: &mut Basecamp<'_>, screen: &mut Value, wanted: &Value, from_project: bool) -> Result<(), Fault> {
    for name in ["lists", "schedules", "people", "list", "schedule"] {
        screen[name] = Value::Null;
    }
    let Some(account) = id(&screen["account"]) else {
        (screen["projects"], screen["project"]) = (Value::Null, Value::Null);
        return Ok(());
    };
    if !from_project {
        (screen["projects"], screen["project"]) = (Value::Null, Value::Null);
        let projects = api.all_projects(&account).await?;
        screen["project"] = settled(&projects, &wanted["project"]);
        screen["projects"] = projects.into();
    }
    let Some(project) = id(&screen["project"]) else { return Ok(()) };
    let kind = if screen["kind"] == "meeting" { "schedule" } else { "todoset" };
    let tools: Vec<Value> = kit::array(&screen["projects"])
        .iter()
        .filter(|one| one["id"] == project.as_str())
        .flat_map(|one| kit::array(&one["tools"]))
        .filter(|tool| tool["kind"] == kind)
        .cloned()
        .collect();
    if kind == "schedule" {
        screen["schedule"] = settled(&tools, &wanted["schedule"]);
        screen["schedules"] = tools.into();
    } else if let Some(set) = tools.first().and_then(|tool| id(&tool["id"])) {
        let lists = api.pages(&address(&account, &format!("buckets/{project}/todosets/{set}/todolists.json"))).await?;
        screen["lists"] = lists.iter().filter_map(todo_list).collect();
    }
    screen["people"] = api.people(&account, &project).await?;
    Ok(())
}

/// Start and end of a new meeting: from now on, or from the next full hour.
fn suggest_times(screen: &mut Value, full_hour: bool) {
    let now = Local::now().naive_local();
    let later = |hours: i64| TimeDelta::try_hours(hours).and_then(|hours| now.checked_add_signed(hours)).unwrap_or(now);
    let full = |at: NaiveDateTime| if full_hour { at.with_minute(0).unwrap_or(at) } else { at };
    let hours = if full_hour { [1, 2] } else { [0, 1] };
    for (name, hours) in ["start", "end"].into_iter().zip(hours) {
        screen[name] = json!(full(later(hours)).format("%Y-%m-%d %H:%M").to_string());
    }
    screen["day"] = json!(now.date().succ_opt().unwrap_or(now.date()).to_string());
}

fn menu_field(screen: &Value, view: &mut View, name: &str) -> Option<Value> {
    let (_, title, rows) = MENUS.iter().find(|(known, ..)| *known == name)?;
    let mut options = vec![json!(["", "Choose…"])];
    options.extend(kit::array(&screen[*rows]).iter().map(|row| {
        let title = text(row, if row["name"].is_string() { "name" } else { "title" });
        json!([row["id"], if row["bookmarked"] == true { format!("★ {title}") } else { title.to_owned() }])
    }));
    let chosen = text(screen, name);
    let extra = json!({"options": options, "value": chosen, "actionId": kit::live(view, &format!("pick-{name}"), "pick", json!(name))});
    Some(kit::field("Dropdown", name, title, screen, json!(chosen), extra))
}

// ---------------------------------------------------------------- the screens

struct Trek;

impl Trek {
    /// Turns the answers of a form into a request, once.
    async fn submit(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let kind = text(screen, "kind").to_owned();
        let mut errors: Vec<(&str, String)> = vec![];
        let needed: &[&str] = match kind.as_str() {
            "pick" => &["account", "project", "list"],
            "meeting" => &["account", "project", "schedule"],
            _ => &[],
        };
        for (name, title, _) in MENUS.iter().filter(|(name, ..)| needed.contains(name) && text(screen, name).is_empty()) {
            errors.push((name, format!("{title} is required")));
        }
        let made = if kind == "meeting" { new_meeting(payload, screen) } else { new_todo(payload, screen) };
        let body = match made {
            Ok(body) if errors.is_empty() => body,
            Ok(_) => return Err(kit::invalid(screen, payload, &errors)),
            Err(more) => {
                errors.extend(more);
                return Err(kit::invalid(screen, payload, &errors));
            }
        };
        let (account, project) = (part(screen, "account")?, part(screen, "project")?);
        let path = if kind == "meeting" {
            format!("buckets/{project}/schedules/{}/entries.json", part(screen, "schedule")?)
        } else {
            format!("buckets/{project}/todolists/{}/todos.json", part(screen, "list")?)
        };
        kit::keep_typed(screen, payload);
        let made = signed_in(ctx, &payload["preferences"]).await?.change(Method::POST, &address(&account, &path), Some(body)).await?;
        if kind != "meeting" {
            let said = "To-do created".to_owned();
            return Ok(if screen["pushed"] == true { After::Done(said) } else { After::Left(said) });
        }
        let link = web::safe_link(text(&made, "app_url")).filter(|_| payload["preferences"]["copyMeetingUrl"] != false);
        Ok(After::Left(match link {
            Some(link) => kit::copied(ctx, "Meeting scheduled", &link).await,
            None => "Meeting scheduled".into(),
        }))
    }

    /// One of the menus above the fields got another value.
    async fn pick(&self, ctx: &ExtensionContext, payload: &Value, name: &str, screen: &mut Value) -> Result<After, Fault> {
        let Some((name, _, rows)) = MENUS.iter().find(|(known, ..)| *known == name) else { return Ok(After::Redraw) };
        let value = json!(kit::chosen(payload));
        if value == screen[*name] || value != "" && !kit::array(&screen[*rows]).iter().any(|row| row["id"] == value) {
            return Ok(After::Redraw);
        }
        // The app keeps what was typed into the other fields.
        (screen["values"], screen["errors"]) = (Value::Null, Value::Null);
        screen[*name] = value;
        let last = |screen: &Value| json!({"account": screen["account"], "project": screen["project"], "schedule": screen["schedule"]});
        let filled = if matches!(*name, "account" | "project") {
            let mut api = signed_in(ctx, &payload["preferences"]).await?;
            fill(&mut api, screen, &Value::Null, *name == "project").await
        } else {
            Ok(())
        };
        kit::save(ctx, memory(screen), last(screen)).await?;
        filled.map(|()| After::Redraw)
    }
}

impl App for Trek {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "view-projects" => json!({"kind": "projects", "default": true, "search": "here"}),
            "create-todo-default-list" => json!({"kind": "create", "default": true}),
            "create-todo" => json!({"kind": "pick"}),
            "schedule-meeting" => json!({"kind": "meeting"}),
            _ => json!({"kind": "accounts", "search": "here"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if matches!(kind.as_str(), "dock" | "comment") {
            return Ok(());
        }
        screen["signin"] = Value::Null;
        if screen["default"] == true {
            let saved = kit::saved(ctx, if kind == "projects" { "basecamp" } else { "list" }).await;
            screen["missing"] = json!(!saved.is_object());
            if !saved.is_object() {
                return Ok(());
            }
            for name in ["account", "name", "project", "list"] {
                screen[name] = saved[name].clone();
            }
        }
        let Some(mut api) = Basecamp::open(ctx, &payload["preferences"]).await? else {
            return SIGN_IN.ask_user(ctx, &payload["preferences"], screen).await;
        };
        let afresh = screen["afresh"] == true;
        if afresh {
            api::forget(ctx).await?;
        }
        if matches!(kind.as_str(), "accounts" | "pick" | "meeting") {
            let accounts = api.accounts().await?;
            if kind == "accounts" {
                screen["chosen"] = kit::saved(ctx, "basecamp").await["account"].clone();
                screen["rows"] = accounts;
                return Ok(());
            }
            let last = kit::saved(ctx, memory(screen)).await;
            screen["account"] = settled(kit::array(&accounts), &last["account"]);
            screen["accounts"] = accounts;
            if kind == "meeting" && !screen["start"].is_string() {
                suggest_times(screen, false);
            }
            return fill(&mut api, screen, &last, false).await;
        }
        let account = part(screen, "account")?;
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        let (found, more): (Vec<Value>, bool) = match kind.as_str() {
            "projects" => api.projects(&account, page).await?,
            "create" => {
                screen["people"] = api.people(&account, &part(screen, "project")?).await?;
                return Ok(());
            }
            "lists" => {
                screen["chosen"] = kit::saved(ctx, "list").await["list"].clone();
                let url = address(&account, &format!("buckets/{}/todosets/{}/todolists.json", part(screen, "project")?, part(screen, "set")?));
                let (rows, more) = api.page(&url, page).await?;
                (rows.iter().filter_map(todo_list).collect(), more)
            }
            "todos" => {
                let url = address(&account, &format!("buckets/{}/todolists/{}/todos.json", part(screen, "project")?, part(screen, "list")?));
                let (rows, more) = api.page(&url, page).await?;
                (rows.iter().filter_map(todo).collect(), more)
            }
            _ => {
                let (rows, more) = api.page(&kit::show(&screen["todo"]["comments_url"]), page).await?;
                (rows.iter().filter_map(comment).collect(), more)
            }
        };
        let mut rows = if page > 1 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
        rows.extend(found);
        rows.sort_by_key(|row| row["bookmarked"] != true);
        screen["rows"] = rows.into();
        screen["page"] = json!(page);
        screen["more"] = json!(more);
        Ok(())
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if let Some(done) = SIGN_IN.act(ctx, verb, payload, screen).await? {
            return Ok(if done { After::Reload } else { After::Redraw });
        }
        let preferences = &payload["preferences"];
        match verb {
            "sign-out" => {
                SIGN_IN.sign_out(ctx).await?;
                api::forget(ctx).await?;
                Ok(After::Reload)
            }
            "default-basecamp" => {
                let said = if data.is_null() { "Default Basecamp removed" } else { "Default Basecamp set" };
                kit::save(ctx, "basecamp", data).await?;
                Ok(After::Changed(said.into()))
            }
            "default-list" => {
                let said = if data.is_null() { "Default to-do list removed" } else { "Default to-do list set" };
                kit::save(ctx, "list", data).await?;
                Ok(if screen["pushed"] == true { After::Done(said.into()) } else { After::Changed(said.into()) })
            }
            "complete" => {
                let (account, project, todo) = (part(screen, "account")?, part(screen, "project")?, part(&data, "id")?);
                let url = address(&account, &format!("buckets/{project}/todos/{todo}/completion.json"));
                signed_in(ctx, preferences).await?.change(Method::POST, &url, None).await?;
                let said = "To-do marked as complete".to_owned();
                Ok(if screen["kind"] == "comments" { After::Done(said) } else { After::Changed(said) })
            }
            "trash" => {
                let (account, project, todo) = (part(screen, "account")?, part(screen, "project")?, part(&data, "id")?);
                let question = format!("\"{}\" goes to the trash of Basecamp.", ui::clean_line(text(&data, "title"), 200));
                if !kit::confirm(ctx, "Move this to-do to the trash?", &question, "Move to Trash").await? {
                    return Ok(After::Stay);
                }
                let url = address(&account, &format!("buckets/{project}/recordings/{todo}/status/trashed.json"));
                signed_in(ctx, preferences).await?.change(Method::PUT, &url, None).await?;
                Ok(After::Changed("To-do moved to the trash".into()))
            }
            "add-comment" => {
                let body = kit::typed_text(payload, "comment");
                if body.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("comment", "Write a comment first".into())]));
                }
                kit::keep_typed(screen, payload);
                let url = kit::show(&screen["url"]);
                signed_in(ctx, preferences).await?.change(Method::POST, &url, Some(json!({"content": markup::to_html(&body)}))).await?;
                Ok(After::Done("Comment added".into()))
            }
            "submit" => self.submit(ctx, payload, screen).await,
            "pick" => self.pick(ctx, payload, data.as_str().unwrap_or_default(), screen).await,
            "all-day" => {
                (screen["values"], screen["errors"]) = (Value::Null, Value::Null);
                screen["all_day"] = json!(payload["formValues"]["value"] == true);
                suggest_times(screen, true);
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["signin"].is_string() {
            return SIGN_IN.draw(screen, view);
        }
        if screen["missing"] == true {
            return missing(screen, view);
        }
        match text(screen, "kind") {
            "projects" => projects(screen, view),
            "dock" => dock(screen, view),
            "lists" => lists(screen, view),
            "todos" => todos(screen, view),
            "comments" => comments(screen, view),
            "comment" => {
                let send = view.submit("Add Comment", "add-comment", Value::Null);
                let field = kit::field("TextArea", "comment", "Comment", screen, json!(""), json!({"placeholder": "Your comment, with **Markdown**"}));
                ("Add Comment".into(), kit::form(vec![field], vec![send]))
            }
            "create" => {
                let actions = vec![view.submit("Create Todo", "submit", Value::Null), view.action("Clear Default Todo List", "default-list", Value::Null)];
                ("Create Todo".into(), kit::form(todo_fields(screen, false), actions))
            }
            "pick" => {
                let mut fields: Vec<Value> = ["account", "project", "list"].iter().filter_map(|name| menu_field(screen, view, name)).collect();
                fields.extend(todo_fields(screen, true));
                let actions = vec![view.submit("Create Todo", "submit", Value::Null), kit::refresh(view)];
                ("Create Todo".into(), kit::form(fields, actions))
            }
            "meeting" => meeting(screen, view),
            _ => accounts(screen, view),
        }
    }
}

fn missing(screen: &Value, view: &mut View) -> (String, Value) {
    let (what, how) = if screen["kind"] == "projects" {
        ("No Default Basecamp Set", "choose **Set Default Basecamp** for the account you use most")
    } else {
        ("No Default Todo List Set", "go to a project and its to-do lists, then choose **Set Default Todo List**")
    };
    let all = view.action("View All Basecamps", "push", json!({"kind": "accounts", "search": "here"}));
    (what.into(), kit::detail(&format!("# {what}\n\nPress Enter to see your Basecamps. There, {how}."), vec![], vec![all]))
}

/// A list whose search and further pages work the same way everywhere.
fn listing(screen: &Value, view: &mut View, hint: &str, none: &str, words: impl Fn(&Value) -> String, mut row: impl FnMut(&Value, &mut View) -> Value) -> Value {
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), words);
    let mut rows: Vec<Value> = found.into_iter().map(|one| row(one, view)).collect();
    if rows.is_empty() {
        let refresh = kit::refresh(view);
        rows.push(kit::nothing(none, "", &[refresh]));
    }
    kit::list(rows, kit::props(screen, hint, more || screen["more"] == true))
}

fn accounts(screen: &Value, view: &mut View) -> (String, Value) {
    let named = |row: &Value| text(row, "name").to_owned();
    let root = listing(screen, view, "Search accounts...", "No Basecamps", named, |one, view| {
        let (account, name) = (text(one, "id"), text(one, "name"));
        let chosen = screen["chosen"] == one["id"];
        let mut actions = vec![
            view.action("Select Account", "push", json!({"kind": "projects", "search": "here", "account": account, "name": name})),
            view.action("Set Default Basecamp", "default-basecamp", json!({"account": account, "name": name})),
        ];
        if screen["chosen"].is_string() {
            actions.push(view.action("Remove Default Basecamp", "default-basecamp", Value::Null));
        }
        actions.push(kit::refresh(view));
        actions.push(view.action("Sign Out", "sign-out", Value::Null));
        let extras = if chosen { vec!["★".into()] } else { vec![] };
        Row { id: account, title: name, icon: kit::icon("folder", "green"), extras, actions, ..Row::default() }.build()
    });
    ("Basecamps".into(), root)
}

fn projects(screen: &Value, view: &mut View) -> (String, Value) {
    let account = text(screen, "account");
    let named = |row: &Value| text(row, "name").to_owned();
    let root = listing(screen, view, "Search projects...", "No Projects", named, |one, view| {
        let (project, name) = (text(one, "id"), text(one, "name"));
        let actions = vec![
            view.action("Select Project", "push", json!({"kind": "dock", "account": account, "project": project, "name": name, "tools": one["tools"]})),
            kit::open(view, "Open Project", &format!("https://3.basecamp.com/{account}/projects/{project}")),
            kit::refresh(view),
        ];
        let icon = if one["bookmarked"] == true { kit::icon("star", "yellow") } else { kit::icon("folder", "blue") };
        Row { id: project, title: name, icon, actions, ..Row::default() }.build()
    });
    let name = text(screen, "name");
    (if name.is_empty() { "Projects" } else { name }.into(), root)
}

fn dock(screen: &Value, view: &mut View) -> (String, Value) {
    let mut rows = vec![];
    for tool in kit::array(&screen["tools"]).iter().filter(|tool| tool["kind"] == "todoset") {
        let next = json!({"kind": "lists", "search": "here", "account": screen["account"], "project": screen["project"], "set": tool["id"], "name": screen["name"]});
        let actions = vec![view.action("View Todo Lists", "push", next), kit::open(view, "Open in Browser", text(tool, "url"))];
        rows.push(Row { id: text(tool, "id"), title: text(tool, "title"), subtitle: "To-do lists", icon: kit::icon("checkmark", "green"), actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        rows.push(kit::nothing("No To-Dos Here", "The to-do tool of this project is turned off in Basecamp.", &[]));
    }
    (text(screen, "name").into(), kit::list(rows, json!({"filtering": true})))
}

fn lists(screen: &Value, view: &mut View) -> (String, Value) {
    let named = |row: &Value| text(row, "title").to_owned();
    let root = listing(screen, view, "Search to-do lists...", "No To-Do Lists", named, |one, view| {
        let (list, title) = (text(one, "id"), text(one, "title"));
        let chosen = screen["chosen"] == one["id"];
        let place = json!({"account": screen["account"], "project": screen["project"], "list": list});
        let next = json!({"kind": "todos", "search": "here", "account": screen["account"], "project": screen["project"], "list": list, "name": title});
        let mut actions = vec![view.action("View Todos", "push", next), kit::open(view, "Open in Browser", text(one, "url"))];
        if !chosen {
            actions.push(view.action("Set Default Todo List", "default-list", place));
        }
        if screen["chosen"].is_string() {
            actions.push(view.action("Remove Default Todo List", "default-list", Value::Null));
        }
        actions.push(kit::refresh(view));
        let done = text(one, "done");
        let extras = vec![if done.is_empty() { String::new() } else { format!("{done} done") }, if chosen { "★".into() } else { String::new() }];
        Row { id: list, title, icon: kit::icon("textdocument", "green"), extras, actions, ..Row::default() }.build()
    });
    (text(screen, "name").into(), root)
}

fn todos(screen: &Value, view: &mut View) -> (String, Value) {
    let words = |row: &Value| format!("{} {}", text(row, "title"), kit::array(&row["people"]).iter().map(kit::show).collect::<Vec<_>>().join(" "));
    let create = json!({"kind": "create", "pushed": true, "account": screen["account"], "project": screen["project"], "list": screen["list"]});
    let mut root = listing(screen, view, "Search to-dos...", "No To-Dos", words, |one, view| {
        let (number, title) = (text(one, "id"), text(one, "title"));
        let about = json!({"id": number, "title": title, "url": one["url"], "comments_url": one["comments_url"]});
        let mut actions = vec![
            view.action("View Comments", "push", json!({"kind": "comments", "search": "here", "account": screen["account"], "project": screen["project"], "todo": about})),
            kit::open(view, "Open Todo", text(one, "url")),
            kit::copy(view, "Copy URL to Todo", text(one, "url"), "URL copied"),
        ];
        kit::shortcut(view, &["cmd"], ".");
        actions.push(view.action("Create Todo", "push", create.clone()));
        kit::shortcut(view, &["cmd"], "n");
        if one["done"] != true {
            actions.push(view.action("Mark as Complete", "complete", json!({"id": number})));
        }
        actions.push(view.action("Move to Trash", "trash", json!({"id": number, "title": title})));
        kit::shortcut(view, &["cmd"], "backspace");
        actions.push(kit::refresh(view));

        let people: Vec<String> = kit::array(&one["people"]).iter().map(kit::show).collect();
        let subtitle = if people.is_empty() { String::new() } else { format!("Assigned to: {}", people.join(", ")) };
        let colour = if one["done"] == true { "green" } else { "orange" };
        let mut item = Row { id: number, title, subtitle: &subtitle, icon: kit::icon(if one["done"] == true { "checkmark" } else { "circle" }, colour), extras: vec![text(one, "due").into(), text(one, "state").into()], actions }.build();
        let tags = |names: &Value| kit::array(names).iter().map(|name| (kit::show(name), "")).collect::<Vec<_>>();
        let count = one["comments"].as_u64().filter(|count| *count > 0).map(|count| count.to_string()).unwrap_or_default();
        let facts = vec![
            Fact::Tags("Status", vec![(text(one, "state").into(), colour)]),
            Fact::Label("Due Date", text(one, "due").into()),
            Fact::Link("Todo List", text(one, "list").into(), text(one, "list_url").into()),
            Fact::Line,
            Fact::Label("Created By", text(one, "by").into()),
            Fact::Label("Company", text(one, "company").into()),
            Fact::Label("Created", text(one, "created").into()),
            Fact::Label("Starts", text(one, "starts").into()),
            Fact::Tags("Assignees", tags(&one["people"])),
            Fact::Tags("Subscribers", tags(&one["watchers"])),
            Fact::Label("Comments", count),
            Fact::Line,
            Fact::Label("Visibility", if one["clients"] == true { "Visible to Clients" } else { "Internal Only" }.into()),
        ];
        let body = if text(one, "text").is_empty() { "No description" } else { text(one, "text") };
        kit::aside(&mut item, &format!("### {}\n\n{body}", ui::escape_markdown(title)), facts);
        item
    });
    if kit::array(&screen["rows"]).is_empty() {
        // A new list has no row that could offer this.
        let create = view.action("Create Todo", "push", create);
        let refresh = kit::refresh(view);
        root = kit::list(vec![kit::nothing("No To-Dos", "Nothing is open in this list.", &[create, refresh])], kit::props(screen, "Search to-dos...", false));
    }
    root["props"]["isShowingDetail"] = json!(true);
    (text(screen, "name").into(), root)
}

fn comments(screen: &Value, view: &mut View) -> (String, Value) {
    let about = &screen["todo"];
    let offers = |view: &mut View| {
        let mut ids = vec![
            view.action("Add Comment", "push", json!({"kind": "comment", "url": about["comments_url"]})),
            kit::open(view, "Open in Browser", text(about, "url")),
            view.action("Mark Todo Complete", "complete", json!({"id": about["id"]})),
        ];
        kit::shortcut(view, &["cmd"], "e");
        ids.push(kit::refresh(view));
        ids
    };
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |row| format!("{} {}", text(row, "by"), text(row, "text")));
    let mut rows = vec![];
    for one in found {
        let title = format!("Comment by {}", text(one, "by"));
        let mut item = Row { id: text(one, "id"), title: &title, icon: kit::icon("person", "blue"), extras: vec![text(one, "created").into()], actions: offers(view), ..Row::default() }.build();
        kit::aside(&mut item, &format!("**{}**\n\n*{}*\n\n{}", ui::escape_markdown(text(one, "by")), text(one, "created"), text(one, "text")), vec![]);
        rows.push(item);
    }
    if rows.is_empty() {
        rows.push(kit::nothing("No Comments Yet", "", &offers(view)));
    }
    let props = kit::also(kit::props(screen, "Search comments...", more || screen["more"] == true), "isShowingDetail", true);
    (format!("Comments for {}", text(about, "title")), kit::list(rows, props))
}

fn meeting(screen: &Value, view: &mut View) -> (String, Value) {
    let mut fields: Vec<Value> = ["account", "project"].iter().filter_map(|name| menu_field(screen, view, name)).collect();
    if !text(screen, "project").is_empty() {
        if kit::array(&screen["schedules"]).is_empty() {
            fields.push(kit::describe("No Schedule Available", "The schedule of this project is turned off in Basecamp. Choose another project."));
        } else {
            fields.extend(menu_field(screen, view, "schedule"));
            fields.push(kit::field("TextField", "summary", "Meeting Title", screen, json!(""), json!({"placeholder": "What is the meeting about?"})));
            let all_day = screen["all_day"] == true;
            fields.push(kit::field("Checkbox", "allDay", "", screen, json!(all_day), json!({"label": "All Day Event", "value": all_day, "actionId": kit::live(view, "all-day", "all-day", Value::Null)})));
            let shown: &[(&str, &str)] = if all_day { &[("day", "Date")] } else { &[("start", "Start Date & Time"), ("end", "End Date & Time")] };
            for (name, title) in shown {
                let extra = if all_day { json!({"type": "date", "placeholder": "2026-12-31"}) } else { json!({"placeholder": "2026-12-31 14:30"}) };
                fields.push(kit::field("DatePicker", name, title, screen, screen[*name].clone(), extra));
            }
            fields.push(people_field(screen, "participants", "Participants"));
            fields.push(kit::field("Checkbox", "notify", "", screen, json!(true), json!({"label": "Tell the participants about this meeting"})));
            fields.push(kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "Details, with **Markdown**"})));
        }
    }
    let actions = vec![view.submit("Schedule Meeting", "submit", Value::Null), kit::refresh(view)];
    ("Schedule Meeting".into(), kit::form(fields, actions))
}

/// Adds a to-do to the default list without a window.
async fn quick(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let title = ui::clean_line(text(&payload["argumentValues"], "todo-name"), 2000);
    if title.is_empty() {
        return Err("Write what is to be done".into());
    }
    let saved = kit::saved(ctx, "list").await;
    if !saved.is_object() {
        return Err("No default to-do list set: open View All Basecamps, go to a list and choose Set Default Todo List".into());
    }
    let (account, project, list) = (part(&saved, "account")?, part(&saved, "project")?, part(&saved, "list")?);
    let mut body = Map::from_iter([("content".to_owned(), json!(title))]);
    let notes = ui::bounded(text(&payload["argumentValues"], "todo-description"), 100_000);
    if !notes.trim().is_empty() {
        body.insert("description".into(), json!(markup::to_html(notes.trim())));
    }
    let url = address(&account, &format!("buckets/{project}/todolists/{list}/todos.json"));
    signed_in(ctx, &payload["preferences"]).await?.change(Method::POST, &url, Some(Value::Object(body))).await?;
    Ok(sdk::no_view("To-do created"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "quick-create-todo" {
        return if op == "extension:run-command" { quick(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Trek, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_dates_are_understood() {
        assert_eq!(day(" 2026-12-31 "), NaiveDate::from_ymd_opt(2026, 12, 31));
        assert!(["", "завтра утром", "2026-13-01", "31.12.2026"].iter().all(|raw| day(raw).is_none() && moment(raw).is_none()));
        assert_eq!(moment("2026-12-31T10:00:00+02:00").map(|at| at.to_rfc3339_opts(SecondsFormat::Secs, true)), Some("2026-12-31T08:00:00Z".into()));
        assert_eq!(moment("2026-12-31 14:30"), moment("2026-12-31T14:30:00"));
    }

    fn sent(fields: Value) -> Value {
        json!({"formValues": fields})
    }

    #[test]
    fn a_todo_holds_only_what_was_filled_in() {
        let screen = json!({"project": "7", "people": [["1", "Анна"], ["2", "Li"]]});
        assert_eq!(new_todo(&sent(json!({"title": " Мост 👋 ", "notify": true})), &screen), Ok(json!({"content": "Мост 👋"})));
        let full = sent(json!({"title": "x", "assignees-7": ["Li"], "watchers-7": ["Анна"], "notify": true, "due": "2026-12-31", "notes": "**b**"}));
        let body = json!({"content": "x", "assignee_ids": [2], "notify": true, "completion_subscriber_ids": [1], "due_on": "2026-12-31", "description": "<div><strong>b</strong></div>"});
        assert_eq!(new_todo(&full, &screen), Ok(body));
        let wrong = new_todo(&sent(json!({"title": "", "due": "soon", "assignees-7": ["Nobody"]})), &screen).unwrap_err();
        assert_eq!(wrong.iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["title", "due", "title"]);
    }

    #[test]
    fn a_meeting_has_a_valid_time() {
        let screen = json!({"project": "7", "people": []});
        let made = new_meeting(&sent(json!({"summary": "x", "start": "2026-12-31T10:00:00Z", "end": "2026-12-31T11:00:00Z"})), &screen).unwrap();
        assert_eq!(made, json!({"summary": "x", "starts_at": "2026-12-31T10:00:00Z", "ends_at": "2026-12-31T11:00:00Z", "all_day": false}));
        let back = sent(json!({"summary": "x", "start": "2026-12-31T10:00:00Z", "end": "2026-12-31T09:00:00Z"}));
        assert_eq!(new_meeting(&back, &screen).unwrap_err().first().map(|(name, _)| *name), Some("end"));
        let whole = new_meeting(&sent(json!({"summary": "x", "day": "2026-12-31"})), &json!({"all_day": true})).unwrap();
        assert_eq!([&whole["starts_at"], &whole["ends_at"], &whole["all_day"]], [&json!("2026-12-31"), &json!("2026-12-31"), &json!(true)]);
    }

    #[test]
    fn a_menu_keeps_a_known_choice_or_the_only_one() {
        let rows = [json!({"id": "1"}), json!({"id": "2"})];
        assert_eq!([settled(&rows, &json!("2")), settled(&rows, &json!("3")), settled(rows.get(..1).unwrap(), &Value::Null), settled(&[], &json!("1"))], [json!("2"), json!(""), json!("1"), json!("")]);
    }

    #[test]
    fn damaged_answers_do_no_harm() {
        for bad in [json!(5), Value::Null, json!([]), json!({"id": "x"}), json!({"title": "no id"})] {
            assert!(todo(&bad).is_none() && comment(&bad).is_none() && todo_list(&bad).is_none(), "{bad}");
        }
        let odd = todo(&json!({"id": 1, "assignees": 5, "parent": null, "creator": "x", "description": 7})).unwrap();
        assert_eq!([&odd["people"], &odd["text"], &odd["by"]], [&json!([]), &json!(""), &json!("")]);
    }
}
