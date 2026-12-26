//! Tasks: the list, and the form for a new or a changed one.
use super::api::{self, Client, PAGE};
use super::export;
use super::value;
use crate::kit::{self, array, text, After, Choice, Errors, Fault, Page, Row, View};
use crate::net::part;
use chrono::{DateTime, Local};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const LONGEST: usize = 2000;
const ORDERS: [(&str, &str); 3] = [("deadline-asc", "Due Date ↑"), ("deadline-desc", "Due Date ↓"), ("created-desc", "Created ↓")];

/// A task without what the list does not need. Attio leaves empty lists out.
fn slim(raw: &Value) -> Option<Value> {
    let id = text(&raw["id"], "task_id");
    let people = array(&raw["assignees"]).iter().map(|one| text(one, "referenced_actor_id")).filter(|id| !id.is_empty()).collect::<Vec<_>>();
    let task = json!({"id": id, "content": raw["content_plaintext"], "due": raw["deadline_at"], "done": raw["is_completed"] == true, "people": people, "records": array(&raw["linked_records"]).len()});
    (!id.is_empty()).then_some(task)
}

async fn page(client: &Client, screen: &Value, start: usize) -> Result<Vec<Value>, Fault> {
    let order = if screen["sort"] == "created-desc" { "&sort=created_at:desc" } else { "" };
    client.list(&format!("tasks?limit={PAGE}&offset={start}{order}")).await
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    if screen["kind"] == "task" {
        return Client::open(payload, api::CHANGE_TASKS).await.map(drop);
    }
    let client = Client::open(payload, api::TASKS).await?;
    if screen["sort"].is_null() {
        screen["sort"] = json!(kit::remembered(ctx, "attio-tasks-sort").await.filter(|sort| ORDERS.iter().any(|(known, _)| known == sort)).unwrap_or_else(|| "deadline-asc".into()));
        screen["group"] = json!(kit::remembered(ctx, "attio-tasks-group").await.as_deref() == Some("on"));
    }
    if screen["filter"].is_null() {
        screen["filter"] = json!(kit::remembered(ctx, "attio-tasks-filter").await.unwrap_or_else(|| "all".into()));
    }
    let (found, members) = tokio::join!(page(&client, screen, 0), client.members());
    let found = found?;
    screen["next"] = if found.len() < PAGE { Value::Null } else { json!(PAGE) };
    screen["rows"] = found.iter().filter_map(slim).collect();
    screen["members"] = json!(members?);
    screen["me"] = client.account["authorized_by_workspace_member_id"].clone();
    screen["may"] = json!(client.may(api::CHANGE_TASKS));
    Ok(())
}

