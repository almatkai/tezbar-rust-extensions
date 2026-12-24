//! Clockify: recent entries, the running timer and new entries.
pub mod menu;

use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::time;
use chrono::{DateTime, NaiveTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const SITE: &str = "https://app.clockify.me";
const CLOCK_HINT: &str = "HH:MM for today, or YYYY-MM-DD HH:MM";

struct Clockify {
    account: Result<Account, Fault>,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "clockifymenu" {
        return menu::handle(ctx, op, payload).await;
    }
    menu::learn(payload);
    kit::serve(&Clockify { account: Account::from(payload) }, ctx, op, payload, state).await
}

#[derive(Clone)]
pub struct Account {
    service: Service,
    api: String,
}

impl Account {
    fn from(payload: &Value) -> Result<Self, Fault> {
        let missing = "Create an API key in your Clockify profile settings and paste it into the extension settings.";
        let key = kit::secret(payload, "token", "Clockify Is Not Set Up", missing, Some(("Open Clockify Settings", "https://app.clockify.me/user/preferences#advanced")))?;
        let host = match text(&payload["preferences"], "region") {
            "USA" => "use2",
            "AU" => "apse2",
            "EU" => "euc1",
            "UK" => "euw2",
            _ => "api",
        };
        Ok(Self { service: Service::new("X-Api-Key", key.clone(), &key), api: format!("https://{host}.clockify.me/api/v1") })
    }

    /// The user and the workspace they work in.
    async fn who(&self) -> Result<Value, Fault> {
        let user = self.service.get(&format!("{}/user", self.api)).await?;
        let id = kit::id(&user["id"]);
        if id.is_empty() {
            return Err("Clockify sent an answer this extension does not understand".into());
        }
        let mut workspace = [text(&user, "defaultWorkspace"), text(&user, "activeWorkspace")].into_iter().find(|w| !w.is_empty()).unwrap_or_default().to_owned();
        if workspace.is_empty() {
            let all = self.service.get(&format!("{}/workspaces", self.api)).await?;
            workspace = kit::id(&all[0]["id"]);
        }
        if workspace.is_empty() {
            return Err(Fault::titled("No Workspace", "Your Clockify account has no workspace yet."));
        }
        Ok(json!({"workspace": workspace, "user": id}))
    }

    fn workspace(&self, who: &Value) -> String {
        format!("{}/workspaces/{}", self.api, kit::part(text(who, "workspace")))
    }

    fn entries(&self, who: &Value, query: &str) -> String {
        format!("{}/user/{}/time-entries{query}", self.workspace(who), kit::part(text(who, "user")))
    }

    async fn list(&self, url: &str) -> Result<Vec<Value>, Fault> {
        Ok(kit::listed(&self.service.get(url).await?, "")?.iter().map(entry).collect())
    }

    /// The running entry, or `null`.
    async fn running(&self, who: &Value) -> Result<Value, Fault> {
        let found = self.list(&self.entries(who, "?in-progress=true&hydrated=true")).await?;
        Ok(found.into_iter().next().unwrap_or_default())
    }

    async fn recent(&self, who: &Value) -> Result<Vec<Value>, Fault> {
        Ok(distinct(self.list(&self.entries(who, "?hydrated=true&page-size=500")).await?))
    }

    async fn stop(&self, who: &Value, end: DateTime<Utc>) -> Result<(), Fault> {
        self.service.send(Method::PATCH, &self.entries(who, ""), Some(json!({"end": time::iso(end)}))).await.map(drop)
    }

    /// Starts an entry, or adds a finished one when it has an end.
    async fn add(&self, who: &Value, entry: &Value, start: DateTime<Utc>, end: Option<DateTime<Utc>>) -> Result<(), Fault> {
        let url = format!("{}/time-entries", self.workspace(who));
        self.service.send(Method::POST, &url, Some(request(entry, start, end))).await.map(drop)
    }
}

/// What this extension needs of a time entry.
fn entry(raw: &Value) -> Value {
    let tags = kit::array(&raw["tags"]);
    let ids: Vec<&Value> = tags.iter().map(|tag| &tag["id"]).collect();
    json!({
        "id": raw["id"], "description": kit::short(text(raw, "description")), "billable": raw["billable"],
        "projectId": raw["project"]["id"], "project": text(&raw["project"], "name"), "client": text(&raw["project"], "clientName"),
        "color": raw["project"]["color"], "taskId": raw["task"]["id"], "task": text(&raw["task"], "name"),
        "tagIds": if tags.is_empty() { raw["tagIds"].clone() } else { json!(ids) },
        "tags": tags.iter().map(|tag| text(tag, "name")).collect::<Vec<_>>(),
        "start": raw["timeInterval"]["start"], "end": raw["timeInterval"]["end"],
    })
}

/// The latest entry of every combination of project, task and description.
fn distinct(entries: Vec<Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    entries.into_iter().filter(|e| seen.insert(json!([e["projectId"], e["taskId"], e["description"]]).to_string())).collect()
}

fn request(entry: &Value, start: DateTime<Utc>, end: Option<DateTime<Utc>>) -> Value {
    let mut body = json!({"start": time::iso(start), "description": text(entry, "description"), "customFieldValues": []});
    if let Some(end) = end {
        body["end"] = json!(time::iso(end));
    }
    for name in ["projectId", "taskId", "tagIds", "billable"] {
        if !entry[name].is_null() && entry[name] != "" {
            body[name] = entry[name].clone();
        }
    }
    body
}

fn length(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    if minutes < 60 { format!("{minutes}m") } else { format!("{}h {}m", minutes / 60, minutes % 60) }
}

fn since(entry: &Value) -> i64 {
    time::parse_moment(text(entry, "start")).map_or(0, |start| (Utc::now() - start).num_seconds())
}

fn joined(parts: &[&str]) -> String {
    parts.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" • ")
}

