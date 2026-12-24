//! Teamwork.com: the user's tasks and timers, also as a menu bar item.
use crate::{
    kit::{self, array, icon, note, refresh, show, tag, text, After, App, Fault, Page, Row, View},
    tray::{self, Menu, Source},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "tasks";
const MAX_RECENT: usize = 20;
const MAX_STARRED: usize = 50;
/// The menu holds at most 128 entries.
const MAX_PAUSED: usize = 20;

struct Teamwork {
    preferences: Value,
    command: String,
}

/// The origin of the site, always with TLS.
fn origin(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let bare = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let url = Url::parse(&format!("https://{bare}")).ok()?;
    let named = url.host_str().is_some_and(|host| host.contains('.')) && url.username().is_empty() && url.password().is_none();
    named.then(|| url.origin().ascii_serialization())
}

fn number(value: &Value) -> u64 {
    value.as_u64().or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

fn related<'a>(body: &'a Value, kind: &str, key: u64) -> &'a Value {
    &body["included"][kind][key.to_string()]
}

fn task(raw: &Value, body: &Value) -> Value {
    let list = number(&raw["tasklistId"]).max(number(&raw["tasklist"]["id"]));
    let tasklist = related(body, "tasklists", list);
    // The answer has no project of its own; it comes with the task list.
    let project = number(&tasklist["projectId"]).max(number(&tasklist["project"]["id"])).max(number(&raw["projectId"]));
    json!({
        "id": number(&raw["id"]), "name": show(&raw["name"]), "project": project, "status": show(&raw["status"]), "due": show(&raw["dueDate"]),
        "projectName": show(&related(body, "projects", project)["name"]), "list": show(&tasklist["name"]),
    })
}

fn timer(raw: &Value, body: &Value, now: DateTime<Utc>) -> Value {
    let (task, project) = (number(&raw["taskId"]), number(&raw["projectId"]));
    let running = raw["running"] == true || raw["isRunning"] == true;
    let mut seconds = raw["duration"].as_i64().unwrap_or(0).max(0);
    if let Some(started) = kit::when(text(raw, "lastStartedAt")).filter(|_| running) {
        let now = kit::when(text(raw, "serverTime")).unwrap_or(now);
        seconds += (now - started).num_seconds().max(0);
    }
    let names = [show(&related(body, "tasks", task)["name"]), show(&raw["description"]), "Teamwork timer".into()];
    json!({
        "id": number(&raw["id"]), "task": task, "running": running, "elapsed": elapsed(seconds),
        "title": names.into_iter().find(|s| !s.is_empty()), "projectName": show(&related(body, "projects", project)["name"]),
    })
}

fn elapsed(seconds: i64) -> String {
    let minutes = seconds / 60;
    if minutes >= 60 { format!("{}h {:02}m", minutes / 60, minutes % 60) } else { format!("{minutes}m") }
}

/// Puts a task first, once, and keeps the list short.
fn first(list: &Value, task: &Value, max: usize) -> Value {
    let rest = array(list).iter().filter(|t| t["id"] != task["id"]);
    std::iter::once(task).chain(rest).take(max).cloned().collect()
}

fn already_running(fault: &Fault) -> bool {
    let message = fault.message.to_lowercase();
    fault.status == 403 && message.contains("timer running") && message.contains("this task")
}

impl Teamwork {
    fn site(&self) -> Result<String, Fault> {
        let raw = kit::setting(&self.preferences, "siteUrl", "Site URL", "It looks like https://yourcompany.teamwork.com.")?;
        origin(&raw).ok_or_else(|| Fault::setup("Site URL Not Valid", "Enter the address of your Teamwork site, for example https://yourcompany.teamwork.com.", None))
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        let site = self.site()?;
        let token = kit::setting(&self.preferences, "apiToken", "API Token", "You find it in Teamwork under Edit My Details, API & Mobile.")?;
        let login = format!("Basic {}", STANDARD.encode(format!("{token}:x")));
        let request = || {
            let request = web::Request::new(method.clone(), format!("{site}/projects/api/v3/{path}")).header("Accept", "application/json").header("Authorization", &login);
            if body.is_null() { request } else { request.body(web::Body::Json(body.clone())) }
        };
        let reply = if method == Method::GET { kit::read(request).await? } else { kit::write(request()).await? };
        kit::answer(reply, &[&token, &login])
    }

