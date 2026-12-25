//! TickTick: tasks, projects, tags, habits and a focus timer.
//!
//! The access comes from a personal API token, which every TickTick user can create. Changes are sent
//! once, to the documented address, and the lists are read again afterwards.
use crate::{
    kit::{self, array, text, After, App, Fault, Page, Row, View},
    tray::{self, Menu, Source},
};
use api::{Client, WEB};
use chrono::{Local, NaiveDate, Utc};
use model::Group;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod api;
mod model;
mod timer;

const TIMER: &str = "pomodoro";
const ALERTS: &str = "alerts";
const NEW_COLOR: &str = "#4A90E2";
/// How long the numbers for the alerts are good, in milliseconds.
const CHECK_EVERY: i64 = 15 * 60_000;

struct TickTick {
    client: Client,
    command: String,
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

fn plural(number: u64, word: &str) -> String {
    kit::count(usize::try_from(number).unwrap_or(usize::MAX), word)
}

/// Queues a message for the next window that opens.
fn push_alert(store: &mut Value, title: &str, message: &str, good: bool) {
    let mut alerts = kit::objects(&store["alerts"]);
    if !alerts.iter().any(|alert| alert["title"] == title) {
        alerts.push(json!({"title": title, "message": kit::short(message, 200), "good": good}));
    }
    let extra = alerts.len().saturating_sub(10);
    store["alerts"] = json!(alerts.split_off(extra));
}

/// Moves the timer on if its time is up, hands a finished session to TickTick and queues a message.
async fn advance(ctx: &ExtensionContext, client: &Client) -> Result<bool, String> {
    let state = sdk::read_store(ctx, TIMER).await?;
    if !timer::running(&state) || timer::remaining(&state, now()) > 0 {
        return Ok(false);
    }
    let Some(done) = kit::change(ctx, TIMER, |state| Ok(timer::tick(state, now()))).await? else { return Ok(false) };
    let mut message = done.message;
    if let Some(session) = done.session {
        let saved = client.focus(session).await;
        if let Err(fault) = &saved {
            message = format!("{message} The session was not saved in TickTick. {}", fault.message);
        }
        let saved = saved.is_ok();
        kit::change(ctx, TIMER, move |state| {
            state["saved"] = json!(saved);
            Ok(())
        })
        .await?;
    }
    kit::change(ctx, ALERTS, move |store| {
        push_alert(store, done.title, &message, true);
        Ok(())
    })
    .await?;
    Ok(true)
}

/// Counts what is overdue and urgent, and queues messages about it.
async fn check(ctx: &ExtensionContext, client: &Client, preferences: &Value) -> Result<(u64, u64), Fault> {
    let data = match client.sync(true).await {
        Ok(data) => data,
        Err(fault) => {
            // The next try is due after five minutes.
            kit::change(ctx, ALERTS, |store| {
                store["checked"] = json!(now().saturating_sub(CHECK_EVERY / 3 * 2));
                Ok(())
            })
            .await?;
            return Err(fault);
        }
    };
    let (overdue, urgent) = model::alarming(array(&data["tasks"]), preferences, today());
    let names = |tasks: &[&Value]| tasks.iter().take(3).map(|task| kit::short(text(task, "title"), 60)).collect::<Vec<_>>().join(", ");
    let (counts, messages) = ((overdue.len() as u64, urgent.len() as u64), (names(&overdue), names(&urgent)));
    kit::change(ctx, ALERTS, move |store| {
        if counts.0 > 0 {
            push_alert(store, &format!("⚠️ {}", plural(counts.0, "overdue task")), &messages.0, false);
        }
        if counts.1 > 0 {
            push_alert(store, &format!("🔴 {}", plural(counts.1, "urgent task")), &messages.1, false);
        }
        store["overdue"] = json!(counts.0);
        store["urgent"] = json!(counts.1);
        store["checked"] = json!(now());
        Ok(())
    })
    .await?;
    Ok(counts)
}

/// Shows the queued messages with a view, once.
async fn flush(ctx: &ExtensionContext, reply: Value) -> Result<Value, String> {
    if reply["effects"].as_array().is_some_and(|effects| !effects.is_empty()) || array(&sdk::read_store(ctx, ALERTS).await?["alerts"]).is_empty() {
        return Ok(reply);
    }
    let alerts = kit::change(ctx, ALERTS, |store| Ok(kit::objects(&store["alerts"].take()))).await?;
    let lines: Vec<String> = alerts.iter().map(|alert| format!("{}: {}", text(alert, "title"), text(alert, "message"))).collect();
    let good = alerts.iter().any(|alert| alert["good"] == true);
    Ok(if lines.is_empty() { reply } else { kit::with_toast(reply, &lines.join(" · "), "", good) })
}

fn task_url(task: &Value) -> String {
    format!("{WEB}/#p/{}/tasks/{}", sdk::encode_component(text(task, "projectId")), sdk::encode_component(text(task, "id")))
}

/// What a screen needs to find a task again.
fn target(task: &Value) -> Value {
    json!({"projectId": task["projectId"], "id": task["id"], "title": kit::short(text(task, "title"), 100)})
}

fn screen_for(view: &str, task: &Value) -> Value {
    json!({"view": view, "task": target(task)})
}

/// The tasks a screen lists, in groups.
fn groups<'a>(screen: &'a Value) -> Vec<Group<'a>> {
    let (data, today) = (&screen["data"], today());
    let tasks = array(&data["tasks"]);
    let of = |wanted: &dyn Fn(&Value) -> bool| -> Vec<&'a Value> { tasks.iter().filter(|task| wanted(task)).collect() };
    match text(screen, "view") {
        "today" => model::headed("Today", of(&|task| model::due(task) == Some(today))),
        "inbox" => model::headed("Inbox", of(&|task| task["projectId"] == data["inbox"])),
        "overdue" => {
            let mut late = of(&|task| model::overdue(task, today));
            late.sort_by_key(|task| std::cmp::Reverse(model::priority(task)));
            model::headed("Overdue", late)
        }
        "next7days" => model::week(tasks, today),
        "tags" => model::tagged(tasks, &data["tags"]),
        "eisenhower" => model::matrix(tasks, today),
        "search" if text(screen, "query").trim().is_empty() => vec![],
        "search" => model::headed("Results", model::matching(tasks, text(screen, "query"))),
        "project" => model::headed(text(screen, "name"), of(&|task| task["projectId"] == screen["id"])),
        _ => model::headed(if screen["view"] == "completed" { "Completed in the last 30 days" } else { text(screen, "name") }, array(&screen["found"]).iter().collect()),
    }
}

