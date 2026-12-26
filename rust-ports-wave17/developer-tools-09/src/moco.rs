//! Working time in MOCO: projects, today's activities, timers and a menu bar item.
mod api;
mod menu;

use crate::kit::{self, fact, text, After, App, Fault, Page, Row, View};
use api::{clock, running, spent, Moco};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::{sync::Mutex, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub use menu::Bar;

/// Marks of projects and tasks, the order of favorites and how the menu looks. No key.
const STORE: &str = "moco";
const FAVORITE: &str = "favorite";
const HIDDEN: &str = "hidden";
const LAYOUTS: [(&str, &str); 3] = [("inline", "Inline"), ("submenu", "Submenu"), (HIDDEN, "Hidden")];

/// "favorite", "hidden" or nothing.
fn marks<'a>(saved: &'a Value, what: &str, id: &Value) -> &'a str {
    text(&saved[what], &id.to_string())
}

/// Saves a mark; an empty one removes it.
async fn mark(ctx: &ExtensionContext, what: &str, id: &Value, to: &str) -> Result<Value, Fault> {
    let (what, id, to) = (if what == "tasks" { "tasks" } else { "projects" }, id.to_string(), to.to_owned());
    let saved = kit::change(ctx, STORE, move |store| {
        let mut all = store[what].as_object().cloned().unwrap_or_default();
        if to.is_empty() {
            all.remove(&id);
        } else {
            all.insert(id, json!(to));
        }
        store[what] = json!(all);
        Ok(store.clone())
    });
    let saved = saved.await?;
    crate::tray::wake();
    Ok(saved)
}

/// Favorite tasks with their projects, in the saved order. New ones come last.
fn order<'a>(projects: &[&'a Value], saved: &Value) -> Vec<(&'a Value, &'a Value)> {
    let saved_order = kit::array(&saved["order"]);
    let pairs = projects.iter().flat_map(|project| kit::array(&project["tasks"]).iter().map(move |task| (*project, task)));
    let mut found: Vec<_> = pairs.filter(|(_, task)| marks(saved, "tasks", &task["id"]) == FAVORITE).collect();
    found.sort_by_key(|(_, task)| saved_order.iter().position(|id| *id == task["id"]).unwrap_or(usize::MAX));
    found
}

/// What the menu wants the tools window to show. The app does not hand data to a command, so it
/// waits here for the window that opens next.
static OFFER: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

fn offer(data: Value) {
    *OFFER.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), data));
}

fn tool(name: &str, extra: Value) -> Value {
    match name {
        "favorites" | "tasks" => kit::with(kit::listing(name, Value::Null), extra),
        "layout" => json!({"kind": "layout"}),
        _ => json!({"kind": "tools"}),
    }
}

/// The date a DatePicker sends: a day, or a moment that is shown as a day of this computer.
fn day(raw: &str) -> Option<NaiveDate> {
    let moment = DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Local).date_naive());
    moment.ok().or_else(|| NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok())
}

struct Screens<'a> {
    command: &'a str,
    moco: Moco,
}

/// The screens that follow a saved form: the one below, or today's activities when there is none.
fn after(screen: &Value, title: &str, message: String) -> Result<After, Fault> {
    crate::tray::wake();
    if screen["root"] == true {
        return Ok(After::Next(json!({"kind": "activities", "live": true, "root": true}), title.into(), message));
    }
    kit::done(title, message)
}

fn starter(project: &Value, task: &Value) -> Value {
    json!({"kind": "start", "task": {"id": task["id"], "name": task["name"], "project": project["id"], "path": format!("{} / {}", text(project, "name"), text(task, "name"))}})
}

