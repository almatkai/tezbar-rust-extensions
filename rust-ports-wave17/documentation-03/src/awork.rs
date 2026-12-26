//! awork: projects, tasks and logged time, with an application of the user's own workspace.
mod api;
mod forms;

use crate::kit::{self, text, After, App, Fault, Row, View};
use api::{known, saved_account, Awork, SERVICE, SIGN_IN, VIEWS};
use chrono::Local;
use forms::{has, slot, Errors};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Board;

fn tasks_of(filter: &str) -> Value {
    json!({"view": "tasks", "search": "remote", "filter": filter})
}

/// A menu entry for something that is chosen but not in the list, such as a closed project.
fn keep_choice(options: &mut Vec<Value>, id: &str, name: &str) {
    if !id.is_empty() && !options.iter().any(|option| option[0] == id) {
        api::add(options, id, name);
    }
}

fn first_of(options: &Value) -> Value {
    options[0][0].as_str().map_or_else(|| json!(""), |id| json!(id))
}

/// Projects and tasks as menu entries. The short key tells those with the same name apart.
fn titles(rows: &[Value]) -> Vec<Value> {
    let title = |row: &Value| match text(row, "key") {
        "" => text(row, "name").to_owned(),
        key => format!("{} ({key})", text(row, "name")),
    };
    rows.iter().map(|row| json!([row["id"], title(row)])).collect()
}

fn invalid(screen: &mut Value, payload: &Value, errors: Errors) -> Fault {
    let errors: Vec<(&str, String)> = errors.iter().map(|(field, error)| (field.as_str(), error.clone())).collect();
    kit::invalid(screen, payload, &errors)
}

// ---------------------------------------------------------------- what the forms need

/// A part of a form that may be missing. The form goes on without it and says why.
fn optional<T: Default>(answer: Result<T, Fault>, what: &str, permission: &str, notes: &mut Vec<String>) -> Result<T, Fault> {
    answer.or_else(|fault| match fault.status {
        401 => Err(fault),
        403 => {
            notes.push(format!("You may not see {what} of this project. awork asks for the permission {permission}."));
            Ok(T::default())
        }
        _ => {
            notes.push(format!("Could not load {what}: {}", fault.message));
            Ok(T::default())
        }
    })
}

/// Fetches the menus that depend on the project of a task.
async fn fill_task(api: &Awork<'_>, screen: &mut Value) -> Result<(), Fault> {
    let project = text(screen, "project").to_owned();
    let editing = screen["view"] == "edit";
    let (mut statuses, mut lists, mut people, mut parents, mut notes) = (vec![], vec![], vec![], vec![], vec![]);
    if project.is_empty() {
        statuses = api.statuses("").await?;
    } else {
        let answers = tokio::join!(api.statuses(&project), api.lists(&project), api.members(&project), api.all_tasks(&project, editing));
        statuses.extend(answers.0?);
        lists = optional(answers.1, "the task lists", "project-planning-data:read", &mut notes)?;
        people = optional(answers.2, "the members", "project-master-data:read", &mut notes)?;
        parents = optional(answers.3, "the other tasks", "project-planning-data:read", &mut notes)?;
        // Tasks have only one level below them.
        parents.retain(|task| text(task, "project") == project && text(task, "parent").is_empty() && task["id"] != screen["id"]);
    }
    let now = &screen["now"];
    keep_choice(&mut statuses, text(&now["form"], "status"), "Current status");
    keep_choice(&mut lists, text(&now["form"], "list"), "Current task list");
    for person in kit::array(&now["people"]) {
        keep_choice(&mut people, text(person, "id"), text(person, "name"));
    }
    let types: Vec<Value> = parents.iter().map(|task| json!([task["id"], task["type"]])).collect();
    let mut parents = titles(&parents);
    keep_choice(&mut parents, text(&now["form"], "parent"), text(now, "parent_name"));
    screen["parent_types"] = types.into();
    for (name, options) in [("statuses", statuses), ("lists", lists), ("people", people), ("parents", parents)] {
        screen[name] = options.into();
    }
    screen["notes"] = json!(notes);
    Ok(())
}