/// Title and text of an empty list.
fn emptiness(screen: &Value) -> (&'static str, String) {
    match text(screen, "view") {
        "today" => ("All Done for Today", "No task is due today.".into()),
        "inbox" => ("Inbox Is Empty", "Every task is in a project.".into()),
        "overdue" => ("Nothing Overdue", "No task is past its due date.".into()),
        "next7days" => ("Nothing Upcoming", "No task is due in the next 7 days.".into()),
        "tags" => ("No Tags", "Add tags to your tasks to see them here.".into()),
        "search" if text(screen, "query").trim().is_empty() => ("Search Tasks", "Type a word from the title, the notes or a tag.".into()),
        "search" => ("No Results", "No open task contains these words.".into()),
        "completed" => ("No Completed Tasks", "Nothing was completed in the last 30 days.".into()),
        "filter" => ("No Matching Tasks", "No task fits this smart list.".into()),
        _ => ("No Tasks", format!("{} is empty.", kit::short(text(screen, "name"), 100))),
    }
}

fn task_row(screen: &Value, view: &mut View, id: &str, task: &Value, icon: Option<(&str, &str)>) -> Value {
    let done = screen["view"] == "completed";
    let (title, notes, data) = (text(task, "title"), text(task, "content"), target(task));
    let mut actions = vec![view.action("View Task Details", "push", screen_for("task", task)), view.action("Edit Task", "push", screen_for("edit", task))];
    kit::key(view, "e");
    actions.push(if done { view.action("Mark as Not Done", "reopen", data.clone()) } else { view.action("Complete Task", "complete", data.clone()) });
    if screen["undo"].is_object() {
        actions.push(view.action(&format!("Undo “{}”", kit::short(text(&screen["undo"], "title"), 40)), "reopen", screen["undo"].clone()));
        kit::key(view, "z");
    }
    actions.push(view.action("Open in TickTick", "open", task_url(task)));
    kit::key(view, "o");
    actions.push(kit::copy(view, "Copy Title", title, "Title copied"));
    if !notes.trim().is_empty() {
        actions.push(kit::copy(view, "Copy Notes", notes, "Notes copied"));
    }
    actions.extend([kit::danger(view, "Delete Task", "delete", data), kit::refresh(view)]);

    let mut accessories = labels(task);
    accessories.push(kit::note(model::tags(task).next().map(|tag| format!("#{}", kit::short(tag, 40))).unwrap_or_default()));
    let items = array(&task["items"]);
    if !items.is_empty() {
        accessories.push(kit::note(format!("{}/{}", items.iter().filter(|item| ticked(item)).count(), items.len())));
    }
    if screen["view"] != "project" {
        accessories.push(kit::note(model::place(&screen["data"], &task["projectId"])));
    }
    let level = model::PRIORITIES.iter().find(|(value, ..)| *value == model::priority(task) && *value > 0);
    let (name, tint) = icon.or(level.map(|(_, _, color)| ("exclamationmark", *color))).unwrap_or(if done { ("checkmark", "green") } else { ("circle", "secondarytext") });
    Row { id, title, subtitle: &kit::short(notes, 60), icon: kit::icon(name, tint), accessories, actions, ..Row::default() }.build()
}

fn ticked(item: &Value) -> bool {
    item["status"].as_i64().unwrap_or(0) != 0
}

/// Priority and due date.
fn labels(task: &Value) -> Vec<Value> {
    let level = model::PRIORITIES.iter().find(|(value, ..)| *value == model::priority(task) && *value > 0);
    let mut labels: Vec<Value> = level.map(|(_, name, color)| kit::tag(*name, color)).into_iter().collect();
    if let Some(day) = model::due(task) {
        let shown = day.format("%b %-d").to_string();
        labels.push(if day < today() && task["status"].as_i64().unwrap_or(0) == 0 { kit::tag(shown, "red") } else { kit::note(shown) });
    }
    labels
}

/// A row that leads somewhere or tells something.
fn info(id: &str, title: &str, subtitle: &str, icon: (&str, &str), actions: Vec<String>) -> Value {
    Row { id, title, subtitle, icon: kit::icon(icon.0, icon.1), actions, ..Row::default() }.build()
}

fn draw_tasks(screen: &Value, view: &mut View, title: &str) -> Page {
    let (mut children, mut room, mut hidden) = (vec![], kit::ROWS, 0);
    let missing = screen["data"]["missing"].as_u64().unwrap_or(0);
    if missing > 0 {
        let refresh = vec![kit::refresh(view)];
        children.push(info("missing", &format!("{} could not be read", plural(missing, "project")), "Their tasks are not shown. Refresh to try again.", ("warning", "orange"), refresh));
    }
    let (groups, repeated) = (groups(screen), screen["view"] == "tags");
    let empty = groups.iter().all(|group| group.tasks.is_empty()) && screen["view"] != "tags" || groups.is_empty();
    for (index, group) in groups.iter().enumerate() {
        let shown = group.tasks.len().min(room);
        hidden += group.tasks.len() - shown;
        room -= shown;
        let rows: Vec<Value> = group.tasks.iter().take(shown).map(|task| {
            // With two tags a task is in the list twice.
            let id = if repeated { format!("{index}-{}", text(task, "id")) } else { text(task, "id").to_owned() };
            task_row(screen, view, &id, task, group.icon)
        }).collect();
        let mut section = ui::section(&group.title, rows);
        section["props"]["subtitle"] = json!(group.subtitle);
        children.push(section);
    }
    if hidden > 0 {
        let actions = if screen["view"] == "search" { vec![] } else { vec![view.action("Search Tasks", "launch", json!({"command": "search"}))] };
        children.push(info("more", &format!("{} more not shown", plural(hidden as u64, "task")), "Search finds every open task", ("magnifyingglass", "secondarytext"), actions));
    }
    if empty {
        let (title, message) = emptiness(screen);
        let mut actions = vec![];
        if screen["undo"].is_object() {
            actions.push(view.action(&format!("Undo “{}”", kit::short(text(&screen["undo"], "title"), 40)), "reopen", screen["undo"].clone()));
        }
        actions.extend([kit::refresh(view), view.action("Open TickTick Web", "open", WEB)]);
        children.push(ui::empty("List.EmptyView", title, &message, &actions));
    }
    Page::new(kit::short(title, 40), kit::list(children, json!({"searchBarPlaceholder": "Search tasks"})))
}

