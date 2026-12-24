//! SingularityApp: tasks by view and project, a form for new ones and a one-at-a-time mode.
use crate::{
    kit::{self, array, field, id, refresh, text, After, App, Fault, Page, Row, View},
    time::{self, Zone},
};
use chrono::{NaiveDate, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.singularity-app.com/v2";
const PAGE: usize = 1000;
const MOST_PAGES: usize = 10;
const KEPT: [&str; 15] = [
    "id", "title", "note", "priority", "journalDate", "completeLast", "complete", "checked", "start", "deadline", "projectId", "useTime",
    "tags", "removed", "repeats",
];
/// Any of these set on a task means that it repeats.
const REPEATS: [&str; 11] = [
    "recurrence", "recurrenceRule", "recurrenceId", "recurring", "regular", "regularId", "regularTaskId", "repeat", "repeatRule", "repeatType", "rrule",
];
const PRIORITIES: [(i64, &str, &str); 3] = [(0, "High", "red"), (1, "Normal", "yellow"), (2, "Low", "blue")];

struct Singularity {
    token: String,
    first: String,
    command: String,
}

fn completed(task: &Value) -> bool {
    task["checked"].as_i64() == Some(1) || task["complete"].as_i64() == Some(1)
}

fn set(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Bool(true) => true,
    }
}

/// Only what the screens need, so thousands of tasks stay small.
fn slim(task: &Value) -> Value {
    let mut small: serde_json::Map<String, Value> = KEPT.iter().filter(|k| !task[**k].is_null()).map(|k| ((*k).to_owned(), task[*k].clone())).collect();
    small.insert("repeats".into(), json!(task["repeats"] == true || REPEATS.iter().any(|key| set(&task[*key]))));
    Value::Object(small)
}

fn title(task: &Value) -> String {
    let title = kit::short(text(task, "title"));
    if title.is_empty() { "Untitled task".into() } else { title }
}

fn priority(task: &Value) -> (i64, &'static str, &'static str) {
    let value = task["priority"].as_i64().unwrap_or(1);
    PRIORITIES.into_iter().find(|(v, ..)| *v == value).unwrap_or(PRIORITIES[1])
}

/// Parents before their children, with `depth`. Projects in a circle are put at the end.
fn tree(projects: &[Value]) -> Vec<Value> {
    let known: HashSet<String> = projects.iter().map(|p| id(&p["id"])).collect();
    let mut children: HashMap<String, Vec<&Value>> = HashMap::new();
    for project in projects {
        let parent = id(&project["parent"]);
        children.entry(if known.contains(&parent) { parent } else { String::new() }).or_default().push(project);
    }
    for rows in children.values_mut() {
        rows.sort_by_key(|p| p["parentOrder"].as_i64().unwrap_or(i64::MAX));
    }
    let mut out = vec![];
    let mut seen = HashSet::new();
    let mut waiting: Vec<(&Value, usize)> = children.get("").into_iter().flatten().rev().map(|p| (*p, 0)).collect();
    let mut add = |project: &Value, depth: usize| {
        let key = id(&project["id"]);
        let new = !key.is_empty() && seen.insert(key.clone());
        if new {
            let sign = u32::from_str_radix(text(project, "emoji"), 16).ok().and_then(char::from_u32).filter(|c| !c.is_control());
            out.push(json!({"id": key, "title": kit::short(text(project, "title")), "sign": sign.map_or("\u{25CB}".to_owned(), String::from), "depth": depth}));
        }
        new
    };
    while let Some((project, depth)) = waiting.pop() {
        if add(project, depth) {
            let below = children.get(&id(&project["id"]));
            waiting.extend(below.into_iter().flatten().rev().map(|p| (*p, depth + 1)));
        }
    }
    for project in projects {
        add(project, 0);
    }
    out
}

fn project_title(project: &Value) -> String {
    let depth = project["depth"].as_u64().unwrap_or_default().min(8) as usize;
    format!("{}{} {}", "\u{2003}".repeat(depth), text(project, "sign"), text(project, "title"))
}

fn project_of<'a>(screen: &'a Value, task: &Value) -> Option<&'a Value> {
    let key = id(&task["projectId"]);
    array(&screen["projects"]).iter().find(|p| p["id"] == key.as_str())
}