/// The type of work of the chosen parent becomes that of the task.
fn follow_parent(screen: &mut Value) {
    let kind = kit::array(&screen["parent_types"]).iter().find(|task| task[0] == screen["parent"]).map(|task| task[1].clone());
    if let Some(kind) = kind.filter(|kind| has(&screen["types"], kind)) {
        screen["type"] = kind;
    }
}

async fn load_create(api: &Awork<'_>, screen: &mut Value) -> Result<(), Fault> {
    let (projects, types) = tokio::join!(api.all_projects(), api.types());
    let mut projects = titles(&projects?);
    keep_choice(&mut projects, text(screen, "project"), text(screen, "project_name"));
    (screen["projects"], screen["types"]) = (projects.into(), types?.into());
    fill_task(api, screen).await?;
    if !has(&screen["parents"], &screen["parent"]) {
        screen["parent"] = json!("");
    }
    if !has(&screen["types"], &screen["type"]) {
        screen["type"] = first_of(&screen["types"]);
        follow_parent(screen);
    }
    Ok(())
}

async fn load_edit(api: &Awork<'_>, screen: &mut Value) -> Result<(), Fault> {
    let id = api::id(&screen["id"]).ok_or("This task has no valid id")?;
    let path = format!("tasks/{id}");
    let (raw, types) = tokio::join!(api.get(&path), api.types());
    let (raw, mut types) = (raw?, types?);
    let task = api::task(&raw).ok_or_else(|| kit::unreadable(SERVICE))?;
    let project = if raw["baseType"] == "private" { "" } else { text(&task, "project") };
    let lists = kit::array(&raw["lists"]);
    let list = lists.iter().find(|list| list["isPrimary"] == true).or(lists.first()).map(|list| known(&list["id"])).unwrap_or_default();
    let mut people = vec![];
    for person in kit::array(&raw["assignees"]) {
        if let Some(id) = api::id(&person["userId"]).or_else(|| api::id(&person["id"])) {
            people.push(json!({"id": id, "name": api::person(person)}));
        }
    }
    let parent = if project.is_empty() { "" } else { text(&task, "parent") };
    let ids = if project.is_empty() { vec![] } else { people.iter().map(|person| text(person, "id").to_owned()).collect() };
    let form = forms::saved_form(&raw, ids, parent, if project.is_empty() { "" } else { &list });
    let parent_name = kit::show(&raw["parentTask"]["name"]);
    let family = raw["numberOfSubtasks"].as_f64().is_some_and(|count| count > 0.0);
    keep_choice(&mut types, text(&form, "type"), "Current type of work");
    screen["types"] = types.into();
    screen["first"] = forms::first_values(&raw);
    for name in ["parent", "type"] {
        screen[name] = form[name].clone();
    }
    screen["project"] = json!(project);
    screen["project_name"] = task["project_name"].clone();
    screen["page_name"] = task["page"].clone();
    screen["now"] = json!({
        "form": form, "people": people, "family": family,
        "parent_name": if parent_name.is_empty() { "Current parent task".into() } else { parent_name },
    });
    fill_task(api, screen).await
}

/// The tasks that time can be logged on.
async fn fill_log(api: &Awork<'_>, screen: &mut Value) -> Result<(), Fault> {
    let project = text(screen, "project").to_owned();
    let mut tasks = if project.is_empty() {
        // Private tasks are fetched on their own, because the first list may be cut off.
        let (all, private) = tokio::join!(api.all_tasks("", false), api.all_tasks("private", false));
        let (mut all, private) = (all?, private?);
        let new: Vec<Value> = private.into_iter().filter(|task| !all.iter().any(|known| known["id"] == task["id"])).collect();
        all.extend(new);
        all
    } else {
        api.all_tasks(&project, false).await?
    };
    if let Some(id) = api::id(&screen["task"]).filter(|id| !tasks.iter().any(|task| task["id"] == id.as_str())) {
        // It may be done, or further down than the list goes.
        let found = api.get(&format!("tasks/{id}")).await;
        let found = found.ok().and_then(|raw| api::task(&raw)).filter(|task| project.is_empty() || text(task, "project") == project);
        if found.is_none() {
            screen["task"] = json!("");
            screen["lost"] = json!(true);
        }
        tasks.splice(0..0, found);
    }
    screen["tasks"] = tasks.into();
    Ok(())
}