fn draw_projects(screen: &Value, view: &mut View) -> Page {
    let (data, projects) = (&screen["data"], model::projects(&screen["data"]));
    if projects.is_empty() {
        let actions = [view.action("Create Project", "push", json!({"view": "create-project"})), kit::refresh(view)];
        return Page::new("Projects", kit::nothing("No Projects", "Create a project here or in TickTick.", &actions));
    }
    // Folders in the order of their first project, projects without a folder first.
    let mut folders: Vec<&str> = vec![""];
    for project in &projects {
        let group = text(project, "groupId");
        if !folders.contains(&group) {
            folders.push(group);
        }
    }
    let mut children = vec![];
    for folder in folders {
        let own: Vec<&Value> = projects.iter().copied().filter(|project| text(project, "groupId") == folder).collect();
        let name = array(&data["groups"]).iter().find(|group| text(group, "id") == folder).map(|group| kit::short(text(group, "name"), 100)).filter(|name| !name.is_empty());
        let title = if folder.is_empty() { "Projects".into() } else { name.unwrap_or_else(|| format!("Folder · {}", kit::count(own.len(), "list"))) };
        let rows: Vec<Value> = own.into_iter().take(300).map(|project| {
            let (id, name) = (text(project, "id"), kit::short(text(project, "name"), 100));
            let count = array(&data["tasks"]).iter().filter(|task| task["projectId"] == project["id"]).count();
            let actions = vec![view.action("Open Project", "push", json!({"view": "project", "id": id, "name": name})), kit::refresh(view)];
            let accessories = vec![kit::note(if count > 0 { count.to_string() } else { "Empty".into() })];
            Row { id, title: &name, icon: kit::icon("folder", model::color(project)), accessories, actions, ..Row::default() }.build()
        }).collect();
        if !rows.is_empty() {
            children.push(ui::section(&title, rows));
        }
    }
    Page::new("Projects", kit::list(children, json!({"searchBarPlaceholder": "Search projects"})))
}

fn draw_managed(screen: &Value, view: &mut View) -> Page {
    let projects = model::projects(&screen["data"]);
    if projects.is_empty() {
        return draw_projects(screen, view);
    }
    let rows = projects.into_iter().take(300).map(|project| {
        let (id, name) = (text(project, "id"), kit::short(text(project, "name"), 100));
        let data = json!({"id": id, "name": name});
        let actions = vec![
            view.action("Rename Project", "push", json!({"view": "rename-project", "id": id, "name": name})),
            view.action("Create Project", "push", json!({"view": "create-project"})),
            kit::danger(view, "Archive Project", "archive", data.clone()),
            kit::danger(view, "Delete Project", "delete-project", data),
            kit::refresh(view),
        ];
        let mode = Some(text(project, "viewMode")).filter(|mode| !mode.is_empty()).unwrap_or("list");
        info(id, &name, mode, ("folder", model::color(project)), actions)
    }).collect();
    Page::new("Manage Projects", kit::list(rows, json!({"searchBarPlaceholder": "Search projects"})))
}

fn draw_filters(screen: &Value, view: &mut View) -> Page {
    let filters = &screen["data"]["filters"];
    let refresh = [kit::refresh(view), view.action("Open TickTick Web", "open", WEB)];
    if array(filters).is_empty() {
        let (title, message) = if filters.is_null() {
            ("Smart Lists Not Available", "TickTick did not hand out your smart lists. Its documented access for API tokens does not include them.")
        } else {
            ("No Smart Lists", "Create a filter in TickTick to see it here.")
        };
        return Page::new("Smart Lists", kit::nothing(title, message, &refresh));
    }
    let rows = array(filters).iter().take(300).map(|filter| {
        let (id, name, rule) = (kit::id(&filter["id"]), kit::short(text(filter, "name"), 100), text(filter, "rule"));
        let actions = vec![view.action("Open Smart List", "push", json!({"view": "filter", "name": name, "rule": rule})), kit::refresh(view)];
        info(&id, &name, &kit::short(rule, 100), ("magnifyingglass", "#3b82f6"), actions)
    }).collect();
    Page::new("Smart Lists", kit::list(vec![ui::section("Your Smart Lists", rows)], json!({"searchBarPlaceholder": "Search smart lists"})))
}

fn draw_habits(screen: &Value, view: &mut View) -> Page {
    let habits = array(&screen["habits"]);
    if habits.is_empty() {
        let actions = [view.action("Open TickTick Web", "open", format!("{WEB}/#p/habit")), kit::refresh(view)];
        return Page::new("Habits", kit::nothing("No Habits", "Create habits in TickTick to check them in here.", &actions));
    }
    let rows = habits.iter().take(kit::ROWS).map(|habit| {
        let (done, week, streak) = model::habit(habit, today());
        let name = kit::short(text(habit, "name"), 100);
        let data = json!({"id": habit["id"], "name": name, "goal": habit["goal"], "done": !done});
        let actions = vec![view.action(if done { "Uncheck Today" } else { "Check in Today" }, "habit", data), kit::refresh(view)];
        let accessories = vec![kit::note(week), kit::note(streak.unwrap_or_default())];
        let subtitle = if done { "Done today" } else { "Not done today" };
        let icon = kit::icon(if done { "checkmark" } else { "star" }, model::color(habit));
        Row { id: text(habit, "id"), title: &name, subtitle, icon, accessories, actions, ..Row::default() }.build()
    }).collect();
    Page::new("Habits", kit::list(vec![ui::section(&kit::count(habits.len(), "habit"), rows)], json!({"searchBarPlaceholder": "Search habits"})))
}

