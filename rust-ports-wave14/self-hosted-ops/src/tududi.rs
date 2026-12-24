//! Tududi: tasks and notes of one instance.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, text, After, App, Fault, Page, Row, View},
};
use chrono::NaiveDate;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const NAME: &str = "Tududi";
/// In the order they are offered.
const STATUSES: [(u64, &str); 7] =
    [(0, "Not Started"), (1, "In Progress"), (6, "Planned"), (4, "Waiting"), (2, "Done"), (3, "Archived"), (5, "Cancelled")];
const PRIORITIES: [&str; 3] = ["Low", "Medium", "High"];
const DONE: u64 = 2;
const PLANNED: u64 = 6;

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let address = api::address(text(preferences, "apiUrl"), NAME)?;
    let token = api::key(preferences, "token", NAME, "API token")?;
    // People paste the address of the API as well as that of the site.
    let base = ["/api/v1", "/api"].iter().find_map(|end| address.strip_suffix(end)).unwrap_or(&address).to_owned();
    Ok(Api::new(NAME, base, "Authorization", token))
}

struct Tududi {
    api: Result<Api, Fault>,
    command: String,
}

fn number(value: &Value) -> u64 {
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok()).unwrap_or(0)
}

fn status_name(status: u64) -> &'static str {
    STATUSES.iter().find(|(id, _)| *id == status).map_or("Unknown", |(_, name)| name)
}

fn priority_of(task: &Value) -> usize {
    usize::try_from(number(&task["priority"])).unwrap_or(0).min(2)
}

/// Tududi shows a task on its Today page while it is in one of these states.
fn is_today(status: u64) -> bool {
    matches!(status, 1 | 4 | PLANNED)
}

fn day(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.trim().get(..10)?, "%Y-%m-%d").ok()
}

fn due(task: &Value) -> String {
    let raw = text(task, "due_date");
    day(raw).map_or_else(|| raw.to_owned(), |d| d.format("%b %-d, %Y").to_string())
}

fn tags(row: &Value) -> &[Value] {
    let lower = array(&row["tags"]);
    if lower.is_empty() { array(&row["Tags"]) } else { lower }
}

fn tag_names(row: &Value) -> String {
    tags(row).iter().map(|t| text(t, "name")).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ")
}

fn project_name(row: &Value, projects: &[Value]) -> String {
    let own = text(&row["Project"], "name");
    if !own.is_empty() {
        return own.to_owned();
    }
    let key = id(&row["project_id"]);
    projects.iter().find(|p| !key.is_empty() && id(&p["id"]) == key).map(|p| text(p, "name").to_owned()).unwrap_or_default()
}

/// `status-3`, `project-12`, `project-none`; anything else lets every row through.
fn passes(row: &Value, filter: &str) -> bool {
    if let Some(status) = filter.strip_prefix("status-") {
        return status.parse() == Ok(number(&row["status"]));
    }
    match filter.strip_prefix("project-") {
        Some("none") => id(&row["project_id"]).is_empty(),
        Some(project) => id(&row["project_id"]) == project,
        None => true,
    }
}

/// An update replaces fields that are left out, so the ones that stay are sent as they are.
fn patch(task: &Value, change: &Value) -> Value {
    let name = Some(text(task, "original_name")).filter(|n| !n.is_empty()).unwrap_or(text(task, "name"));
    let mut body = json!({"name": name, "priority": task["priority"], "status": task["status"], "note": text(task, "note")});
    for field in ["due_date", "project_id", "tags"] {
        if !task[field].is_null() {
            body[field] = task[field].clone();
        }
    }
    for (field, value) in change.as_object().into_iter().flatten() {
        body[field] = value.clone();
    }
    body
}

fn listed(answer: Value, name: &str) -> Result<Vec<Value>, Fault> {
    let rows = if answer.is_array() { &answer } else { &answer[name] };
    rows.as_array().cloned().ok_or_else(|| Fault {
        settings: true,
        ..Fault::titled("Unexpected Answer", "This does not look like the Tududi API. Check the address in the settings.")
    })
}

fn slim(rows: Vec<Value>) -> Vec<Value> {
    let named = |row: &Value| !id(&row["id"]).is_empty() && !text(row, "name").is_empty();
    rows.iter().filter(|r| named(r)).map(|r| json!({"id": r["id"], "uid": r["uid"], "name": r["name"]})).collect()
}

