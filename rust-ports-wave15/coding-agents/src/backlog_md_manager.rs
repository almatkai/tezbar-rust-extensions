//! Backlog.md Manager: lists, creates, searches and edits tasks through the `backlog` program.
mod cli;

use crate::{
    kit::{self, Panel, Place},
    stream,
};
use cli::Found;
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MAX_ROWS: usize = 300;
const STATUSES: &[(&str, &str)] = &[("to do", "To Do"), ("in progress", "In Progress"), ("done", "Done"), ("blocked", "Blocked")];
const PRIORITIES: &[(&str, &str)] = &[("high", "High"), ("medium", "Medium"), ("low", "Low")];
/// Fields of the create form that can be repeated: id, option, title, hint, how many at first.
const REPEATED: [(&str, &str, &str, &str, u64); 4] = [
    ("ac", "--ac", "Acceptance Criterion", "What must be true", 1),
    ("dod", "--dod", "Definition of Done Item", "What must be finished", 0),
    ("ref", "--ref", "Reference", "Address or file", 1),
    ("doc", "--doc", "Documentation Link", "Address or file", 1),
];

struct Project {
    name: String,
    path: String,
}

fn expand(text: &str) -> PathBuf {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            kit::home().unwrap_or_default().join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(text),
    }
}

fn projects(payload: &Value) -> Vec<Project> {
    let text = kit::preference(payload, "projectDirectories");
    let mut found: Vec<Project> = vec![];
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let path = expand(part);
        let name = path.file_name().map_or_else(|| part.to_owned(), |n| n.to_string_lossy().into_owned());
        let path = path.to_string_lossy().into_owned();
        if !found.iter().any(|p| p.path == path) {
            found.push(Project { name, path });
        }
    }
    found.truncate(100);
    found
}

/// The project chosen last, or the first one.
async fn active(ctx: &ExtensionContext, projects: &[Project]) -> String {
    let saved = sdk::read_store(ctx, "project").await.unwrap_or_default();
    let saved = ui::text(&saved, "path");
    projects.iter().find(|p| p.path == saved).or(projects.first()).map(|p| p.path.clone()).unwrap_or_default()
}

async fn activate(ctx: &ExtensionContext, path: String) {
    let _ = sdk::update_store(ctx, "project", move |store| {
        *store = json!({"path": path});
        Ok(())
    })
    .await;
}

async fn run(payload: &Value, project: &str, arguments: &[&str]) -> Result<String, String> {
    cli::run(&kit::preference(payload, "backlogPath"), project, arguments).await
}