/// Whether time on this project is billed unless the user says otherwise. `null` when unknown.
async fn billable(api: &Awork<'_>, screen: &Value) -> Value {
    let project = text(screen, "project");
    if project.is_empty() {
        return json!(false);
    }
    if let Some(known) = kit::array(&screen["projects"]).iter().find(|row| text(row, "id") == project && row["billable"].is_boolean()) {
        return known["billable"].clone();
    }
    // Closed projects are not in the list.
    let raw = api.get(&format!("projects/{project}")).await.unwrap_or_default();
    json!(raw["isBillableByDefault"].as_bool())
}

async fn load_log(api: &Awork<'_>, screen: &mut Value) -> Result<(), Fault> {
    let (projects, types) = tokio::join!(api.all_projects(), api.types());
    (screen["projects"], screen["types"]) = (projects?.into(), types?.into());
    fill_log(api, screen).await?;
    if !has(&screen["types"], &screen["type"]) {
        screen["type"] = first_of(&screen["types"]);
    }
    if !screen["billable"].is_boolean() {
        screen["billable"] = if text(screen, "project").is_empty() && text(screen, "task").is_empty() { json!(true) } else { billable(api, screen).await };
    }
    Ok(())
}

// ---------------------------------------------------------------- the pages

/// A mark for the state of a project or a task.
fn state_icon(status: &str) -> Value {
    let (name, tint) = match status {
        "todo" | "not-started" => ("circle", "secondaryText"),
        "blank" => ("◌", "secondaryText"),
        "progress" => ("◐", "blue"),
        "stuck" => ("warning", "red"),
        "review" => ("◕", "orange"),
        "done" | "closed" => ("checkmark", "green"),
        _ => ("folder", "secondaryText"),
    };
    kit::icon(name, tint)
}

fn projects_page(screen: &Value, view: &mut View) -> (String, Value) {
    let site = text(screen, "site");
    let mut items = vec![];
    for project in kit::array(&screen["rows"]) {
        let (id, name) = (text(project, "id"), text(project, "name"));
        let url = format!("{site}/projects/{}", sdk::encode_component(text(project, "page")));
        let mut actions = vec![kit::open(view, "Open in Browser", &url), kit::copy(view, "Copy URL to Clipboard", &url, "Link copied")];
        actions.push(kit::copy(view, "Copy Project Mail Address", &format!("project-{id}@hello.awork.com"), "Address copied"));
        kit::shortcut(view, &["ctrl"], "e");
        actions.push(view.action("Log Time", "push", json!({"view": "log", "pushed": true, "project": id, "project_name": name, "billable": project["billable"]})));
        kit::shortcut(view, &["ctrl", "cmd"], "enter");
        actions.push(view.action("Create Task", "push", json!({"view": "create", "pushed": true, "project": id, "project_name": name})));
        kit::shortcut(view, &["ctrl"], "c");
        let mut tasks = tasks_of(id);
        tasks["project_name"] = json!(name);
        actions.push(view.action("Show Project Tasks", "push", tasks));
        kit::shortcut(view, &["ctrl"], "enter");
        actions.push(kit::refresh(view));
        actions.push(view.action("Sign Out", "sign-out", Value::Null));
        items.push(Row { id, title: name, subtitle: text(project, "company"), icon: state_icon(text(project, "status")), extras: vec![text(project, "key").into()], actions }.build());
    }
    if items.is_empty() {
        let ids = [kit::refresh(view), view.action("Sign Out", "sign-out", Value::Null)];
        items.push(kit::nothing("No Projects Found", "Closed projects are shown only when the settings say so.", &ids));
    }
    ("Search Projects".into(), kit::list(items, kit::props(screen, "Search by name or key", screen["more"] == true)))
}