/// A note is plain text, or a Quill document: a list of pieces of text with formats, where the
/// format of a whole line belongs to the line break that ends it.
fn note_text(raw: &str, markdown: bool) -> String {
    let parsed: Value = if raw.trim_start().starts_with(['[', '{']) { serde_json::from_str(raw).unwrap_or_default() } else { Value::Null };
    let Some(pieces) = parsed.as_array().or(parsed["ops"].as_array()) else {
        return if markdown { kit::prose(raw) } else { raw.to_owned() };
    };
    let mut lines: Vec<(String, Value)> = vec![];
    let mut line = String::new();
    for piece in pieces {
        let format = &piece["attributes"];
        let Some(written) = piece["insert"].as_str() else {
            line += &embed(&piece["insert"], markdown);
            continue;
        };
        let mut parts = written.split('\n').peekable();
        while let Some(part) = parts.next() {
            line += &inline(part, format, markdown);
            if parts.peek().is_some() {
                lines.push((std::mem::take(&mut line), format.clone()));
            }
        }
    }
    if !line.is_empty() {
        lines.push((line, Value::Null));
    }
    join_lines(&lines, markdown)
}

fn embed(value: &Value, markdown: bool) -> String {
    let link = ["image", "video"].iter().find_map(|key| value[*key].as_str()).and_then(web::safe_link);
    match link {
        Some(link) if markdown => format!("[Attachment]({})", link.replace('(', "%28").replace(')', "%29")),
        Some(link) => link,
        None => String::new(),
    }
}

fn inline(part: &str, format: &Value, markdown: bool) -> String {
    let inner = part.trim();
    if !markdown || inner.is_empty() {
        return part.to_owned();
    }
    let mut out = ui::escape_markdown(inner);
    for (name, mark) in [("bold", "**"), ("italic", "*"), ("strike", "~~")] {
        if format[name] == true {
            out = format!("{mark}{out}{mark}");
        }
    }
    if let Some(link) = format["link"].as_str().and_then(web::safe_link) {
        out = format!("[{out}]({})", link.replace('(', "%28").replace(')', "%29"));
    }
    // Marks must touch the text, so spaces stay outside.
    let start = &part[..part.len() - part.trim_start().len()];
    let end = &part[part.trim_end().len()..];
    format!("{start}{out}{end}")
}

fn join_lines(lines: &[(String, Value)], markdown: bool) -> String {
    let mut out = String::new();
    let mut numbers: Vec<usize> = vec![];
    let mut listed = false;
    for (line, format) in lines {
        let list = format["list"].as_str();
        if list.is_none() {
            numbers.clear();
            if listed && markdown {
                out.push('\n');
            }
        }
        listed = list.is_some();
        if let Some(kind) = list {
            let depth = format["indent"].as_u64().unwrap_or_default().min(8) as usize;
            numbers.resize(depth + 1, 0);
            let mark = match kind {
                "ordered" => {
                    numbers[depth] += 1;
                    format!("{}.", numbers[depth])
                }
                "checked" => "- \u{2611}".into(),
                "unchecked" => "- \u{2610}".into(),
                _ => "-".into(),
            };
            out += &format!("{}{mark} {line}\n", "   ".repeat(depth));
        } else if !markdown {
            out += &format!("{line}\n");
        } else if let Some(level) = format["header"].as_u64() {
            out += &format!("\n{} {line}\n\n", "#".repeat(level.clamp(1, 6) as usize));
        } else if format["blockquote"] == true {
            out += &format!("> {line}\n");
        } else {
            out += &format!("{line}  \n");
        }
    }
    out.trim_end().to_owned()
}