/// Puts free text at the end, behind `--`, when it could be taken for an option.
fn with_text<'a>(verbs: &[&'a str], text: &'a str, options: &[&'a str]) -> Vec<&'a str> {
    let mut all = verbs.to_vec();
    if text.starts_with('-') {
        all.extend(options);
        all.extend(["--", text]);
    } else {
        all.push(text);
        all.extend(options);
    }
    all
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => start(ctx, command, payload, state).await,
        "extension:search-text-changed" if command == "search-tasks" && state["screen"] == "home" => {
            state["query"] = json!(kit::clip(ui::text(payload, "searchText").trim(), 500));
            // A newer text cancels this one, so a pause in typing starts one search.
            tokio::time::sleep(Duration::from_millis(250)).await;
            home(ctx, command, payload, state).await
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match kit::common(ctx, &verb, &data).await {
                Some(done) => done,
                None => act(ctx, command, (&verb, &data), payload, state).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

async fn start(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let projects = projects(payload);
    if projects.is_empty() {
        return Ok(kit::setup(state, "Choose your projects", "Open the settings and enter the folders of your Backlog.md projects, separated by commas."));
    }
    if cli::find(&kit::preference(payload, "backlogPath")).is_none() {
        let body = "Install it with: npm install -g backlog.md\n\nIf it is installed, enter the path of the backlog program in the settings.";
        return Ok(kit::setup(state, "The backlog program was not found", body));
    }
    state["project"] = json!(active(ctx, &projects).await);
    match command {
        "create-task" => Ok(create_form(state, payload, "")),
        "search-tasks" => {
            state["query"] = json!(kit::clip(ui::text(payload, "searchText").trim(), 500));
            home(ctx, command, payload, state).await
        }
        _ => home(ctx, command, payload, state).await,
    }
}

async fn act(ctx: &ExtensionContext, command: &str, (verb, data): (&str, &Value), payload: &Value, state: &mut Value) -> CoreResult {
    let project = ui::text(state, "project").to_owned();
    let id = data.as_str().unwrap_or_default();
    match verb {
        "project" => {
            let wanted = kit::field(payload, "value").to_owned();
            if projects(payload).iter().any(|p| p.path == wanted) {
                activate(ctx, wanted.clone()).await;
                state["project"] = json!(wanted);
                state["status"] = Value::Null;
                state["priority"] = Value::Null;
            }
            home(ctx, command, payload, state).await
        }
        "filter" => {
            for key in ["status", "priority"] {
                if let Some(value) = data.get(key) {
                    state[key] = value.clone();
                }
            }
            home(ctx, command, payload, state).await
        }
        "show" => show(payload, state, id).await,
        "status" => {
            let (task, wanted) = (ui::text(data, "id").to_owned(), ui::text(data, "to").to_owned());
            if !cli::is_id(&task) {
                return Err("This task cannot be changed".into());
            }
            run(payload, &project, &["task", "edit", &task, "--status", &wanted, "--plain"]).await?;
            let view = match state["screen"] == "task" {
                true => show(payload, state, &task).await?,
                false => home(ctx, command, payload, state).await?,
            };
            Ok(kit::with_notice(view, &format!("{task} is now {}", title_of(STATUSES, &wanted)), true))
        }
        "edit" => Ok(edit_form(state, "")),
        "save" => save(payload, state).await,
        "file" => {
            let file = PathBuf::from(ui::text(&state["task"], "file"));
            let own = file.starts_with(&project) && file.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"));
            if !own || !tokio::fs::try_exists(&file).await.unwrap_or(false) {
                return Err("The file of this task was not found".into());
            }
            let reply = ctx.host("host.shell.open", json!({"target": file.to_string_lossy()})).await?;
            ui::checked(reply, "Tezbar could not open the file")?;
            Ok(sdk::unchanged())
        }
        "field" => {
            let (name, more) = (ui::text(data, "name"), data["more"] == true);
            let now = state["counts"][name].as_u64().unwrap_or(0);
            state["counts"][name] = json!(if more { (now + 1).min(30) } else { now.saturating_sub(1) });
            Ok(create_form(state, payload, ""))
        }
        "create" => create(ctx, payload, state).await,
        "again" => Ok(create_form(state, payload, "")),
        "back" if state["screen"] == "edit" => Ok(task_view(state)),
        "back" if command == "create-task" => Ok(create_form(state, payload, "")),
        "refresh" if state["screen"] == "task" => {
            let id = ui::text(&state["task"], "id").to_owned();
            show(payload, state, &id).await
        }
        "refresh" if command == "create-task" || project.is_empty() => start(ctx, command, payload, state).await,
        _ => home(ctx, command, payload, state).await,
    }
}

fn title_of(options: &[(&'static str, &'static str)], value: &str) -> String {
    options.iter().find(|(v, _)| v.eq_ignore_ascii_case(value)).map_or_else(|| value.to_owned(), |(_, title)| (*title).to_owned())
}

fn icon(status: &str) -> Value {
    let (source, tint) = match status.to_lowercase().as_str() {
        "in progress" => ("CircleProgress50", "blue"),
        "done" => ("CheckCircle", "green"),
        "blocked" => ("XMarkCircle", "red"),
        _ => ("Circle", "secondaryText"),
    };
    json!({"source": source, "tintColor": tint})
}

fn tint(priority: &str) -> &'static str {
    match priority.to_lowercase().as_str() {
        "high" => "red",
        "medium" => "orange",
        _ => "secondaryText",
    }
}

fn status_actions(view: &mut View, id: &str, now: &str) -> Vec<String> {
    let mut actions = vec![];
    for (value, title) in STATUSES.iter().filter(|(value, _)| !value.eq_ignore_ascii_case(now)) {
        actions.push(view.act(&format!("Set to {title}"), "status", json!({"id": id, "to": value})));
    }
    actions
}

/// The task list, or the results of a search.
async fn home(_ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    state["screen"] = json!("home");
    let searching = command == "search-tasks";
    let project = ui::text(state, "project").to_owned();
    let (status, priority) = (ui::text(state, "status").to_owned(), ui::text(state, "priority").to_owned());
    let query = ui::text(state, "query").to_owned();
    let output = if searching {
        match query.is_empty() {
            true => Ok(String::new()),
            false => run(payload, &project, &with_text(&["search"], &query, &["--type", "task", "--plain"])).await,
        }
    } else {
        let mut arguments = vec!["task", "list", "--plain"];
        for (option, value) in [("--status", &status), ("--priority", &priority)] {
            if !value.is_empty() {
                arguments.extend([option, value]);
            }
        }
        run(payload, &project, &arguments).await
    };

    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let mut shared = vec![refresh.clone()];
    if !searching {
        for (key, now, word, options) in [("status", &status, "Status", STATUSES), ("priority", &priority, "Priority", PRIORITIES)] {
            if !now.is_empty() {
                shared.push(view.act(&format!("Show Every {word}"), "filter", json!({key: ""})));
            }
            for (value, title) in options.iter().filter(|(value, _)| value != now) {
                shared.push(view.act(&format!("Show Only {word} {title}"), "filter", json!({key: value})));
            }
        }
    }
    shared.push(settings.clone());

    let mut rows = vec![];
    match output {
        Err(reason) => rows.push(ui::empty("List.EmptyView", "Backlog.md reported a problem", &reason, &[refresh, settings])),
        Ok(output) => {
            let found = if searching { cli::search_results(&output) } else { cli::task_list(&output) };
            let total = found.len();
            let mut groups: Vec<(String, Vec<Value>)> = vec![];
            for task in found.into_iter().take(MAX_ROWS) {
                let row = task_row(&mut view, &task, searching, &shared);
                let group = if searching { "Results" } else { task.status.as_str() };
                match groups.iter_mut().find(|(name, _)| name == group) {
                    Some((_, rows)) => rows.push(row),
                    None => groups.push((group.to_owned(), vec![row])),
                }
            }
            for (name, group) in groups {
                let title = format!("{name} · {}", group.len());
                rows.push(ui::section(&title, group));
            }
            if total > MAX_ROWS {
                rows.push(ui::section(&format!("{} more tasks are not shown. Use a filter to find them.", total - MAX_ROWS), vec![]));
            }
            if total == 0 {
                let (title, body) = match (searching, query.is_empty(), status.is_empty() && priority.is_empty()) {
                    (true, true, _) => ("Search the tasks of this project", "Type a word from a title or description."),
                    (true, false, _) => ("Nothing was found", "Try another word."),
                    (_, _, false) => ("No task matches the filter", "Choose Show Every Status or Show Every Priority."),
                    _ => ("This project has no tasks", "Use Create Task to add the first one."),
                };
                rows.push(ui::empty("List.EmptyView", title, body, &shared));
            }
        }
    }
    let projects = projects(payload);
    let mut props = json!({"searchBarPlaceholder": if searching { "Search tasks" } else { "Filter tasks" }});
    if searching {
        props["__hasServerSearch"] = json!(true);
        props["filtering"] = json!(false);
    }
    if projects.len() > 1 {
        let options: Vec<_> = projects.into_iter().map(|p| (p.path, p.name)).collect();
        props["searchBarAccessory"] = kit::dropdown(&mut view, "Project", &project, "project", &options);
    }
    Ok(view.finish(state, "Backlog.md", ui::node("List", props, rows)))
}

fn task_row(view: &mut View, task: &Found, searching: bool, shared: &[String]) -> Value {
    let mut actions = vec![view.act("Show Task", "show", task.id.as_str())];
    actions.extend(status_actions(view, &task.id, &task.status));
    actions.push(view.act("Copy Task ID", "copy", task.id.as_str()));
    actions.extend(shared.iter().cloned());
    let mut row = ui::list_item(&task.id, &task.title, &task.id, None, actions);
    row["props"]["icon"] = icon(&task.status);
    row["props"]["keywords"] = json!([task.id, task.priority, task.status]);
    let mut accessories = vec![];
    if searching && !task.status.is_empty() {
        accessories.push(json!({"text": task.status}));
    }
    if !task.priority.is_empty() {
        accessories.push(json!({"tag": {"value": task.priority, "color": tint(&task.priority)}}));
    }
    row["props"]["accessories"] = json!(accessories);
    row
}

async fn show(payload: &Value, state: &mut Value, id: &str) -> CoreResult {
    if !cli::is_id(id) {
        return Err("This task cannot be opened".into());
    }
    let project = ui::text(state, "project").to_owned();
    let output = run(payload, &project, &["task", "view", id, "--plain"]).await?;
    let task = cli::task(&output).ok_or_else(|| format!("The backlog program did not describe {id}"))?;
    state["task"] = task;
    Ok(task_view(state))
}

fn task_view(state: &mut Value) -> Value {
    state["screen"] = json!("task");
    let task = state["task"].clone();
    let of = |key: &str| ui::text(&task, key);
    let (id, status, priority) = (of("id"), of("status"), of("priority"));
    let mut view = View::default();
    let mut actions = vec![view.act("Edit Task", "edit", Value::Null)];
    actions.extend(status_actions(&mut view, id, status));
    actions.push(view.act("Copy Task ID", "copy", id));
    if !of("file").is_empty() {
        actions.push(view.act("Open Task File", "file", Value::Null));
        actions.push(view.act("Copy File Path", "copy", of("file")));
    }
    actions.push(view.act("Refresh", "refresh", Value::Null));
    let mut markdown = format!("# {}", ui::escape_markdown(of("title")));
    for (key, title) in cli::SECTIONS {
        let text = of(key).trim();
        if !text.is_empty() {
            markdown.push_str(&format!("\n\n## {title}\n\n{}", stream::answer_markdown(&kit::clip(text, 50_000))));
        }
    }
    let place = Place::Detail;
    let mut lines = vec![place.label("ID", id)];
    let color = icon(status)["tintColor"].as_str().map(str::to_owned).unwrap_or_default();
    lines.push(place.tags("Status", &[(if status.is_empty() { "None".into() } else { status.into() }, color.as_str())]));
    if !priority.is_empty() {
        lines.push(place.tags("Priority", &[(title_of(PRIORITIES, priority), tint(priority))]));
    }
    if !of("labels").is_empty() {
        let tags: Vec<(String, &str)> = of("labels").split(',').map(|l| (l.trim().to_owned(), "blue")).collect();
        lines.push(place.tags("Labels", &tags));
    }
    for (title, key) in [("Assignee", "assignee"), ("Milestone", "milestone"), ("Created", "created"), ("Depends On", "dependencies")] {
        if !of(key).is_empty() {
            lines.push(place.label(title, of(key)));
        }
    }
    let props = json!({"markdown": markdown, "actionIds": actions, "backActionId": view.hook("back", Value::Null)});
    let mut root = ui::node("Detail", props, vec![]);
    root["metadata"] = place.metadata(lines);
    view.finish(state, id, root)
}

fn edit_form(state: &mut Value, error: &str) -> Value {
    state["screen"] = json!("edit");
    let task = state["task"].clone();
    let of = |key: &str| ui::text(&task, key);
    // The app keeps typed text by field id, so every new form gets new ones.
    let number = kit::new_id();
    state["form"] = json!(number);
    let id = |name: &str| format!("{name}-{number}");
    let text = |kind: &str, name: &str, title: &str, value: &str| {
        ui::node(kind, json!({"id": id(name), "title": title, "defaultValue": value}), vec![])
    };
    let mut statuses = kit::pairs(STATUSES);
    let status = of("status").to_lowercase();
    if !statuses.iter().any(|(value, _)| *value == status) {
        statuses.insert(0, (status.clone(), if status.is_empty() { "None".into() } else { of("status").into() }));
    }
    let mut priorities = vec![(String::new(), "None".to_owned())];
    priorities.extend(kit::pairs(PRIORITIES));
    let mut title = text("Form.TextField", "title", "Title", of("title"));
    if !error.is_empty() {
        title["props"]["error"] = json!(error);
    }
    let fields = vec![
        title,
        text("Form.TextArea", "description", "Description", of("description")),
        kit::choice(&id("status"), "Status", &status, &statuses),
        kit::choice(&id("priority"), "Priority", &of("priority").to_lowercase(), &priorities),
        text("Form.TextField", "labels", "Labels", of("labels")),
        text("Form.TextField", "assignee", "Assignee", of("assignee")),
        text("Form.TextArea", "notes", "Notes", of("notes")),
    ];
    let mut view = View::default();
    let save = view.send("Save Changes", "save", Value::Null);
    let title = format!("Edit {}", of("id"));
    let props = json!({"navigationTitle": title, "actionIds": [save], "backActionId": view.hook("back", Value::Null)});
    view.finish(state, &title, ui::node("Form", props, fields))
}

fn labels(text: &str) -> String {
    text.split(',').map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(",")
}

/// The options for what was changed, and what the program cannot change.
fn differences(task: &Value, typed: impl Fn(&str) -> String) -> (Vec<String>, Vec<&'static str>) {
    let old = |key: &str| ui::text(task, key).trim().to_owned();
    let (mut options, mut impossible) = (vec![], vec![]);
    let mut set = |option: &str, value: String| options.extend([option.to_owned(), value]);
    if typed("title") != old("title") {
        set("--title", typed("title"));
    }
    if !typed("status").eq_ignore_ascii_case(&old("status")) {
        set("--status", typed("status"));
    }
    for (option, key, name) in [("--priority", "priority", "priority"), ("--assignee", "assignee", "assignee"), ("--notes", "notes", "notes")] {
        let new = typed(key);
        if new.eq_ignore_ascii_case(&old(key)) && (key == "priority" || new == old(key)) {
            continue;
        }
        if new.is_empty() {
            impossible.push(name);
        } else {
            set(option, new);
        }
    }
    let (before, after) = (labels(&old("labels")), labels(&typed("labels")));
    if before != after {
        if after.is_empty() {
            for label in before.split(',') {
                set("--remove-label", label.to_owned());
            }
        } else {
            set("--label", after);
        }
    }
    if typed("description") != old("description") {
        set("--description", typed("description"));
    }
    (options, impossible)
}

async fn save(payload: &Value, state: &mut Value) -> CoreResult {
    let number = ui::text(state, "form").to_owned();
    let typed = |name: &str| kit::field(payload, &format!("{name}-{number}")).trim().to_owned();
    if typed("title").is_empty() {
        return Ok(edit_form(state, "A task needs a title"));
    }
    let id = ui::text(&state["task"], "id").to_owned();
    let (options, impossible) = differences(&state["task"], typed);
    let kept = format!("The backlog program cannot remove the {}. Edit the task file for that.", impossible.join(" and "));
    if options.is_empty() {
        return Err(if impossible.is_empty() { "Nothing was changed".into() } else { kept });
    }
    let mut arguments = vec!["task", "edit", id.as_str()];
    arguments.extend(options.iter().map(String::as_str));
    arguments.push("--plain");
    let project = ui::text(state, "project").to_owned();
    run(payload, &project, &arguments).await?;
    let view = show(payload, state, &id).await?;
    Ok(match impossible.is_empty() {
        true => kit::with_notice(view, &format!("{id} saved"), true),
        false => kit::with_notice(view, &format!("{id} saved, but: {kept}"), false),
    })
}

fn create_form(state: &mut Value, payload: &Value, error: &str) -> Value {
    state["screen"] = json!("create");
    if !state["form"].is_string() {
        state["form"] = json!(kit::new_id());
    }
    if !state["counts"].is_object() {
        state["counts"] = REPEATED.iter().map(|(name, .., first)| ((*name).to_owned(), json!(first))).collect::<serde_json::Map<_, _>>().into();
    }
    let number = ui::text(state, "form").to_owned();
    let id = |name: &str| format!("{name}-{number}");
    let field = |kind: &str, name: &str, title: &str, hint: &str| ui::node(kind, json!({"id": id(name), "title": title, "placeholder": hint}), vec![]);
    let check = |name: &str, label: &str| ui::node("Form.Checkbox", json!({"id": id(name), "label": label, "defaultValue": false}), vec![]);
    let mut view = View::default();
    let mut actions = vec![view.send("Create Task", "create", Value::Null)];
    let mut fields = vec![];
    let projects = projects(payload);
    if projects.len() > 1 {
        let options: Vec<_> = projects.into_iter().map(|p| (p.path, p.name)).collect();
        fields.push(kit::choice(&id("project"), "Project", ui::text(state, "project"), &options));
    }
    let mut title = field("Form.TextField", "title", "Title", "What is to be done");
    if !error.is_empty() {
        title["props"]["error"] = json!(error);
    }
    let mut priorities = vec![(String::new(), "None".to_owned())];
    priorities.extend(kit::pairs(PRIORITIES));
    fields.extend([
        title,
        field("Form.TextArea", "description", "Description", "Why, and what it involves"),
        kit::choice(&id("priority"), "Priority", "", &priorities),
        field("Form.TextField", "labels", "Labels", "bug, frontend"),
        field("Form.TextField", "assignee", "Assignee", "@name"),
        check("isDraft", "Create as a draft"),
        field("Form.TextField", "parent", "Parent Task", "task-42"),
        field("Form.TextField", "dependsOn", "Depends On", "task-1, task-2"),
        ui::node("Form.Separator", json!({}), vec![]),
    ]);
    for (name, _, title, hint, _) in REPEATED {
        let count = state["counts"][name].as_u64().unwrap_or(0);
        for n in 0..count {
            let shown = if count > 1 { format!("{title} {}", n + 1) } else { title.to_owned() };
            fields.push(field("Form.TextField", &format!("{name}{n}"), &shown, hint));
        }
        if name == "dod" {
            fields.push(check("noDodDefaults", "Leave out the project's default Definition of Done"));
        }
        actions.push(view.act(&format!("Add {title}"), "field", json!({"name": name, "more": true})));
        if count > 0 {
            actions.push(view.act(&format!("Remove Last {title}"), "field", json!({"name": name, "more": false})));
        }
    }
    fields.push(field("Form.TextArea", "notes", "Notes", "Notes for the implementation"));
    let info = "Added to the task as references to these files";
    fields.push(ui::node("Form.FilePicker", json!({"id": id("attachments"), "title": "Files", "info": info, "allowMultipleSelection": true}), vec![]));
    actions.push(view.act("Open Settings", "settings", Value::Null));
    view.finish(state, "Create Task", ui::node("Form", json!({"navigationTitle": "Create Task", "actionIds": actions}), fields))
}

async fn create(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let number = ui::text(state, "form").to_owned();
    let raw = |name: &str| &payload["formValues"][format!("{name}-{number}").as_str()];
    let typed = |name: &str| raw(name).as_str().unwrap_or_default().trim().to_owned();
    let title = ui::clean_line(&typed("title"), 1000);
    if title.is_empty() {
        return Ok(create_form(state, payload, "A task needs a title"));
    }
    let chosen = typed("project");
    if projects(payload).iter().any(|p| p.path == chosen) {
        activate(ctx, chosen.clone()).await;
        state["project"] = json!(chosen);
    }
    let mut options: Vec<String> = vec![];
    let mut set = |option: &str, value: String| {
        if !value.is_empty() {
            options.extend([option.to_owned(), value]);
        }
    };
    set("--description", typed("description"));
    set("--priority", typed("priority"));
    set("--labels", labels(&typed("labels")));
    set("--assignee", typed("assignee"));
    set("--parent", typed("parent"));
    set("--depends-on", labels(&typed("dependsOn")));
    set("--notes", typed("notes"));
    for (name, option, ..) in REPEATED {
        for n in 0..state["counts"][name].as_u64().unwrap_or(0) {
            set(option, typed(&format!("{name}{n}")));
        }
    }
    for file in kit::list(raw("attachments")).iter().filter_map(Value::as_str) {
        if tokio::fs::try_exists(file).await.unwrap_or(false) {
            set("--ref", file.to_owned());
        }
    }
    for (name, option) in [("isDraft", "--draft"), ("noDodDefaults", "--no-dod-defaults")] {
        if *raw(name) == true {
            options.push(option.into());
        }
    }
    options.push("--plain".into());
    let options: Vec<&str> = options.iter().map(String::as_str).collect();
    let project = ui::text(state, "project").to_owned();
    let output = run(payload, &project, &with_text(&["task", "create"], &title, &options)).await?;

    // The task exists now, so nothing below may look like a failure to create it.
    state["screen"] = json!("created");
    state["counts"] = Value::Null;
    state["form"] = Value::Null;
    let id = cli::created(&output);
    let mut view = View::default();
    let mut actions = vec![];
    if let Some(id) = &id {
        actions.push(view.act("Show Task", "show", id.as_str()));
        actions.push(view.act("Copy Task ID", "copy", id.as_str()));
    }
    actions.push(view.act("Create Another", "again", Value::Null));
    let markdown = format!("# {} was created\n\n{}", ui::escape_markdown(id.as_deref().unwrap_or("The task")), ui::escape_markdown(&title));
    let props = json!({"markdown": markdown, "actionIds": actions, "backActionId": view.hook("again", Value::Null)});
    Ok(view.finish(state, "Task Created", ui::node("Detail", props, vec![])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_that_looks_like_an_option_goes_last() {
        assert_eq!(with_text(&["search"], "fix", &["--plain"]), ["search", "fix", "--plain"]);
        assert_eq!(with_text(&["task", "create"], "--draft", &["--plain"]), ["task", "create", "--plain", "--", "--draft"]);
    }

    #[test]
    fn project_folders_are_split_and_deduplicated() {
        let payload = json!({"preferences": {"projectDirectories": " /a/Проект , ,/b/two,/a/Проект"}});
        let names: Vec<String> = projects(&payload).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Проект", "two"]);
        assert!(projects(&json!({})).is_empty());
        assert!(expand("~/x").ends_with("x") && expand("~x").to_str() == Some("~x"));
    }

    #[test]
    fn only_changes_are_sent() {
        let task = json!({"title": "T", "status": "To Do", "priority": "high", "labels": "a, b", "assignee": "@me", "description": "d", "notes": "n"});
        let edit = |changes: Value| {
            let typed = move |key: &str| match key {
                "status" => changes[key].as_str().unwrap_or("to do").to_owned(),
                key => changes[key].as_str().unwrap_or(ui::text(&json!({"title": "T", "priority": "high", "labels": "a,b", "assignee": "@me", "description": "d", "notes": "n"}), key)).to_owned(),
            };
            differences(&task, typed)
        };
        assert_eq!(edit(json!({})), (vec![], vec![]));
        assert_eq!(edit(json!({"title": "Новый", "status": "done"})).0, ["--title", "Новый", "--status", "done"]);
        assert_eq!(edit(json!({"labels": ""})).0, ["--remove-label", "a", "--remove-label", "b"]);
        assert_eq!(edit(json!({"labels": "a, c", "description": ""})).0, ["--label", "a,c", "--description", ""]);
        assert_eq!(edit(json!({"priority": "", "assignee": ""})), (vec![], vec!["priority", "assignee"]));
        assert_eq!(edit(json!({"assignee": "@ME"})).0, ["--assignee", "@ME"]);
    }
}