fn draw_profile(screen: &Value, view: &mut View) -> Page {
    let (data, profile, stats) = (&screen["data"], &screen["profile"], &screen["stats"]);
    let refresh = vec![kit::refresh(view)];
    let settings = vec![view.action("Open TickTick Settings", "open", format!("{WEB}/#settings/profile"))];
    let mut children = vec![];
    if profile.is_object() {
        let name = Some(kit::short(text(profile, "name"), 100)).filter(|name| !name.is_empty()).unwrap_or("TickTick User".into());
        let mut account = info("account", &name, &kit::short(text(profile, "email"), 200), ("person", "#3b82f6"), refresh.clone());
        if profile["pro"] == true {
            account["props"]["accessories"] = json!([kit::tag("Pro", "yellow")]);
        }
        children.push(ui::section("Account", vec![account]));
    }
    let row = |id: &str, icon: &str, title: String, subtitle: String| info(id, &title, &subtitle, (icon, "secondarytext"), refresh.clone());
    let mut rows = vec![
        row("tasks", "checkmark", kit::count(array(&data["tasks"]).len(), "active task"), String::new()),
        row("projects", "folder", kit::count(model::projects(data).len(), "project"), String::new()),
        row("tags", "star", kit::count(array(&data["tags"]).len(), "tag"), String::new()),
    ];
    if data["filters"].is_array() {
        rows.push(row("filters", "magnifyingglass", kit::count(array(&data["filters"]).len(), "smart list"), String::new()));
    }
    if let Some(done) = stats["completedTasks"].as_u64() {
        rows.push(row("completed", "checkmark", format!("{} completed", plural(done, "task")), String::new()));
    }
    if let Some(score) = stats["score"].as_i64() {
        let level = stats["level"].as_i64().map(|level| format!("Level {level}")).unwrap_or_default();
        rows.push(row("score", "star", format!("Productivity score: {}", kit::grouped(score)), level));
    }
    children.push(ui::section("Overview", rows));
    if !profile.is_object() {
        children.push(info("closed", "No account details", "TickTick did not hand out name and statistics for this API token", ("warning", "secondarytext"), refresh.clone()));
    }
    children.push(info("settings", "Open TickTick Settings", "", ("globe", "secondarytext"), settings));
    Page::new("Profile", kit::list(children, json!({"searchBarPlaceholder": "Search account overview"})))
}

fn draw_timer(screen: &Value, view: &mut View) -> Page {
    let state = &screen["timer"];
    let (phase, label, color, _) = timer::phase(state);
    let running = timer::running(state);
    let act = |view: &mut View, title: &str, verb: &str, with: Value| view.action(title, "timer", json!({"do": verb, "with": with}));
    let mut actions = vec![match (running, phase) {
        (true, _) => act(view, "Pause", "pause", Value::Null),
        (false, "idle") => act(view, "Start Focus Session", "start", Value::Null),
        _ => act(view, "Resume", "resume", Value::Null),
    }];
    actions.push(act(view, "Skip Phase", "skip", Value::Null));
    actions.push(kit::danger(view, "Reset Timer", "timer", json!({"do": "reset"})));
    actions.push(kit::refresh(view));
    let task = kit::short(text(&state["task"], "title"), 100);
    let subtitle = if task.is_empty() { label.to_owned() } else { format!("{label} · {task}") };
    let mut accessories = vec![kit::note(format!("Session {}", timer::sessions(state) + 1))];
    accessories.push(match (running, phase) {
        (true, _) => kit::tag("Running", "green"),
        (false, "idle") => kit::note(""),
        _ => kit::tag("Paused", "secondarytext"),
    });
    accessories.push(match state["saved"].as_bool() {
        Some(true) => kit::tag("Saved in TickTick", "green"),
        Some(false) => kit::tag("Not saved in TickTick", "orange"),
        None => kit::note(""),
    });
    let title = timer::clock(screen["left"].as_i64().unwrap_or(0));
    let clock = Row { id: "timer", title: &title, subtitle: &subtitle, icon: kit::icon("clock", color), accessories, actions, ..Row::default() }.build();
    let phases = timer::PHASES.into_iter().map(|(name, label, color, minutes)| {
        let actions = vec![act(view, "Start", "start", json!(name))];
        let accessories = vec![kit::note(if name == phase { "Current" } else { "" })];
        Row { id: name, title: &format!("{label} — {minutes} min"), icon: kit::icon("circle", color), accessories, actions, ..Row::default() }.build()
    }).collect();
    let mut children = vec![ui::section("Timer", vec![clock]), ui::section("Schedule", phases)];
    let tasks: Vec<Value> = array(&screen["tasks"]).iter().map(|task| {
        let actions = vec![act(view, "Start Pomodoro on This Task", "start", task.clone())];
        info(text(task, "id"), text(task, "title"), "", ("arrow-right", "secondarytext"), actions)
    }).collect();
    if !tasks.is_empty() {
        children.push(ui::section("Focus on a Task", tasks));
    }
    let history = vec![view.action("View Full History in TickTick", "open", format!("{WEB}/#p/focus")), kit::refresh(view)];
    let minutes = timer::sessions(state).saturating_mul(25);
    let focused = match (minutes / 60, minutes % 60) {
        (0, 0) => "Start your first session".into(),
        (0, minutes) => format!("{minutes}m focused with this timer"),
        (hours, minutes) => format!("{hours}h {minutes}m focused with this timer"),
    };
    let sessions = screen["sessions"].as_u64().map_or("Sessions could not be read".into(), |count| format!("{} in TickTick", plural(count, "session")));
    children.push(ui::section("Sessions Today", vec![info("sessions", &sessions, &focused, ("calendar", "secondarytext"), history)]));
    if let Some(trouble) = screen["trouble"].as_str() {
        let refresh = vec![kit::refresh(view)];
        children.push(info("trouble", "Tasks could not be read", trouble, ("warning", "orange"), refresh));
    }
    let mut page = Page::new("Pomodoro", kit::list(children, json!({"searchBarPlaceholder": "Search tasks to focus on"})));
    page.poll = running.then_some(1000);
    page
}