/// Some tasks carry the id of their note instead of the note.
fn note_id(raw: &str) -> bool {
    let mut parts = raw.splitn(3, '-');
    let letter = |part: Option<&str>| part.is_some_and(|p| p.len() == 1 && p.bytes().all(|b| b.is_ascii_alphabetic()));
    parts.next().is_some_and(|p| p.eq_ignore_ascii_case("n"))
        && letter(parts.next())
        && parts.next().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

fn day_of(task: &Value, key: &str) -> Option<NaiveDate> {
    time::parse_moment(text(task, key)).map(|t| Zone::System.at(t).date())
}

fn moment(raw: &str, missing: &str) -> String {
    time::parse_moment(raw).map_or(missing.to_owned(), |t| Zone::System.at(t).format("%b %-d, %Y %H:%M").to_string())
}

fn eligible(tasks: &[Value]) -> Vec<&Value> {
    tasks.iter().filter(|t| t["removed"] != true && !completed(t) && t["repeats"] != true).collect()
}

fn project_options(screen: &Value) -> Value {
    let mut options = vec![json!(["", "Inbox"])];
    options.extend(array(&screen["projects"]).iter().map(|p| json!([p["id"], project_title(p)])));
    json!(options)
}

impl Singularity {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let url = format!("{API}/{path}");
        let request = || web::Request::new(method.clone(), &url).bearer(&self.token).limit(16 * 1024 * 1024);
        let reply = match body {
            None if method == Method::GET => kit::read(request).await?,
            body => kit::write(request().body(body.map_or(web::Body::Empty, web::Body::Json))).await?,
        };
        kit::answer(reply, &[&self.token])
    }

    /// All pages of a list.
    async fn pages(&self, name: &str, key: &str, query: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
        let mut all = vec![];
        for page in 0..MOST_PAGES {
            let offset = (page * PAGE).to_string();
            let mut query = query.to_vec();
            query.extend([("maxCount", "1000"), ("offset", offset.as_str())]);
            let body = self.call(Method::GET, &format!("{name}?{}", kit::query(&query)), None).await?;
            let rows = kit::listed(&body, &format!("/{key}"))?;
            let full = rows.len() >= PAGE;
            all.extend(rows);
            if !full {
                break;
            }
        }
        Ok(all)
    }

    async fn projects(&self) -> Result<Vec<Value>, Fault> {
        Ok(tree(&self.pages("project", "projects", &[]).await?))
    }

    /// The tasks of a view: `inbox`, `today`, `upcoming`, `completed`, `random` or `project_<id>`.
    async fn tasks(&self, view: &str) -> Result<Vec<Value>, Fault> {
        let today = Zone::System.now().date();
        let tomorrow = Zone::System.moment(time::midnight(time::plus(today, 1)));
        let (from, to) = (time::iso(tomorrow), time::iso(tomorrow - chrono::Duration::milliseconds(1)));
        let mut query = vec![("includeRemoved", "false"), ("includeArchived", if view == "completed" { "true" } else { "false" })];
        match view {
            "today" => query.push(("startDateTo", &to)),
            "upcoming" => query.push(("startDateFrom", &from)),
            "completed" => query.push(("includeAllRecurrenceInstances", "true")),
            _ => query.extend(view.strip_prefix("project_").map(|project| ("projectId", project))),
        }
        let tasks = self.pages("task", "tasks", &query).await?;
        let mut tasks: Vec<Value> = tasks
            .iter()
            .filter(|t| match view {
                "inbox" => id(&t["projectId"]).is_empty() && text(t, "start").is_empty(),
                "completed" => completed(t),
                _ => true,
            })
            .map(slim)
            .collect();
        match view {
            "completed" => tasks.sort_by_cached_key(|t| std::cmp::Reverse(day_of(t, "journalDate"))),
            "upcoming" => tasks.sort_by_cached_key(|t| (day_of(t, "start").is_none(), day_of(t, "start"))),
            _ if view.starts_with("project_") => tasks.sort_by_cached_key(|t| (day_of(t, "start").is_none(), day_of(t, "start"))),
            _ => {}
        }
        tasks.truncate(3000);
        Ok(tasks)
    }

    /// The note as it is saved: text or a Quill document.
    async fn note(&self, task: &Value) -> Result<String, Fault> {
        let raw = text(task, "note");
        if !note_id(raw) {
            return Ok(raw.to_owned());
        }
        let note = match self.call(Method::GET, &format!("note/{}", kit::part(raw)), None).await {
            Err(fault) if fault.status == 404 => return Ok(String::new()),
            note => note?,
        };
        let content = [&note["text"], &note["content"], &note["delta"]].into_iter().find(|v| set(v));
        Ok(content.map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).unwrap_or_default())
    }

    async fn update(&self, task: &Value, changes: Value) -> Result<Value, Fault> {
        let answer = self.call(Method::PATCH, &format!("task/{}", kit::part(&id(&task["id"]))), Some(changes.clone())).await?;
        let mut new = task.clone();
        for source in [&changes, &answer] {
            for (key, value) in source.as_object().into_iter().flatten().filter(|(key, _)| KEPT.contains(&key.as_str())) {
                new[key] = value.clone();
            }
        }
        Ok(new)
    }

    fn task_actions(view: &mut View, task: &Value, projects: &Value) -> Vec<String> {
        let key = id(&task["id"]);
        let push = |kind: &str| json!({"kind": kind, "item": task, "projects": projects});
        let mut date = |title: &str, name: &str| {
            let mut screen = push("date");
            screen["field"] = json!(name);
            view.action(title, "push", screen)
        };
        let dates = [date("Schedule Task", "start"), date("Set Deadline", "deadline")];
        let mut actions = vec![if completed(task) {
            view.action("Reopen Task", "reopen", json!(key))
        } else {
            view.action("Complete Task", "complete", json!(key))
        }];
        actions.push(view.action("Edit Task", "push", push("edit")));
        kit::key(view, "e");
        actions.extend(dates);
        actions.extend(PRIORITIES.iter().filter(|(value, ..)| *value != priority(task).0).map(|(value, name, _)| view.action(&format!("Set Priority to {name}"), "priority", json!([key, value]))));
        actions.push(view.action("Move to Project", "push", push("move")));
        actions.push(kit::copy(view, "Copy Task Title", &title(task), "Copied the title"));
        let note = text(task, "note");
        if !note.is_empty() && !note_id(note) {
            actions.push(kit::copy(view, "Copy Task Note", &note_text(note, false), "Copied the note"));
        }
        actions.push(kit::danger(view, "Delete Task", "delete", json!(key)));
        actions
    }

    fn list(screen: &Value, view: &mut View) -> Page {
        let chosen = text(screen, "view").to_owned();
        let project = array(&screen["projects"]).iter().find(|p| chosen.strip_prefix("project_") == p["id"].as_str());
        let heading = match chosen.as_str() {
            "inbox" => "Inbox".to_owned(),
            "today" => "Today".into(),
            "upcoming" => "Upcoming".into(),
            "completed" => "Completed".into(),
            _ => project.map_or("Project".to_owned(), |p| kit::short(text(p, "title"))),
        };
        let (rows, more) = kit::matching(screen, |t| format!("{} {}", text(t, "title"), project_of(screen, t).map_or("", |p| text(p, "title"))));
        let today = Zone::System.now().date();
        let update = refresh(view);
        let mut sections: Vec<(String, Vec<Value>)> = vec![];
        for task in rows {
            let key = id(&task["id"]);
            let name = title(task);
            let mut actions = vec![view.action("Show Details", "details", json!(key))];
            actions.extend(Self::task_actions(view, task, &Value::Null));
            actions.push(update.clone());
            let mut accessories = vec![];
            if !text(task, "note").is_empty() {
                accessories.push(kit::note("\u{2261} Note"));
            }
            if let Some(day) = day_of(task, "deadline") {
                accessories.push(kit::tag(format!("\u{2691} {}", day.format("%Y-%m-%d")), "orange"));
            }
            let (value, label, color) = priority(task);
            if value != 1 {
                accessories.push(kit::tag(label, color));
            }
            if let Some(project) = project_of(screen, task) {
                accessories.push(kit::note(format!("{} {}", text(project, "sign"), text(project, "title"))));
            }
            let icon = kit::icon(if completed(task) { "check" } else { "circle" }, "SecondaryText");
            let row = Row { id: &key, title: &name, icon, accessories, actions, ..Row::default() }.build();
            let dated = |field: &str| day_of(task, field).map_or("No Date".to_owned(), |day| time::day_title(day, today));
            let group = match chosen.as_str() {
                "inbox" | "today" => heading.clone(),
                "completed" => dated("journalDate"),
                _ => dated("start"),
            };
            match sections.last_mut().filter(|(title, _)| *title == group) {
                Some((_, rows)) => rows.push(row),
                None => sections.push((group, vec![row])),
            }
        }
        let children = sections.into_iter().map(|(name, rows)| ui::section(&name, rows)).collect();
        let message = match chosen.as_str() {
            _ if !text(screen, "query").is_empty() => "Try other words.",
            "inbox" => "Tasks without a project and without a date appear here.",
            "today" => "Nothing is left to do today.",
            "upcoming" => "No task starts after today.",
            "completed" => "Completed tasks appear here.",
            _ => "This project has no tasks.",
        };
        let mut props = kit::local("Search tasks", more);
        let mut options = vec![("inbox".to_owned(), "Inbox".to_owned()), ("today".into(), "Today".into()), ("upcoming".into(), "Upcoming".into()), ("completed".into(), "Completed".into())];
        options.extend(array(&screen["projects"]).iter().map(|p| (format!("project_{}", text(p, "id")), project_title(p))));
        let options: Vec<(&str, &str)> = options.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        props["searchBarAccessory"] = kit::choice(view, "View", "view", &chosen, true, &options);
        Page::new(heading, kit::list(kit::rows_or(children, "No Tasks", message, &[update]), props))
    }

    fn facts(screen: &Value) -> Vec<(&'static str, String)> {
        let task = &screen["item"];
        let project = project_of(screen, task).map_or("Inbox".to_owned(), |p| format!("{} {}", text(p, "sign"), text(p, "title")));
        let tags: Vec<String> = array(&task["tags"]).iter().map(kit::show).filter(|s| !s.is_empty()).collect();
        vec![
            ("Project", project),
            ("Status", if completed(task) { "Completed" } else { "Active" }.into()),
            ("Start", moment(text(task, "start"), "Not set")),
            ("Deadline", moment(text(task, "deadline"), "Not set")),
            ("Priority", priority(task).1.into()),
            ("Tags", tags.join(", ")),
        ]
    }

    fn details(screen: &Value, view: &mut View) -> Page {
        let task = &screen["item"];
        let mut actions = Self::task_actions(view, task, &screen["projects"]);
        actions.push(refresh(view));
        let mut facts = Self::facts(screen);
        facts.push(("Completed On", moment(text(task, "journalDate"), "")));
        facts.push(("Last Completed", moment(text(task, "completeLast"), "")));
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&title(task)), note_text(text(screen, "note"), true));
        Page::new(title(task), kit::detail(&markdown, &facts, actions))
    }

    fn zen_task(screen: &Value, view: &mut View) -> Page {
        let name = format!("Zen Mode: {}", text(screen, "name"));
        let task = &screen["item"];
        if task.is_null() {
            let actions = vec![refresh(view), view.action("Choose Another Bucket", "back", Value::Null)];
            let markdown = format!("# Nothing to Do\n\n{} has no open task that does not repeat.", ui::escape_markdown(text(screen, "name")));
            return Page::new(name, kit::detail(&markdown, &[], actions));
        }
        let edit = |skip: bool| json!({"kind": "edit", "item": task, "projects": screen["projects"], "skip": skip});
        let actions = vec![
            view.action("Complete Task", "zen-complete", Value::Null),
            view.action("Skip Task", "push", edit(true)),
            view.action("Edit Task", "push", edit(false)),
            view.action("Choose Another Bucket", "back", Value::Null),
        ];
        let mut facts = Self::facts(screen);
        facts.push(("Tasks Left Here", kit::show(&screen["left"])));
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&title(task)), note_text(text(screen, "note"), true));
        Page::new(name, kit::detail(&markdown, &facts, actions))
    }

    fn edit_form(screen: &Value, view: &mut View) -> Page {
        let task = &screen["item"];
        let new = task.is_null();
        let mut fields = vec![];
        if screen["skip"] == true {
            fields.push(kit::describe("", "Change the title to skip this task: a clearer title makes it easier to start next time."));
        }
        fields.push(field("TextField", "title", "Title", screen, json!(text(task, "title")), json!({"required": true})));
        fields.push(field("TextArea", "note", "Note", screen, json!(note_text(text(screen, "note"), false)), json!({})));
        if !new {
            let options: Value = PRIORITIES.iter().map(|(value, name, _)| json!([value.to_string(), name])).collect();
            fields.push(field("Dropdown", "priority", "Priority", screen, json!(priority(task).0.to_string()), json!({"options": options})));
        }
        fields.push(kit::date_field("start", "Start Date", screen, &time::field_date(text(task, "start"))));
        if !new {
            fields.push(kit::date_field("deadline", "Deadline", screen, &time::field_date(text(task, "deadline"))));
        }
        fields.push(field("Dropdown", "project", "Project", screen, json!(id(&task["projectId"])), json!({"options": project_options(screen)})));
        let label = if new { "Create Task" } else if screen["skip"] == true { "Update and Skip" } else { "Save Changes" };
        Page::new(if new { "Add Task" } else { "Edit Task" }, kit::form(fields, vec![view.submit(label, "save", Value::Null)]))
    }

    /// The task an action belongs to: a row of a list or the one on screen.
    fn target(screen: &Value, key: &str) -> Result<Value, Fault> {
        let rows = array(&screen["rows"]).iter().chain([&screen["item"]]);
        rows.into_iter().find(|t| id(&t["id"]) == key).cloned().ok_or_else(Fault::unknown)
    }

    async fn change(&self, screen: &mut Value, key: &str, changes: Value, said: &str) -> Result<After, Fault> {
        let task = self.update(&Self::target(screen, key)?, changes).await?;
        if screen["item"].is_object() {
            screen["item"] = task;
        }
        Ok(After::Changed(said.into(), String::new()))
    }

    async fn save(&self, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
        let task = screen["item"].clone();
        let entry = |name: &str| kit::entry(payload, name);
        let (start, deadline) = (time::typed_date(entry("start")), time::typed_date(entry("deadline")));
        let mut errors = vec![];
        if entry("title").is_empty() {
            errors.push(("title", "Enter a title".to_owned()));
        } else if screen["skip"] == true && entry("title") == text(&task, "title").trim() {
            errors.push(("title", "Change the title first".to_owned()));
        }
        for (name, date) in [("start", &start), ("deadline", &deadline)] {
            if date.is_none() {
                errors.push((name, format!("Enter a date: {}", time::DAY_HINT)));
            }
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let old_note = note_text(text(screen, "note"), false);
        kit::typed(screen, payload);
        let project = Some(entry("project")).filter(|p| !p.is_empty());
        let mut body = json!({"title": entry("title")});
        // A note that was not touched keeps its formatting.
        if entry("note") != old_note.trim() {
            body["note"] = json!(entry("note"));
        }
        if task.is_null() {
            for (name, value) in [("start", start.unwrap_or_default()), ("projectId", json!(project))] {
                if !value.is_null() {
                    body[name] = value;
                }
            }
            self.call(Method::POST, "task", Some(body)).await?;
            return Ok(After::Finished(json!({"title": "Task Created", "message": entry("title")})));
        }
        body["priority"] = json!(entry("priority").parse::<i64>().unwrap_or(1));
        // A date that reads the same is sent back exactly as it was.
        for (name, value) in [("start", start), ("deadline", deadline)] {
            let same = entry(name) == time::field_date(text(&task, name));
            body[name] = if same { task[name].clone() } else { value.unwrap_or_default() };
        }
        body["projectId"] = json!(project);
        let mut carry = self.update(&task, body).await?;
        let skip = screen["skip"] == true;
        carry["keep"] = json!(!skip);
        screen["carry"] = carry;
        Ok(After::Done(if skip { "Task Skipped" } else { "Task Updated" }.into(), String::new()))
    }

    /// Picks another task of the bucket, or stays with the one that was just edited.
    async fn pick(&self, screen: &mut Value) -> Result<(), Fault> {
        let tasks = self.tasks(text(screen, "bucket")).await?;
        let pool = eligible(&tasks);
        let old = id(&screen["item"]["id"]);
        let next = if screen["item"]["keep"] == true {
            pool.iter().find(|t| id(&t["id"]) == old)
        } else {
            None
        };
        let others: Vec<&&Value> = pool.iter().filter(|t| pool.len() == 1 || id(&t["id"]) != old).collect();
        let dice = getrandom::u32().unwrap_or_default() as usize;
        let next = next.or_else(|| others.get(dice % others.len().max(1)).copied());
        screen["left"] = json!(pool.len());
        screen["item"] = next.map_or(Value::Null, |t| (*t).clone());
        Ok(())
    }
}