fn tasks_page(screen: &Value, view: &mut View) -> (String, Value) {
    let site = text(screen, "site");
    let mut items = vec![];
    for task in kit::array(&screen["rows"]) {
        let (id, name, key, project) = (text(task, "id"), text(task, "name"), text(task, "key"), text(task, "project"));
        let url = format!("{site}/tasks/{}", sdk::encode_component(text(task, "page")));
        let mut actions = vec![kit::open(view, "Open in Browser", &url), kit::copy(view, "Copy URL to Clipboard", &url, "Link copied")];
        actions.push(view.action("Edit Task", "push", json!({"view": "edit", "pushed": true, "id": id})));
        kit::shortcut(view, &["ctrl"], "e");
        if !project.is_empty() && text(task, "parent").is_empty() {
            actions.push(view.action("Create Subtask", "push", json!({"view": "create", "pushed": true, "project": project, "project_name": task["project_name"], "parent": id})));
            kit::shortcut(view, &["ctrl"], "c");
        }
        actions.push(kit::copy(view, "Copy Task ID", text(task, "page"), "ID copied"));
        kit::shortcut(view, &["ctrl"], "i");
        actions.push(view.action("Log Time", "push", json!({"view": "log", "pushed": true, "project": project, "project_name": task["project_name"], "task": id, "type": task["type"], "billable": task["billable"]})));
        kit::shortcut(view, &["ctrl", "cmd"], "enter");
        actions.push(kit::refresh(view));
        let subtitle = if project.is_empty() { "Private task" } else { text(task, "project_name") };
        items.push(Row { id, title: name, subtitle, icon: state_icon(text(task, "status")), extras: vec![key.into()], actions }.build());
    }
    if items.is_empty() {
        let ids = [view.action("Create Task", "push", json!({"view": "create", "pushed": true})), kit::refresh(view)];
        items.push(kit::nothing("No Tasks Found", "Tasks that are done are shown only when the settings say so.", &ids));
    }
    let filter = text(screen, "filter");
    let title = VIEWS.iter().find(|(value, _)| *value == filter).map_or("Search Tasks", |(_, title)| title);
    (title.into(), kit::list(items, kit::props(screen, "Search by name, project or ID", screen["more"] == true)))
}

/// A menu whose choice changes other parts of the form.
fn menu(view: &mut View, screen: &Value, name: &str, title: &str, options: Vec<Value>) -> Value {
    let chosen = text(screen, name);
    let extra = json!({"options": options, "value": chosen, "actionId": kit::live(view, &format!("pick-{name}"), "pick", json!(name))});
    kit::field("Dropdown", name, title, screen, json!(chosen), extra)
}

fn with_none(title: &str, options: &Value) -> Vec<Value> {
    let mut all = vec![json!(["", title])];
    all.extend(kit::array(options).iter().cloned());
    all
}

fn notes(screen: &Value) -> Vec<Value> {
    kit::array(&screen["notes"]).iter().map(|note| kit::describe("Note", text(&json!({"note": note}), "note"))).collect()
}

