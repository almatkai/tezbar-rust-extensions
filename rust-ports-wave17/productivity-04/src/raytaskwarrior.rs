//! Taskwarrior: pending tasks through the program `task` that the user installed.
use crate::{
    kit::{self, Panel, Step, View},
    programs,
    task::Fault,
};
use chrono::{DateTime, Local, NaiveDateTime, Utc};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "list";
const ALL: &str = "All";
const MOST: usize = 3000;
const GUIDE: &str = "https://taskwarrior.org/download/";

// ---- The program ----

fn program(payload: &Value) -> Result<PathBuf, Fault> {
    let given = kit::preference(payload, "taskPath");
    if given.is_empty() || given == "task" {
        return programs::find("task").ok_or_else(|| Fault::key("Taskwarrior was not found. Enter the path of the program \"task\" in the extension settings."));
    }
    let path = PathBuf::from(programs::expand_home(&given));
    if path.is_absolute() && path.is_file() { Ok(path) } else { Err(Fault::key("There is no program at the Taskwarrior path in the extension settings.")) }
}

/// Runs `task` with these arguments. No shell reads them.
async fn call(payload: &Value, args: &[String]) -> Result<String, Fault> {
    let mut command = programs::command(&program(payload)?);
    command.args(["rc.confirmation:off", "rc.json.array:on"]).args(args);
    let said = programs::run("Taskwarrior", command, None, 20).await?;
    if said.err.contains("not a valid date") || said.out.contains("not a valid date") {
        return Err("Taskwarrior does not know this due date. Write it like 2026-03-31, tomorrow or 3d.".into());
    }
    if said.ok {
        return Ok(said.out);
    }
    let reason = said.reason();
    Err(if reason.is_empty() { "Taskwarrior ended with an error and did not say why".into() } else { format!("Taskwarrior: {reason}").into() })
}