/// A typed time that is not in the future: `9:30` is today.
fn clock(typed: &str) -> Option<DateTime<Utc>> {
    let moment = match NaiveTime::parse_from_str(typed, "%H:%M") {
        Ok(clock) => time::moment(time::now().date().and_time(clock)),
        Err(_) => {
            let (day, clock) = time::typed_day(typed)?;
            time::moment(day.and_time(clock?))
        }
    };
    (moment <= Utc::now()).then_some(moment)
}

impl App for Clockify {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "entries", "local": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        if screen["who"].is_null() {
            screen["who"] = account.who().await?;
        }
        let who = screen["who"].clone();
        let base = account.workspace(&who);
        match text(screen, "kind") {
            "entries" => {
                let (recent, running) = tokio::join!(account.recent(&who), account.running(&who));
                let running = running?;
                let rows: Vec<Value> = recent?.into_iter().filter(|e| e["id"] != running["id"]).collect();
                screen["rows"] = json!(rows);
                screen["running"] = running;
            }
            "projects" => {
                let all = account.service.get(&format!("{base}/projects?page-size=1000&archived=false")).await?;
                let mut rows = vec![json!({"id": "", "name": "No Project"})];
                rows.extend(kit::listed(&all, "")?.iter().map(|p| json!({"id": p["id"], "name": p["name"], "client": p["clientName"], "color": p["color"], "billable": p["billable"]})));
                screen["rows"] = json!(rows);
            }
            "entry" => {
                let mut wanted = vec![format!("{base}/tags?page-size=1000&archived=false")];
                let project = kit::id(&screen["project"]["id"]);
                if !project.is_empty() {
                    wanted.push(format!("{base}/projects/{}/tasks?page-size=1000", kit::part(&project)));
                }
                for (name, answer) in ["tags", "tasks"].into_iter().zip(account.service.gets(wanted).await) {
                    screen[name] = json!(kit::listed(&answer?, "")?);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "projects" => projects(screen, view),
            "entry" => entry_form(screen, view),
            "stop" => {
                let send = view.submit("Stop Timer", "stop-at", Value::Null);
                let field = kit::field("TextField", "end", "Ended at", screen, json!(""), json!({"required": true, "placeholder": CLOCK_HINT}));
                Page::new("Stop Timer", kit::form(vec![field], vec![send]))
            }
            _ => entries(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        let who = screen["who"].clone();
        let after = match verb {
            "tags" => {
                screen["tagged"] = json!(screen["tagged"] != true);
                return Ok(After::Redraw);
            }
            "stop" => {
                account.stop(&who, Utc::now()).await?;
                After::Changed("Timer Stopped".into(), String::new())
            }
            "stop-at" => {
                kit::typed(screen, payload);
                let started = time::parse_moment(text(&screen["running"], "start"));
                let Some(end) = clock(kit::entry(payload, "end")).filter(|end| started.is_none_or(|start| *end > start)) else {
                    let hint = format!("Enter a time after the start and not in the future: {CLOCK_HINT}");
                    return Err(kit::invalid(screen, payload, &[("end", hint)]));
                };
                account.stop(&who, end).await?;
                After::Done("Timer Stopped".into(), String::new())
            }
            "restart" => {
                account.add(&who, &data, Utc::now(), None).await?;
                After::Changed("Timer Started".into(), text(&data, "description").to_owned())
            }
            "save" => {
                let start = save(account, payload, screen).await?;
                After::Finished(json!({"title": if start { "Timer Started" } else { "Time Entry Added" },
                    "message": joined(&[kit::entry(payload, "description"), text(&screen["project"], "name")]), "links": [["Open Clockify", SITE]]}))
            }
            _ => return Err(Fault::unknown()),
        };
        menu::wake();
        Ok(after)
    }
}

/// Sends the form. True when it started a timer.
async fn save(account: &Account, payload: &Value, screen: &mut Value) -> Result<bool, Fault> {
    kit::typed(screen, payload);
    let running = screen["mode"] == "start";
    let (typed_start, typed_end) = (kit::entry(payload, "start"), kit::entry(payload, "end"));
    let start = if running && typed_start.is_empty() { Some(Utc::now()) } else { clock(typed_start) };
    let end = clock(typed_end).filter(|end| start.is_none_or(|start| *end > start));
    let mut wrong = vec![];
    if start.is_none() {
        wrong.push(("start", format!("Enter a time that is not in the future: {CLOCK_HINT}")));
    }
    if !running && end.is_none() {
        wrong.push(("end", format!("Enter a time after the start and not in the future: {CLOCK_HINT}")));
    }
    let Some(start) = start.filter(|_| wrong.is_empty()) else {
        return Err(kit::invalid(screen, payload, &wrong));
    };
    let entry = json!({
        "description": kit::entry(payload, "description"), "projectId": screen["project"]["id"], "billable": screen["project"]["billable"],
        "taskId": kit::entry(payload, "task"), "tagIds": kit::picked(payload, "tags", &kit::pairs(&screen["tags"], "name")),
    });
    account.add(&screen["who"], &entry, start, if running { None } else { end }).await?;
    Ok(running)
}

fn entries(screen: &Value, view: &mut View) -> Page {
    let who = &screen["who"];
    let mut push = |title: &str, mode: &str| view.action(title, "push", json!({"kind": "projects", "local": true, "mode": mode, "who": who}));
    let (start, add) = (push("Start New Timer", "start"), push("Add Time Entry", "add"));
    let tags = view.action(if screen["tagged"] == true { "Hide Tags" } else { "Show Tags" }, "tags", Value::Null);
    kit::key(view, "t");
    let site = view.action("Open Clockify", "open", SITE);
    let common = [start.clone(), add, tags, site, kit::refresh(view)];
    let row = |entry: &Value, mut actions: Vec<String>| {
        actions.extend(common.iter().cloned());
        let running = !screen["running"].is_null() && screen["running"]["id"] == entry["id"];
        let names: Vec<&str> = kit::array(&entry["tags"]).iter().filter_map(Value::as_str).collect();
        let mut accessories = vec![kit::note(if running { length(since(entry)) } else { String::new() })];
        if screen["tagged"] == true {
            accessories.extend(names.iter().take(5).map(|name| kit::tag(kit::short(name), "secondarytext")));
        }
        let description = text(entry, "description");
        Row {
            id: &kit::id(&entry["id"]),
            title: if description.is_empty() { "No Description" } else { description },
            subtitle: &joined(&[text(entry, "project"), text(entry, "task"), text(entry, "client")]),
            icon: kit::icon(if running { "play" } else { "dot" }, kit::hex(&entry["color"]).unwrap_or("secondarytext")),
            accessories,
            actions,
            ..Row::default()
        }
        .build()
    };
    let words = |e: &Value| format!("{} {} {} {} {}", text(e, "description"), text(e, "project"), text(e, "task"), text(e, "client"), e["tags"]);
    let (found, more) = kit::matching(screen, words);
    let mut rows = vec![];
    let running = &screen["running"];
    if running.is_object() {
        let stop = view.action("Stop Timer", "stop", Value::Null);
        let later = view.action("Stop at…", "push", json!({"kind": "stop", "who": who, "running": running}));
        rows.push(tezbar_port_kit::ui::section("Running", vec![row(running, vec![stop, later])]));
    }
    let recent: Vec<Value> = found
        .into_iter()
        .map(|entry| {
            let restart = view.action("Start Timer", "restart", entry.clone());
            row(entry, vec![restart])
        })
        .collect();
    if !recent.is_empty() {
        rows.push(tezbar_port_kit::ui::section("Recent", recent));
    }
    Page::new("Time Tracking", kit::list(kit::rows_or(rows, "No Time Entries", "Start your first timer.", &[start]), kit::local("Search recent entries", more)))
}

fn projects(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |p| format!("{} {}", text(p, "name"), text(p, "client")));
    let mut rows = vec![];
    for project in found {
        let choose = view.action("Choose Project", "push", json!({"kind": "entry", "who": screen["who"], "mode": screen["mode"], "project": project}));
        let color = kit::hex(&project["color"]).unwrap_or("secondarytext");
        let id = kit::id(&project["id"]);
        let id = if id.is_empty() { "none" } else { &id };
        rows.push(Row { id, title: text(project, "name"), subtitle: text(project, "client"), icon: kit::icon("dot", color), actions: vec![choose], ..Row::default() }.build());
    }
    Page::new("Choose a Project", kit::list(kit::rows_or(rows, "No Project Found", "Try another name.", &[]), kit::local("Search projects", more)))
}

fn entry_form(screen: &Value, view: &mut View) -> Page {
    let start = screen["mode"] == "start";
    let title = if start { "Start New Timer" } else { "Add Time Entry" };
    let send = view.submit(if start { "Start Timer" } else { "Add Entry" }, "save", Value::Null);
    let mut fields = vec![
        kit::describe("Project", &kit::short(text(&screen["project"], "name"))),
        kit::field("TextField", "description", "Description", screen, json!(""), json!({"placeholder": "What you work on"})),
    ];
    let mut tasks = vec![json!(["", "No Task"])];
    tasks.extend(kit::pairs(&screen["tasks"], "name").iter().map(|(id, name)| json!([id, name])));
    if tasks.len() > 1 {
        fields.push(kit::field("Dropdown", "task", "Task", screen, json!(""), json!({"options": tasks})));
    }
    let tags = kit::pairs(&screen["tags"], "name");
    if !tags.is_empty() {
        fields.push(kit::tag_field("tags", "Tags", screen, &tags, &[]));
    }
    let hint = if start { "Now, if empty. HH:MM for an earlier start" } else { CLOCK_HINT };
    fields.push(kit::field("TextField", "start", "Started at", screen, json!(""), json!({"placeholder": hint, "required": !start})));
    if !start {
        fields.push(kit::field("TextField", "end", "Ended at", screen, json!(""), json!({"placeholder": CLOCK_HINT, "required": true})));
    }
    Page::new(title, kit::form(fields, vec![send]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_told_apart_by_project_task_and_text() {
        let raw = |id: &str, project: &str, words: &str| entry(&json!({"id": id, "description": words, "project": {"id": project, "name": "П"}, "tags": [{"id": "t", "name": "тег"}]}));
        let left = distinct(vec![raw("1", "a", "x"), raw("2", "a", "x"), raw("3", "b", "x"), raw("4", "a", "у 😀")]);
        assert_eq!(left.iter().map(|e| text(e, "id")).collect::<String>(), "134");
        assert_eq!(left[0]["tagIds"], json!(["t"]));
    }

    #[test]
    fn a_request_holds_only_what_is_known() {
        let at = |raw| time::parse_moment(raw).unwrap();
        let body = request(&json!({"description": "x", "projectId": "p", "taskId": "", "tagIds": [], "billable": null}), at("2026-01-02T03:04:05Z"), None);
        assert_eq!(body, json!({"start": "2026-01-02T03:04:05.000Z", "description": "x", "customFieldValues": [], "projectId": "p", "tagIds": []}));
        assert_eq!(request(&Value::Null, at("2026-01-02T03:04:05Z"), Some(at("2026-01-02T04:04:05Z")))["end"], "2026-01-02T04:04:05.000Z");
    }

    #[test]
    fn typed_times_are_in_the_past() {
        assert!(clock("00:00").is_some());
        assert!(clock("2026-01-02 03:04").is_some());
        for bad in ["", "2026-01-02", "9999-01-02 03:04", "25:00", "полдень"] {
            assert_eq!(clock(bad), None, "{bad}");
        }
        assert_eq!((length(-5), length(3540), length(3661)), ("0m".into(), "59m".into(), "1h 1m".into()));
    }
}