fn task_page(screen: &Value, view: &mut View) -> (String, Value) {
    let editing = screen["view"] == "edit";
    let (first, now) = (&screen["first"], &screen["now"]);
    let has_project = !text(screen, "project").is_empty();
    let start = |name: &str| if first[name].is_null() { json!("") } else { first[name].clone() };
    let mut fields = notes(screen);
    fields.push(kit::field("TextField", "name", "Task Name", screen, start("name"), json!({"placeholder": "What is to be done?"})));
    if editing {
        fields.push(kit::describe("Project", if has_project { text(screen, "project_name") } else { "None, this is a private task" }));
    } else {
        fields.push(menu(view, screen, "project", "Project", with_none("No project (private task)", &screen["projects"])));
    }
    if has_project {
        if now["family"] == true {
            fields.push(kit::describe("Nest Under Task", "This task has subtasks, so it cannot become one itself."));
        } else {
            fields.push(menu(view, screen, "parent", "Nest Under Task", with_none("No parent task", &screen["parents"])));
        }
        let list = if editing { now["form"]["list"].clone() } else { json!("") };
        fields.push(kit::field("Dropdown", &slot(screen, "list"), "Task List", screen, list, json!({"options": with_none("No task list", &screen["lists"])})));
    }
    let status = if editing { now["form"]["status"].clone() } else { first_of(&screen["statuses"]) };
    fields.push(kit::field("Dropdown", &slot(screen, "status"), "Status", screen, status, json!({"options": screen["statuses"]})));
    fields.push(menu(view, screen, "type", "Type of Work", kit::array(&screen["types"]).to_vec()));
    if has_project {
        let everyone = kit::array(&screen["people"]);
        let names: Vec<Value> = everyone.iter().map(|person| json!([person[1], person[1]])).collect();
        let chosen: Vec<&Value> = everyone.iter().filter(|person| kit::array(&now["form"]["people"]).contains(&person[0])).map(|person| &person[1]).collect();
        fields.push(kit::field("TagPicker", &slot(screen, "people"), "Assignees", screen, json!(chosen), json!({"options": names})));
    }
    fields.push(kit::field("TextArea", "notes", "Description", screen, start("notes"), json!({"placeholder": "Details of the task"})));
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    for (name, title) in [("start", "Start Date"), ("due", "Due Date")] {
        let mut extra = json!({"type": "date", "placeholder": "2026-12-31", "actionId": kit::live(view, &format!("pick-{name}"), "pick", json!(name))});
        if name == "due" && screen["suggested_due"].is_string() {
            // Sent once, so the user can still change it.
            extra = kit::also(extra, "value", screen["suggested_due"].clone());
        }
        fields.push(kit::field("DatePicker", name, title, screen, start(name), extra));
    }
    fields.push(kit::field("TextField", "effort", "Planned Effort", screen, start("effort"), json!({"placeholder": "1h 30m"})));
    fields.push(kit::field("Checkbox", "prio", "", screen, json!(first["prio"] == true), json!({"label": "Prio"})));
    let (title, save, both) = if editing { ("Edit Task", "Save Task", "Save and Open in Browser") } else { ("Create Task", "Create Task", "Create and Open in Browser") };
    let mut actions = vec![view.submit(save, "submit", json!(false)), view.submit(both, "submit", json!(true))];
    kit::shortcut(view, &["cmd", "shift"], "enter");
    actions.push(kit::refresh(view));
    (title.into(), kit::form(fields, actions))
}

fn log_page(screen: &Value, view: &mut View) -> (String, Value) {
    let project = text(screen, "project");
    let mut projects = titles(kit::array(&screen["projects"]));
    keep_choice(&mut projects, project, text(screen, "project_name"));
    let tasks: Vec<Value> = kit::array(&screen["tasks"]).iter().filter(|task| project.is_empty() || text(task, "project") == project).cloned().collect();
    let line = |id: &str, title: &str, hint: &str, info: &str| kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": hint, "info": info}));
    let toggle = kit::live(view, "pick-billable", "pick", json!("billable"));
    let fields = vec![
        line("note", "Note", "What did you work on?", ""),
        menu(view, screen, "project", "Project", with_none("No project", &projects.into())),
        menu(view, screen, "task", "Task", with_none("No task", &titles(&tasks).into())),
        menu(view, screen, "type", "Type of Work", kit::array(&screen["types"]).to_vec()),
        kit::field("DatePicker", "date", "Date", screen, json!(Local::now().date_naive().to_string()), json!({"type": "date", "placeholder": "2026-12-31"})),
        line("startTime", "Start Time", "14:30", "Hours and minutes, or \"now\". May stay empty"),
        line("duration", "Duration", "1h 30m", "Also 1:30 or 1.5"),
        kit::field("Checkbox", "billable", "", screen, json!(false), json!({"label": "Billable", "value": screen["billable"] == true, "actionId": toggle})),
    ];
    let actions = vec![view.submit("Log Time", "log", Value::Null), kit::refresh(view)];
    ("Log Time".into(), kit::form(fields, actions))
}