fn words(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn urgency(task: &Value) -> f64 {
    task["urgency"].as_f64().unwrap_or(0.0)
}

/// The pending tasks, the most urgent first.
async fn pending(payload: &Value) -> Result<Vec<Value>, Fault> {
    let output = call(payload, &words(&["status:pending", "export"])).await?;
    let mut tasks = read_tasks(&output)?;
    tasks.retain(|task| task["status"] == "pending");
    tasks.sort_by(|a, b| urgency(b).total_cmp(&urgency(a)));
    tasks.truncate(MOST);
    Ok(tasks)
}

fn read_tasks(output: &str) -> Result<Vec<Value>, Fault> {
    let start = output.find('[').ok_or("Taskwarrior answered in a form Tezbar does not know")?;
    let all: Value = serde_json::from_str(output[start..].trim()).map_err(|_| "Taskwarrior answered in a form Tezbar does not know")?;
    Ok(kit::list(&all).iter().filter(|task| usable(ui::text(task, "uuid"))).cloned().collect())
}

/// Only a complete id may choose the task that is changed.
fn usable(uuid: &str) -> bool {
    uuid.len() == 36 && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn projects(tasks: &[Value]) -> Vec<String> {
    let mut found: Vec<String> = tasks.iter().map(|task| ui::text(task, "project").to_owned()).filter(|project| !project.is_empty()).collect();
    found.sort();
    found.dedup();
    found.truncate(500);
    found
}

fn tags(task: &Value) -> Vec<String> {
    kit::list(&task["tags"]).iter().filter_map(|tag| Some(kit::line(tag.as_str()?))).collect()
}

fn is_next(task: &Value) -> bool {
    kit::list(&task["tags"]).iter().any(|tag| tag == "next")
}

fn started(task: &Value) -> bool {
    is_next(task) || task["start"].is_string()
}

// ---- Dates ----

fn date(task: &Value, name: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(ui::text(task, name), "%Y%m%dT%H%M%SZ").ok().map(|time| time.and_utc())
}

fn shown_date(task: &Value, name: &str) -> String {
    date(task, name).map(|time| kit::local_time(time.timestamp_millis())).unwrap_or_default()
}

/// The due date as the form shows it and Taskwarrior reads it, in local time.
fn typed_date(task: &Value) -> String {
    let time = date(task, "due").map(|time| time.with_timezone(&Local).format("%Y-%m-%dT%H:%M:%S").to_string()).unwrap_or_default();
    time.strip_suffix("T00:00:00").map(str::to_owned).unwrap_or(time)
}

/// "3 hours"
fn span(seconds: i64) -> String {
    let (size, name) = match seconds {
        ..60 => (1, "second"),
        60..3600 => (60, "minute"),
        3600..86_400 => (3600, "hour"),
        _ => (86_400, "day"),
    };
    kit::count(usize::try_from(seconds / size).unwrap_or(0), name)
}

// ---- What is sent ----

/// The words of a typed line. Quotes hold words together at the beginning of a word or after a
/// colon; any other quote is a part of the text, as in "don't".
fn split(typed: &str) -> Vec<String> {
    let (mut out, mut word, mut open) = (vec![], String::new(), false);
    let mut rest = typed.chars();
    while let Some(c) = rest.next() {
        if matches!(c, '"' | '\'') && (word.is_empty() || word.ends_with(':')) {
            if let Some((inside, after)) = rest.as_str().split_once(c) {
                word.push_str(inside);
                (open, rest) = (true, after.chars());
                continue;
            }
        }
        if !c.is_whitespace() {
            word.push(c);
        } else if !word.is_empty() || open {
            out.push(std::mem::take(&mut word));
            open = false;
        }
    }
    if !word.is_empty() || open {
        out.push(word);
    }
    out
}

fn read_tags(typed: &str) -> Result<Vec<String>, String> {
    let parts = typed.split(',').map(str::trim).filter(|tag| !tag.is_empty());
    parts
        .map(|tag| {
            let name = tag.strip_prefix(['+', '-']).ok_or("Write + before a tag to add it and - to remove it, like +home,-work")?;
            let fits = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            if fits { Ok(tag.to_owned()) } else { Err(format!("\"{}\" cannot be a tag. Use letters, digits and _ without spaces.", kit::clip(tag, 40))) }
        })
        .collect()
}

/// The arguments that describe a new task, or what was changed in `old`.
fn arguments(form: &Value, old: Option<&Value>) -> Result<Vec<String>, String> {
    let value = |name: &str| ui::text(form, name);
    if value("description").is_empty() {
        return Err("Enter a description".into());
    }
    let nothing = Value::Null;
    let before = old.unwrap_or(&nothing);
    let due = typed_date(before);
    let mut out = vec![];
    for (name, now, then) in [
        ("project", value("project"), ui::text(before, "project")),
        ("due", value("due"), due.as_str()),
        ("priority", value("priority"), ui::text(before, "priority")),
    ] {
        if now != then {
            out.push(format!("{name}:{now}"));
        }
    }
    // The form is filled with the tags of the task. Only what differs is a change.
    let has = tags(before);
    out.extend(read_tags(value("tags"))?.into_iter().filter(|tag| tag.starts_with('+') != has.iter().any(|name| *name == tag[1..])));
    if value("description") != ui::text(before, "description") {
        // After "--" everything is text, also words like "due:".
        out.extend(["--".to_owned(), value("description").to_owned()]);
    }
    if out.is_empty() { Err("Nothing was changed".into()) } else { Ok(out) }
}

fn entered(payload: &Value) -> Value {
    let mut form = Map::new();
    for name in ["description", "project", "newProject", "tags", "due", "priority"] {
        form.insert(name.into(), json!(kit::entered_line(payload, name)));
    }
    let mut form = Value::Object(form);
    if form["newProject"] != "" {
        form["project"] = form["newProject"].clone();
    }
    form
}

// ---- Screens ----

fn failed_view(state: &mut Value, fault: &Fault) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.act("Try Again", "again", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    if fault.key {
        actions.reverse();
        actions.push(view.act("Get Taskwarrior", "open", GUIDE));
    }
    kit::message(state, view, "Taskwarrior Did Not Answer", &fault.text, &actions)
}

fn list_view(state: &mut Value, tasks: &[Value], project: &str) -> Value {
    let mut view = View::default();
    let known = projects(tasks);
    // The project that was chosen last can be finished by now.
    let project = if known.iter().any(|name| name == project) { project } else { ALL };
    let add = view.act("Add New Task", "push", json!({"screen": "form", "uuid": ""}));
    let refresh = view.act("Refresh", "again", Value::Null);
    let query = kit::query(state);
    let mut rows = vec![];
    for task in tasks {
        let (uuid, description, home) = (ui::text(task, "uuid"), kit::line(ui::text(task, "description")), kit::line(ui::text(task, "project")));
        if (project != ALL && ui::text(task, "project") != project) || !kit::matches(&query, &[&description, &home, &tags(task).join(" ")]) {
            continue;
        }
        if rows.len() == kit::MAX_ROWS {
            break;
        }
        let active = started(task);
        let actions = [
            view.act("Details", "push", json!({"screen": "details", "uuid": uuid})),
            view.act("Mark as Done", "done", uuid),
            view.act(if active { "Stop" } else { "Start" }, "toggle", uuid),
            view.act("Modify", "push", json!({"screen": "form", "uuid": uuid})),
            view.danger("Delete", "delete", uuid),
            add.clone(),
            refresh.clone(),
        ];
        let accessories = [if active { "In Progress" } else { "" }, &home];
        rows.push(kit::row(uuid, &description, "", if active { "🟢" } else { "⚪" }, &accessories, &actions));
    }
    let mut options = vec![(ALL, ALL)];
    options.extend(known.iter().filter(|name| *name != ALL).map(|name| (name.as_str(), name.as_str())));
    let menu = kit::menu(&mut view, "Project", project, "project", &options);
    if rows.is_empty() {
        let text = if tasks.is_empty() { "Add a task to see it here." } else { "Try another word or another project." };
        let mut reply = kit::notice(state, view, "No Tasks Found", text, &[add, refresh]);
        reply["root"]["props"]["searchBarAccessory"] = menu;
        return reply;
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search tasks", "searchBarAccessory": menu}), rows);
    kit::finish(state, view, "Active Tasks", root)
}

fn priority_name(task: &Value) -> &str {
    match ui::text(task, "priority") {
        "H" => "High",
        "M" => "Medium",
        "L" => "Low",
        other => other,
    }
}

fn details_view(state: &mut Value, task: &Value) -> Value {
    let mut view = View::default();
    let uuid = ui::text(task, "uuid");
    let actions = [
        view.act("Modify", "push", json!({"screen": "form", "uuid": uuid})),
        view.act("Mark as Done", "done", uuid),
        view.act(if started(task) { "Stop" } else { "Start" }, "toggle", uuid),
        view.danger("Delete", "delete", uuid),
        view.act("Add New Task", "push", json!({"screen": "form", "uuid": ""})),
    ];
    let running = date(task, "start").map(|time| span((Utc::now() - time).num_seconds().max(0))).unwrap_or_default();
    let pairs = [
        ("Status", kit::line(ui::text(task, "status"))),
        ("Project", kit::line(ui::text(task, "project"))),
        ("Priority", priority_name(task).to_owned()),
        ("Due", shown_date(task, "due")),
        ("Urgency", format!("{:.1}", urgency(task))),
        ("Active For", running),
        ("Added", shown_date(task, "entry")),
        ("Modified", shown_date(task, "modified")),
        ("Tags", tags(task).join(", ")),
    ];
    let description = kit::line(ui::text(task, "description"));
    let notes = kit::list(&task["annotations"]).iter().take(100).map(|note| format!("\n\n- {}", ui::escape_markdown(&kit::line(ui::text(note, "description")))));
    let markdown = format!("# {}{}", ui::escape_markdown(&description), notes.collect::<String>());
    kit::finish(state, view, &description, kit::detail(&markdown, kit::labels("Detail", &pairs), &actions))
}

fn form_view(state: &mut Value, tasks: &[Value], task: Option<&Value>) -> Value {
    let mut view = View::default();
    let nothing = Value::Null;
    let old = task.unwrap_or(&nothing);
    let title = if task.is_some() { "Modify Task" } else { "Add Task" };
    let actions = [view.send(title, "save", ui::text(old, "uuid"))];
    let mut fields = vec![kit::field("TextField", "description", "Description", ui::text(old, "description"), "Buy milk")];
    if task.is_some() {
        fields.push(kit::field("TextField", "project", "Project", ui::text(old, "project"), "Leave empty for no project"));
    } else {
        let known = projects(tasks);
        let mut options = vec![("", "No Project")];
        options.extend(known.iter().map(|name| (name.as_str(), name.as_str())));
        fields.push(kit::choice("project", "Project", "", &options));
        fields.push(kit::field("TextField", "newProject", "New Project", "", "Fill in to use a new project"));
    }
    let now = tags(old).iter().map(|tag| format!("+{tag}")).collect::<Vec<_>>().join(",");
    fields.push(kit::field("TextField", "tags", "Tags", &now, "+home,-work"));
    if task.is_some() {
        fields.push(kit::remark("", "Write - before a tag to remove it from the task."));
    }
    fields.push(kit::field("TextField", "due", "Due Date", &typed_date(old), "2026-03-31, tomorrow, 3d"));
    fields.push(kit::choice("priority", "Priority", ui::text(old, "priority"), &[("H", "High"), ("M", "Medium"), ("L", "Low"), ("", "None")]));
    kit::finish(state, view, title, kit::form(&actions, fields))
}

/// Draws the screen. The tasks are read again, unless only the search changed.
async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, reload: bool) -> CoreResult {
    let screen = kit::top(state);
    if reload || !state["tasks"].is_array() {
        match pending(payload).await {
            Ok(tasks) => state["tasks"] = Value::Array(tasks),
            // A task can be added without the list of projects.
            Err(fault) if screen["screen"] == "form" && screen["uuid"] == "" && !fault.key => state["tasks"] = json!([]),
            Err(fault) => {
                state["tasks"] = Value::Null;
                return Ok(failed_view(state, &fault));
            }
        }
    }
    let tasks = kit::list(&state["tasks"]).to_vec();
    let uuid = ui::text(&screen, "uuid");
    let task = tasks.iter().find(|task| task["uuid"] == uuid);
    match ui::text(&screen, "screen") {
        "details" => Ok(details_view(state, task.ok_or("This task is no longer pending")?)),
        "form" if uuid.is_empty() => Ok(form_view(state, &tasks, None)),
        "form" => Ok(form_view(state, &tasks, Some(task.ok_or("This task is no longer pending")?))),
        _ => {
            let project = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            Ok(list_view(state, &tasks, ui::text(&project, "project")))
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "addTaskSimple" {
        return if op == "extension:run-command" { add_line(payload).await } else { Ok(sdk::unchanged()) };
    }
    let listing = json!({"screen": "list", "q": ""});
    let root = if command == "addTaskAdvanced" { json!({"screen": "form", "uuid": ""}) } else { listing.clone() };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, payload, state, false).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let uuid = data.as_str().unwrap_or_default().to_owned();
    let task = kit::list(&state["tasks"]).iter().find(|task| !uuid.is_empty() && task["uuid"] == uuid.as_str()).cloned();
    if !uuid.is_empty() && task.is_none() {
        return Err("This task is no longer pending".into());
    }
    let done = match (verb.as_str(), &task) {
        ("project", _) => {
            let project = kit::chosen(payload).unwrap_or_default();
            let remember = move |saved: &mut Value| {
                *saved = json!({"project": project});
                Ok(())
            };
            sdk::update_store(ctx, STORE, remember).await.map_err(|_| "Could not save the choice on this computer")?;
            return show(ctx, payload, state, false).await;
        }
        ("save", task) => {
            let given = arguments(&entered(payload), task.as_ref())?;
            let start = if task.is_some() { vec![uuid, "modify".into()] } else { words(&["add"]) };
            change(payload, [start, given].concat()).await?;
            if task.is_some() { "Task changed" } else { "Task added" }
        }
        ("done", Some(_)) => {
            change(payload, vec![uuid, "done".into()]).await?;
            "Task marked as done"
        }
        ("toggle", Some(task)) if !started(task) => {
            change(payload, vec![uuid, "modify".into(), "+next".into()]).await?;
            "Task started"
        }
        ("toggle", Some(task)) => {
            if is_next(task) {
                change(payload, vec![uuid.clone(), "modify".into(), "-next".into()]).await?;
            }
            if task["start"].is_string() {
                change(payload, vec![uuid, "stop".into()]).await?;
            }
            "Task stopped"
        }
        ("delete", Some(task)) => {
            if !kit::confirm(ctx, "Delete this task?", &kit::line(ui::text(task, "description")), "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(payload, vec![uuid, "delete".into()]).await?;
            "Task deleted"
        }
        _ => return show(ctx, payload, state, true).await,
    };
    kit::restart(state, listing);
    Ok(kit::say(show(ctx, payload, state, true).await?, done))
}

async fn change(payload: &Value, args: Vec<String>) -> Result<(), String> {
    call(payload, &args).await.map(|_| ()).map_err(|fault| fault.text)
}

/// Adds a task from one line, like `task add` in a terminal.
async fn add_line(payload: &Value) -> CoreResult {
    let typed = split(&ui::bounded(ui::text(&payload["argumentValues"], "taskInput"), 20_000));
    if typed.is_empty() {
        return Err("Enter a description for the task".into());
    }
    let said = call(payload, &[words(&["add"]), typed].concat()).await.map_err(|fault| fault.text)?;
    let created = said.lines().map(str::trim).find(|line| line.starts_with("Created task")).map(kit::line);
    Ok(ui::hud(&created.unwrap_or_else(|| "Task added".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_split_like_in_a_terminal() {
        assert_eq!(split("Buy milk project:Home +shop"), ["Buy", "milk", "project:Home", "+shop"]);
        assert_eq!(split("  \"Купить молоко 🥛\"  project:'Дом и сад' "), ["Купить молоко 🥛", "project:Дом и сад"]);
        assert_eq!(split("don't $(rm) `x` ; it's"), ["don't", "$(rm)", "`x`", ";", "it's"]);
        assert_eq!(split("say \"unfinished"), ["say", "\"unfinished"]);
        assert_eq!((split(" "), split("''")), (vec![], vec![String::new()]));
    }

    #[test]
    fn only_changes_are_sent() {
        let old = json!({"description": "Old", "project": "Home", "priority": "H", "tags": ["a"]});
        let form = |change: Value| {
            let mut form = json!({"description": "Old", "project": "Home", "priority": "H", "tags": "", "due": ""});
            form.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            arguments(&form, Some(&old))
        };
        assert!(form(json!({})).unwrap_err().contains("Nothing"));
        assert_eq!(form(json!({"project": "", "priority": ""})).unwrap(), ["project:", "priority:"]);
        assert_eq!(form(json!({"description": "due:x", "tags": "+b, -a"})).unwrap(), ["+b", "-a", "--", "due:x"]);
        assert!(form(json!({"tags": "+a,-b"})).unwrap_err().contains("Nothing"));
        assert!(form(json!({"description": ""})).is_err());
        for bad in ["home", "+a b", "+", "-rc.x:1"] {
            assert!(form(json!({"tags": bad})).is_err(), "{bad}");
        }
        let new = json!({"description": "Новая", "project": "", "priority": "L", "tags": "+тег", "due": "tomorrow"});
        assert_eq!(arguments(&new, None).unwrap(), ["due:tomorrow", "priority:L", "+тег", "--", "Новая"]);
    }

    #[test]
    fn tasks_are_read_from_the_export() {
        let id = "0a1b2c3d-0000-1111-2222-333344445555";
        let output = format!("Configuration override rc.json.array:on\n[\n{{\"uuid\":\"{id}\"}},\n{{\"uuid\":\"rc.x\"}}\n]\n");
        assert_eq!(read_tasks(&output).unwrap().len(), 1);
        assert_eq!(read_tasks("[]").unwrap().len(), 0);
        assert!(read_tasks("no list").is_err() && read_tasks("[{").is_err());
        assert_eq!(projects(&[json!({"project": "b"}), json!({"project": "a"}), json!({}), json!({"project": "b"})]), ["a", "b"]);
    }

    #[test]
    fn dates_are_local_and_bad_ones_are_empty() {
        let task = json!({"due": "20260304T050607Z", "entry": "2026"});
        assert_eq!((shown_date(&task, "due").len(), typed_date(&task).len()), (16, 19));
        assert_eq!((shown_date(&task, "entry"), typed_date(&json!({"due": 5}))), (String::new(), String::new()));
        assert_eq!((span(59), span(60), span(7200), span(864_000)), ("59 seconds".into(), "1 minute".into(), "2 hours".into(), "10 days".into()));
    }
}
