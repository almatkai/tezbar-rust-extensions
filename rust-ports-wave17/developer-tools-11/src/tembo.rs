//! Tembo: start coding tasks, watch them in a list and in the menu bar.
use crate::kit::{self, array, entry, line, note, tag, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::{part, Service};
use crate::{secrets, tray::{self, Menu, Source}};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const API: &str = "https://api.tembo.io/public-api";
const SITE: &str = "https://app.tembo.io";
/// The last list, for the time Tembo cannot be reached.
const STORE: &str = "tasks";
const SECRET: &str = "key";
const FILTER: &str = "tasks-filter";
const WEEK: i64 = 7 * 24 * 3_600_000;
const FILTERS: [(&str, &str); 8] = [
    ("all", "All Tasks"),
    ("active", "Active (Open + Queued)"),
    ("recently-done", "Recently Completed"),
    ("queued", "Queued"),
    ("open", "Open"),
    ("closed", "Closed"),
    ("merged", "Merged"),
    ("failed", "Failed"),
];

struct Tembo;

fn key(payload: &Value) -> Result<String, Fault> {
    kit::token(payload, "apiKey", "Tembo API Key", "Make a key in the Tembo dashboard under Settings, API Keys, and enter it in the extension settings.")
}

fn service(key: &str) -> Service {
    Service { name: "Tembo", secret: key.into() }
}

/// What became of the last solution of a task.
fn status(task: &Value) -> &'static str {
    let Some(last) = array(&task["solutions"]).last() else { return "queued" };
    match (text(last, "status"), text(&last["pullRequest"][0], "status")) {
        ("Success", "merged") => "merged",
        ("Success", "closed") => "closed",
        ("Success", _) => "open",
        ("Failed", _) => "failed",
        _ => "queued",
    }
}

/// The few things that are shown of a task.
fn task(raw: &Value) -> Value {
    let repo = match (text(raw, "kind"), text(&raw["issueSource"], "name")) {
        ("user-supplied", _) => "User Supplied",
        (_, "") => "Unknown",
        (_, name) => name,
    };
    let at = |field: &str| kit::moment(text(raw, field)).unwrap_or(0);
    json!({
        "id": raw["id"], "title": line(text(raw, "title")), "repo": line(repo), "status": status(raw),
        "solutions": array(&raw["solutions"]).len(), "created": at("createdAt"), "queued": at("lastQueuedAt"),
    })
}

async fn tasks(key: &str, limit: usize) -> Result<Vec<Value>, Fault> {
    let service = service(key);
    let answer = service.read(|| web::Request::get(format!("{API}/task/list?limit={limit}&page=1")).bearer(key)).await?;
    match &answer["issues"] {
        Value::Array(rows) => Ok(rows.iter().filter(|row| !text(row, "id").is_empty()).map(task).collect()),
        Value::Null if answer.is_object() => Ok(vec![]),
        _ => Err(service.strange()),
    }
}

async fn repositories(key: &str) -> Result<Vec<Value>, Fault> {
    let service = service(key);
    let answer = service.read(|| web::Request::get(format!("{API}/repository/list")).bearer(key)).await?;
    let rows = answer["codeRepositories"].as_array().ok_or_else(|| service.strange())?;
    Ok(rows.iter().filter(|row| !text(row, "id").is_empty()).map(|row| json!([row["id"], line(text(row, "name"))])).collect())
}