// ---------------------------------------------------------------- changes

/// Says that a change is made, and opens the page of the task when that was asked for.
async fn made(ctx: &ExtensionContext, api: &Awork<'_>, screen: &Value, page: Option<&str>, mut said: String) -> After {
    if let Some(page) = page {
        let opened = match api.account().await {
            Ok(account) => ui::open_url(ctx, &format!("{}/tasks/{}", text(&account, "site"), sdk::encode_component(page))).await.is_ok(),
            Err(_) => false,
        };
        if !opened {
            said += ", but its page could not be opened";
        }
    }
    if screen["pushed"] == true { After::Done(said) } else { After::Left(said) }
}

async fn create(ctx: &ExtensionContext, api: &Awork<'_>, screen: &Value, form: &Value, open: bool) -> Result<After, Fault> {
    let project = text(screen, "project");
    let raw = api.change(Method::POST, "tasks", &forms::new_task(form, project)).await?;
    // From here on the task exists, so nothing may look like a failure that asks for another try.
    let task = api::task(&raw).unwrap_or_default();
    let key = [text(&task, "key"), text(&form["basics"], "name")].into_iter().find(|name| !name.is_empty()).unwrap_or("The task");
    let mut said = format!("Created {}", ui::clean_line(key, 100));
    let id = text(&task, "id");
    if form["people"] != json!([]) {
        let assigned = if id.is_empty() { Err(kit::unreadable(SERVICE)) } else { api.change(Method::POST, &format!("tasks/{id}/setassignees"), &form["people"]).await };
        if let Err(fault) = assigned {
            said += &format!(" without assignees ({})", fault.message);
        }
    }
    Ok(made(ctx, api, screen, open.then(|| text(&task, "page")), said).await)
}

async fn edit(ctx: &ExtensionContext, api: &Awork<'_>, screen: &mut Value, form: &Value, open: bool) -> Result<After, Fault> {
    let id = api::id(&screen["id"]).ok_or("This task has no valid id")?;
    let steps = forms::steps(&id, &screen["now"]["form"], form);
    for (at, step) in steps.iter().enumerate() {
        if let Err(mut fault) = api.change(step.method.clone(), &step.path, &step.body).await {
            if at > 0 {
                fault.message += " Your other changes up to this one are saved.";
            }
            return Err(fault);
        }
        // The next try sends only what is still missing.
        if let Some(saved) = screen["now"]["form"].as_object_mut() {
            saved.insert(step.part.into(), form[step.part].clone());
        }
    }
    let page = text(screen, "page_name").to_owned();
    Ok(made(ctx, api, screen, open.then_some(page.as_str()), "Task saved".into()).await)
}

async fn log(ctx: &ExtensionContext, api: &Awork<'_>, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let mut body = forms::time_entry(payload, screen).map_err(|errors| invalid(screen, payload, errors))?;
    kit::keep_typed(screen, payload);
    let account = api.account().await?;
    if let Some(body) = body.as_object_mut() {
        body.insert("userId".into(), account["user"].clone());
    }
    let sent = api.change(Method::POST, "timeentries", &body).await;
    sent.map_err(|mut fault| {
        if body.get("projectId").is_none() && fault.status >= 400 {
            fault.message += " If your workspace asks for a project with every time entry, private tasks cannot be used.";
        }
        fault
    })?;
    Ok(made(ctx, api, screen, None, "Time logged".into()).await)
}