pub async fn more(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let client = Client::open(payload, api::TASKS).await?;
    let start = screen["next"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(Fault::unknown)?;
    let found = page(&client, screen, start).await?;
    screen["next"] = if found.len() < PAGE { Value::Null } else { json!(start + PAGE) };
    let mut rows = array(&screen["rows"]).to_vec();
    let new: Vec<Value> = found.iter().filter_map(slim).filter(|task| !rows.iter().any(|known| known["id"] == task["id"])).collect();
    rows.extend(new);
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn menu(screen: &Value, view: &mut View) -> Option<Value> {
    let options = [("all", "All Tasks"), ("mine", "My Tasks"), ("open", "Open"), ("completed", "Completed")];
    // The command for the user's own tasks always starts with those.
    let keep = (screen["own"] != true).then_some("attio-tasks-filter");
    (screen["kind"] == "tasks").then(|| Choice { tooltip: "Filter", key: "filter", selected: text(screen, "filter"), reload: false, keep }.build(view, &kit::options(&options)))
}

/// The loaded tasks that the filter and the search let through, in the chosen order.
fn chosen(screen: &Value) -> Vec<&Value> {
    let mine = |task: &Value| screen["me"].is_string() && array(&task["people"]).contains(&screen["me"]);
    let filter = |task: &&Value| match text(screen, "filter") {
        "mine" => mine(task),
        "open" => task["done"] != true,
        "completed" => task["done"] == true,
        _ => true,
    };
    let mut tasks: Vec<&Value> = array(&screen["rows"]).iter().filter(filter).filter(|task| kit::fits(text(screen, "query"), text(task, "content"))).collect();
    let due = |task: &Value| kit::moment(text(task, "due")).map(|at| at.timestamp());
    match text(screen, "sort") {
        "created-desc" => {}
        // Tasks without a date come last in both orders.
        "deadline-desc" => tasks.sort_by_key(|task| due(task).map_or((true, 0), |at| (false, -at))),
        _ => tasks.sort_by_key(|task| due(task).map_or((true, 0), |at| (false, at))),
    }
    tasks
}

/// The sections of the list: by day, or what is due, what comes later and what is done.
fn sections<'a>(screen: &Value, tasks: Vec<&'a Value>, now: DateTime<Local>) -> Vec<(String, Vec<&'a Value>)> {
    let mut found: Vec<(String, Vec<&Value>)> = vec![];
    let mut last: Vec<(String, Vec<&Value>)> = vec![];
    let put = |list: &mut Vec<(String, Vec<&'a Value>)>, name: String, task: &'a Value| match list.iter_mut().find(|(known, _)| *known == name) {
        Some((_, tasks)) => tasks.push(task),
        None => list.push((name, vec![task])),
    };
    if screen["group"] == true {
        for task in tasks {
            let due = text(task, "due");
            if task["done"] == true && screen["filter"] != "completed" {
                put(&mut last, "Completed".into(), task);
            } else if due.is_empty() {
                put(&mut last, "No Due Date".into(), task);
            } else {
                put(&mut found, kit::day(due), task);
            }
        }
        last.sort_by_key(|(name, _)| name == "Completed");
        found.extend(last);
        return found;
    }
    for name in ["Today", "Upcoming", "Completed"] {
        let place = |task: &&&Value| {
            let later = kit::moment(text(task, "due")).is_some_and(|at| at > now && at.date_naive() != now.date_naive());
            name == if task["done"] == true { "Completed" } else if later { "Upcoming" } else { "Today" }
        };
        let own: Vec<&Value> = tasks.iter().filter(place).copied().collect();
        if !own.is_empty() {
            found.push((name.into(), own));
        }
    }
    found
}

/// `Due today`, and whether that is over.
fn due(raw: &str, now: DateTime<Local>) -> Option<(String, bool)> {
    let at = kit::moment(raw)?;
    let days = at.date_naive().signed_duration_since(now.date_naive()).num_days();
    let when = match days {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        2..=4 => format!("in {days} days"),
        -4..=-2 => format!("{} days ago", -days),
        _ => at.format("%-d %b %Y").to_string(),
    };
    Some((format!("Due {when}"), days < 0))
}

fn people(task: &Value, screen: &Value) -> Vec<String> {
    let name = |id: &str| screen["members"][id].as_str().map_or_else(|| value::short(id), str::to_owned);
    array(&task["people"]).iter().filter_map(Value::as_str).map(name).collect()
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    if screen["kind"] == "task" {
        return form(screen, view);
    }
    let now = Local::now();
    let mut shared = vec![];
    if screen["may"] == true {
        shared.push(view.action("New Task", "push", json!({"kind": "task"})));
        kit::key(view, "n");
    }
    for (sort, title) in ORDERS {
        let mark = if text(screen, "sort") == sort { " ✓" } else { "" };
        shared.push(view.action(&format!("Sort by {title}{mark}"), "sort", sort));
    }
    shared.push(view.action("Toggle Group by Due Date", "group", Value::Null));
    shared.extend(export::actions(screen, view));
    shared.push(kit::refresh(view));
    let tasks = chosen(screen);
    let left = !screen["next"].is_null();
    let mut nodes = vec![];
    if tasks.is_empty() {
        let (title, message) = match text(screen, "filter") {
            _ if left => ("No Tasks Among the Loaded Ones", "Load more to look further."),
            "mine" => ("No Tasks Assigned to You", "Tasks that are assigned to the owner of the token appear here."),
            "completed" => ("No Completed Tasks", "Nothing is done yet."),
            _ => ("No Tasks", "There is nothing to do."),
        };
        if left {
            shared.insert(0, view.action("Load More Tasks", "more", Value::Null));
        }
        nodes.push(ui::empty("List.EmptyView", title, message, &shared));
    }
    for (title, tasks) in sections(screen, tasks, now) {
        let row = |task: &&Value| {
            let done = task["done"] == true;
            let mut ids = vec![];
            if screen["may"] == true {
                ids.push(view.action(if done { "Mark as Incomplete" } else { "Mark as Complete" }, "toggle", json!({"id": task["id"], "done": !done})));
                ids.push(view.action("Edit Task", "push", json!({"kind": "task", "task": task})));
                kit::key(view, "e");
            }
            ids.push(kit::copy(view, "Copy Task Content", text(task, "content"), "Task Content Copied"));
            if screen["may"] == true {
                ids.push(kit::danger(view, "Delete Task…", "delete", json!({"id": task["id"], "content": task["content"]})));
            }
            ids.extend(shared.iter().cloned());
            let mut accessories = vec![];
            if let Some((when, over)) = due(text(task, "due"), now).filter(|_| screen["group"] != true) {
                accessories.push(kit::tag(when, if over && !done { "red" } else { "orange" }));
            }
            let records = task["records"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
            accessories.push(kit::note(if records > 0 { kit::count(records, "record") } else { String::new() }));
            let people = people(task, screen);
            let more = if people.len() > 2 { format!(" +{}", people.len() - 2) } else { String::new() };
            accessories.push(kit::note(people.iter().take(2).cloned().collect::<Vec<_>>().join(", ") + &more));
            Row { id: text(task, "id"), title: text(task, "content"), icon: kit::glyph(if done { "✅" } else { "⚪" }), accessories, actions: ids, ..Row::default() }.build()
        };
        let rows: Vec<Value> = tasks.iter().map(row).collect();
        nodes.push(ui::section(&format!("{title} ({})", rows.len()), rows));
    }
    Page::new("Tasks", kit::list(nodes, kit::searched("Search tasks", screen, left)))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let task = &screen["task"];
    let known = task.is_object();
    let actions = vec![view.submit(if known { "Save Task" } else { "New Task" }, "save", Value::Null)];
    let fields = vec![
        kit::field("TextArea", "content", "Content", screen, json!(text(task, "content")), json!({"placeholder": "What is to be done"})),
        kit::field("DatePicker", "due", "Deadline", screen, json!(value::minutes(text(task, "due"))), json!({"placeholder": "2026-03-05 14:30, or empty"})),
        kit::field("Checkbox", "done", "", screen, json!(task["done"] == true), json!({"label": "Completed"})),
    ];
    Page::new(if known { "Edit Task" } else { "New Task" }, kit::form(fields, actions))
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let content = text(&payload["formValues"], "content");
    let typed = kit::entry(payload, "due");
    let done = kit::ticked(payload, "done");
    let task = screen["task"].clone();
    let same_due = typed == value::minutes(text(&task, "due"));
    // The exact time stays when only something else was changed.
    let due = if typed.is_empty() { Some(Value::Null) } else if same_due { Some(task["due"].clone()) } else { value::instant(typed).map(Value::from) };
    let mut errors = Errors::new();
    if content.trim().is_empty() {
        errors.push(("content".into(), "Task content is required".into()));
    } else if content.chars().count() > LONGEST {
        errors.push(("content".into(), format!("A task can have at most {LONGEST} characters")));
    }
    if due.is_none() {
        errors.push(("due".into(), "Enter a date and time like 2026-03-05 14:30".into()));
    }
    kit::check(screen, errors)?;
    let due = due.unwrap_or(Value::Null);
    let client = Client::open(payload, api::CHANGE_TASKS).await?;
    let new = |records: Value, people: Value| json!({"data": {"content": content, "format": "plaintext", "deadline_at": due, "is_completed": done, "linked_records": records, "assignees": people}});
    if !task.is_object() {
        client.send("POST", "tasks", Some(new(json!([]), json!([])))).await?;
        return Ok(After::Done("Task Created".into(), kit::line(content)));
    }
    let path = format!("tasks/{}", part(text(&task, "id")));
    if content == text(&task, "content") {
        let mut changes = Map::new();
        if !same_due {
            changes.insert("deadline_at".into(), due);
        }
        if done != (task["done"] == true) {
            changes.insert("is_completed".into(), json!(done));
        }
        if changes.is_empty() {
            return Ok(After::Done("Nothing Changed".into(), kit::line(content)));
        }
        client.send("PATCH", &path, Some(json!({"data": changes}))).await?;
        return Ok(After::Done("Task Updated".into(), kit::line(content)));
    }
    let question = "Attio cannot change the text of a task. A new task with your text is made and the old one is deleted. The new one has another ID and shows the token as its creator; links, assignees, deadline and completion are kept.";
    if !kit::confirm(ctx, &format!("Recreate “{}”?", kit::line(text(&task, "content"))), question, "Recreate").await? {
        return Ok(After::Redraw);
    }
    // Links and assignees as they are now, not as the list knew them.
    let old = client.get(&path).await?;
    let records = array(&old["linked_records"]).iter().map(|one| json!({"target_object": one["target_object_id"].as_str().or(one["target_object"].as_str()), "target_record_id": one["target_record_id"]}));
    let people = array(&old["assignees"]).iter().map(|one| json!({"referenced_actor_type": "workspace-member", "referenced_actor_id": one["referenced_actor_id"]}));
    client.send("POST", "tasks", Some(new(records.collect(), people.collect()))).await?;
    if let Err(fault) = client.send("DELETE", &path, None).await {
        return Ok(After::DonePartly("The Old Task Is Still There".into(), format!("The new task was created, but the old one could not be deleted. Delete it in Attio. {}", fault.message)));
    }
    Ok(After::Done("Task Recreated".into(), kit::line(content)))
}

/// The table for an export: the tasks that are on show.
fn table(screen: &Value) -> (Vec<String>, Vec<Vec<String>>) {
    let row = |task: &&Value| vec![text(task, "content").to_owned(), text(task, "due").to_owned(), if task["done"] == true { "Yes" } else { "No" }.to_owned(), people(task, screen).join(", ")];
    (["Content", "Due", "Completed", "Assignees"].map(str::to_owned).to_vec(), chosen(screen).iter().map(row).collect())
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "save" => save(ctx, payload, screen).await,
        "sort" => {
            kit::remember(ctx, "attio-tasks-sort", data.clone()).await?;
            screen["sort"] = data;
            Ok(After::Reload)
        }
        "group" => {
            let on = screen["group"] != true;
            kit::remember(ctx, "attio-tasks-group", json!(if on { "on" } else { "off" })).await?;
            screen["group"] = json!(on);
            Ok(After::Redraw)
        }
        "export" => {
            let (columns, rows) = table(screen);
            export::save(screen, "tasks", data.as_str().unwrap_or_default(), columns, rows).await
        }
        "toggle" => {
            let client = Client::open(payload, api::CHANGE_TASKS).await?;
            client.send("PATCH", &format!("tasks/{}", part(text(&data, "id"))), Some(json!({"data": {"is_completed": data["done"]}}))).await?;
            for task in screen["rows"].as_array_mut().into_iter().flatten().filter(|task| task["id"] == data["id"]) {
                task["done"] = data["done"].clone();
            }
            Ok(After::Said(if data["done"] == true { "Task Completed" } else { "Task Reopened" }.into(), String::new()))
        }
        "delete" => {
            let content = kit::line(text(&data, "content"));
            if !kit::confirm(ctx, "Delete This Task?", &format!("“{content}” is deleted in Attio for everyone. This cannot be undone."), "Delete").await? {
                return Ok(After::Stay);
            }
            let client = Client::open(payload, api::CHANGE_TASKS).await?;
            client.send("DELETE", &format!("tasks/{}", part(text(&data, "id"))), None).await?;
            screen["rows"] = array(&screen["rows"]).iter().filter(|task| task["id"] != data["id"]).cloned().collect();
            Ok(After::Said("Task Deleted".into(), content))
        }
        _ => Err(Fault::unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(filter: &str, sort: &str, group: bool) -> Value {
        let task = |id: &str, due: Value, done: bool, people: Value| json!({"id": id, "content": id, "due": due, "done": done, "people": people});
        json!({"filter": filter, "sort": sort, "group": group, "me": "m1", "rows": [
            task("a", Value::Null, false, json!([])), task("b", json!("2026-03-09T12:00:00Z"), false, json!(["m1"])), task("c", json!("2026-03-01T12:00:00Z"), false, json!([])), task("d", json!("2026-03-02T12:00:00Z"), true, json!([])),
        ]})
    }

    fn ids(tasks: &[&Value]) -> String {
        tasks.iter().map(|task| text(task, "id")).collect()
    }

    #[test]
    fn tasks_are_filtered_and_sorted() {
        assert_eq!(ids(&chosen(&screen("all", "deadline-asc", false))), "cdba");
        assert_eq!(ids(&chosen(&screen("all", "deadline-desc", false))), "bdca");
        assert_eq!(ids(&chosen(&screen("open", "created-desc", false))), "abc");
        assert_eq!(ids(&chosen(&screen("mine", "created-desc", false))), "b");
        assert_eq!(ids(&chosen(&screen("completed", "created-desc", false))), "d");
    }

    #[test]
    fn tasks_are_grouped() {
        let now = kit::moment("2026-03-05T12:00:00Z").unwrap();
        let names = |group: bool| {
            let screen = screen("all", "deadline-asc", group);
            let found: Vec<(String, String)> = sections(&screen, chosen(&screen), now).into_iter().map(|(name, tasks)| (name, ids(&tasks))).collect();
            found.iter().map(|(name, ids)| format!("{name}:{ids}")).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(names(false), "Today:ca Upcoming:b Completed:d");
        assert_eq!(names(true), "1 Mar 2026:c 9 Mar 2026:b No Due Date:a Completed:d");
        assert_eq!(due("2026-03-05T12:00:00Z", now), Some(("Due today".into(), false)));
        assert_eq!(due("2026-03-01T12:00:00Z", now), Some(("Due 4 days ago".into(), true)));
        assert_eq!(due("", now), None);
    }

    #[test]
    fn missing_lists_are_empty() {
        let task = slim(&json!({"id": {"task_id": "t"}, "content_plaintext": "x"})).unwrap();
        assert_eq!((task["people"].clone(), task["records"].clone()), (json!([]), json!(0)));
        assert_eq!(slim(&json!({})), None);
    }
}