impl Screens<'_> {
    /// Books the time of the form, or starts a timer when none was typed.
    async fn book(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let mut errors = vec![];
        let given = |id: &str| kit::given(payload, id);
        let (project, task) = match &screen["task"] {
            Value::Null => (given("project").parse().ok(), given("task").parse().ok()),
            task => (task["project"].as_u64(), task["id"].as_u64()),
        };
        if screen["task"].is_null() {
            screen["chosen"] = json!(project);
        }
        if project.is_none() {
            errors.push(("project", "Choose a project".to_owned()));
        }
        // After another project was chosen, a task of the one before may still be selected.
        let own = |task: &u64| !screen["task"].is_null() || self.chosen(screen).is_some_and(|project| kit::array(&project["tasks"]).iter().any(|t| t["id"] == *task));
        let task = task.filter(own);
        if project.is_some() && task.is_none() {
            errors.push(("task", "Choose a task".into()));
        }
        let description = given("description").to_owned();
        if description.is_empty() {
            errors.push(("description", "Describe what you are doing".into()));
        }
        let date = if given("date").is_empty() { Some(api::today()) } else { day(given("date")) };
        if date.is_none() {
            errors.push(("date", "Choose a date".into()));
        }
        let hours = given("hours");
        let seconds = api::duration(hours).filter(|n| *n > 0);
        if !hours.is_empty() && seconds.is_none() {
            errors.push(("hours", "Use h:mm or hours with a fraction, for example 1:30 or 1.5. Leave it empty to start a timer".into()));
        } else if hours.is_empty() && date.is_some_and(|date| date != api::today()) {
            errors.push(("hours", "A timer can only run today. Enter the hours for another day".into()));
        }
        let (Some(project), Some(task), Some(date), true) = (project, task, date, errors.is_empty()) else {
            return Err(kit::invalid(screen, payload, &errors));
        };
        kit::typed(screen, payload);
        self.moco.book(project, task, &description, date, seconds).await?;
        match seconds {
            Some(seconds) => after(screen, "Work Logged", format!("{} hours on {date}", clock(seconds))),
            None => after(screen, "Timer Started", ui::clean_line(&description, 200)),
        }
    }

    /// The project chosen in the form for a new activity.
    fn chosen<'v>(&self, screen: &'v Value) -> Option<&'v Value> {
        kit::array(&screen["projects"]).iter().find(|project| project["id"] == screen["chosen"])
    }

    /// Saves an activity. A running timer whose time changes is stopped, changed and started again.
    async fn save(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = screen["activity"]["id"].as_u64().ok_or("There is no activity to save.")?;
        let mut errors = vec![];
        let description = kit::given(payload, "description").to_owned();
        if description.is_empty() {
            errors.push(("description", "Describe what you are doing".to_owned()));
        }
        // An untouched time is not sent: the form shows minutes, MOCO counts seconds.
        let time = kit::given(payload, "time");
        let (touched, seconds) = (time != text(screen, "time"), api::duration(time));
        if touched && seconds.is_none() {
            errors.push(("time", "Use h:mm or hours with a fraction, for example 1:30 or 1.5".into()));
        }
        let date = day(kit::given(payload, "date")).map(|date| date.to_string()).filter(|date| *date != text(&screen["activity"], "date"));
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        // The timer may have been stopped or started elsewhere since the form was opened.
        let running = running(&self.moco.one(id).await?);
        if running && date.is_some() {
            return Err(Fault::titled("The Timer Is Running", "A running timer belongs to its day. Stop it first, then move the activity."));
        }
        let mut body = json!({"description": description});
        if let Some(date) = date {
            body["date"] = json!(date);
        }
        let Some(seconds) = seconds.filter(|_| touched) else {
            self.moco.edit(id, body).await?;
            return after(screen, "Activity Updated", String::new());
        };
        body["seconds"] = json!(seconds);
        if running {
            self.moco.timer(id, false).await.map_err(|fault| Fault::titled("Nothing Was Saved", format!("The timer could not be stopped to change its time. {}", fault.message)))?;
        }
        let edited = self.moco.edit(id, body).await;
        let started = if running { self.moco.timer(id, true).await } else { Ok(()) };
        let again = "Continue it in today's activities.";
        match (edited, started) {
            (Ok(()), Ok(())) => after(screen, "Activity Updated", format!("{} hours", clock(seconds))),
            (Err(fault), Ok(())) => Err(fault),
            (Ok(()), Err(fault)) => Err(Fault::titled("Time Saved, but the Timer Is Stopped", format!("{again} {}", fault.message))),
            (Err(edit), Err(start)) => Err(Fault::titled("Not Saved, and the Timer Is Stopped", format!("{again} {} {}", edit.message, start.message))),
        }
    }

    async fn delete(&self, ctx: &ExtensionContext, id: u64) -> Result<After, Fault> {
        // Ask about what is there now, not about what the list showed a while ago.
        let activity = self.moco.one(id).await?;
        if running(&activity) {
            return Err(Fault::titled("The Timer Is Running", "Stop it before you delete the activity."));
        }
        let message = format!("{}\n{} on {}\n{}\n\nMOCO cannot restore a deleted activity.", api::path(&activity), clock(spent(&activity, Utc::now())), text(&activity, "date"), text(&activity, "description"));
        if !kit::confirm(ctx, "Delete This Activity?", &message, "Delete").await? {
            return Ok(After::Stay);
        }
        self.moco.delete(id).await?;
        crate::tray::wake();
        kit::changed("Activity Deleted", api::path(&activity))
    }

    /// Writes a new order of the favorites and remembers the one before for "Undo".
    async fn arrange(&self, ctx: &ExtensionContext, screen: &mut Value, data: &Value) -> Result<After, Fault> {
        let undo = data["undo"] == true;
        let ids: Vec<Value> = {
            let projects: Vec<&Value> = kit::array(&screen["projects"]).iter().collect();
            order(&projects, &screen["saved"]).iter().map(|(_, task)| task["id"].clone()).collect()
        };
        let mut steps = kit::array(&screen["undo"]).to_vec();
        let (label, wanted, removed, back) = if undo {
            let Some(step) = steps.pop() else { return Ok(After::Redraw) };
            (format!("Undone: {}", text(&step, "label")), kit::array(&step["order"]).to_vec(), Value::Null, step["removed"].clone())
        } else {
            let Some(at) = ids.iter().position(|id| *id == data["id"]) else { return Ok(After::Reload) };
            let mut wanted = ids.clone();
            let (name, moved) = (text(data, "name"), wanted.remove(at));
            let last = wanted.len();
            let to = match text(data, "to") {
                "up" => Some(at.saturating_sub(1)),
                "down" => Some((at + 1).min(last)),
                "top" => Some(0),
                "bottom" => Some(last),
                _ => None,
            };
            match to {
                Some(to) => {
                    wanted.insert(to, moved);
                    (format!("Moved “{name}”"), wanted, Value::Null, Value::Null)
                }
                None => (format!("Removed “{name}”"), wanted, moved, Value::Null),
            }
        };
        if !undo {
            steps.push(json!({"label": label, "order": ids, "removed": removed}));
            let extra = steps.len().saturating_sub(50);
            steps.drain(..extra);
        }
        let saved = kit::change(ctx, STORE, move |store| {
            let mut tasks = store["tasks"].as_object().cloned().unwrap_or_default();
            if !removed.is_null() {
                tasks.remove(&removed.to_string());
            }
            if !back.is_null() {
                tasks.insert(back.to_string(), json!(FAVORITE));
            }
            // Favorites that are not in the list now, such as closed tasks, keep a place at the end.
            let rest: Vec<Value> = kit::array(&store["order"]).iter().filter(|id| !wanted.contains(id)).cloned().collect();
            store["order"] = wanted.into_iter().chain(rest).collect();
            store["tasks"] = json!(tasks);
            Ok(store.clone())
        });
        screen["saved"] = saved.await?;
        screen["undo"] = json!(steps);
        crate::tray::wake();
        kit::said(&label, "")
    }

    async fn layout(&self, ctx: &ExtensionContext, payload: &Value, screen: &Value) -> Result<After, Fault> {
        let total = kit::ticked(payload, "total");
        let wanted: Vec<(String, String)> = customers(kit::array(&screen["projects"])).into_iter().map(|(id, _)| (id.clone(), kit::given(payload, &format!("customer-{id}")).to_owned())).collect();
        let work = move |store: &mut Value| {
            // Customers without a project at the moment keep what was saved for them.
            let mut layouts = store["layouts"].as_object().cloned().unwrap_or_default();
            for (id, layout) in wanted {
                match layout.as_str() {
                    "submenu" | HIDDEN => layouts.insert(id, json!(layout)),
                    _ => layouts.remove(&id),
                };
            }
            (store["layouts"], store["total"]) = (json!(layouts), json!(total));
            Ok(())
        };
        kit::change(ctx, STORE, work).await?;
        crate::tray::wake();
        if screen["root"] == true { kit::said("Menu Bar Settings Saved", "") } else { kit::done("Menu Bar Settings Saved", "") }
    }

    fn draw_projects(&self, screen: &Value, view: &mut View) -> Page {
        let (saved, unhidden) = (&screen["saved"], screen["unhidden"] == true);
        let groups = [(FAVORITE, "Favorites"), ("", "Projects"), (HIDDEN, "Hidden")];
        let shown = groups.into_iter().filter(|(mark, _)| *mark != HIDDEN || unhidden).flat_map(|(mark, title)| {
            let own = kit::array(&screen["projects"]).iter().filter(move |project| marks(saved, "projects", &project["id"]) == mark);
            own.map(move |project| (mark, title, project))
        });
        let (found, hidden) = kit::window(screen, shown, |(_, _, project)| format!("{} {}", text(project, "name"), text(&project["customer"], "name")));
        let toggle = if unhidden { "Hide Hidden Projects" } else { "Show Hidden Projects" };
        let mut rows = vec![];
        for (mark, heading, project) in found {
            let (name, id) = (text(project, "name"), project["id"].to_string());
            let mut ids = vec![view.action("Select Task", "push", kit::listing("project", json!({"project": project})))];
            ids.push(view.action("Show Recent Activities", "push", json!({"kind": "activities", "live": true, "project": {"id": project["id"], "name": name}})));
            kit::key(view, &["cmd"], "d");
            let (favorite, away) = (mark == FAVORITE, mark == HIDDEN);
            ids.push(view.action(if favorite { "Remove Project from Favorites" } else { "Add Project to Favorites" }, "mark", json!({"what": "projects", "id": project["id"], "to": if favorite { "" } else { FAVORITE }})));
            kit::key(view, &["cmd"], "f");
            ids.push(view.action(if away { "Unhide Project" } else { "Hide Project" }, "mark", json!({"what": "projects", "id": project["id"], "to": if away { "" } else { HIDDEN }})));
            ids.push(view.action(toggle, "unhidden", Value::Null));
            kit::key(view, &["cmd", "shift"], "h");
            ids.push(kit::copy(view, "Copy Project Name", name, "Copied Project Name"));
            kit::key(view, &["cmd", "shift"], "c");
            ids.push(kit::copy(view, "Copy Project ID", &id, "Copied Project ID"));
            kit::key(view, &["cmd", "shift"], "i");
            ids.push(kit::refresh(view));
            let icon = if favorite { kit::icon("★", "yellow") } else { kit::icon("◆", "blue") };
            rows.push((heading.to_owned(), Row { id: &id, title: name, subtitle: text(&project["customer"], "name"), icon, actions: ids, ..Row::default() }.build()));
        }
        let mut children = kit::sections(rows);
        if children.is_empty() {
            let ids = [view.action(toggle, "unhidden", Value::Null), kit::refresh(view)];
            children.push(kit::nothing(screen, "No Projects", "No active project in MOCO is assigned to you, or all of them are hidden.", &ids));
        }
        Page::new("Projects", kit::searchable(screen, "Filter projects by name", hidden, children))
    }

    /// The tasks of one project, for a new activity.
    fn draw_project(&self, screen: &Value, view: &mut View) -> Page {
        let project = &screen["project"];
        let (found, hidden) = kit::window(screen, kit::array(&project["tasks"]).iter(), |task| text(task, "name").to_owned());
        let mut rows = vec![];
        for task in found {
            let ids = vec![view.action("New Activity", "push", starter(project, task))];
            rows.push(Row { id: &task["id"].to_string(), title: text(task, "name"), icon: kit::icon("◆", "blue"), actions: ids, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "No Tasks", "This project has no active tasks.", &[]));
        }
        Page::new(text(project, "name"), kit::searchable(screen, "Filter tasks by name", hidden, rows))
    }

    fn draw_activities(&self, screen: &Value, view: &mut View) -> Page {
        let (now, today, project) = (Utc::now(), api::today().to_string(), &screen["project"]);
        let mut rows = vec![];
        for activity in kit::array(&screen["activities"]) {
            let (on, time, own) = (running(activity), clock(spent(activity, now)), text(activity, "date") == today);
            let mut ids = vec![];
            // MOCO starts timers only on activities of today; one that runs can always be stopped.
            if on || own {
                ids.push(view.action(if on { "Stop Timer" } else { "Start Timer" }, "timer", json!({"id": activity["id"], "on": !on, "name": text(&activity["task"], "name")})));
            }
            ids.push(view.action("Edit Activity", "push", json!({"kind": "edit", "full": true, "activity": activity})));
            kit::key(view, &["cmd"], "e");
            if !on {
                ids.push(kit::danger(view, "Delete Activity", "delete", activity["id"].clone()));
                kit::key(view, &["ctrl"], "x");
            }
            ids.push(kit::refresh(view));
            let side = if own { time.clone() } else { format!("{} · {time}", text(activity, "date")) };
            let icon = if on { kit::icon("▶", "green") } else { kit::icon("◷", "secondary-text") };
            let mut item = Row { id: &activity["id"].to_string(), title: text(&activity["task"], "name"), subtitle: text(&activity["project"], "name"), icon, accessories: vec![kit::note(side)], actions: ids }.build();
            let facts = vec![
                fact("Project", text(&activity["project"], "name")), fact("Task", text(&activity["task"], "name")), fact("Description", text(activity, "description")),
                fact("Date", text(activity, "date")), fact("Time logged", format!("{time} hours{}", if on { ", timer running" } else { "" })),
                fact("Created at", kit::moment(text(activity, "created"), kit::MINUTE)), fact("Last updated at", kit::moment(text(activity, "updated"), kit::MINUTE)),
            ];
            kit::aside(&mut item, "", facts);
            rows.push(item);
        }
        let new = view.action("New Activity", "push", json!({"kind": "start", "chosen": project["id"]}));
        let again = kit::refresh(view);
        rows.push(Row { id: "new", title: "New Activity", icon: kit::icon("＋", "blue"), actions: vec![new, again], ..Row::default() }.build());
        let title = if project.is_null() { "Today's Activities".into() } else { format!("{}: Last 7 Days", text(project, "name")) };
        Page::new(title, kit::list(rows, json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter activities by name"})))
    }

    fn draw_start(&self, screen: &Value, view: &mut View) -> Page {
        let (task, mut fields) = (&screen["task"], vec![]);
        if task.is_null() {
            let chosen = self.chosen(screen);
            let mut project = kit::field("Dropdown", "project", "Project", screen, Value::Null, json!({"value": chosen.map(|p| p["id"].to_string()).unwrap_or_default(), "actionId": kit::live(view, "choose")}));
            let mut groups: Vec<(&str, Vec<Value>)> = vec![];
            for one in kit::array(&screen["projects"]) {
                let customer = Some(text(&one["customer"], "name")).filter(|name| !name.is_empty()).unwrap_or("Other");
                let item = ui::node("Form.Dropdown.Item", json!({"value": one["id"].to_string(), "title": one["name"]}), vec![]);
                match groups.iter_mut().find(|(name, _)| *name == customer) {
                    Some((_, items)) => items.push(item),
                    None => groups.push((customer, vec![item])),
                }
            }
            project["children"] = groups.into_iter().map(|(name, items)| ui::node("Form.Dropdown.Section", json!({"title": name}), items)).collect();
            let tasks: Vec<Value> = chosen.map(|p| kit::array(&p["tasks"])).unwrap_or_default().iter().map(|task| json!([task["id"].to_string(), task["name"]])).collect();
            let first = tasks.first().map(|task| task[0].clone()).unwrap_or_default();
            fields.push(project);
            fields.push(kit::field("Dropdown", "task", "Task", screen, first, json!({"options": tasks})));
        } else {
            fields.push(kit::describe("Task", text(task, "path")));
        }
        fields.push(kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "Describe what you are doing"})));
        fields.push(kit::field("DatePicker", "date", "Booking Date", screen, json!(api::today().to_string()), json!({"type": "date"})));
        fields.push(kit::field("TextField", "hours", "Hours Worked", screen, json!(""), json!({"placeholder": "Empty starts a timer", "info": "1:30 or 1.5 logs that time. An empty field starts a timer; MOCO then stops and books the one that runs now."})));
        let save = view.submit("Start Timer or Log Work", "book", Value::Null);
        Page::new("New Activity", kit::form(fields, vec![save]))
    }

    fn draw_edit(&self, screen: &Value, view: &mut View) -> Page {
        let activity = &screen["activity"];
        if activity.is_null() {
            let ids = vec![view.action("New Activity", "push", json!({"kind": "start"})), kit::refresh(view)];
            return Page::new("Edit Timer", kit::detail("# No Timer Today\n\nThere is no activity today that could be edited.", vec![], ids));
        }
        let mut fields = vec![kit::describe("Task", &api::path(activity)), kit::field("TextArea", "description", "Description", screen, activity["description"].clone(), json!({}))];
        if screen["full"] == true {
            fields.push(kit::field("DatePicker", "date", "Booking Date", screen, activity["date"].clone(), json!({"type": "date"})));
        }
        let on = running(activity);
        let info = if on { "A new time stops the timer, is saved, and the timer goes on from it." } else { "1:30 or 1.5" };
        fields.push(kit::field("TextField", "time", if on { "Time (running)" } else { "Time" }, screen, screen["time"].clone(), json!({"placeholder": "h:mm", "info": info})));
        let save = view.submit("Save", "save", Value::Null);
        Page::new("Edit Activity", kit::form(fields, vec![save]))
    }

    /// What can be done with tasks and projects: the windows behind the menu bar item.
    fn draw_tasks(&self, screen: &Value, view: &mut View) -> Page {
        let (saved, only) = (&screen["saved"], &screen["project"]);
        let projects = kit::array(&screen["projects"]).iter().filter(|project| only.is_null() || project["id"] == *only);
        let pairs = projects.flat_map(|project| kit::array(&project["tasks"]).iter().map(move |task| (project, task)));
        let (found, hidden) = kit::window(screen, pairs, |(project, task)| format!("{} {} {}", text(project, "name"), text(task, "name"), text(&project["customer"], "name")));
        let mut rows = vec![];
        for (project, task) in found {
            let (mark, whole) = (marks(saved, "tasks", &task["id"]), marks(saved, "projects", &project["id"]));
            let mut ids = vec![view.action("Start Timer", "start", json!({"task": task["id"], "project": project["id"], "name": task["name"]}))];
            ids.push(view.action("Start with Description…", "push", starter(project, task)));
            let mut switch = |title: &str, what: &str, id: &Value, to: &str| ids.push(view.action(title, "mark", json!({"what": what, "id": id, "to": to})));
            match mark {
                FAVORITE => switch("Remove from Favorites", "tasks", &task["id"], ""),
                _ => switch("Set to Favorite", "tasks", &task["id"], FAVORITE),
            }
            match mark {
                HIDDEN => switch("Unhide Task", "tasks", &task["id"], ""),
                _ => switch("Hide Task", "tasks", &task["id"], HIDDEN),
            }
            match whole {
                HIDDEN => switch("Unhide Project", "projects", &project["id"], ""),
                _ => switch("Hide Project", "projects", &project["id"], HIDDEN),
            }
            ids.push(kit::refresh(view));
            let side = vec![kit::note(if mark == HIDDEN { "hidden" } else { "" }), kit::note(if whole == HIDDEN { "project hidden" } else { "" })];
            let icon = if mark == FAVORITE { kit::icon("★", "yellow") } else { kit::icon("◆", "blue") };
            let id = format!("{}-{}", project["id"], task["id"]);
            rows.push((text(project, "name").to_owned(), Row { id: &id, title: text(task, "name"), icon, accessories: side, actions: ids, ..Row::default() }.build()));
        }
        let mut children = kit::sections(rows);
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            children.push(kit::nothing(screen, "No Tasks", "No active project with tasks is assigned to you in MOCO.", &ids));
        }
        Page::new("Tasks and Projects", kit::searchable(screen, "Filter tasks", hidden, children))
    }

    fn draw_favorites(&self, screen: &Value, view: &mut View) -> Page {
        let projects: Vec<&Value> = kit::array(&screen["projects"]).iter().collect();
        let all = order(&projects, &screen["saved"]);
        let (count, undo) = (all.len(), kit::array(&screen["undo"]).last().map(|step| format!("Undo: {}", text(step, "label"))));
        let (found, hidden) = kit::window(screen, all.into_iter().enumerate(), |(_, (project, task))| format!("{} {}", text(task, "name"), text(project, "name")));
        let mut rows = vec![];
        for (at, (project, task)) in found {
            let mut ids = vec![view.action("Start with Description…", "push", starter(project, task))];
            ids.push(view.action("Start Timer", "start", json!({"task": task["id"], "project": project["id"], "name": task["name"]})));
            if let Some(undo) = &undo {
                ids.push(view.action(undo, "arrange", json!({"undo": true})));
                kit::key(view, &["cmd"], "z");
            }
            let mut moves = vec![];
            if at > 0 {
                moves.extend([("Move Up", "up"), ("Move to Top", "top")]);
            }
            if at + 1 < count {
                moves.extend([("Move Down", "down"), ("Move to Bottom", "bottom")]);
            }
            for (title, to) in moves.into_iter().chain([("Remove from Favorites", "")]) {
                ids.push(view.action(title, "arrange", json!({"id": task["id"], "name": task["name"], "to": to})));
            }
            ids.push(kit::refresh(view));
            rows.push(Row { id: &task["id"].to_string(), title: text(task, "name"), subtitle: text(project, "name"), icon: kit::icon("★", "yellow"), accessories: vec![kit::note((at + 1).to_string())], actions: ids }.build());
        }
        if rows.is_empty() {
            let mut ids: Vec<String> = undo.iter().map(|undo| view.action(undo, "arrange", json!({"undo": true}))).collect();
            ids.push(view.action("Choose Tasks", "push", tool("tasks", Value::Null)));
            rows.push(kit::nothing(screen, "No Favorites", "Mark tasks as favorites to have them at the top of the menu.", &ids));
        }
        Page::new("Manage Favorites", kit::searchable(screen, "Filter favorites", hidden, rows))
    }

    fn draw_layout(&self, screen: &Value, view: &mut View) -> Page {
        let saved = &screen["saved"];
        let mut fields = vec![
            kit::field("Checkbox", "total", "Menu Bar", screen, json!(saved["total"] != false), json!({"label": "Show today's total time next to the icon"})),
            kit::describe("Customers", "Inline gives a customer its own part of the menu. Submenu puts its projects behind one entry. Hidden leaves it out; favorite tasks still show."),
        ];
        let options: Vec<Value> = LAYOUTS.iter().map(|(value, title)| json!([value, title])).collect();
        for (id, name) in customers(kit::array(&screen["projects"])) {
            let now = Some(text(&saved["layouts"], &id)).filter(|layout| !layout.is_empty()).unwrap_or("inline");
            fields.push(kit::field("Dropdown", &format!("customer-{id}"), &name, screen, json!(now), json!({"options": options})));
        }
        let save = view.submit("Save Settings", "layout", Value::Null);
        Page::new("Menu Bar Settings", kit::form(fields, vec![save]))
    }

    fn draw_tools(&self, view: &mut View) -> Page {
        let tools = [
            ("activities", "Today's Activities", "Edit, stop, continue or delete them", "◷", json!({"kind": "activities", "live": true})),
            ("tasks", "Tasks and Projects", "Start, mark as favorite, hide", "◆", tool("tasks", Value::Null)),
            ("favorites", "Manage Favorites", "Start them or change their order", "★", tool("favorites", Value::Null)),
            ("layout", "Menu Bar Settings", "Total time and customers", "⚙", tool("layout", Value::Null)),
        ];
        let rows = tools.into_iter().map(|(id, title, subtitle, sign, screen)| {
            let actions = vec![view.action("Open", "push", screen)];
            Row { id, title, subtitle, icon: kit::icon(sign, "blue"), actions, ..Row::default() }.build()
        });
        Page::new("Menu Bar Tools", kit::list(rows.collect(), json!({"searchBarPlaceholder": "Filter tools"})))
    }
}