/// A menu of a form got another value.
async fn pick(api: &Awork<'_>, payload: &Value, name: &str, screen: &mut Value) -> Result<(), Fault> {
    let value = &payload["formValues"]["value"];
    let logging = screen["view"] == "log";
    // The app keeps what was typed into the other fields.
    (screen["values"], screen["errors"], screen["suggested_due"]) = (Value::Null, Value::Null, Value::Null);
    match name {
        "start" => {
            let day = kit::day(&kit::show(value));
            if let Some(day) = day.filter(|_| text(screen, "due").is_empty() && text(&screen["first"], "due").is_empty()) {
                (screen["suggested_due"], screen["due"]) = (json!(day.to_string()), json!(day.to_string()));
            }
        }
        "due" => screen["due"] = json!(kit::show(value)),
        "billable" => screen["billable"] = json!(*value == true),
        "type" if has(&screen["types"], value) => screen["type"] = value.clone(),
        "parent" if *value == "" || has(&screen["parents"], value) => {
            screen["parent"] = value.clone();
            follow_parent(screen);
        }
        "project" if *value != screen["project"] => {
            let rows = kit::array(&screen["projects"]);
            let row = rows.iter().find(|row| if logging { row["id"] == *value } else { row[0] == *value }).cloned();
            if *value != "" && row.is_none() {
                return Ok(());
            }
            let task = kit::array(&screen["tasks"]).iter().find(|task| task["id"] == screen["task"]).cloned().unwrap_or_default();
            screen["project"] = value.clone();
            if !logging {
                screen["parent"] = json!("");
                return fill_task(api, screen).await;
            }
            screen["lost"] = json!(false);
            if task["project"] != *value {
                screen["task"] = json!("");
            }
            if let Some(known) = row.filter(|row| row["billable"].is_boolean()) {
                screen["billable"] = known["billable"].clone();
            }
            fill_log(api, screen).await?;
        }
        "task" => {
            screen["lost"] = json!(false);
            let task = kit::array(&screen["tasks"]).iter().find(|task| task["id"] == *value).cloned();
            screen["task"] = task.as_ref().map_or_else(|| json!(""), |task| task["id"].clone());
            if let Some(task) = task {
                let moved = task["project"] != screen["project"];
                screen["project"] = task["project"].clone();
                screen["project_name"] = task["project_name"].clone();
                if has(&screen["types"], &task["type"]) {
                    screen["type"] = task["type"].clone();
                }
                screen["billable"] = if task["billable"].is_boolean() { task["billable"].clone() } else { billable(api, screen).await };
                if moved && !text(&task, "project").is_empty() {
                    fill_log(api, screen).await?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

impl App for Board {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "tasks" => tasks_of(""),
            "newTasks" => tasks_of("new"),
            "myTasks" => tasks_of("my-tasks"),
            "privateTasks" => tasks_of("private"),
            "logTime" => json!({"view": "log"}),
            "createTask" => json!({"view": "create"}),
            _ => json!({"view": "projects", "search": "remote"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let preferences = &payload["preferences"];
        (screen["signin"], screen["suggested_due"]) = (Value::Null, Value::Null);
        let Some(api) = Awork::open(ctx, preferences).await? else {
            return SIGN_IN.ask_user(ctx, preferences, screen).await;
        };
        if screen["afresh"] == true {
            kit::save(ctx, "account", Value::Null).await?;
            screen["menu"] = Value::Null;
        }
        match text(screen, "view") {
            "create" => return load_create(&api, screen).await,
            "edit" => return load_edit(&api, screen).await,
            "log" => return load_log(&api, screen).await,
            _ => {}
        }
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        let query = text(screen, "query").trim().to_owned();
        let (account, found) = if screen["view"] == "tasks" {
            let filter = text(screen, "filter").to_owned();
            let menu = async { if screen["menu"].is_array() { None } else { api.all_projects().await.ok() } };
            let (account, found, menu) = tokio::join!(api.account(), api.tasks(&filter, &query, page), menu);
            if let Some(menu) = menu {
                screen["menu"] = titles(&menu).into();
            }
            (account, found)
        } else {
            tokio::join!(api.account(), api.projects(&query, page))
        };
        let (found, more) = found?;
        screen["site"] = account?["site"].clone();
        let mut rows = if page > 1 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
        rows.extend(found);
        (screen["rows"], screen["page"], screen["more"]) = (rows.into(), json!(page), json!(more));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["signin"].is_string() {
            return SIGN_IN.draw(screen, view);
        }
        match text(screen, "view") {
            "tasks" => tasks_page(screen, view),
            "create" | "edit" => task_page(screen, view),
            "log" => log_page(screen, view),
            _ => projects_page(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        if screen["view"] != "tasks" || screen["signin"].is_string() {
            return None;
        }
        let chosen = text(screen, "filter");
        let mut options = vec![json!(["", "All"])];
        options.extend(VIEWS.map(|(value, title)| json!([value, title])));
        options.extend(kit::array(&screen["menu"]).iter().cloned());
        let name = text(screen, "project_name");
        keep_choice(&mut options, chosen, if name.is_empty() { "Selected project" } else { name });
        Some(kit::choices(view, "Filter by View or Project", chosen, options.iter().map(|option| (kit::show(&option[0]), kit::show(&option[1]))).collect()))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let preferences = &payload["preferences"];
        if let Some(done) = SIGN_IN.act(ctx, verb, payload, screen).await? {
            if done {
                kit::save(ctx, "account", Value::Null).await?;
            }
            return Ok(if done { After::Reload } else { After::Redraw });
        }
        match verb {
            "sign-out" => {
                SIGN_IN.sign_out(ctx).await?;
                kit::save(ctx, "account", Value::Null).await?;
                Ok(After::Reload)
            }
            "choose" => {
                let value = kit::chosen(payload);
                let offered = value.is_empty() || VIEWS.iter().any(|(view, _)| *view == value) || value == text(screen, "filter") || has(&screen["menu"], &json!(value));
                if offered {
                    screen["filter"] = json!(value);
                }
                Ok(if offered { After::Reload } else { After::Redraw })
            }
            "pick" => {
                let api = Awork::signed_in(ctx, preferences).await?;
                let before = screen.clone();
                let picked = pick(&api, payload, data.as_str().unwrap_or_default(), screen).await;
                // Without the menus of the new project the form could not be used.
                picked.inspect_err(|_| *screen = before)?;
                Ok(After::Redraw)
            }
            "submit" => {
                let form = forms::task_form(payload, screen).map_err(|errors| invalid(screen, payload, errors))?;
                kit::keep_typed(screen, payload);
                screen["suggested_due"] = Value::Null;
                let api = Awork::signed_in(ctx, preferences).await?;
                let open = data == true;
                if screen["view"] == "edit" { edit(ctx, &api, screen, &form, open).await } else { create(ctx, &api, screen, &form, open).await }
            }
            "log" => {
                let api = Awork::signed_in(ctx, preferences).await?;
                log(ctx, &api, payload, screen).await
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// Opens the page of awork's assistant, with a question when there is one.
async fn new_thread(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let mut account = saved_account(ctx, preferences).await;
    if !account.is_object() {
        account = Awork::signed_in(ctx, preferences).await?.account().await?;
    }
    let page = url::Url::parse(text(&account, "site")).and_then(|site| site.join("/ai")).map_err(|_| "The address of your workspace is not known")?;
    let prompt = ui::bounded(text(&payload["argumentValues"], "prompt"), 20_000);
    let url = if prompt.trim().is_empty() { page.to_string() } else { kit::address(page.as_str(), &[("prompt", prompt.trim())]) };
    ui::open_url(ctx, &url).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "newAiThread" {
        return if op == "extension:run-command" { new_thread(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Board, ctx, command, op, payload, state).await
}