fn draw_task(screen: &Value, view: &mut View) -> Page {
    let (task, data, title) = (&screen["task"], &screen["data"], kit::short(text(&screen["task"], "title"), 200));
    let notes = text(task, "content");
    let mut actions = vec![view.action("Edit Task", "push", screen_for("edit", task))];
    kit::key(view, "e");
    let open = task["status"].as_i64().unwrap_or(0) == 0;
    actions.push(if open { view.action("Complete Task", "complete", target(task)) } else { view.action("Mark as Not Done", "reopen", target(task)) });
    actions.extend([view.action("Open in TickTick", "open", task_url(task)), kit::copy(view, "Copy Title", text(task, "title"), "Title copied")]);
    if !notes.trim().is_empty() {
        actions.push(kit::copy(view, "Copy Notes", notes, "Notes copied"));
    }
    actions.extend([kit::danger(view, "Delete Task", "delete", target(task)), kit::refresh(view)]);
    let mut accessories = labels(task);
    accessories.push(kit::note(model::place(data, &task["projectId"])));
    let icon = if open { ("circle", "secondarytext") } else { ("checkmark", "green") };
    let mut details = vec![Row { id: "task", title: &title, subtitle: &kit::short(notes, 300), icon: kit::icon(icon.0, icon.1), accessories, actions, ..Row::default() }.build()];
    let tags: Vec<String> = model::tags(task).take(50).map(|tag| kit::short(tag, 60)).collect();
    if !tags.is_empty() {
        details.push(info("tags", "Tags", &tags.join(", "), ("star", "secondarytext"), vec![kit::refresh(view)]));
    }
    let mut children = vec![ui::section("Details", details)];

    let items = array(&task["items"]);
    if !items.is_empty() {
        let rows = items.iter().take(200).enumerate().map(|(index, item)| {
            let on = ticked(item);
            let actions = vec![view.action(if on { "Mark Incomplete" } else { "Mark Complete" }, "tick", json!({"id": item["id"], "on": !on}))];
            let icon = if on { ("checkmark", "green") } else { ("circle", "secondarytext") };
            info(&format!("item-{index}"), text(item, "title"), "", icon, actions)
        }).collect();
        children.push(ui::section(&format!("Checklist · {}/{}", items.iter().filter(|item| ticked(item)).count(), items.len()), rows));
    }

    let comments = array(&screen["comments"]);
    let mut rows: Vec<Value> = comments.iter().take(kit::ROWS).enumerate().map(|(index, comment)| {
        let words = text(comment, "title");
        let actions = vec![kit::copy(view, "Copy Comment", words, "Comment copied"), kit::danger(view, "Delete Comment", "uncomment", json!({"id": comment["id"], "words": kit::short(words, 100)}))];
        let time = model::moment(text(comment, "createdTime")).map(|at| at.format("%b %-d, %H:%M").to_string()).unwrap_or_default();
        info(&format!("comment-{index}"), &kit::short(words, 300), &time, ("document", "secondarytext"), actions)
    }).collect();
    let title_of = if screen["comments"].is_null() { "Comments could not be read".into() } else { format!("Comments · {}", comments.len()) };
    rows.push(info("comment", "Add Comment from Clipboard", "", ("plus", "secondarytext"), vec![view.action("Paste Clipboard as Comment", "comment", Value::Null), kit::refresh(view)]));
    children.push(ui::section(&title_of, rows));

    let others: Vec<Value> = model::places(data).into_iter().filter(|place| place[0] != task["projectId"]).take(15).map(|place| {
        let name = place[1].as_str().unwrap_or_default();
        let actions = vec![view.action(&format!("Move to {name}"), "move", json!({"id": place[0], "name": name}))];
        info(&format!("move-{}", place[0].as_str().unwrap_or_default()), name, "", ("arrow-right", "secondarytext"), actions)
    }).collect();
    if !others.is_empty() {
        children.push(ui::section("Move to Project", others));
    }
    Page::new(kit::short(&title, 32), kit::list(children, json!({"searchBarPlaceholder": "Filter details"})))
}

/// The form for a new task and for an old one.
fn draw_form(screen: &Value, view: &mut View) -> Page {
    let (task, data) = (&screen["task"], &screen["data"]);
    let old = screen["view"] == "edit";
    let mut places = model::places(data);
    if old && !places.iter().any(|place| place[0] == task["projectId"]) {
        places.insert(0, json!([task["projectId"], "Current Project"]));
    }
    let place = if old { task["projectId"].clone() } else { places.first().map(|place| place[0].clone()).unwrap_or_default() };
    let priorities: Vec<Value> = model::PRIORITIES.iter().map(|(value, name, _)| json!([value.to_string(), name])).collect();
    let tags = model::tags(task).collect::<Vec<_>>().join(", ");
    let day = model::due(task).map(|day| day.to_string());
    let mut children = vec![
        kit::field("TextField", "title", "Task", screen, json!(text(task, "title")), json!({"placeholder": "What needs to be done?", "autoFocus": true})),
        kit::field("TextArea", "content", "Notes", screen, json!(text(task, "content")), json!({"placeholder": "Optional description"})),
        kit::field("Dropdown", "projectId", "Project", screen, place, json!({"options": places})),
        kit::field("Dropdown", "priority", "Priority", screen, json!(model::priority(task).to_string()), json!({"options": priorities})),
        kit::field("DatePicker", "dueDate", "Due Date", screen, json!(day), json!({"type": "date", "placeholder": "YYYY-MM-DD"})),
        kit::field("TextField", "tags", "Tags", screen, json!(tags), json!({"placeholder": "work, urgent (separated by commas)"})),
    ];
    let known: Vec<&str> = array(&data["tags"]).iter().filter_map(Value::as_str).take(100).collect();
    if !known.is_empty() {
        children.push(ui::node("Form.Description", json!({"title": "Your Tags", "text": known.join(", ")}), vec![]));
    }
    if old {
        let save = view.submit("Save Changes", "save", Value::Null);
        return Page::new("Edit Task", kit::form(children, vec![save]));
    }
    let create = view.submit("Create Task", "create", Value::Null);
    Page::new("Create Task", kit::form(children, vec![create]))
}

fn draw_project_form(screen: &Value, view: &mut View) -> Page {
    let name = |value: &str| kit::field("TextField", "name", "Name", screen, json!(value), json!({"placeholder": "Project name", "autoFocus": true}));
    if screen["view"] == "rename-project" {
        let old = text(screen, "name");
        let fields = vec![name(old)];
        let save = view.submit("Rename Project", "rename-project", Value::Null);
        return Page::new(format!("Rename {}", kit::short(old, 24)), kit::form(fields, vec![save]));
    }
    let fields = vec![name(""), kit::field("TextField", "color", "Color", screen, json!(NEW_COLOR), json!({"placeholder": NEW_COLOR}))];
    let save = view.submit("Create Project", "create-project", Value::Null);
    Page::new("New Project", kit::form(fields, vec![save]))
}

impl TickTick {
    /// Reads the timer, and what the timer page shows besides it unless only a second went by.
    async fn load_timer(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.client.check()?;
        let moved = advance(ctx, &self.client).await?;
        if moved {
            tray::wake();
        }
        if screen["polling"] != true || moved {
            let morning = model::midnight(today()).unwrap_or_else(Local::now);
            let (data, sessions) = tokio::join!(self.client.sync(screen["forced"] == true), self.client.sessions(morning));
            match data {
                Ok(data) => {
                    screen["tasks"] = array(&data["tasks"]).iter().filter(|task| !text(task, "dueDate").is_empty()).take(20).map(target).collect();
                    screen["trouble"] = Value::Null;
                }
                // A wrong token is worth a page of its own; without a network the timer still runs.
                Err(fault) if fault.settings => return Err(fault),
                Err(fault) => screen["trouble"] = json!(fault.message),
            }
            screen["sessions"] = json!(sessions.ok());
        }
        self.clock(ctx, screen).await
    }