/// Ids and names of the customers, by name. "0" stands for projects without one.
fn customers(projects: &[Value]) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = vec![];
    for project in projects {
        let customer = &project["customer"];
        let (id, name) = (customer["id"].as_u64().unwrap_or(0).to_string(), if customer.is_null() { "Other" } else { text(customer, "name") });
        if !all.iter().any(|(known, _)| *known == id) {
            all.push((id, name.to_owned()));
        }
    }
    all.sort_by_key(|(_, name)| name.to_lowercase());
    all
}

impl App for Screens<'_> {
    fn home(&self, _payload: &Value) -> Value {
        let screen = match self.command {
            "moco" => kit::listing("projects", Value::Null),
            "moco_today" => json!({"kind": "activities", "live": true}),
            "start_timer" => json!({"kind": "start"}),
            "edit_timer" => json!({"kind": "edit"}),
            _ => {
                let offered = OFFER.lock().unwrap_or_else(|e| e.into_inner()).take();
                match offered.filter(|(at, _)| at.elapsed() < Duration::from_secs(15)) {
                    Some((_, data)) => tool(text(&data, "tool"), json!({"project": data["project"]})),
                    None => tool("", Value::Null),
                }
            }
        };
        kit::with(screen, json!({"root": true}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "activities" => screen["activities"] = json!(self.moco.activities(screen["project"]["id"].as_u64()).await?),
            "edit" => {
                let activity = match screen["activity"]["id"].as_u64() {
                    Some(id) => self.moco.one(id).await?,
                    None => api::current(&self.moco.activities(None).await?).cloned().unwrap_or_default(),
                };
                screen["time"] = json!(clock(spent(&activity, Utc::now())));
                screen["activity"] = activity;
            }
            "start" if screen["task"].is_null() => {
                screen["projects"] = json!(self.moco.projects().await?);
                if self.chosen(screen).is_none() {
                    screen["chosen"] = screen["projects"][0]["id"].clone();
                }
            }
            "projects" | "tasks" | "favorites" | "layout" => {
                let (projects, saved) = tokio::try_join!(self.moco.projects(), kit::saved(ctx, STORE))?;
                (screen["projects"], screen["saved"]) = (json!(projects), saved);
            }
            _ => {
                self.moco.site()?;
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "projects" => self.draw_projects(screen, view),
            "project" => self.draw_project(screen, view),
            "activities" => self.draw_activities(screen, view),
            "start" => self.draw_start(screen, view),
            "edit" => self.draw_edit(screen, view),
            "tasks" => self.draw_tasks(screen, view),
            "favorites" => self.draw_favorites(screen, view),
            "layout" => self.draw_layout(screen, view),
            _ => self.draw_tools(view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "book" => self.book(payload, screen).await,
            "save" => self.save(payload, screen).await,
            "layout" => self.layout(ctx, payload, screen).await,
            "arrange" => self.arrange(ctx, screen, &data).await,
            "delete" => self.delete(ctx, data.as_u64().unwrap_or(0)).await,
            "choose" => {
                let chosen = kit::given(payload, "value").parse::<u64>().ok();
                screen["chosen"] = json!(chosen);
                // A task kept from a failed attempt belongs to the project before.
                if let Some(values) = screen["values"].as_object_mut() {
                    values.remove("task");
                }
                Ok(After::Redraw)
            }
            "mark" => {
                screen["saved"] = mark(ctx, text(&data, "what"), &data["id"], text(&data, "to")).await?;
                Ok(After::Redraw)
            }
            "unhidden" => {
                screen["unhidden"] = json!(screen["unhidden"] != true);
                Ok(After::Redraw)
            }
            "timer" => {
                let on = data["on"] == true;
                self.moco.timer(data["id"].as_u64().unwrap_or(0), on).await?;
                crate::tray::wake();
                kit::changed(if on { "Timer Started" } else { "Timer Stopped" }, text(&data, "name"))
            }
            "start" => {
                let (Some(project), Some(task)) = (data["project"].as_u64(), data["task"].as_u64()) else { return Ok(After::Redraw) };
                self.moco.book(project, task, text(&data, "name"), api::today(), None).await?;
                crate::tray::wake();
                kit::said("Timer Started", text(&data, "name"))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let moco = Moco::new(text(preferences, "url_prefix"), text(preferences, "apikey"));
    if command == "moco_menu_bar" {
        return if op == "extension:run-command" { menu::show(ctx, &moco).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Screens { command, moco }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_keep_their_order() {
        let task = |id: u64| json!({"id": id, "name": format!("t{id}")});
        let projects = [json!({"id": 1, "tasks": [task(1), task(2), task(3)]}), json!({"id": 2, "tasks": [task(4)]})];
        let all: Vec<&Value> = projects.iter().collect();
        let of = |saved: Value| order(&all, &saved).iter().map(|(_, task)| task["id"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(of(json!({"tasks": {"1": "favorite", "2": "hidden", "3": "favorite", "4": "favorite"}, "order": [4, 9, 1]})), [4, 1, 3]);
        assert!(of(json!({"tasks": "damaged", "order": 5})).is_empty());
    }

    #[test]
    fn days_and_customers() {
        assert_eq!(day("2026-03-05").map(|d| d.to_string()), Some("2026-03-05".into()));
        assert!(day("2026-03-05T00:00:00+02:00").is_some() && day("вчера, 5 марта").is_none() && day("").is_none());
        let of = |id: u64, name: &str| json!({"customer": {"id": id, "name": name}});
        assert_eq!(customers(&[of(2, "Я"), of(1, "а"), of(2, "Я"), json!({"customer": null})]), [("0".into(), "Other".into()), ("1".into(), "а".into()), ("2".into(), "Я".into())]);
    }
}