impl App for Singularity {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "add-task" => json!({"kind": "edit"}),
            "zen-mode" => json!({"kind": "zen"}),
            _ => json!({"kind": "tasks", "local": true, "view": self.first}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.token.is_empty() {
            let link = Some(("Get an API Token", "https://me.singularity-app.com/rest-tokens"));
            return Err(Fault::setup("API Token Needed", "Create an API token in your SingularityApp account and enter it in the extension settings.", link));
        }
        let kind = text(screen, "kind").to_owned();
        if ["tasks", "zen", "edit", "move"].contains(&kind.as_str()) && (kind == "tasks" || screen["projects"].is_null()) {
            screen["projects"] = json!(self.projects().await?);
        }
        match kind.as_str() {
            "tasks" => {
                // The dropdown sends `null` when the app has nothing chosen.
                if screen["view"].as_str().is_none_or(str::is_empty) {
                    screen["view"] = json!(self.first);
                }
                screen["rows"] = json!(self.tasks(text(screen, "view")).await?);
                screen["shown"] = Value::Null;
            }
            "zen-task" => self.pick(screen).await?,
            _ => {}
        }
        if ["details", "zen-task", "edit"].contains(&kind.as_str()) && !screen["item"].is_null() {
            screen["note"] = json!(self.note(&screen["item"]).await?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "details" => Self::details(screen, view),
            "edit" => Self::edit_form(screen, view),
            "date" => {
                let name = text(screen, "field");
                let label = if name == "start" { "Start Date" } else { "Deadline" };
                let value = time::field_date(text(&screen["item"], name));
                let hint = kit::describe("", "Leave the field empty to remove the date.");
                Page::new(title(&screen["item"]), kit::form(vec![kit::date_field("date", label, screen, &value), hint], vec![view.submit("Save", "date", Value::Null)]))
            }
            "move" => {
                let mut rows = vec![Row { id: "inbox", title: "Inbox", actions: vec![view.action("Move Here", "move", Value::Null)], ..Row::default() }.build()];
                for project in array(&screen["projects"]) {
                    let actions = vec![view.action("Move Here", "move", project["id"].clone())];
                    // The indent shows the tree, so the title must not be trimmed.
                    rows.push(ui::list_item(text(project, "id"), &project_title(project), "", None, actions));
                }
                Page::new(format!("Move \u{201c}{}\u{201d}", title(&screen["item"])), kit::list(rows, json!({"searchBarPlaceholder": "Search projects"})))
            }
            "zen" => {
                let mut options = vec![json!(["today", "Today"]), json!(["inbox", "Inbox"]), json!(["random", "All Tasks"])];
                options.extend(array(&screen["projects"]).iter().map(|p| json!([format!("project_{}", text(p, "id")), project_title(p)])));
                let fields = vec![
                    kit::describe("", "See one task at a time, picked at random from the tasks that are open and do not repeat."),
                    field("Dropdown", "bucket", "Bucket", screen, json!("today"), json!({"options": options})),
                ];
                Page::new("Zen Mode", kit::form(fields, vec![view.submit("Start", "zen", Value::Null)]))
            }
            "zen-task" => Self::zen_task(screen, view),
            _ => Self::list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let now = || json!({"checked": 1, "journalDate": time::iso(Utc::now())});
        let key = id(if data.is_array() { &data[0] } else { &data });
        match verb {
            "details" => {
                let task = Self::target(screen, &key)?;
                Ok(After::Push(json!({"kind": "details", "item": task, "projects": screen["projects"]})))
            }
            "save" => self.save(screen, payload).await,
            "complete" => self.change(screen, &key, now(), "Task Completed").await,
            "reopen" => self.change(screen, &key, json!({"checked": 0, "complete": 0, "journalDate": null}), "Task Reopened").await,
            "priority" => self.change(screen, &key, json!({"priority": data[1]}), "Priority Changed").await,
            "delete" => {
                let task = Self::target(screen, &key)?;
                if !kit::confirm(ctx, "Delete this task?", &title(&task), "Delete").await? {
                    return Ok(After::Stay);
                }
                self.call(Method::DELETE, &format!("task/{}", kit::part(&key)), None).await?;
                let said = ("Task Deleted".to_owned(), title(&task));
                Ok(if screen["kind"] == "details" { After::Done(said.0, said.1) } else { After::Changed(said.0, said.1) })
            }
            "date" => {
                let name = text(screen, "field").to_owned();
                let Some(date) = time::typed_date(kit::entry(payload, "date")) else {
                    return Err(kit::invalid(screen, payload, &[("date", format!("Enter a date: {}", time::DAY_HINT))]));
                };
                kit::typed(screen, payload);
                let said = if date.is_null() { "Date Removed" } else { "Date Saved" };
                screen["carry"] = self.update(&screen["item"], json!({name: date})).await?;
                Ok(After::Done(said.into(), String::new()))
            }
            "move" => {
                screen["carry"] = self.update(&screen["item"], json!({"projectId": data})).await?;
                Ok(After::Done("Task Moved".into(), String::new()))
            }
            "zen" => {
                kit::typed(screen, payload);
                let bucket = kit::entry(payload, "bucket");
                let name = match bucket {
                    "inbox" => "Inbox".to_owned(),
                    "random" => "All Tasks".into(),
                    "today" | "" => "Today".into(),
                    _ => array(&screen["projects"]).iter().find(|p| bucket.strip_prefix("project_") == p["id"].as_str()).map_or("Project".into(), |p| kit::short(text(p, "title"))),
                };
                let bucket = if bucket.is_empty() { "today" } else { bucket };
                Ok(After::Push(json!({"kind": "zen-task", "bucket": bucket, "name": name, "projects": screen["projects"]})))
            }
            "zen-complete" => {
                self.update(&screen["item"], now()).await?;
                screen["item"]["keep"] = json!(false);
                Ok(After::Changed("Task Completed".into(), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let first = Some(text(preferences, "view")).filter(|v| !v.is_empty()).unwrap_or("today");
    let app = Singularity { token: text(preferences, "apiToken").trim().to_owned(), first: first.to_owned(), command: command.to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_form_a_tree_even_when_the_data_is_odd() {
        let projects = json!([
            {"id": "b", "title": "B", "parentOrder": 2}, {"id": "a", "title": "Дом", "parentOrder": 1, "emoji": "1f3e0"},
            {"id": "a1", "title": "A1", "parent": "a"}, {"id": "lost", "title": "Lost", "parent": "gone", "parentOrder": 3},
            {"id": "x", "title": "X", "parent": "y"}, {"id": "y", "title": "Y", "parent": "x", "emoji": "zz"},
        ]);
        let rows: Vec<String> = tree(array(&projects)).iter().map(project_title).collect();
        assert_eq!(rows, ["\u{1F3E0} Дом", "\u{2003}○ A1", "○ B", "○ Lost", "○ X", "○ Y"]);
    }

    #[test]
    fn a_formatted_note_becomes_markdown_or_text() {
        let note = json!([
            {"insert": "Заголовок"}, {"insert": "\n", "attributes": {"header": 2}},
            {"insert": "bold ", "attributes": {"bold": true}}, {"insert": "a*b\n"},
            {"insert": "one"}, {"insert": "\n", "attributes": {"list": "ordered"}},
            {"insert": "two"}, {"insert": "\n", "attributes": {"list": "ordered"}},
            {"insert": "site", "attributes": {"link": "https://a.example/(x)"}}, {"insert": "bad", "attributes": {"link": "javascript:1"}},
        ])
        .to_string();
        assert_eq!(note_text(&note, true), "\n## Заголовок\n\n**bold** a\\*b  \n1. one\n2. two\n\n[site](https://a.example/%28x%29)bad".to_owned());
        assert_eq!(note_text(&note, false), "Заголовок\nbold a*b\n1. one\n2. two\nsitebad");
        assert_eq!(note_text("[not json", false), "[not json");
        assert_eq!(note_text("", true), "");
        assert_eq!(note_text(&json!({"ops": [{"insert": "x\n"}]}).to_string(), false), "x");
    }

    #[test]
    fn note_ids_are_told_from_notes() {
        assert!(note_id("N-T-0ab1-22"));
        for text in ["", "N-", "N-T-", "Note", "N-T-привет", "N-TT-12"] {
            assert!(!note_id(text), "{text}");
        }
    }

    #[test]
    fn repeating_and_finished_tasks_are_not_picked() {
        let tasks = [json!({"id": "1"}), json!({"id": "2", "checked": 1}), json!({"id": "3", "repeat": {"every": 1}}), json!({"id": "4", "rrule": ""}), json!({"id": "5", "removed": true})];
        let tasks: Vec<Value> = tasks.iter().map(slim).collect();
        let left: Vec<String> = eligible(&tasks).iter().map(|t| id(&t["id"])).collect();
        assert_eq!(left, ["1", "4"]);
    }
}