    async fn clock(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let state = sdk::read_store(ctx, TIMER).await?;
        screen["left"] = json!(timer::remaining(&state, now()));
        screen["timer"] = state;
        Ok(())
    }

    /// Reads one task again. It may have been moved since the screen was opened.
    async fn load_task(&self, screen: &mut Value) -> Result<(), Fault> {
        let id = text(&screen["task"], "id").to_owned();
        let data = self.client.sync(screen["forced"] == true).await;
        let place = data.as_ref().ok().and_then(|data| array(&data["tasks"]).iter().find(|task| text(task, "id") == id)).map(|task| task["projectId"].clone());
        let project = place.unwrap_or(screen["task"]["projectId"].clone());
        let project = project.as_str().unwrap_or_default();
        screen["data"] = data.unwrap_or_default();
        let comments = async {
            // The form does not show them.
            if screen["view"] == "task" { self.client.comments(project, &id).await.ok() } else { None }
        };
        let (task, comments) = tokio::join!(self.client.task(project, &id), comments);
        let mut task = task?;
        if text(&task, "id") != id {
            return Err(Fault::titled("Unreadable Answer", "TickTick did not send this task. Try again later."));
        }
        task["projectId"] = json!(project);
        screen["task"] = task;
        screen["comments"] = json!(comments.map(|comments| kit::objects(&comments)));
        Ok(())
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let mut task = match model::entries(payload, &Value::Null) {
            Ok(task) => task,
            Err(errors) => return Err(kit::invalid(screen, payload, &errors)),
        };
        let project = kit::entered(payload, "projectId");
        if project.is_empty() {
            return Err(kit::invalid(screen, payload, &[("projectId", "TickTick did not say which project is the inbox. Choose a project.".into())]));
        }
        kit::typed(screen, payload);
        if !kit::sendable(ctx, screen).await? {
            return Ok(After::Redraw);
        }
        task["projectId"] = json!(project);
        let result = self.client.create(task.clone()).await;
        let made = kit::sent(screen, result)?;
        let title = text(&task, "title").to_owned();
        *screen = json!({"view": "added", "task": {"id": made["id"], "projectId": made["projectId"].as_str().unwrap_or(project), "title": title}});
        tray::wake();
        Ok(After::Said("Task Added".into(), title))
    }

    async fn save(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let changes = match model::entries(payload, &screen["task"]) {
            Ok(changes) => changes,
            Err(errors) => return Err(kit::invalid(screen, payload, &errors)),
        };
        kit::typed(screen, payload);
        let (id, mut project) = (text(&screen["task"], "id").to_owned(), text(&screen["task"], "projectId").to_owned());
        let place = kit::entered(payload, "projectId");
        let moved = !place.is_empty() && place != project;
        if !moved && changes.as_object().is_some_and(|changes| changes.is_empty()) {
            return Ok(After::Done("Nothing Changed".into(), String::new()));
        }
        if moved {
            // An update cannot move a task, so this comes first.
            self.client.move_to(&project, place, &id).await?;
            project = place.to_owned();
            screen["task"]["projectId"] = json!(place);
        }
        if changes.as_object().is_some_and(|changes| !changes.is_empty()) {
            self.client.update(&project, &id, changes).await.map_err(|fault| Fault {
                message: if moved { format!("The task was moved, but the other changes failed. {}", fault.message) } else { fault.message.clone() },
                ..fault
            })?;
        }
        Ok(After::Done("Task Updated".into(), kit::short(kit::entered(payload, "title"), 100)))
    }

