//! Everhour: projects, tasks, logged time and the running timer.
use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::time;
use chrono::Local;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const API: &str = "https://api.everhour.com";
const PAGE: usize = 250;

struct Everhour<'a> {
    command: &'a str,
    service: Result<Service, Fault>,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let missing = "Copy the API token at the bottom of your Everhour profile and paste it into the extension settings.";
    let profile = ("Open Everhour Profile", "https://app.everhour.com/#/account/profile");
    let service = kit::secret(payload, "token", "Everhour Is Not Set Up", missing, Some(profile)).map(|key| Service::new("X-Api-Key", key.clone(), &key));
    if command == "currentTimer" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        let said = timer_command(&service.map_err(Fault::line)?, &payload["argumentValues"]).await.map_err(Fault::line)?;
        return Ok(sdk::no_view(&said));
    }
    kit::serve(&Everhour { command, service }, ctx, op, payload, state).await
}

fn seconds(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// `Write docs, 1h 5m, "comment"` of a running timer.
fn running(timer: &Value) -> Option<String> {
    if timer["status"] != "active" {
        return None;
    }
    let mut said = vec![kit::short(text(&timer["task"], "name"))];
    said.push(seconds(timer["duration"].as_u64().unwrap_or_default()));
    said.push(kit::short(text(timer, "comment")));
    said.retain(|part| !part.is_empty());
    Some(said.join(", "))
}

async fn timer_command(service: &Service, arguments: &Value) -> Result<String, Fault> {
    let timer = service.get(&format!("{API}/timers/current")).await?;
    if !timer["status"].is_string() {
        return Err("Everhour sent an answer this extension does not understand".into());
    }
    match (text(arguments, "quickAction"), running(&timer)) {
        ("start", None) => {
            let comment = text(arguments, "comment").trim();
            let body = if comment.is_empty() { json!({}) } else { json!({"comment": comment}) };
            let started = service.send(Method::POST, &format!("{API}/timers"), Some(body)).await?;
            Ok(format!("Timer started: {}", running(&started).unwrap_or_default()).trim_end_matches([':', ' ']).to_owned())
        }
        ("start", Some(now)) => Ok(format!("A timer is already running: {now}")),
        ("stop", Some(now)) => {
            service.send(Method::DELETE, &format!("{API}/timers/current"), None).await?;
            Ok(format!("Timer stopped: {now}"))
        }
        ("stop", None) => Ok("The timer is already stopped".into()),
        (_, Some(now)) => Ok(format!("Running: {now}")),
        (_, None) => Ok("No timer is running".into()),
    }
}

/// The time records of the last days as tasks, the latest first, with `recent` seconds.
fn tasks_of(records: &[Value]) -> Vec<Value> {
    let mut tasks: Vec<Value> = vec![];
    for record in records.iter().filter(|r| r["task"]["id"].is_string()) {
        let spent = record["time"].as_u64().unwrap_or_default();
        match tasks.iter_mut().find(|task| task["id"] == record["task"]["id"]) {
            Some(task) => task["recent"] = json!(task["recent"].as_u64().unwrap_or_default().saturating_add(spent)),
            None => tasks.push(json!({"id": record["task"]["id"], "name": record["task"]["name"], "recent": spent})),
        }
    }
    tasks
}

impl App for Everhour<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "recentTasks" => json!({"kind": "recent"}),
            _ => json!({"kind": "projects", "server": true}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let service = self.service.as_ref().map_err(Clone::clone)?;
        let search = kit::query(&[("query", text(screen, "query"))]);
        let week = format!("{API}/users/me/time?limit=1000&from={}", time::plus(Local::now().date_naive(), -7));
        match text(screen, "kind") {
            "projects" => {
                let rows = service.get(&format!("{API}/projects?limit=1000&{search}")).await?;
                screen["rows"] = json!(kit::listed(&rows, "")?);
            }
            "tasks" => {
                let appending = screen["appending"] == true;
                let page = if appending { screen["more"].as_u64().unwrap_or(1) } else { 1 };
                let project = kit::part(text(screen, "project"));
                let url = format!("{API}/projects/{project}/tasks?page={page}&limit={PAGE}&excludeClosed=true&{search}");
                let (mut answers, mut wanted) = (vec![], vec![url]);
                if !appending {
                    wanted.extend([week, format!("{API}/timers/current")]);
                }
                answers.extend(service.gets(wanted).await);
                let mut answers = answers.into_iter();
                let tasks = kit::listed(&answers.next().unwrap_or(Ok(Value::Null))?, "")?;
                screen["more"] = if tasks.len() == PAGE { json!(page + 1) } else { Value::Null };
                if appending {
                    let mut rows = kit::array(&screen["rows"]).to_vec();
                    rows.extend(tasks);
                    screen["rows"] = json!(rows);
                } else {
                    screen["rows"] = json!(tasks);
                    // Without these two only the notes beside the tasks are missing.
                    screen["spent"] = json!(tasks_of(kit::array(&answers.next().and_then(Result::ok).unwrap_or_default())));
                    screen["timer"] = answers.next().and_then(Result::ok).unwrap_or_default();
                }
            }
            "recent" => {
                let mut answers = service.gets(vec![week, format!("{API}/timers/current")]).await.into_iter();
                let tasks = tasks_of(&kit::listed(&answers.next().unwrap_or(Ok(Value::Null))?, "")?);
                screen["rows"] = json!(tasks);
                screen["spent"] = json!(tasks);
                screen["timer"] = answers.next().and_then(Result::ok).unwrap_or_default();
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "projects" => projects(screen, view),
            "log" => log_form(screen, view),
            _ => tasks(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let service = self.service.as_ref().map_err(Clone::clone)?;
        let name = kit::short(text(&data, "name"));
        match verb {
            "start" => {
                service.send(Method::POST, &format!("{API}/timers"), Some(json!({"task": data["id"]}))).await?;
                Ok(After::Changed("Timer Started".into(), name))
            }
            "stop" => {
                let done = service.send(Method::DELETE, &format!("{API}/timers/current"), None).await?;
                let task = kit::short(text(&done["taskTime"]["task"], "name"));
                Ok(After::Changed("Timer Stopped".into(), if task.is_empty() { name } else { task }))
            }
            "log" => {
                kit::typed(screen, payload);
                let hours = kit::entry(payload, "hours").parse::<f64>().ok().filter(|h| (0.0..=24.0).contains(h) && *h > 0.0);
                let day = match kit::entry(payload, "date") {
                    "" => Some(Local::now().date_naive()),
                    typed => time::typed_day(typed).map(|(day, _)| day),
                };
                let (Some(hours), Some(day)) = (hours, day) else {
                    let wrong = if hours.is_none() { ("hours", "Choose how long") } else { ("date", time::DAY_HINT) };
                    return Err(kit::invalid(screen, payload, &[(wrong.0, wrong.1.into())]));
                };
                let url = format!("{API}/tasks/{}/time", kit::part(text(&screen["task"], "id")));
                let spent = (hours * 3600.0).round() as u64;
                service.send(Method::POST, &url, Some(json!({"time": spent, "date": day.to_string()}))).await?;
                Ok(After::Done("Time Logged".into(), format!("{} on {}", seconds(spent), text(&screen["task"], "name"))))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

fn projects(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let mut rows = vec![];
    for project in kit::array(&screen["rows"]).iter().filter(|p| p["status"] != "archived") {
        let (id, name) = (kit::id(&project["id"]), text(project, "name"));
        let show = view.action("Show Tasks", "push", json!({"kind": "tasks", "server": true, "project": id, "name": name}));
        rows.push(Row { id: &id, title: name, icon: kit::icon("folder", "secondarytext"), actions: vec![show, refresh.clone()], ..Row::default() }.build());
    }
    Page::new("Projects", kit::list(kit::rows_or(rows, "No Projects Found", "Try another name.", &[refresh]), kit::searched("Search projects", screen)))
}

fn tasks(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let timer = &screen["timer"];
    let active = if timer["status"] == "active" { &timer["task"]["id"] } else { &Value::Null };
    let spent = kit::array(&screen["spent"]);
    let mut found: Vec<&Value> = kit::array(&screen["rows"]).iter().collect();
    found.sort_by_key(|task| active.is_null() || task["id"] != *active);
    let mut rows = vec![];
    for task in found {
        let (id, name) = (kit::id(&task["id"]), text(task, "name"));
        let data = json!({"id": id, "name": name});
        let on = *active == id.as_str();
        let recent = kit::found(spent, &id).and_then(|t| t["recent"].as_u64()).unwrap_or_default();
        let mut actions = vec![if on { view.action("Stop Timer", "stop", data.clone()) } else { view.action("Start Timer", "start", data.clone()) }];
        actions.push(view.action("Log Time", "push", json!({"kind": "log", "task": data})));
        kit::key(view, "l");
        actions.push(refresh.clone());
        rows.push(
            Row {
                id: &id,
                title: name,
                subtitle: &if recent == 0 { String::new() } else { format!("{} min in the last 7 days", recent / 60) },
                icon: kit::icon(if on { "play" } else { "check-list" }, if on { "green" } else { "secondarytext" }),
                accessories: if on { vec![kit::tag("Timer running", "green")] } else { vec![] },
                actions,
                ..Row::default()
            }
            .build(),
        );
    }
    let recent = screen["kind"] == "recent";
    let (title, message) = if recent { ("No Recent Tasks", "You logged no time in the last 7 days.") } else { ("No Tasks Found", "This project has no open task like that.") };
    let props = if recent { json!({"searchBarPlaceholder": "Search recent tasks"}) } else { kit::searched("Search tasks", screen) };
    let page = if recent { "Recent Tasks" } else { text(screen, "name") };
    Page::new(page, kit::list(kit::rows_or(rows, title, message, &[refresh]), props))
}

fn log_form(screen: &Value, view: &mut View) -> Page {
    let send = view.submit("Log Time", "log", Value::Null);
    let steps: [u64; 18] = [1, 2, 3, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 32];
    let options: Vec<Value> = steps.iter().map(|quarters| json!([(*quarters as f64 / 4.0).to_string(), seconds(quarters * 900)])).collect();
    let fields = vec![
        kit::describe("Task", &kit::short(text(&screen["task"], "name"))),
        kit::field("Dropdown", "hours", "Time", screen, json!("1"), json!({"options": options})),
        kit::date_field("date", "Day", screen, &Local::now().date_naive().to_string()),
    ];
    Page::new("Log Time", kit::form(fields, vec![send]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_added_up_by_task() {
        let record = |id: &str, time: u64| json!({"time": time, "task": {"id": id, "name": format!("Задача {id}")}});
        let tasks = tasks_of(&[record("a", 60), record("b", 5), record("a", 120), json!({"time": 9}), json!(null)]);
        assert_eq!(tasks, [json!({"id": "a", "name": "Задача a", "recent": 180}), json!({"id": "b", "name": "Задача b", "recent": 5})]);
    }

    #[test]
    fn timers_are_described() {
        assert_eq!(running(&json!({"status": "stopped"})), None);
        assert_eq!(running(&json!({"status": "active", "duration": 3900, "comment": "код", "task": {"name": "Docs"}})), Some("Docs, 1h 5m, код".into()));
        assert_eq!(running(&json!({"status": "active"})), Some("0m".into()));
    }
}