impl Tududi {
    async fn rows(&self, path: &str, name: &str) -> Result<Vec<Value>, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        listed(api.read(api.request(Method::GET, path).limit(16 * 1024 * 1024)).await?, name)
    }

    fn page(&self, kind: &str, row: &Value) -> String {
        let path = format!("{kind}/{}", segment(text(row, "uid")));
        self.api.as_ref().map(|api| api.page(&path)).unwrap_or_default()
    }

    fn changes(&self, task: &Value, detail: bool, view: &mut View) -> Vec<String> {
        let status = number(&task["status"]);
        let change = |field: &str, value: u64, said: String| json!({"task": task, "change": {field: value}, "said": said});
        let mut actions = vec![];
        if detail {
            let (title, to) = if status == DONE { ("Mark as Not Started", 0) } else { ("Complete Task", DONE) };
            let mut data = change("status", to, format!("Marked as {}", status_name(to).to_lowercase()));
            data["leave"] = json!(true);
            actions.push(view.action(title, "change", data));
        }
        let (title, to, said) = if is_today(status) {
            ("Remove from Today", 0, "Removed from today")
        } else {
            ("Add to Today", PLANNED, "Added to today")
        };
        actions.push(view.action(title, "change", change("status", to, said.into())));
        kit::key(view, "t");
        actions.push(view.action("Open in Tududi", "open", self.page("task", task)));
        kit::key(view, "o");
        for (to, name) in STATUSES.iter().filter(|(to, _)| *to != status) {
            actions.push(view.action(&format!("Set Status: {name}"), "change", change("status", *to, format!("Marked as {}", name.to_lowercase()))));
        }
        for (to, name) in (0u64..).zip(PRIORITIES).filter(|(to, _)| *to != number(&task["priority"])) {
            actions.push(view.action(&format!("Set Priority: {name}"), "change", change("priority", to, format!("Priority set to {}", name.to_lowercase()))));
        }
        actions
    }

    fn task_row(&self, task: &Value, projects: &[Value], view: &mut View) -> Value {
        let status = number(&task["status"]);
        let colour = ["blue", "yellow", "red"][priority_of(task)];
        let mut actions = vec![view.action("Show Details", "push", json!({"kind": "task", "task": task, "project": project_name(task, projects)}))];
        actions.extend(self.changes(task, false, view));
        actions.push(kit::refresh(view));
        Row {
            id: text(task, "uid"),
            title: text(task, "name"),
            subtitle: &cut(text(task, "note")),
            icon: kit::icon(if status == DONE { "check-circle-16" } else { "circle-16" }, colour),
            accessories: vec![
                kit::tag(status_name(status), if is_today(status) { "green" } else { "secondaryText" }),
                kit::note(project_name(task, projects)),
                kit::note(due(task)),
            ],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn note_row(&self, note: &Value, projects: &[Value], view: &mut View) -> Value {
        let mut actions = vec![view.action("Show Note", "push", json!({"kind": "note", "note": note, "project": project_name(note, projects)}))];
        actions.extend(self.note_actions(note, view));
        actions.push(kit::refresh(view));
        Row {
            id: text(note, "uid"),
            title: text(note, "title"),
            subtitle: &cut(text(note, "content")),
            icon: kit::icon("document-16", "primaryText"),
            accessories: vec![kit::note(project_name(note, projects)), kit::note(tag_names(note))],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn note_actions(&self, note: &Value, view: &mut View) -> Vec<String> {
        vec![
            view.action("Open in Tududi", "open", self.page("note", note)),
            kit::copy(view, "Copy Content", text(note, "content"), "Content copied"),
            kit::copy(view, "Copy Title", text(note, "title"), "Title copied"),
        ]
    }

    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let notes = self.command == "all-notes";
        let projects = array(&screen["projects"]);
        let filter = text(screen, "filter");
        let rows = array(&screen["rows"]).iter().filter(|row| passes(row, filter));
        let words = |r: &Value| ["name", "title", "note", "content"].map(|f| text(r, f)).join(" ") + &tag_names(r) + &project_name(r, projects);
        let window = kit::window(screen, rows, words);
        let items: Vec<Value> = window
            .rows
            .iter()
            .map(|row| if notes { self.note_row(row, projects, view) } else { self.task_row(row, projects, view) })
            .collect();
        let mut options = vec![("".to_owned(), if notes { "All Projects" } else { "All Tasks" }.to_owned())];
        if !notes {
            options.extend(STATUSES.iter().map(|(id, name)| (format!("status-{id}"), (*name).to_owned())));
        }
        options.push(("project-none".into(), "No Project".into()));
        options.extend(projects.iter().take(200).map(|p| (format!("project-{}", id(&p["id"])), format!("Project: {}", ui::clean_line(text(p, "name"), 100)))));
        let options: Vec<(&str, &str)> = options.iter().map(|(value, title)| (value.as_str(), title.as_str())).collect();
        let accessory = kit::choice(view, "Filter", "filter", filter, "set", &options);
        let (title, empty) = match self.command.as_str() {
            "all-notes" => ("Notes", "No Notes"),
            "today-tasks" => ("Today", "Nothing Planned for Today"),
            _ => ("Tasks", "No Tasks"),
        };
        let children = if window.is_empty() {
            let ids = [kit::refresh(view)];
            let message = if filter.is_empty() { "New entries appear here after a refresh." } else { "Nothing matches the filter." };
            vec![window.nothing(empty, message, &ids)]
        } else {
            vec![kit::section(title, window.total, items)]
        };
        Page::new(title, window.list(if notes { "Search notes" } else { "Search tasks" }, children, json!({"searchBarAccessory": accessory})))
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let task = self.command == "create-task";
        let choices = |first: &str, rows: &mut dyn Iterator<Item = (String, String)>| -> Value {
            let mut options = vec![];
            if !first.is_empty() {
                options.push(json!(["", first]));
            }
            options.extend(rows.map(|(value, title)| json!([value, title])));
            Value::Array(options)
        };
        let projects = choices("No Project", &mut array(&screen["projects"]).iter().map(|p| (id(&p["id"]), text(p, "name").to_owned())));
        // The app shows the value of a chosen tag, so the name is the value.
        let tags = choices("", &mut array(&screen["tags"]).iter().map(|t| (text(t, "name").to_owned(), text(t, "name").to_owned())));
        let project = kit::field("Dropdown", "project", "Project", screen, json!(""), json!({"options": projects}));
        let mut fields = vec![];
        if task {
            let priorities = choices("", &mut PRIORITIES.iter().map(|p| (p.to_lowercase(), (*p).to_owned())));
            let statuses = choices("", &mut STATUSES.iter().map(|(n, name)| (n.to_string(), (*name).to_owned())));
            fields.extend([
                kit::field("TextField", "name", "Name", screen, json!(""), json!({"required": true, "placeholder": "What needs to be done"})),
                kit::field("Dropdown", "priority", "Priority", screen, json!("medium"), json!({"options": priorities})),
                kit::field("DatePicker", "dueDate", "Due Date", screen, json!(""), json!({"placeholder": "2026-01-31"})),
                kit::field("Dropdown", "status", "Status", screen, json!("0"), json!({"options": statuses})),
                project,
            ]);
        } else {
            fields.extend([
                kit::field("TextField", "title", "Title", screen, json!(""), json!({"required": true})),
                kit::field("TextArea", "content", "Content", screen, json!(""), json!({"placeholder": "Markdown is fine"})),
                project,
            ]);
        }
        if !array(&tags).is_empty() {
            fields.push(kit::field("TagPicker", "tags", "Tags", screen, json!([]), json!({"options": tags})));
        }
        if task {
            fields.push(kit::field("TextArea", "note", "Note", screen, json!(""), json!({})));
            fields.push(kit::field("Checkbox", "today", "Today", screen, json!(true), json!({"label": "Add to today's plan"})));
        }
        let title = if task { "Create Task" } else { "Create Note" };
        let submit = view.submit(title, "create", Value::Null);
        Page::new(title, kit::form(fields, vec![submit]))
    }
}

/// The start of a longer text, on one line.
fn cut(raw: &str) -> String {
    let line: String = raw.chars().take(100).collect();
    if line.len() < raw.len() { format!("{line}…") } else { line }
}

/// What to send for a filled form, or which fields are wrong.
fn new_task(form: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let name = text(form, "name").trim();
    if name.is_empty() {
        errors.push(("name", "Enter a name".to_owned()));
    }
    let raw = text(form, "dueDate").trim();
    let date = day(raw);
    if !raw.is_empty() && date.is_none() {
        errors.push(("dueDate", "Enter a date like 2026-01-31".to_owned()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut status = number(&form["status"]);
    if form["today"] == true && !is_today(status) {
        status = PLANNED;
    }
    let priority = PRIORITIES.iter().position(|p| p.eq_ignore_ascii_case(text(form, "priority"))).unwrap_or(1);
    let mut body = json!({"name": name, "priority": priority, "status": status, "note": text(form, "note")});
    if let Some(date) = date {
        body["due_date"] = json!(date.format("%Y-%m-%d").to_string());
    }
    if let Ok(project) = text(form, "project").parse::<u64>() {
        body["project_id"] = json!(project);
    }
    let tags = array(&form["tags"]);
    if !tags.is_empty() {
        body["tags"] = tags.iter().map(|t| json!({"name": t})).collect();
    }
    Ok(body)
}

fn new_note(form: &Value, projects: &[Value]) -> Result<Value, Vec<(&'static str, String)>> {
    let title = text(form, "title").trim();
    if title.is_empty() {
        return Err(vec![("title", "Enter a title".to_owned())]);
    }
    let mut body = json!({"title": title, "content": text(form, "content")});
    if let Some(project) = projects.iter().find(|p| id(&p["id"]) == text(form, "project")) {
        body["project_uid"] = project["uid"].clone();
    }
    if !array(&form["tags"]).is_empty() {
        body["tags"] = form["tags"].clone();
    }
    Ok(body)
}

impl App for Tududi {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.command.starts_with("create-") { "form" } else { "" }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "form" => {
                let (projects, tags) = tokio::join!(self.rows("api/v1/projects", "projects"), self.rows("api/v1/tags", "tags"));
                screen["projects"] = Value::Array(slim(projects?));
                screen["tags"] = tags?.into_iter().filter(|t| !text(t, "name").is_empty()).map(|t| json!({"name": t["name"]})).collect();
            }
            "" => {
                let (path, name) = match self.command.as_str() {
                    "all-notes" => ("api/v1/notes", "notes"),
                    "today-tasks" => ("api/v1/tasks?type=today", "tasks"),
                    _ => ("api/v1/tasks?type=all&client_side_filtering=true", "tasks"),
                };
                let (rows, projects) = tokio::join!(self.rows(path, name), self.rows("api/v1/projects", "projects"));
                screen["rows"] = rows?.into_iter().filter(|r| !text(r, "uid").is_empty()).collect();
                // Only names and the filter need the projects.
                screen["projects"] = Value::Array(slim(projects.unwrap_or_default()));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "form" => self.form(screen, view),
            "task" => {
                let task = &screen["task"];
                let note = text(task, "note");
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(task, "name")), if note.trim().is_empty() { "No note." } else { note });
                let status = number(&task["status"]);
                let rows = [
                    ("Status", status_name(status).to_owned()),
                    ("Priority", PRIORITIES[priority_of(task)].to_owned()),
                    ("Due", due(task)),
                    ("Project", text(screen, "project").to_owned()),
                    ("Tags", tag_names(task)),
                    ("Today", if is_today(status) { "In today's plan" } else { "" }.to_owned()),
                ];
                let actions = self.changes(task, true, view);
                Page::new("Task", kit::detail(&markdown, &rows, actions))
            }
            "note" => {
                let note = &screen["note"];
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(note, "title")), text(note, "content"));
                let rows = [("Project", text(screen, "project").to_owned()), ("Tags", tag_names(note))];
                let actions = self.note_actions(note, view);
                Page::new("Note", kit::detail(&markdown, &rows, actions))
            }
            "created" => {
                let task = self.command == "create-task";
                let mut actions = vec![view.action("Create Another", "back", Value::Null)];
                if !text(screen, "uid").is_empty() {
                    actions.push(view.action("Open in Tududi", "open", self.page(if task { "task" } else { "note" }, screen)));
                }
                let title = if task { "Task Created" } else { "Note Created" };
                let markdown = format!("# {title}\n\n{}", ui::escape_markdown(text(screen, "name")));
                Page::new(title, kit::detail(&markdown, &[], actions))
            }
            _ => self.list(screen, view),
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        match verb {
            "change" => {
                let (task, change) = (&data["task"], &data["change"]);
                api.write(Method::PATCH, &format!("api/v1/task/{}", segment(text(task, "uid"))), Some(patch(task, change))).await?;
                let done = (text(&data, "said").to_owned(), text(task, "name").to_owned());
                if data["leave"] == true {
                    return Ok(After::Done(done.0, done.1));
                }
                if screen["task"].is_object() {
                    for (field, value) in change.as_object().into_iter().flatten() {
                        screen["task"][field] = value.clone();
                    }
                }
                Ok(After::Changed(done.0, done.1))
            }
            "create" => {
                let form = &payload["formValues"];
                let task = self.command == "create-task";
                let body = if task { new_task(form) } else { new_note(form, array(&screen["projects"])) };
                let body = body.map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                let name = body[if task { "name" } else { "title" }].clone();
                let made = api.write(Method::POST, if task { "api/v1/task" } else { "api/v1/note" }, Some(body)).await?;
                screen["values"] = Value::Null;
                Ok(After::Push(json!({"kind": "created", "name": name, "uid": made["uid"]})))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Tududi { api: connect(&payload["preferences"]), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_may_include_the_api_path() {
        for raw in ["https://t.example/", "https://t.example/api", "https://t.example/api/v1/"] {
            assert_eq!(connect(&json!({"apiUrl": raw, "token": "tt_1"})).unwrap().base, "https://t.example", "{raw}");
        }
        assert_eq!(connect(&json!({"apiUrl": "https://t.example/api"})).err().unwrap().title, "Connect to Tududi");
    }

    #[test]
    fn a_change_keeps_the_other_fields() {
        let task = json!({"uid": "u", "name": "Каждый день", "original_name": "Daily", "status": 0, "priority": 2, "due_date": "2026-01-02", "project_id": null, "tags": [{"name": "a"}]});
        assert_eq!(
            patch(&task, &json!({"status": 6})),
            json!({"name": "Daily", "priority": 2, "status": 6, "note": "", "due_date": "2026-01-02", "tags": [{"name": "a"}]})
        );
    }

    #[test]
    fn a_new_task_joins_today_only_when_it_is_not_there_yet() {
        let task = |status: &str, today: bool| new_task(&json!({"name": " Задача ", "status": status, "today": today, "priority": "high"})).unwrap();
        assert_eq!((task("0", true)["status"].clone(), task("1", true)["status"].clone(), task("2", false)["status"].clone()), (json!(6), json!(1), json!(2)));
        assert_eq!(task("0", false), json!({"name": "Задача", "priority": 2, "status": 0, "note": ""}));
        let errors = new_task(&json!({"name": "", "dueDate": "завтра"})).unwrap_err();
        assert_eq!(errors.iter().map(|(f, _)| *f).collect::<Vec<_>>(), ["name", "dueDate"]);
        assert_eq!(new_task(&json!({"name": "x", "dueDate": "2026-02-03T10:00"})).unwrap()["due_date"], "2026-02-03");
    }

    #[test]
    fn filters_and_names() {
        let task = json!({"status": "4", "project_id": 12});
        assert!(passes(&task, "") && passes(&task, "status-4") && !passes(&task, "status-0"));
        assert!(passes(&task, "project-12") && !passes(&task, "project-none") && passes(&json!({}), "project-none"));
        assert_eq!(project_name(&task, &[json!({"id": 12, "name": "Дом"})]), "Дом");
        assert_eq!(due(&json!({"due_date": "2026-01-02T00:00:00.000Z"})), "Jan 2, 2026");
        assert_eq!((due(&json!({"due_date": "скоро"})), due(&json!({}))), ("скоро".into(), String::new()));
        assert_eq!(tag_names(&json!({"tags": [], "Tags": [{"name": "a"}, {"name": "б"}]})), "a, б");
        assert_eq!(cut(&"я".repeat(101)).chars().count(), 101);
    }
}