    async fn project_form(&self, ctx: &ExtensionContext, verb: &str, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (name, color) = (ui::clean_line(kit::entered(payload, "name"), 300), kit::entered(payload, "color"));
        let color = if color.is_empty() { NEW_COLOR } else { color };
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".into()));
        }
        if !model::hex(color) {
            errors.push(("color", "Write the color like #4A90E2".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        if verb == "rename-project" {
            self.client.update_project(text(screen, "id"), json!({"name": name})).await?;
            return Ok(After::Done("Project Renamed".into(), name));
        }
        if !kit::sendable(ctx, screen).await? {
            return Ok(After::Redraw);
        }
        let result = self.client.create_project(&name, color).await;
        kit::sent(screen, result)?;
        Ok(After::Done("Project Created".into(), name))
    }

    async fn remove_project(&self, ctx: &ExtensionContext, verb: &str, data: &Value) -> Result<After, Fault> {
        let (id, name) = (text(data, "id"), text(data, "name"));
        if verb == "delete-project" {
            if !kit::confirm(ctx, &format!("Delete “{name}”?"), "The project and its tasks are deleted in TickTick. This cannot be undone here.", "Delete").await? {
                return Ok(After::Redraw);
            }
            self.client.delete_project(id).await?;
            return Ok(After::Changed("Project Deleted".into(), name.into()));
        }
        if !kit::confirm(ctx, &format!("Archive “{name}”?"), "The project and its tasks disappear from the lists. TickTick can bring it back.", "Archive").await? {
            return Ok(After::Redraw);
        }
        self.client.update_project(id, json!({"closed": true})).await?;
        // TickTick does not document this field, so look whether it had an effect.
        let data = self.client.sync(true).await?;
        if model::projects(&data).iter().any(|project| text(project, "id") == id) {
            return Err(Fault::titled("Not Archived", "TickTick took the request, but the project is still open. Archive it in TickTick instead."));
        }
        Ok(After::Changed("Project Archived".into(), name.into()))
    }

    async fn use_timer(&self, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let verb = text(data, "do").to_owned();
        // The time was up in the same moment. Then the button meant the phase that is over.
        if advance(ctx, &self.client).await? && verb != "reset" && verb != "start" {
            return Ok(After::Reload);
        }
        let with = data["with"].clone();
        kit::change(ctx, TIMER, move |state| {
            timer::act(state, &verb, &with, now());
            Ok(())
        })
        .await?;
        self.clock(ctx, screen).await?;
        tray::wake();
        Ok(After::Redraw)
    }
}

impl App for TickTick {
    fn home(&self, payload: &Value) -> Value {
        let title = text(&payload["argumentValues"], "title").trim();
        // A command that is opened reads everything anew.
        json!({"view": self.command, "forced": true, "server": self.command == "search", "task": {"title": title}})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let fresh = screen["forced"] == true;
        match text(screen, "view") {
            "pomodoro" => return self.load_timer(ctx, screen).await,
            "task" | "edit" => return self.load_task(screen).await,
            "added" | "create-project" | "rename-project" => return Ok(()),
            // Typing looks through what is already here.
            "search" if screen["searching"] == true && screen["data"].is_object() => return Ok(()),
            "habits" => {
                let days: Vec<i64> = (0..7).map(|ago| model::stamp(model::after(today(), -ago))).collect();
                screen["habits"] = json!(self.client.habits(&days).await?);
                return Ok(());
            }
            "completed" | "filter" => {
                let rule = text(screen, "rule").to_owned();
                let found = async {
                    match screen["view"] == "completed" {
                        true => self.client.completed().await,
                        // Without a rule nothing fits.
                        false if rule.is_empty() => Ok(vec![]),
                        false => self.client.filter(&rule).await,
                    }
                };
                // The other data only adds the names of the projects.
                let (found, data) = tokio::join!(found, self.client.sync(fresh));
                screen["found"] = json!(found?);
                screen["data"] = data.unwrap_or_default();
                screen["data"]["missing"] = json!(0);
                return Ok(());
            }
            "profile" => {
                let (data, account) = tokio::join!(self.client.sync(fresh), self.client.account());
                screen["data"] = data?;
                (screen["profile"], screen["stats"]) = account;
                return Ok(());
            }
            _ => {}
        }
        screen["data"] = self.client.sync(fresh).await?;
        if screen["view"] == "inbox" && text(&screen["data"], "inbox").is_empty() && screen["data"]["inboxKnown"] != true {
            return Err(Fault::titled("Inbox Not Found", "TickTick did not say which project is the inbox. Try again later."));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let title = match text(screen, "view") {
            "pomodoro" => return draw_timer(screen, view),
            "projects" => return draw_projects(screen, view),
            "manage-projects" => return draw_managed(screen, view),
            "filters" => return draw_filters(screen, view),
            "habits" => return draw_habits(screen, view),
            "profile" => return draw_profile(screen, view),
            "task" => return draw_task(screen, view),
            "edit" | "quick-add" => return draw_form(screen, view),
            "create-project" | "rename-project" => return draw_project_form(screen, view),
            "added" => {
                let task = &screen["task"];
                let mut actions = vec![view.action("Add Another Task", "another", Value::Null)];
                if !text(task, "id").is_empty() {
                    actions.push(view.action("View Task Details", "push", screen_for("task", task)));
                    actions.push(view.action("Open in TickTick", "open", task_url(task)));
                }
                return Page::new("Task Added", kit::nothing("Task Added", &kit::short(text(task, "title"), 200), &actions));
            }
            "today" => "Today",
            "inbox" => "Inbox",
            "next7days" => "Next 7 Days",
            "overdue" => "Overdue",
            "search" => "Search Tasks",
            "tags" => "Tags",
            "eisenhower" => "Eisenhower Matrix",
            "completed" => "Completed",
            _ => text(screen, "name"),
        };
        draw_tasks(screen, view, title)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (project, id, title) = (text(&data, "projectId"), text(&data, "id"), text(&data, "title").to_owned());
        let inside = screen["view"] == "task";
        match verb {
            "complete" => {
                self.client.complete(project, id).await?;
                tray::wake();
                if inside {
                    return Ok(After::Done("Task Completed".into(), title));
                }
                screen["undo"] = data;
                Ok(After::Changed("Task Completed".into(), title))
            }
            "reopen" => {
                self.client.update(project, id, json!({"status": 0})).await?;
                screen["undo"] = Value::Null;
                Ok(After::Changed("Task Restored".into(), title))
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete Task?", &format!("“{title}” is deleted in TickTick."), "Delete").await? {
                    return Ok(After::Redraw);
                }
                self.client.delete(project, id).await?;
                Ok(if inside { After::Done("Task Deleted".into(), title) } else { After::Changed("Task Deleted".into(), title) })
            }
            "move" => {
                let task = &screen["task"];
                let name = text(&data, "name");
                self.client.move_to(text(task, "projectId"), id, text(task, "id")).await?;
                screen["task"]["projectId"] = json!(id);
                Ok(After::Changed("Task Moved".into(), name.into()))
            }
            "tick" => {
                let (project, task) = (text(&screen["task"], "projectId").to_owned(), text(&screen["task"], "id").to_owned());
                // The whole checklist is sent, so it has to be the current one.
                let mut items = kit::objects(&self.client.task(&project, &task).await?["items"]);
                let item = items.iter_mut().find(|item| item["id"] == data["id"]).ok_or("This entry is no longer in the checklist. Refresh to see the current one.")?;
                item["status"] = json!(i64::from(data["on"] == true));
                self.client.update(&project, &task, json!({"items": items})).await?;
                Ok(After::Changed("Checklist Updated".into(), String::new()))
            }
            "comment" => {
                let words = kit::clipboard(ctx).await?;
                if words.is_empty() {
                    return Err(Fault::titled("Clipboard Is Empty", "Copy the text of the comment first"));
                }
                if !kit::sendable(ctx, screen).await? {
                    return Ok(After::Redraw);
                }
                let result = self.client.comment(text(&screen["task"], "projectId"), text(&screen["task"], "id"), &words).await;
                kit::sent(screen, result)?;
                Ok(After::Changed("Comment Added".into(), kit::short(&words, 60)))
            }
            "uncomment" => {
                if !kit::confirm(ctx, "Delete Comment?", text(&data, "words"), "Delete").await? {
                    return Ok(After::Redraw);
                }
                self.client.uncomment(text(&screen["task"], "projectId"), text(&screen["task"], "id"), &kit::id(&data["id"])).await?;
                Ok(After::Changed("Comment Deleted".into(), String::new()))
            }
            "habit" => {
                let done = data["done"] == true;
                let goal = data["goal"].as_f64().filter(|goal| *goal > 0.0).unwrap_or(1.0);
                self.client.check_habit(id, model::stamp(today()), goal, done).await?;
                Ok(After::Changed(if done { "Habit Checked In" } else { "Habit Unchecked" }.into(), text(&data, "name").into()))
            }
            "another" => {
                *screen = json!({"view": "quick-add"});
                Ok(After::Reload)
            }
            "create" => self.create(ctx, payload, screen).await,
            "save" => self.save(payload, screen).await,
            "create-project" | "rename-project" => self.project_form(ctx, verb, payload, screen).await,
            "archive" | "delete-project" => self.remove_project(ctx, verb, &data).await,
            "timer" => self.use_timer(ctx, &data, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

/// Timer and task counts. While it is shown it also does the background check.
pub struct Status;

impl Source for Status {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "TickTick";
    const EVERY: Duration = Duration::from_secs(60);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let client = Client::new(preferences);
        advance(ctx, &client).await?;
        let checked = sdk::read_store(ctx, ALERTS).await?["checked"].as_i64().unwrap_or(0);
        let due = now().saturating_sub(checked) >= CHECK_EVERY || checked > now();
        let trouble = if due && preferences["enableAlerts"] != false { check(ctx, &client, preferences).await.err() } else { None };
        let (state, store) = (sdk::read_store(ctx, TIMER).await?, sdk::read_store(ctx, ALERTS).await?);
        Ok(menu(&state, &store, trouble))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        match data["open"].as_str() {
            Some(command) => kit::launch(ctx, command, json!({})).await,
            None => ui::open_url(ctx, WEB).await.map(|_| ()),
        }
    }
}

fn menu(state: &Value, store: &Value, trouble: Option<Fault>) -> Menu {
    let (phase, ..) = timer::phase(state);
    let clock = timer::clock(timer::remaining(state, now()));
    let running = timer::running(state);
    let alerts = array(&store["alerts"]);
    let count = |name: &str| store[name].as_u64().unwrap_or(0);
    let (overdue, urgent) = (count("overdue"), count("urgent"));
    let title = match alerts.last() {
        _ if running => format!("{} {clock}", if phase == "work" { "🍅" } else { "☕" }),
        _ if phase != "idle" => format!("⏸ {clock}"),
        Some(alert) => kit::short(text(alert, "title"), 20),
        None if overdue > 0 => format!("⚠️ {overdue} overdue"),
        None if urgent > 0 => format!("🔴 {urgent} urgent"),
        None => "TickTick".into(),
    };
    let mut menu = Menu::named(&title, "TickTick");
    if phase != "idle" {
        let name = if phase == "work" { "Focus" } else { "Break" };
        menu.action(&format!("{name}: {clock} · {}", if running { "updated every minute" } else { "paused" }), json!({"open": "pomodoro"}));
    }
    for alert in alerts.iter().rev().take(3).rev() {
        menu.label(&format!("{} · {}", text(alert, "title"), text(alert, "message")));
    }
    if overdue > 0 {
        menu.action(&plural(overdue, "overdue task"), json!({"open": "overdue"}));
    }
    if urgent > 0 {
        menu.action(&plural(urgent, "high-priority task"), json!({"open": "today"}));
    }
    if let Some(fault) = trouble {
        menu.label(&fault.message);
    }
    menu.separator();
    for (title, command) in [("Today", "today"), ("Inbox", "inbox"), ("Quick Add", "quick-add"), ("Pomodoro", "pomodoro")] {
        menu.action(title, json!({"open": command}));
    }
    menu.separator();
    menu.action("Open TickTick Web", json!({}));
    menu
}

async fn disconnect(ctx: &ExtensionContext) -> CoreResult {
    let message = "The timer, the alerts and the menu bar item are removed from this computer. The API token stays in the settings of the extension until you delete it there; they open next.";
    if !kit::confirm(ctx, "Disconnect TickTick?", message, "Disconnect").await? {
        return Ok(sdk::unchanged());
    }
    // It keeps a copy of the token.
    tray::remove(ctx, Status::KEY).await?;
    for store in [TIMER, ALERTS] {
        kit::change(ctx, store, |store| {
            *store = json!({});
            Ok(())
        })
        .await?;
    }
    Client::forget().await;
    kit::open_settings(ctx).await?;
    Ok(sdk::no_view("Disconnected. Now delete the API token in the settings."))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let client = Client::new(preferences);
    if !matches!(command, "menu-bar" | "background-check" | "logout") {
        let app = TickTick { client, command: command.into() };
        let reply = kit::serve(&app, ctx, op, payload, state).await?;
        if matches!(op, "extension:run-command" | "extension:refresh-session") {
            return flush(ctx, reply).await;
        }
        return Ok(reply);
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if command == "logout" {
        return disconnect(ctx).await;
    }
    client.check()?;
    if command == "menu-bar" {
        let mut kept = json!({});
        for name in ["apiToken", "enableAlerts", "alertOverdue", "alertUrgent"] {
            kept[name] = preferences[name].clone();
        }
        return tray::enable::<Status>(ctx, kept).await;
    }
    if preferences["enableAlerts"] == false {
        return Ok(sdk::no_view("Alerts are turned off in the settings of the extension"));
    }
    advance(ctx, &client).await?;
    let (overdue, urgent) = check(ctx, &client, preferences).await?;
    tray::wake();
    let found: Vec<String> = [(overdue, "overdue task"), (urgent, "urgent task")].into_iter().filter(|(count, _)| *count > 0).map(|(count, word)| plural(count, word)).collect();
    Ok(sdk::no_view(&if found.is_empty() { "No overdue or urgent tasks".into() } else { found.join(", ") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_are_kept_once_and_not_forever() {
        let mut store = json!({"alerts": "junk"});
        for number in [1, 1, 2] {
            push_alert(&mut store, &format!("A{number}"), "m", false);
        }
        assert_eq!(array(&store["alerts"]).len(), 2);
        for number in 0..20 {
            push_alert(&mut store, &format!("B{number}"), "m", true);
        }
        let alerts = array(&store["alerts"]);
        assert_eq!((alerts.len(), &alerts[9]["title"]), (10, &json!("B19")));
    }

    #[test]
    fn the_menu_shows_the_most_important_thing() {
        let mut state = json!({});
        let title = |state: &Value, store: Value| menu(state, &store, None).title;
        assert_eq!(title(&state, json!({})), "TickTick");
        assert_eq!(title(&state, json!({"overdue": 2, "urgent": 1})), "⚠️ 2 overdue");
        assert_eq!(title(&state, json!({"urgent": 1})), "🔴 1 urgent");
        assert_eq!(title(&state, json!({"overdue": 2, "alerts": [{"title": "🍅 Focus Session Done, and more"}]})), "🍅 Focus Session Done…");
        timer::act(&mut state, "start", &json!("short_break"), now());
        assert_eq!(title(&state, json!({"overdue": 2})), "☕ 05:00");
        timer::act(&mut state, "pause", &Value::Null, now());
        assert!(title(&state, json!({})).starts_with("⏸ 0"));
    }

    #[test]
    fn addresses_cannot_be_left() {
        assert_eq!(task_url(&json!({"projectId": "a/../b", "id": "c#d"})), "https://ticktick.com/webapp/#p/a%2F..%2Fb/tasks/c%23d");
    }
}