    /// All timers of the user, the running one first.
    async fn timers(&self) -> Result<Vec<Value>, Fault> {
        let query = kit::query(&[
            ("include", "projects,tasks,tasks.tasklists"),
            ("fields[tasks]", "id,tasklistId,name"),
            ("fields[projects]", "id,name"),
            ("skipCounts", "true"),
            ("pageSize", "100"),
        ]);
        let body = self.call(Method::GET, &format!("me/timers.json?{query}"), Value::Null).await?;
        let mut timers: Vec<Value> = kit::listed(&body, "/timers")?.iter().map(|raw| timer(raw, &body, Utc::now())).collect();
        timers.sort_by_key(|t| t["running"] != true);
        Ok(timers)
    }

    async fn change(&self, key: u64, what: &str) -> Result<(), Fault> {
        self.call(Method::PUT, &format!("me/timers/{key}/{what}.json"), json!({})).await?;
        tray::wake();
        Ok(())
    }

    /// Resumes the paused timer of this task, or starts a new one.
    async fn start(&self, task: &Value) -> Result<(), Fault> {
        let key = number(&task["id"]);
        let timers = self.timers().await?;
        let own: Vec<&Value> = timers.iter().filter(|t| t["task"] == key).collect();
        if own.iter().any(|t| t["running"] == true) {
            return Err(Fault::titled("Could Not Start Timer", "A timer is already running on this task."));
        }
        if let Some(paused) = own.first() {
            return self.change(number(&paused["id"]), "resume").await;
        }
        let mut project = number(&task["project"]);
        if project == 0 {
            project = number(&self.fetch(key).await?["project"]);
        }
        if project == 0 {
            return Err(Fault::titled("Could Not Start Timer", "Teamwork did not say which project this task belongs to."));
        }
        let body = json!({"timer": {"projectId": project, "taskId": key}});
        self.call(Method::POST, "me/timers.json", body).await.map_err(|fault| {
            if already_running(&fault) { Fault::titled("Could Not Start Timer", "A timer is already running on this task.") } else { fault }
        })?;
        tray::wake();
        Ok(())
    }

    /// Asks, then stops the timer and logs its time.
    async fn stop(&self, ctx: &ExtensionContext, key: u64, title: &str) -> Result<bool, Fault> {
        if !kit::confirm(ctx, "Stop this timer and log the time?", title, "Stop and Log").await? {
            return Ok(false);
        }
        self.change(key, "complete").await?;
        Ok(true)
    }

    async fn fetch(&self, key: u64) -> Result<Value, Fault> {
        let query = kit::query(&[("include", "projects,tasklists"), ("fields[tasks]", "id,projectId,tasklistId,name,status,dueDate"), ("fields[tasklists]", "id,projectId,name")]);
        let body = self.call(Method::GET, &format!("tasks/{key}.json?{query}"), Value::Null).await?;
        if !body["task"].is_object() {
            return Err("Teamwork could not find this task".into());
        }
        Ok(task(&body["task"], &body))
    }

    async fn search(&self, screen: &mut Value) -> Result<(), Fault> {
        if number(&screen["me"]) == 0 {
            let me = self.call(Method::GET, "me.json", Value::Null).await?;
            let key = number(&me["person"]["id"]).max(number(&me["id"]));
            if key == 0 {
                return Err("Teamwork did not say who you are".into());
            }
            screen["me"] = json!(key);
        }
        let completed = screen["filter"] == "completed";
        let (me, page) = (number(&screen["me"]).to_string(), kit::page_number(screen).to_string());
        let mut query = vec![
            ("includeCompletedTasks", if completed { "true" } else { "false" }),
            ("include", "projects,tasklists,tasks.tasklists"),
            ("fields[tasks]", "id,projectId,tasklistId,name,status,dueDate"),
            ("fields[tasklists]", "id,projectId,name"),
            ("pageSize", "100"),
            ("page", &page),
            ("orderBy", "dateUpdated"),
            ("orderMode", "desc"),
            ("responsiblePartyIds", &me),
        ];
        let words = text(screen, "query").trim().to_owned();
        if !words.is_empty() {
            query.push(("searchTerm", &words));
        }
        let body = self.call(Method::GET, &format!("tasks.json?{}", kit::query(&query)), Value::Null).await?;
        let rows = kit::listed(&body, "/tasks")?.iter().map(|raw| task(raw, &body)).filter(|t| (t["status"] == "completed") == completed).collect();
        screen["more"] = if body["meta"]["page"]["hasMore"] == true { json!(kit::page_number(screen) + 1) } else { Value::Null };
        kit::collect(screen, rows);
        Ok(())
    }

