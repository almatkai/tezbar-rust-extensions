//! Kaneo: projects with their boards, tasks assigned to the user, new tasks and notifications.
use crate::{
    kit::{self, array, field, id, refresh, text, After, App, Fault, Page, Row, View},
    time::{self, Zone},
};
use chrono::NaiveDate;
use reqwest::Method;
use serde_json::{json, Value};
use std::future::Future;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Most urgent first.
const PRIORITIES: [(&str, &str, &str); 5] = [
    ("urgent", "Urgent", "red"),
    ("high", "High", "orange"),
    ("medium", "Medium", "yellow"),
    ("low", "Low", "blue"),
    ("no-priority", "No Priority", "SecondaryText"),
];
const STATUS_ORDER: [&str; 4] = ["backlog", "to-do", "in-progress", "in-review"];

#[derive(Clone)]
struct Kaneo {
    api: String,
    web: String,
    token: String,
    workspace: String,
    by_priority: bool,
    you: bool,
    timeout: u64,
    command: String,
}

/// `https://host/` becomes `https://host`; anything that is not a web address is refused.
fn server(raw: &str) -> Option<String> {
    let base = raw.trim().trim_end_matches('/');
    web::safe_link(base).filter(|_| !base.contains(['?', '#'])).map(|_| base.to_owned())
}

fn api_of(raw: &str) -> Option<String> {
    server(raw).map(|base| if base.ends_with("/api") { base } else { format!("{base}/api") })
}

fn priority(task: &Value) -> (usize, &'static str, &'static str, &'static str) {
    let value = text(task, "priority");
    let index = PRIORITIES.iter().position(|(name, ..)| *name == value).unwrap_or(PRIORITIES.len() - 1);
    let (name, title, color) = PRIORITIES[index];
    (index, name, title, color)
}

fn due_day(task: &Value) -> Option<NaiveDate> {
    time::parse_moment(text(task, "dueDate")).map(|t| Zone::System.at(t).date())
}

fn due_tag(task: &Value, today: NaiveDate) -> Option<Value> {
    let day = due_day(task)?;
    let color = match (day - today).num_days() {
        ..=-1 => "red",
        0..=3 => "orange",
        _ => "green",
    };
    Some(kit::tag(day.format("%-d %b").to_string(), color))
}

/// The columns of a board; older servers put them one level higher.
fn columns(board: &Value) -> &[Value] {
    let inner = array(&board["data"]["columns"]);
    if inner.is_empty() { array(&board["columns"]) } else { inner }
}

/// Every task of a board with its column, in the order of the columns.
fn flat(board: &Value) -> Vec<Value> {
    let tasks = columns(board).iter().flat_map(|column| {
        array(&column["tasks"]).iter().map(move |task| {
            json!({
                "id": id(&task["id"]), "title": kit::short(text(task, "title")), "description": ui::bounded(&kit::plain(text(task, "description")), 4000),
                "priority": task["priority"], "dueDate": task["dueDate"], "assigneeId": task["assigneeId"], "assigneeName": task["assigneeName"],
                "column": id(&column["id"]), "columnName": kit::short(text(column, "name")), "final": column["isFinal"] == true,
            })
        })
    });
    tasks.collect()
}

fn statuses(board: &Value) -> Value {
    columns(board).iter().map(|c| json!([id(&c["id"]), kit::short(text(c, "name"))])).collect()
}

/// A short name for a project: initials, or the start of a single word.
fn slug(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    let short: String = if let [word] = words[..] { word.chars().take(3).collect() } else { words.iter().filter_map(|w| w.chars().next()).take(3).collect() };
    short.to_uppercase()
}

/// Options come as a list or as a list written into a text.
fn options(field: &Value) -> Vec<(String, String)> {
    let parsed: Value = field["options"].as_str().and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
    let raw = if parsed.is_array() { &parsed } else { &field["options"] };
    array(raw).iter().map(kit::show).filter(|o| !o.is_empty()).map(|o| (o.clone(), o)).collect()
}

fn custom_id(definition: &Value) -> String {
    format!("custom-{}", id(&definition["id"]))
}

fn checked(value: &Value) -> bool {
    value == true || value == "true"
}