/// Whose list was kept, without keeping the key.
fn account(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    digest.as_ref()[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

fn recent(task: &Value) -> bool {
    matches!(text(task, "status"), "closed" | "merged") && task["created"].as_i64().unwrap_or(0) > kit::now() - WEEK
}

fn passes(task: &Value, filter: &str) -> bool {
    match filter {
        "active" => matches!(text(task, "status"), "open" | "queued"),
        "recently-done" => recent(task),
        "queued" | "open" | "closed" | "merged" | "failed" => text(task, "status") == filter,
        _ => true,
    }
}

fn color(status: &str) -> &'static str {
    match status {
        "open" => kit::GREEN,
        "merged" => kit::PURPLE,
        "failed" => kit::RED,
        "queued" => kit::YELLOW,
        _ => kit::GRAY,
    }
}

fn link(id: &str) -> String {
    format!("{SITE}/tasks/{}", part(id))
}

fn filter(screen: &Value) -> &str {
    Some(text(screen, "filter")).filter(|chosen| FILTERS.iter().any(|(value, _)| value == chosen)).unwrap_or("all")
}

fn task_list(screen: &Value, view: &mut View) -> Page {
    let chosen = filter(screen);
    let mut screen = screen.clone();
    if let Some(rows) = screen["rows"].as_array_mut() {
        rows.retain(|row| passes(row, chosen));
    }
    let (rows, more) = kit::matching(&screen, |row| ["title", "repo", "status"].map(|key| text(row, key)).join(" "));
    let number = rows.len();
    let build = |row: &Value| {
        let (id, state) = (text(row, "id"), text(row, "status"));
        let actions = vec![view.action("Open in Tembo", "open", link(id)), kit::copy(view, "Copy Task URL", &link(id), "Task URL copied"), kit::refresh(view)];
        let solutions = row["solutions"].as_u64().unwrap_or(0) as usize;
        let accessories = vec![
            note(text(row, "repo")),
            note(kit::count(solutions, "solution")),
            note(row["created"].as_i64().filter(|at| *at > 0).map(kit::ago).unwrap_or_default()),
            tag(state, color(state)),
        ];
        Row { id, title: text(row, "title"), icon: kit::tinted("●", color(state)), accessories, actions, ..Row::default() }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let children = if rows.is_empty() {
        let ids = [view.action("Open Tembo", "open", SITE), kit::refresh(view)];
        kit::rows_or(rows, "No Tasks", "No task matches this filter.", &ids)
    } else {
        let title = FILTERS.iter().find(|(value, _)| *value == chosen).map_or("", |(_, title)| title);
        let mut section = ui::section(title, rows);
        let outdated = text(&screen, "outdated");
        let number = kit::count(number, "task");
        section["props"]["subtitle"] = json!(if outdated.is_empty() { number } else { format!("{number}, not up to date. {outdated}") });
        vec![section]
    };
    Page::new("Tembo Tasks", kit::list(children, kit::searched("Search tasks", &screen, more)))
}

fn task_form(screen: &Value, view: &mut View) -> Page {
    let repositories = array(&screen["repositories"]);
    let mut fields = vec![kit::field("TextArea", "taskAssignment", "Task Assignment", screen, json!(""), json!({"placeholder": "Assign a task to Tembo"}))];
    if repositories.is_empty() {
        let trouble = text(screen, "trouble");
        let message = if trouble.is_empty() { "No repositories found. Check your Git integrations in Tembo." } else { trouble };
        fields.push(kit::describe("Repository", message));
    } else {
        fields.push(kit::field("Dropdown", "repository", "Repository", screen, repositories[0][0].clone(), json!({"options": repositories})));
    }
    let mut ids = vec![view.submit("Create Task", "create", Value::Null)];
    ids.push(view.action("Open Tembo Web", "open", SITE));
    kit::key(view, "o");
    ids.push(kit::refresh(view));
    Page::new("Create Task", kit::form(fields, ids))
}

impl App for Tembo {
    fn home(&self, payload: &Value) -> Value {
        if text(payload, "command") == "create-task" { json!({"view": "create"}) } else { json!({"view": "tasks", "local": true}) }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let key = key(payload)?;
        if screen["view"] == "create" {
            // A task can also be made without the list of repositories.
            let found = repositories(&key).await;
            screen["trouble"] = found.as_ref().err().map(|fault| json!(fault.told())).unwrap_or(Value::Null);
            screen["repositories"] = match found {
                Err(fault) if fault.settings => return Err(fault),
                found => found.unwrap_or_default().into(),
            };
            return Ok(());
        }
        if !screen["filter"].is_string() {
            screen["filter"] = kit::remembered(ctx, FILTER).await;
        }
        let account = account(&key);
        match tasks(&key, 30).await {
            Ok(mut rows) => {
                rows.sort_by_key(|row| std::cmp::Reverse(row["created"].as_i64()));
                let kept = json!({"account": account, "rows": rows});
                sdk::update_store(ctx, STORE, move |store| {
                    *store = kept;
                    Ok(())
                })
                .await?;
                screen["rows"] = rows.into();
                screen["outdated"] = Value::Null;
                Ok(())
            }
            Err(fault) => {
                let kept = sdk::read_store(ctx, STORE).await.unwrap_or(Value::Null);
                if fault.settings || kept["account"] != account.as_str() || array(&kept["rows"]).is_empty() {
                    return Err(fault);
                }
                screen["rows"] = kept["rows"].clone();
                screen["outdated"] = json!(fault.told());
                Ok(())
            }
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["view"] == "create" { task_form(screen, view) } else { task_list(screen, view) }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let choice = Choice { tooltip: "Filter Tasks", key: "filter", selected: filter(screen), reload: false, keep: Some(FILTER) };
        (screen["view"] == "tasks").then(|| choice.build(view, &kit::options(&FILTERS)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "create" {
            return Err(Fault::unknown());
        }
        kit::typed(screen, payload, &[]);
        let (key, prompt) = (key(payload)?, entry(payload, "taskAssignment"));
        if prompt.is_empty() {
            kit::check(screen, vec![("taskAssignment".into(), "Describe the task".into())])?;
        }
        let repository = entry(payload, "repository");
        let place = array(&screen["repositories"]).iter().find(|one| one[0] == repository).map_or("no repository", |one| one[1].as_str().unwrap_or_default());
        let question = format!("Tembo starts an agent on this task right away.\n\nRepository: {place}\n\n{}", kit::plain(prompt, 600));
        if !kit::confirm(ctx, "Create this task?", &question, "Create Task").await? {
            return Ok(After::Stay);
        }
        let short: String = prompt.chars().take(50).collect();
        let dots = if prompt.chars().count() > 50 { "..." } else { "" };
        let mut body = json!({"title": format!("Task: {short}{dots}"), "prompt": prompt, "json": "{}", "queueRightAway": true});
        if !repository.is_empty() {
            body["codeRepoIds"] = json!([repository]);
        }
        let request = web::Request::post(format!("{API}/task/create"), body).bearer(&key).timeout(30);
        let made = service(&key).change(request, "Look at your tasks in Tembo before you create it again.").await?;
        Ok(After::Done("Task Created".into(), line(text(&made, "title"))))
    }
}

/// The item in the menu bar.
pub struct Bar;

static KNOWN: Mutex<Vec<Value>> = Mutex::const_new(vec![]);

fn build(tasks: &[Value]) -> Menu {
    let mut menu = Menu::default();
    let of = |test: &dyn Fn(&Value) -> bool| tasks.iter().filter(|task| test(task)).collect::<Vec<_>>();
    let (active, failed) = (of(&|task| passes(task, "active")), of(&|task| passes(task, "failed")));
    let done = of(&recent);
    menu.title = active.len().to_string();
    menu.tooltip = format!("Tembo: {}", kit::count(active.len(), "active task"));
    let mut add = |title: &str, rows: &[&Value]| {
        menu.label(title);
        for task in rows {
            let created = task["created"].as_i64().unwrap_or(0);
            menu.action(&format!("{} · {} · {}", text(task, "title"), text(task, "repo"), kit::ago(created)), json!({"task": task["id"]}));
        }
    };
    add(if active.is_empty() { "No Active Tasks" } else { "Active Tasks" }, &active);
    if !failed.is_empty() {
        add("Failed Tasks", &failed);
    }
    if !done.is_empty() {
        add("Recently Completed", &done[..done.len().min(3)]);
    }
    menu.separator();
    menu.action("Open Tembo", json!({"task": ""}));
    menu.command("View All Tasks", "view-tasks");
    menu
}

impl Source for Bar {
    const KEY: &'static str = "menubar-tasks";
    const NAME: &'static str = "Tembo";
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(ctx: &ExtensionContext) -> Result<Menu, String> {
        let mut known = KNOWN.lock().await;
        let trouble = match tasks(&secrets::load(ctx, SECRET).await?, 20).await {
            Ok(mut rows) => {
                rows.sort_by_key(|row| std::cmp::Reverse((row["queued"].as_i64(), row["created"].as_i64())));
                *known = rows;
                None
            }
            Err(fault) if known.is_empty() => return Err(fault.told()),
            Err(fault) => Some(fault.told()),
        };
        let mut menu = build(&known);
        if let Some(trouble) = trouble {
            menu.tooltip.push_str(" (not up to date)");
            menu.label(&format!("Not up to date. {trouble}"));
        }
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        let id = text(data, "task");
        ui::open_url(ctx, &if id.is_empty() { SITE.to_owned() } else { link(id) }).await.map(drop)
    }

    async fn forget(ctx: &ExtensionContext) -> Result<(), String> {
        KNOWN.lock().await.clear();
        secrets::remove(ctx, SECRET).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "menubar-tasks" {
        return kit::serve(&Tembo, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let key = key(payload).map_err(|fault| fault.told())?;
    secrets::save(ctx, SECRET, &key).await?;
    tray::enable::<Bar>(ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(id: &str, solutions: Value, days: i64) -> Value {
        let created = chrono::DateTime::from_timestamp_millis(kit::now() - days * 86_400_000).unwrap().to_rfc3339();
        json!({"id": id, "title": format!("Задача {id}"), "createdAt": created, "solutions": solutions, "issueSource": {"name": "app"}})
    }

    fn all() -> Vec<Value> {
        let done = |status: &str| json!([{"status": "Failed"}, {"status": "Success", "pullRequest": [{"status": status}]}]);
        let raws = [
            raw("1", json!([]), 0),
            raw("2", done("open"), 1),
            raw("3", done("merged"), 2),
            raw("4", done("closed"), 30),
            raw("5", json!([{"status": "Success", "pullRequest": []}, {"status": "Failed"}]), 0),
            raw("6", json!([{"status": "Pending"}]), 0),
            raw("7", json!([{"status": "Success"}]), 0),
        ];
        raws.iter().map(task).collect()
    }

    #[test]
    fn the_last_solution_decides_about_the_state() {
        let all = all();
        assert_eq!(all.iter().map(|task| text(task, "status")).collect::<Vec<_>>(), ["queued", "open", "merged", "closed", "failed", "queued", "open"]);
        let ids = |filter: &str| all.iter().filter(|task| passes(task, filter)).map(|task| text(task, "id")).collect::<String>();
        assert_eq!([ids("all"), ids("active"), ids("recently-done"), ids("closed"), ids("failed")], ["1234567", "1267", "3", "4", "5"]);
        assert_eq!((text(&task(&json!({"kind": "user-supplied", "solutions": {}})), "repo"), text(&task(&json!(5)), "repo")), ("User Supplied", "Unknown"));
    }

    #[test]
    fn the_menu_counts_active_tasks() {
        let menu = build(&all());
        assert_eq!((menu.title.as_str(), menu.tooltip.as_str()), ("4", "Tembo: 4 active tasks"));
        let lines = menu.lines();
        assert!(lines.contains(&"Задача 1 · app · just now") && lines.contains(&"Failed Tasks") && lines.contains(&"Recently Completed"), "{lines:?}");
        assert!(!lines.iter().any(|line| line.contains("Задача 4")));
        assert_eq!(build(&[]).lines()[0], "No Active Tasks");
    }
}