    /// Reads or changes the starred and recent tasks of this site.
    async fn saved<F>(&self, ctx: &ExtensionContext, screen: &mut Value, change: F) -> Result<(), Fault>
    where
        F: FnOnce(&mut Value) + Send + 'static,
    {
        let site = self.site()?;
        sdk::update_store(ctx, STORE, move |store| {
            if store["site"] != site {
                *store = json!({"site": site, "recent": [], "starred": []});
            }
            change(store);
            Ok(())
        })
        .await?;
        let store = sdk::read_store(ctx, STORE).await?;
        screen["recent"] = store["recent"].clone();
        screen["starred"] = store["starred"].clone();
        Ok(())
    }

    fn row(&self, view: &mut View, section: &str, task: &Value, starred: bool, again: &str) -> Value {
        let link = format!("{}/app/tasks/{}", self.site().unwrap_or_default(), task["id"]);
        let done = task["status"] == "completed";
        let mut actions = vec![
            view.action("Start Timer", "start", task.clone()),
            view.action("Open in Teamwork", "open-task", task.clone()),
            kit::copy(view, "Copy Task Link", &link, "Task link copied"),
            kit::copy(view, "Copy Task Name", text(task, "name"), "Task name copied"),
            view.action(if starred { "Remove Star" } else { "Star Task" }, if starred { "unstar" } else { "star" }, task.clone()),
        ];
        if section != "task" {
            actions.push(view.action("Refresh Task", "refresh-task", task.clone()));
        }
        if section == "recent" {
            actions.push(view.action("Remove from Recents", "forget", task.clone()));
        }
        actions.push(again.to_owned());
        let due = chrono::NaiveDate::parse_from_str(text(task, "due").get(..10).unwrap_or_default(), "%Y-%m-%d").map(|d| d.format("Due %b %-d, %Y").to_string());
        Row {
            id: &format!("{section}-{}", task["id"]),
            title: text(task, "name"),
            subtitle: text(task, "list"),
            icon: if done { icon("check-circle", "green") } else { icon("circle", "SecondaryText") },
            accessories: vec![tag(if starred { "Starred" } else { "" }, "yellow"), note(show(&task["projectName"])), note(due.unwrap_or_default())],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn draw_tasks(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let completed = screen["filter"] == "completed";
        let starred = array(&screen["starred"]);
        let is_starred = |task: &Value| starred.iter().any(|t| t["id"] == task["id"]);
        let mut children = vec![];
        if text(screen, "query").trim().is_empty() && !completed {
            let limit = text(&self.preferences, "recentLimit").trim().parse().unwrap_or(5).max(1);
            let recent: Vec<&Value> = array(&screen["recent"]).iter().filter(|t| !is_starred(t)).take(limit).collect();
            for (title, section, tasks) in [("Starred", "starred", starred.iter().collect()), ("Recent", "recent", recent)] {
                let rows: Vec<Value> = tasks.iter().map(|task| self.row(view, section, task, is_starred(task), &again)).collect();
                if !rows.is_empty() {
                    children.push(ui::section(title, rows));
                }
            }
        }
        let rows: Vec<Value> = array(&screen["rows"]).iter().map(|task| self.row(view, "task", task, is_starred(task), &again)).collect();
        if !rows.is_empty() {
            children.push(ui::section(if completed { "Completed" } else { "Assigned to Me" }, rows));
        }
        let children = kit::rows_or(children, "No Tasks", "No task assigned to you matches.", &[again]);
        let mut props = kit::searched("Search tasks assigned to me", screen);
        let filter = if completed { "completed" } else { "active" };
        props["searchBarAccessory"] = kit::choice(view, "Filter Tasks", "filter", filter, true, &[("active", "Active"), ("completed", "Completed")]);
        Page::new("Teamwork Tasks", kit::list(children, props))
    }

    fn draw_timers(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let resume = self.command == "resume-timer";
        let (mut running, mut paused) = (vec![], vec![]);
        for timer in array(&screen["rows"]) {
            let runs = timer["running"] == true;
            if runs && resume {
                continue;
            }
            let action = if resume { view.action("Resume Timer", "resume", timer.clone()) } else { view.action("Stop and Log Timer", "stop", timer.clone()) };
            let item = Row {
                id: &format!("timer-{}", timer["id"]),
                title: text(timer, "title"),
                subtitle: text(timer, "projectName"),
                icon: if runs { icon("play", "green") } else { icon("pause", "SecondaryText") },
                accessories: vec![note(text(timer, "elapsed"))],
                actions: vec![action, again.clone()],
                ..Row::default()
            }
            .build();
            if runs { running.push(item) } else { paused.push(item) }
        }
        let children = [("Running", running), ("Paused", paused)].into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
        let children = kit::rows_or(children, if resume { "No Paused Timers" } else { "No Timers" }, "Start one with Search Teamwork Tasks.", &[again]);
        Page::new(if resume { "Resume Timer" } else { "Stop and Log Timer" }, kit::list(children, json!({"searchBarPlaceholder": "Search timers"})))
    }

    async fn pause(&self) -> Result<Value, Fault> {
        let timers = self.timers().await?;
        let Some(timer) = timers.first() else { return Ok(sdk::no_view("No Teamwork timer found")) };
        if timer["running"] != true {
            return Ok(sdk::no_view("The timer is already paused"));
        }
        self.change(number(&timer["id"]), "pause").await?;
        Ok(sdk::no_view(&format!("Paused: {}", text(timer, "title"))))
    }
}

impl App for Teamwork {
    fn home(&self, _payload: &Value) -> Value {
        json!({"server": self.command == "search-tasks"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.command == "search-tasks" {
            self.search(screen).await?;
            return self.saved(ctx, screen, |_| ()).await;
        }
        screen["rows"] = self.timers().await?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if self.command == "search-tasks" { self.draw_tasks(screen, view) } else { self.draw_timers(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = show(&data["name"]);
        let key = number(&data["id"]);
        let remember = {
            let task = data.clone();
            move |store: &mut Value| store["recent"] = first(&store["recent"], &task, MAX_RECENT)
        };
        Ok(match verb {
            "start" => {
                self.start(&data).await?;
                self.saved(ctx, screen, remember).await?;
                After::Changed("Timer Started".into(), name)
            }
            "open-task" => {
                self.saved(ctx, screen, remember).await?;
                ui::open_url(ctx, &format!("{}/app/tasks/{key}", self.site()?)).await?;
                After::Redraw
            }
            "star" => {
                self.saved(ctx, screen, move |store| store["starred"] = first(&store["starred"], &data, MAX_STARRED)).await?;
                After::Said("Task Starred".into(), name)
            }
            "unstar" | "forget" => {
                let list = if verb == "unstar" { "starred" } else { "recent" };
                let keep = move |store: &mut Value| {
                    if let Some(tasks) = store[list].as_array_mut() {
                        tasks.retain(|t| number(&t["id"]) != key);
                    }
                };
                self.saved(ctx, screen, keep).await?;
                After::Said(if verb == "unstar" { "Star Removed" } else { "Removed from Recents" }.into(), name)
            }
            "refresh-task" => {
                let fresh = self.fetch(key).await?;
                let replace = move |store: &mut Value| {
                    for list in ["recent", "starred"] {
                        for task in store[list].as_array_mut().into_iter().flatten().filter(|t| number(&t["id"]) == key) {
                            *task = fresh.clone();
                        }
                    }
                };
                self.saved(ctx, screen, replace).await?;
                After::Said("Task Refreshed".into(), name)
            }
            "resume" => {
                self.change(key, "resume").await?;
                After::Changed("Timer Resumed".into(), show(&data["title"]))
            }
            "stop" => {
                if !self.stop(ctx, key, text(&data, "title")).await? {
                    return Ok(After::Stay);
                }
                After::Changed(format!("Logged {}", text(&data, "elapsed")), show(&data["title"]))
            }
            _ => After::Stay,
        })
    }
}

/// The menu bar item.
pub struct Timers;

fn menu(timers: &[Value]) -> Menu {
    let mut menu = Menu::named("No Teamwork timer running");
    let running = timers.iter().find(|t| t["running"] == true);
    if let Some(timer) = running {
        menu = Menu::named(text(timer, "title"));
        menu.title = text(timer, "elapsed").into();
        menu.label(&format!("{} ({})", text(timer, "title"), text(timer, "elapsed")));
        menu.action("Pause Timer", json!({"do": "pause", "timer": timer}));
        menu.action("Stop and Log Timer", json!({"do": "stop", "timer": timer}));
        if number(&timer["task"]) > 0 {
            menu.action("Open Task", json!({"do": "open", "timer": timer}));
        }
        menu.separator();
    }
    menu.command("Search Tasks", "search-tasks");
    let paused: Vec<&Value> = timers.iter().filter(|t| t["running"] != true).collect();
    if !paused.is_empty() {
        menu.separator();
        menu.label("Paused");
    }
    for timer in paused.iter().take(MAX_PAUSED) {
        let mut entries = vec![("Resume".to_owned(), json!({"do": "resume", "timer": timer})), ("Stop and Log".to_owned(), json!({"do": "stop", "timer": timer}))];
        if number(&timer["task"]) > 0 {
            entries.push(("Open Task".to_owned(), json!({"do": "open", "timer": timer})));
        }
        menu.group(&format!("{} ({})", text(timer, "title"), text(timer, "elapsed")), entries);
    }
    if paused.len() > MAX_PAUSED {
        menu.command(&format!("{} More Paused Timers", paused.len() - MAX_PAUSED), "resume-timer");
    }
    menu
}

impl Source for Timers {
    const KEY: &'static str = "timer-menu-bar";
    const NAME: &'static str = "Teamwork Timer";
    const EVERY: Duration = Duration::from_secs(30);

    async fn build(_ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let app = Teamwork { preferences: preferences.clone(), command: String::new() };
        app.timers().await.map(|timers| Some(menu(&timers))).map_err(|fault| fault.message)
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> Result<(), String> {
        let app = Teamwork { preferences: preferences.clone(), command: String::new() };
        let timer = &data["timer"];
        let key = number(&timer["id"]);
        let done = match text(data, "do") {
            "open" => {
                let site = app.site().map_err(|fault| fault.message)?;
                return ui::open_url(ctx, &format!("{site}/app/tasks/{}", number(&timer["task"]))).await.map(|_| ());
            }
            "stop" => app.stop(ctx, key, text(timer, "title")).await.map(|_| ()),
            "pause" => app.change(key, "pause").await,
            _ => app.change(key, "resume").await,
        };
        done.map_err(|fault| fault.message)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Teamwork { preferences: preferences.clone(), command: command.into() };
    if !matches!(command, "timer-menu-bar" | "pause-timer") {
        if op == "extension:run-command" {
            tray::learn(ctx, preferences).await;
        }
        return kit::serve(&app, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if command == "pause-timer" {
        tray::learn(ctx, preferences).await;
        return app.pause().await.map_err(|fault| fault.message);
    }
    // Nothing is shown before the settings are complete.
    app.site().map_err(|fault| fault.message)?;
    kit::setting(preferences, "apiToken", "API Token", "The timer needs it.").map_err(|fault| fault.message)?;
    tray::enable::<Timers>(ctx, preferences).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_site_is_reduced_to_a_secure_origin() {
        for raw in ["acme.teamwork.com", "http://acme.teamwork.com/app/x?y#z", " https://ACME.teamwork.com/ "] {
            assert_eq!(origin(raw).as_deref(), Some("https://acme.teamwork.com"), "{raw}");
        }
        for bad in ["", "acme", "https://", "https://u:p@acme.teamwork.com", "a b.c"] {
            assert_eq!(origin(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_running_timer_counts_from_its_last_start() {
        let now = kit::when("2026-01-02T10:00:00Z").unwrap();
        let body = json!({"included": {"tasks": {"7": {"name": "Отчёт"}}, "projects": {"3": {"name": "Site"}}}});
        let raw = json!({"id": 1, "taskId": 7, "projectId": 3, "running": true, "duration": 60, "lastStartedAt": "2026-01-02T08:56:00Z"});
        let shown = timer(&raw, &body, now);
        assert_eq!((text(&shown, "elapsed"), text(&shown, "title"), text(&shown, "projectName")), ("1h 05m", "Отчёт", "Site"));
        let paused = timer(&json!({"id": "2", "duration": 300, "lastStartedAt": "2026-01-02T08:56:00Z"}), &body, now);
        assert_eq!((text(&paused, "elapsed"), text(&paused, "title"), number(&paused["id"])), ("5m", "Teamwork timer", 2));
    }

    #[test]
    fn a_task_gets_its_project_from_the_list() {
        let body = json!({"included": {"tasklists": {"5": {"name": "Backlog", "projectId": 3}}, "projects": {"3": {"name": "Site"}}}});
        let shown = task(&json!({"id": 9, "name": "A", "tasklistId": 5, "status": "new"}), &body);
        assert_eq!((&shown["project"], text(&shown, "list"), text(&shown, "projectName")), (&json!(3), "Backlog", "Site"));
        assert_eq!(task(&json!({}), &Value::Null)["project"], 0);
    }

    #[test]
    fn lists_have_no_doubles_and_an_end() {
        let list = json!([{"id": 1}, {"id": 2}, {"id": 3}]);
        assert_eq!(first(&list, &json!({"id": 3, "n": 1}), 2), json!([{"id": 3, "n": 1}, {"id": 1}]));
        assert_eq!(first(&Value::Null, &json!({"id": 3}), 2), json!([{"id": 3}]));
    }
}