fn custom_field(screen: &Value, definition: &Value) -> Value {
    let (key, name) = (custom_id(definition), kit::short(text(definition, "name")));
    let title = if definition["required"] == true { format!("{name} *") } else { name };
    let default = &definition["defaultValue"];
    match text(definition, "type") {
        "checkbox" => field("Checkbox", &key, &title, screen, json!(checked(default)), json!({"label": ""})),
        "date" => kit::date_field(&key, &title, screen, &time::field_date(&kit::show(default))),
        "multiselect" => {
            let chosen: Vec<String> = array(default).iter().map(kit::show).collect();
            kit::tag_field(&key, &title, screen, &options(definition), &chosen)
        }
        "dropdown" => {
            let mut all = vec![json!(["", "None"])];
            all.extend(options(definition).into_iter().map(|(value, title)| json!([value, title])));
            field("Dropdown", &key, &title, screen, json!(kit::show(default)), json!({"options": all}))
        }
        kind => field("TextField", &key, &title, screen, json!(kit::show(default)), json!({"placeholder": if kind == "number" { "Number" } else { "" }})),
    }
}

/// What to send for a field: `None` if there is nothing, an error if it cannot be used.
fn custom_value(definition: &Value, payload: &Value) -> Result<Option<String>, String> {
    let key = custom_id(definition);
    let typed = kit::entry(payload, &key);
    let value = match text(definition, "type") {
        "checkbox" => {
            let on = checked(&payload["formValues"][&key]);
            // Only a box that is ticked or was changed says something.
            return Ok((on || checked(&definition["defaultValue"])).then(|| on.to_string()));
        }
        "date" => time::typed_date(typed).ok_or_else(|| format!("Enter a date: {}", time::DAY_HINT))?.as_str().unwrap_or_default().to_owned(),
        "multiselect" => {
            let chosen = kit::picked(payload, &key, &options(definition));
            if chosen.is_empty() { String::new() } else { json!(chosen).to_string() }
        }
        "number" if !typed.is_empty() && !typed.parse::<f64>().is_ok_and(f64::is_finite) => return Err("Enter a number".into()),
        _ => typed.to_owned(),
    };
    if value.is_empty() && definition["required"] == true {
        return Err(format!("{} is required", kit::short(text(definition, "name"))));
    }
    Ok(Some(value).filter(|v| !v.is_empty()))
}

fn custom_text(definition: &Value, raw: &Value) -> String {
    let parsed: Value = raw.as_str().and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
    let list = if raw.is_array() { raw } else { &parsed };
    match text(definition, "type") {
        _ if raw.is_null() || raw == "" => "\u{2014}".into(),
        "checkbox" => if checked(raw) { "Yes" } else { "No" }.into(),
        "date" => Some(time::field_date(&kit::show(raw))).filter(|s| !s.is_empty()).unwrap_or_else(|| kit::show(raw)),
        _ if list.is_array() => array(list).iter().map(kit::show).collect::<Vec<_>>().join(", "),
        _ => kit::show(raw),
    }
}

fn priority_field(screen: &Value) -> Value {
    let options: Value = PRIORITIES.iter().rev().map(|(value, title, _)| json!([value, title])).collect();
    field("Dropdown", "priority", "Priority", screen, json!("no-priority"), json!({"options": options}))
}

impl Kaneo {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let request = || {
            let request = web::Request::new(method.clone(), format!("{}/{path}", self.api)).allow_http().timeout(self.timeout).limit(16 * 1024 * 1024);
            // The session is looked up with the key in its own header.
            if path == "auth/get-session" { request.header("x-api-key", self.token.as_str()) } else { request.bearer(&self.token) }
        };
        kit::exchange(request, method == Method::GET, body, &[&self.token]).await
    }

    fn get(&self, path: String) -> impl Future<Output = Result<Value, Fault>> + Send + 'static {
        let app = self.clone();
        async move { app.call(Method::GET, &path, None).await }
    }

    async fn projects(&self) -> Result<Vec<Value>, Fault> {
        kit::listed(&self.call(Method::GET, &format!("project?{}", kit::query(&[("workspaceId", &self.workspace)])), None).await?, "")
    }

    /// The id of the user the token belongs to.
    async fn me(&self) -> Result<String, Fault> {
        let session = self.call(Method::GET, "auth/get-session", None).await?;
        let me = [id(&session["user"]["id"]), id(&session["session"]["userId"])].into_iter().find(|s| !s.is_empty());
        me.ok_or_else(|| Fault::setup("Account Not Found", "Kaneo did not say which user the API token belongs to. Check the token in the extension settings.", None))
    }

    fn link(&self, project: &str, task: &str) -> String {
        format!("{}/dashboard/workspace/{}/project/{}/board?{}", self.web, kit::part(&self.workspace), kit::part(project), kit::query(&[("taskId", task)]))
    }

    fn sort(&self, rows: &mut [Value]) {
        rows.sort_by_cached_key(|t| if self.by_priority { (priority(t).0, None, false) } else { (0, due_day(t), false) });
        if !self.by_priority {
            // Without a date last.
            rows.sort_by_key(|t| due_day(t).is_none());
        }
    }

    fn project_list(screen: &Value, view: &mut View) -> Page {
        let create = view.action("Create Project", "push", json!({"kind": "new-project"}));
        let update = refresh(view);
        let (rows, more) = kit::matching(screen, |p| format!("{} {}", text(p, "name"), text(p, "description")));
        let rows = rows.iter().map(|project| {
            let (key, name) = (id(&project["id"]), kit::short(text(project, "name")));
            let actions = vec![
                view.action("Open Project", "push", json!({"kind": "board", "local": true, "project": key, "name": name})),
                create.clone(),
                kit::copy(view, "Copy Project Name", &name, "Copied the name"),
                kit::danger(view, "Delete Project", "delete-project", json!(key)),
                update.clone(),
            ];
            let count = project["statistics"]["totalTasks"].as_u64().unwrap_or_default();
            let done = project["statistics"]["completionPercentage"].as_f64().unwrap_or_default();
            let color = match done {
                d if d < 25.0 => "red",
                d if d < 50.0 => "orange",
                d if d < 75.0 => "yellow",
                _ => "green",
            };
            let accessories = vec![kit::note(format!("{count} {}", if count == 1 { "task" } else { "tasks" })), kit::tag(format!("{done:.0}% done"), color)];
            Row { id: &key, title: &name, subtitle: text(project, "description"), icon: kit::icon("folder", "SecondaryText"), accessories, actions, ..Row::default() }.build()
        });
        let rows = rows.collect();
        let message = if text(screen, "query").is_empty() { "This workspace has no projects yet." } else { "Try other words." };
        Page::new("Projects", kit::list(kit::rows_or(rows, "No Projects", message, &[create, update]), kit::local("Search projects", more)))
    }

    /// Actions to change the status and the priority.
    fn changes(view: &mut View, task: &Value, column: &str, statuses: &Value) -> Vec<String> {
        let key = id(&task["id"]);
        let mut actions = vec![];
        for status in array(statuses).iter().filter(|s| s[0] != column) {
            let title = format!("Move to {}", status[1].as_str().unwrap_or("Column"));
            actions.push(view.action(&title, "change", json!([key, "status", status[0]])));
        }
        for (value, title, _) in PRIORITIES.iter().filter(|(value, ..)| *value != priority(task).1) {
            actions.push(view.action(&format!("Set Priority: {title}"), "change", json!([key, "priority", value])));
        }
        actions
    }

    fn facts(task: &Value) -> Vec<(&'static str, String)> {
        let assignee = Some(kit::short(text(task, "assigneeName"))).filter(|s| !s.is_empty()).unwrap_or("Unassigned".into());
        vec![("Priority", priority(task).2.into()), ("Assignee", assignee), ("Due Date", time::field_date(text(task, "dueDate")))]
    }

    fn board(&self, screen: &Value, view: &mut View) -> Page {
        let today = Zone::System.now().date();
        let project = text(screen, "project");
        let details = screen["details"] == true;
        let create = view.action("Create Task", "push", json!({"kind": "new-task", "project": project, "statuses": screen["statuses"]}));
        let update = refresh(view);
        let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null);
        let (rows, more) = kit::matching(screen, |t| format!("{} {} {}", text(t, "title"), text(t, "columnName"), text(t, "assigneeName")));
        let mut sections: Vec<(&str, &str, Vec<Value>)> = vec![];
        for task in rows {
            let key = text(task, "id");
            let me = screen["me"].as_str();
            let mine = me.is_some() && task["assigneeId"].as_str() == me;
            let open = json!({"kind": "task", "project": project, "task": key, "statuses": screen["statuses"]});
            let mut actions = vec![view.action("Open Task", "push", open), toggle.clone(), create.clone()];
            if me.is_some() {
                actions.push(view.action(if mine { "Unassign from Me" } else { "Assign to Me" }, "assign", json!([key, !mine])));
            }
            actions.extend(Self::changes(view, task, text(task, "column"), &screen["statuses"]));
            actions.push(view.action("Open in Kaneo", "open", self.link(project, key)));
            actions.push(kit::copy(view, "Copy Task Title", text(task, "title"), "Copied the title"));
            if !text(task, "description").is_empty() {
                actions.push(kit::copy(view, "Copy Task Description", text(task, "description"), "Copied the description"));
            }
            actions.push(kit::danger(view, "Delete Task", "delete-task", json!(key)));
            actions.push(update.clone());
            let (_, _, title, color) = priority(task);
            let mut accessories = vec![];
            if !details {
                let name = if mine && self.you { "You".into() } else { kit::short(text(task, "assigneeName")) };
                accessories.push(kit::note(if name.is_empty() { "Unassigned".into() } else { name }));
                accessories.extend(due_tag(task, today));
                accessories.push(kit::tag(title, color));
            }
            let icon = kit::icon(if task["final"] == true { "check" } else { "circle" }, "SecondaryText");
            let mut row = Row { id: key, title: text(task, "title"), icon, accessories, actions, ..Row::default() }.build();
            if details {
                let mut facts = vec![("Status", text(task, "columnName").to_owned())];
                facts.extend(Self::facts(task));
                kit::aside(&mut row, &kit::prose(text(task, "description")), &facts);
            }
            match sections.last_mut().filter(|(column, ..)| *column == text(task, "column")) {
                Some((_, _, rows)) => rows.push(row),
                None => sections.push((text(task, "column"), text(task, "columnName"), vec![row])),
            }
        }
        let children = sections.into_iter().map(|(_, name, rows)| ui::section(name, rows)).collect();
        let message = if text(screen, "query").is_empty() { "This project has no tasks yet." } else { "Try other words." };
        let mut props = kit::local("Search tasks", more);
        props["isShowingDetail"] = json!(details);
        Page::new(text(screen, "name"), kit::list(kit::rows_or(children, "No Tasks", message, &[create, update]), props))
    }

    fn my_tasks(&self, screen: &Value, view: &mut View) -> Page {
        let today = Zone::System.now().date();
        let update = refresh(view);
        let (rows, more) = kit::matching(screen, |t| format!("{} {}", text(t, "title"), text(t, "projectName")));
        let mut sections: Vec<(&str, &str, Vec<Value>)> = vec![];
        for task in rows {
            let (key, project) = (text(task, "id"), text(task, "project"));
            let statuses = &screen["boards"][project];
            let mut actions = vec![
                view.action("Open Task", "push", json!({"kind": "task", "project": project, "task": key, "statuses": statuses})),
                view.action("Open in Kaneo", "open", self.link(project, key)),
                kit::copy(view, "Copy Task Title", text(task, "title"), "Copied the title"),
            ];
            actions.extend(Self::changes(view, task, text(task, "column"), statuses));
            actions.push(update.clone());
            let (_, _, title, color) = priority(task);
            let mut accessories: Vec<Value> = due_tag(task, today).into_iter().collect();
            accessories.push(kit::tag(title, color));
            let row = Row { id: key, title: text(task, "title"), subtitle: text(task, "projectName"), icon: kit::icon("circle", "SecondaryText"), accessories, actions, ..Row::default() }.build();
            match sections.last_mut().filter(|(column, ..)| *column == text(task, "column")) {
                Some((_, _, rows)) => rows.push(row),
                None => sections.push((text(task, "column"), text(task, "columnName"), vec![row])),
            }
        }
        let mut children: Vec<Value> = sections.into_iter().map(|(_, name, rows)| ui::section(name, rows)).collect();
        if let Some(failed) = screen["failed"].as_u64().filter(|n| *n > 0) {
            children.insert(0, ui::list_item("failed-projects", &format!("{failed} of your projects could not be loaded"), "Refresh to try again", None, vec![update.clone()]));
        }
        let message = if text(screen, "query").is_empty() { "Open tasks assigned to you in any project appear here." } else { "Try other words." };
        Page::new("My Tasks", kit::list(kit::rows_or(children, "No Open Tasks", message, &[update]), kit::local("Search my tasks", more)))
    }

    fn task_page(&self, screen: &Value, view: &mut View) -> Page {
        let (task, project) = (&screen["item"], text(screen, "project"));
        let (key, title) = (id(&task["id"]), kit::short(text(task, "title")));
        let description = kit::plain(text(task, "description"));
        let mut actions = vec![view.action("Open in Kaneo", "open", self.link(project, &key))];
        for (list, prefix) in [("parents", "Open Parent Task"), ("children", "Open Subtask")] {
            for other in array(&screen[list]).iter().take(30) {
                let open = json!({"kind": "task", "project": project, "task": other["id"], "statuses": screen["statuses"]});
                actions.push(view.action(&format!("{prefix}: {}", text(other, "title")), "push", open));
            }
        }
        let status = text(task, "status");
        actions.extend(Self::changes(view, task, status, &screen["statuses"]));
        actions.push(kit::copy(view, "Copy Task Title", &title, "Copied the title"));
        if !description.is_empty() {
            actions.push(kit::copy(view, "Copy Task Description", &description, "Copied the description"));
        }
        actions.push(refresh(view));
        let status = array(&screen["statuses"]).iter().find(|s| s[0] == status).and_then(|s| s[1].as_str()).map_or_else(|| kit::title_case(status), str::to_owned);
        let mut facts = vec![("Status", status)];
        facts.extend(Self::facts(task));
        facts.extend(array(&screen["custom"]).iter().map(|pair| (pair[0].as_str().unwrap_or_default(), pair[1].as_str().unwrap_or_default().to_owned())));
        facts.push(("Created", kit::stamp(text(task, "createdAt"))));
        let names = |list: &str| array(&screen[list]).iter().map(|t| ui::escape_markdown(text(t, "title"))).collect::<Vec<_>>();
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(&title));
        if !names("parents").is_empty() {
            markdown += &format!("Subtask of {}\n\n", names("parents").join(", "));
        }
        markdown += &if description.is_empty() { "No description.".into() } else { kit::prose(&description) };
        if !names("children").is_empty() {
            markdown += &format!("\n\n## Subtasks\n\n- {}", names("children").join("\n- "));
        }
        Page::new(title, kit::detail(&markdown, &facts, actions))
    }

    fn notes(screen: &Value, view: &mut View) -> Page {
        let update = refresh(view);
        let all = view.action("Mark All as Read", "read-all", Value::Null);
        let clear = kit::danger(view, "Clear Notifications", "clear", Value::Null);
        let rows = array(&screen["rows"]).iter().take(kit::ROWS * 2).map(|note| {
            let key = id(&note["id"]);
            let read = note["isRead"] == true;
            let mut actions = vec![];
            if !read {
                actions.push(view.action("Mark as Read", "read", json!(key)));
            }
            actions.extend([all.clone(), clear.clone(), update.clone()]);
            let icon = match text(note, "resourceType") {
                "task" => kit::icon("check-list", "SecondaryText"),
                "project" => kit::icon("folder", "SecondaryText"),
                _ => kit::icon("building", "SecondaryText"),
            };
            let title = Some(kit::short(text(note, "title"))).filter(|s| !s.is_empty()).unwrap_or_else(|| kit::title_case(text(note, "type")));
            let accessories = vec![kit::note(time::ago(text(note, "createdAt"))), kit::tag(if read { "Read" } else { "Unread" }, if read { "green" } else { "red" })];
            Row { id: &key, title: &title, subtitle: text(note, "content"), icon, accessories, actions, ..Row::default() }.build()
        });
        let rows = rows.collect();
        Page::new("Notifications", kit::list(kit::rows_or(rows, "No Notifications", "You are up to date.", &[update]), json!({"searchBarPlaceholder": "Search notifications"})))
    }

    fn task_form(screen: &Value, view: &mut View) -> Page {
        let mut fields = vec![
            field("TextField", "title", "Title", screen, json!(""), json!({"required": true})),
            field("TextArea", "description", "Description", screen, json!(""), json!({})),
        ];
        if screen["projects"].is_array() {
            let mut projects = vec![json!(["", "Choose a project"])];
            projects.extend(kit::pairs(&screen["projects"], "name").into_iter().map(|(id, name)| json!([id, name])));
            fields.push(field("Dropdown", "project", "Project", screen, json!(""), json!({"options": projects})));
        } else {
            fields.push(field("Dropdown", "status", "Status", screen, screen["statuses"][0][0].clone(), json!({"options": screen["statuses"]})));
        }
        fields.push(priority_field(screen));
        fields.push(kit::date_field("dueDate", "Due Date", screen, ""));
        fields.extend(array(&screen["fields"]).iter().map(|definition| custom_field(screen, definition)));
        Page::new("Create Task", kit::form(fields, vec![view.submit("Create Task", "create-task", Value::Null)]))
    }

    async fn create_task(&self, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
        let entry = |name: &str| kit::entry(payload, name);
        let direct = screen["projects"].is_array();
        let project = if direct { entry("project") } else { text(screen, "project") }.to_owned();
        let status = if direct { "to-do" } else { entry("status") };
        let due = time::typed_date(entry("dueDate"));
        let mut errors = vec![];
        if entry("title").is_empty() {
            errors.push(("title".to_owned(), "Enter a title".to_owned()));
        }
        if project.is_empty() {
            errors.push(("project".into(), "Choose a project".into()));
        }
        if status.is_empty() {
            errors.push(("status".into(), "Choose a status".into()));
        }
        if due.is_none() {
            errors.push(("dueDate".into(), format!("Enter a date: {}", time::DAY_HINT)));
        }
        let mut custom = vec![];
        for definition in array(&screen["fields"]) {
            match custom_value(definition, payload) {
                Ok(Some(value)) => custom.push(json!({"fieldId": definition["id"], "value": value})),
                Ok(None) => {}
                Err(error) => errors.push((custom_id(definition), error)),
            }
        }
        if !errors.is_empty() {
            let errors: Vec<(&str, String)> = errors.iter().map(|(id, error)| (id.as_str(), error.clone())).collect();
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let mut body = json!({
            "title": entry("title"), "description": entry("description"), "status": status,
            "priority": priority(&payload["formValues"]).1, "draftAssetIds": [],
        });
        if let Some(due) = due.filter(|d| !d.is_null()) {
            body["dueDate"] = due;
        }
        if !direct {
            body["customFields"] = json!(custom);
        }
        let task = self.call(Method::POST, &format!("task/{}", kit::part(&project)), Some(body)).await?;
        if !direct {
            return Ok(After::Done("Task Created".into(), entry("title").into()));
        }
        let key = id(&task["id"]);
        let links = if key.is_empty() { json!([]) } else { json!([["Open in Kaneo", self.link(&project, &key)]]) };
        Ok(After::Finished(json!({"title": "Task Created", "message": entry("title"), "links": links})))
    }

    async fn create_project(&self, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
        let name = kit::entry(payload, "name").to_owned();
        let short = Some(kit::entry(payload, "slug").to_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| slug(&name));
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        } else if short.chars().count() > 8 {
            errors.push(("slug", "Use at most 8 characters".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        self.call(Method::POST, "project", Some(json!({"name": name, "slug": short, "icon": "", "workspaceId": self.workspace}))).await?;
        Ok(After::Done("Project Created".into(), name))
    }

    async fn load_task(&self, screen: &mut Value) -> Result<(), Fault> {
        let key = text(screen, "task").to_owned();
        let (path, project) = (kit::part(&key), kit::part(text(screen, "project")));
        // Relations and custom fields are extras; not every server has them.
        let (task, relations, values, fields) = tokio::join!(
            self.get(format!("task/{path}")),
            self.get(format!("task-relation/{path}")),
            self.get(format!("custom-field/task/{path}")),
            self.get(format!("custom-field/project/{project}")),
        );
        let task = task?;
        if task["id"].is_null() {
            return Err("Kaneo did not return this task".into());
        }
        screen["item"] = task;
        let relations = relations.unwrap_or_default();
        let related = |from: &str, to: &str| -> Value {
            let side = |side: &str| (format!("{side}TaskId"), format!("{side}Task"));
            let rows = array(&relations).iter().filter(|r| r["relationType"] == "subtask" && id(&r[side(from).0]) == key);
            rows.map(|r| json!({"id": id(&r[side(to).0]), "title": kit::short(text(&r[side(to).1], "title"))})).collect()
        };
        screen["parents"] = related("target", "source");
        screen["children"] = related("source", "target");
        let (values, mut fields) = (values.unwrap_or_default(), array(&fields.unwrap_or_default()).to_vec());
        fields.sort_by_key(|f| f["position"].as_i64().unwrap_or_default());
        let value = |field: &Value| array(&values).iter().find(|v| v["fieldId"] == field["id"]).map_or(Value::Null, |v| v["value"].clone());
        screen["custom"] = fields.iter().map(|f| json!([kit::short(text(f, "name")), custom_text(f, &value(f))])).collect();
        Ok(())
    }

    async fn load_mine(&self, screen: &mut Value) -> Result<(), Fault> {
        let (me, projects) = tokio::join!(self.me(), self.projects());
        let (me, projects) = (me?, projects?);
        let boards = kit::all(projects.iter().map(|p| self.get(format!("task/tasks/{}", kit::part(&id(&p["id"]))))).collect()).await;
        let failed = boards.iter().filter(|b| b.is_err()).count();
        let mut rows = vec![];
        let mut known = json!({});
        for (project, board) in projects.iter().zip(boards) {
            let board = match board {
                Ok(board) => board,
                Err(fault) if failed == projects.len() => return Err(fault),
                Err(_) => continue,
            };
            let key = id(&project["id"]);
            for mut task in flat(&board).into_iter().filter(|t| t["final"] != true && t["assigneeId"] == me.as_str()) {
                task["project"] = json!(key);
                task["projectName"] = json!(kit::short(text(project, "name")));
                known[&key] = statuses(&board);
                rows.push(task);
            }
        }
        self.sort(&mut rows);
        // Columns made by the user keep the order in which they were found.
        let mut seen: Vec<String> = STATUS_ORDER.map(str::to_owned).to_vec();
        for row in &rows {
            if !seen.iter().any(|s| s == text(row, "column")) {
                seen.push(text(row, "column").to_owned());
            }
        }
        rows.sort_by_key(|row| seen.iter().position(|s| s == text(row, "column")));
        screen["rows"] = json!(rows);
        screen["boards"] = known;
        screen["failed"] = json!(failed);
        Ok(())
    }
}

impl App for Kaneo {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "create-task" => json!({"kind": "new-task", "projects": []}),
            "notifications" => json!({"kind": "notes"}),
            "my-tasks" => json!({"kind": "mine", "local": true}),
            _ => json!({"kind": "projects", "local": true}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        for (value, title, message) in [
            (&self.api, "API URL Needed", "Enter the address of your Kaneo server in the extension settings, for example https://cloud.kaneo.app."),
            (&self.web, "Client URL Needed", "Enter the address where you open Kaneo in the browser in the extension settings."),
            (&self.token, "API Token Needed", "Create an API key in Kaneo and enter it in the extension settings."),
            (&self.workspace, "Workspace ID Needed", "Enter the workspace ID in the extension settings. It is the part after /workspace/ in the address of your board."),
        ] {
            if value.is_empty() {
                return Err(Fault::setup(title, message, None));
            }
        }
        match text(screen, "kind") {
            "projects" => screen["rows"] = json!(self.projects().await?),
            "board" => {
                let (board, me) = tokio::join!(self.get(format!("task/tasks/{}", kit::part(text(screen, "project")))), self.me());
                let board = board?;
                if !board["data"]["columns"].is_array() && !board["columns"].is_array() {
                    return Err("Kaneo sent a board this extension does not understand".into());
                }
                let mut rows = flat(&board);
                self.sort(&mut rows);
                screen["statuses"] = statuses(&board);
                rows.sort_by_key(|row| array(&screen["statuses"]).iter().position(|s| s[0] == row["column"]));
                screen["rows"] = json!(rows);
                screen["me"] = json!(me.ok());
            }
            "mine" => self.load_mine(screen).await?,
            "task" => self.load_task(screen).await?,
            "new-task" if screen["projects"].is_array() => screen["projects"] = json!(self.projects().await?),
            "new-task" => {
                screen["fields"] = match self.get(format!("custom-field/project/{}", kit::part(text(screen, "project")))).await {
                    // A server without custom fields.
                    Err(fault) if fault.status == 404 => json!([]),
                    fields => {
                        let mut fields = kit::listed(&fields?, "")?;
                        fields.sort_by_key(|f| f["position"].as_i64().unwrap_or_default());
                        json!(fields)
                    }
                };
            }
            "notes" => {
                let mut rows = kit::listed(&self.call(Method::GET, "notification", None).await?, "")?;
                rows.sort_by_cached_key(|n| (n["isRead"] == true, std::cmp::Reverse(time::parse_moment(text(n, "createdAt")))));
                screen["rows"] = json!(rows);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "board" => self.board(screen, view),
            "mine" => self.my_tasks(screen, view),
            "task" => self.task_page(screen, view),
            "notes" => Self::notes(screen, view),
            "new-task" => Self::task_form(screen, view),
            "new-project" => {
                let fields = vec![
                    field("TextField", "name", "Name", screen, json!(""), json!({"required": true})),
                    field("TextField", "slug", "Slug", screen, json!(""), json!({"placeholder": "Leave empty to use the initials of the name"})),
                ];
                Page::new("Create Project", kit::form(fields, vec![view.submit("Create Project", "create-project", Value::Null)]))
            }
            _ => Self::project_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let key = id(if data.is_array() { &data[0] } else { &data });
        let name = array(&screen["rows"]).iter().find(|r| id(&r["id"]) == key).map(|r| kit::short(&format!("{}{}", text(r, "name"), text(r, "title")))).unwrap_or_default();
        let said = |title: &str| Ok(After::Changed(title.into(), String::new()));
        match verb {
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "create-task" => self.create_task(screen, payload).await,
            "create-project" => self.create_project(screen, payload).await,
            "change" => {
                let what = data[1].as_str().filter(|w| ["status", "priority"].contains(w)).ok_or_else(Fault::unknown)?;
                self.call(Method::PUT, &format!("task/{what}/{}", kit::part(&key)), Some(json!({what: data[2]}))).await?;
                said(if what == "status" { "Status Changed" } else { "Priority Changed" })
            }
            "assign" => {
                let user = if data[1] == true { screen["me"].as_str().ok_or_else(Fault::unknown)? } else { "" };
                self.call(Method::PUT, &format!("task/assignee/{}", kit::part(&key)), Some(json!({"userId": user}))).await?;
                said(if user.is_empty() { "Task Unassigned" } else { "Task Assigned to You" })
            }
            "delete-task" => {
                if !kit::confirm(ctx, "Delete this task?", &name, "Delete Task").await? {
                    return Ok(After::Stay);
                }
                self.call(Method::DELETE, &format!("task/{}", kit::part(&key)), None).await?;
                said("Task Deleted")
            }
            "delete-project" => {
                if !kit::confirm(ctx, "Delete this project?", &format!("{name} and all its tasks are deleted for everyone in the workspace."), "Delete Project").await? {
                    return Ok(After::Stay);
                }
                self.call(Method::DELETE, &format!("project/{}?{}", kit::part(&key), kit::query(&[("workspaceId", &self.workspace)])), None).await?;
                said("Project Deleted")
            }
            "read" => {
                self.call(Method::PATCH, &format!("notification/{}/read", kit::part(&key)), None).await?;
                said("Marked as Read")
            }
            "read-all" => {
                self.call(Method::PATCH, "notification/read-all", None).await?;
                said("All Marked as Read")
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear all notifications?", "They are removed from your Kaneo account.", "Clear").await? {
                    return Ok(After::Stay);
                }
                self.call(Method::DELETE, "notification/clear-all", None).await?;
                said("Notifications Cleared")
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let trimmed = |name: &str| text(preferences, name).trim().to_owned();
    let app = Kaneo {
        api: api_of(text(preferences, "instanceUrl")).unwrap_or_default(),
        web: server(text(preferences, "webInstanceUrl")).unwrap_or_default(),
        token: trimmed("apiToken"),
        workspace: trimmed("workspaceId"),
        by_priority: text(preferences, "sort") != "dueDate",
        you: preferences["youAsAssignee"] != false,
        timeout: trimmed("requestTimeout").parse::<u64>().unwrap_or(2500).div_ceil(1000).clamp(1, 30),
        command: command.to_owned(),
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalized() {
        assert_eq!(api_of(" https://cloud.kaneo.app/ ").as_deref(), Some("https://cloud.kaneo.app/api"));
        assert_eq!(api_of("http://nas.local:1337/api").as_deref(), Some("http://nas.local:1337/api"));
        for bad in ["", "cloud.kaneo.app", "ftp://x.example", "https://a:b@x.example", "https://x.example?a=1"] {
            assert_eq!(api_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(["Website", "Новый большой проект мечты", "a b", "", "😀"].map(slug), ["WEB", "НБП", "AB", "", "😀"]);
    }

    #[test]
    fn custom_fields_are_sent_as_text() {
        let send = |definition: Value, value: Value| custom_value(&definition, &json!({"formValues": {"custom-1": value}}));
        assert_eq!(send(json!({"id": "1", "type": "checkbox"}), json!(false)), Ok(None));
        assert_eq!(send(json!({"id": "1", "type": "checkbox", "defaultValue": "true"}), json!(false)), Ok(Some("false".into())));
        assert_eq!(send(json!({"id": "1", "type": "multiselect", "options": "[\"6\",\"Да\"]"}), json!(["Да", "x"])), Ok(Some("[\"Да\"]".into())));
        assert_eq!(send(json!({"id": "1", "type": "number"}), json!("1.5")), Ok(Some("1.5".into())));
        assert!(send(json!({"id": "1", "type": "number"}), json!("много")).is_err());
        assert!(send(json!({"id": "1", "type": "text", "required": true, "name": "Кому"}), json!(" ")).unwrap_err().contains("Кому"));
        assert!(send(json!({"id": "1", "type": "date"}), json!("нет")).is_err());
    }

    #[test]
    fn custom_values_are_readable() {
        assert_eq!(custom_text(&json!({"type": "multiselect"}), &json!("[\"a\",\"b\"]")), "a, b");
        assert_eq!(custom_text(&json!({"type": "checkbox"}), &json!("true")), "Yes");
        assert_eq!(custom_text(&json!({"type": "text"}), &Value::Null), "\u{2014}");
        assert_eq!(custom_text(&json!({"type": "date"}), &json!("скоро")), "скоро");
    }

    #[test]
    fn due_dates_have_colors() {
        let today = NaiveDate::from_ymd_opt(2026, 5, 24).unwrap();
        let color = |raw: &str| due_tag(&json!({"dueDate": raw}), today).map(|t| t["tag"]["color"].clone());
        assert_eq!(color("2026-05-20T12:00:00Z"), Some(json!("red")));
        assert_eq!(color("2026-05-25T12:00:00Z"), Some(json!("orange")));
        assert_eq!(color("2026-06-20T12:00:00Z"), Some(json!("green")));
        assert_eq!(color(""), None);
    }
}
