//! Universal Inbox: the notifications of many services in one list. The user names the server, and
//! the key goes to that server only; a redirect is never followed.
mod marks;
mod show;

use crate::kit::{self, text, After, App, Choice, Errors, Fault, Page, Row, View};
use crate::net::{self, Service};
use crate::super_productivity::due;
use chrono::{DateTime, Days, Local, NaiveDate, SecondsFormat, Timelike, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::{Body, Request};

const LOOK: &str = "Refresh and look before you try again.";
const KINDS: [(&str, &str); 10] = [
    ("", "All Notifications"),
    ("Github", "GitHub"),
    ("Linear", "Linear"),
    ("GoogleMail", "Google Mail"),
    ("Slack", "Slack"),
    ("Todoist", "Todoist"),
    ("TickTick", "TickTick"),
    ("GoogleCalendar", "Google Calendar"),
    ("GoogleDrive", "Google Drive"),
    ("API", "API"),
];

struct Api {
    base: String,
    key: String,
}

impl Api {
    fn of(payload: &Value) -> Result<Self, Fault> {
        let key = kit::token(payload, "apiKey", "API Key", "Make an API key in your Universal Inbox profile and paste it into the extension settings.")?;
        let base = net::server(&kit::pref(payload, "universalInboxBaseUrl"))
            .ok_or_else(|| Fault::setup("Check the Instance URL", "The Universal Inbox instance URL in the settings has to be a plain address such as https://app.universal-inbox.com."))?;
        Ok(Self { base, key })
    }

    fn service(&self) -> Service {
        Service { name: "Universal Inbox", reason: |answer| answer["message"].as_str().map(str::to_owned), secret: self.key.clone() }
    }

    fn request(&self, method: Method, path: &str) -> Request {
        let request = Request::new(method, format!("{}/api/{path}", self.base)).bearer(&self.key).limit(16 * 1024 * 1024);
        if self.base.starts_with("http://") { request.allow_http() } else { request }
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.service().read(|| self.request(Method::GET, path)).await
    }

    /// A list, or the reason why there is none.
    async fn search(&self, path: &str, query: &str) -> Result<Vec<Value>, Fault> {
        match self.get(&net::address(path, &[("matches", query.trim())])).await? {
            Value::Array(list) => Ok(list),
            _ => Err(Fault::titled("Unexpected Answer", "Universal Inbox sent no list.")),
        }
    }

    /// Changes something, once.
    async fn change(&self, method: Method, path: &str, body: Value) -> Result<(), Fault> {
        self.service().change(self.request(method, path).body(Body::Json(body)), LOOK).await.map(drop)
    }

    async fn projects(&self, query: &str) -> Result<Vec<Value>, Fault> {
        let found = self.search("tasks/projects/search", query).await?;
        Ok(found.iter().filter(|project| project["source_id"].is_string()).take(200).map(|p| json!({"name": kit::line(text(p, "name")), "source_id": p["source_id"]})).collect())
    }
}

/// Six in the morning (UTC) of the next day; before six of the clock here, of the same day.
fn snoozed_until(now: DateTime<Utc>, hour_here: u32) -> Option<DateTime<Utc>> {
    let morning = |days: u64| Some(now.date_naive().checked_add_days(Days::new(days))?.and_hms_opt(6, 0, 0)?.and_utc());
    let at = morning(u64::from(hour_here >= 6))?;
    // Far from Greenwich the same day may already be over there.
    if at > now { Some(at) } else { morning(1) }
}

/// The start of a day here. Some days begin later than at midnight.
fn start_of(day: NaiveDate) -> Option<DateTime<Utc>> {
    (0..4).find_map(|hour| day.and_hms_opt(hour, 0, 0)?.and_local_timezone(Local).earliest()).map(|at| at.with_timezone(&Utc))
}

/// `project`, `due_at` and `priority` of the form for a task.
fn planned(screen: &mut Value, payload: &Value, mut errors: Errors) -> Result<Value, Fault> {
    let today = Local::now().date_naive();
    let raw = kit::entry(payload, "dueAt");
    // The app may add a time to the day.
    let day = due::parse(raw, today).or_else(|| due::iso(raw.split(['T', ' ']).next().unwrap_or_default()));
    match day {
        None if !raw.is_empty() => errors.push(("dueAt".into(), "Enter a day such as 2027-01-31, tomorrow or fri".into())),
        Some(day) if day < today => errors.push(("dueAt".into(), "Choose today or a later day".into())),
        _ => {}
    }
    kit::check(screen, errors)?;
    if text(&screen["project"], "source_id").is_empty() {
        return Err(Fault::titled("Choose a Project", "The task needs a project. Use the action Choose Project."));
    }
    let mut plan = json!({"project": screen["project"], "priority": kit::entry(payload, "priority").parse::<u8>().ok().filter(|p| (1..=4).contains(p)).unwrap_or(4)});
    if let Some(at) = day.and_then(start_of) {
        plan["due_at"] = json!({"type": "DateTimeWithTz", "content": at.to_rfc3339_opts(SecondsFormat::Secs, true)});
    }
    Ok(plan)
}

struct Inbox;

impl App for Inbox {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "list", "local": true, "filter": ""})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "detail" {
            return Ok(());
        }
        let api = Api::of(payload)?;
        match text(screen, "kind") {
            "create" | "plan" => {
                if screen["project"].is_null() {
                    screen["project"] = api.projects("").await?.into_iter().find(|project| project["name"] == "Inbox").unwrap_or_default();
                }
            }
            "projects" => screen["rows"] = json!(api.projects(text(screen, "query")).await?),
            "tasks" => {
                let found = api.search("tasks/search", text(screen, "query")).await?;
                let short = |task: &Value| Some(json!({"id": task["id"].as_str()?, "title": kit::line(text(task, "title")), "project": kit::line(text(task, "project"))}));
                screen["rows"] = found.iter().filter_map(short).take(200).collect();
            }
            _ => {
                let filter = text(screen, "filter");
                let mut query = vec![("status", "Unread,Read"), ("with_tasks", "true")];
                if !filter.is_empty() {
                    query.push(("notification_kind", filter));
                }
                let page = api.get(&net::address("notifications", &query)).await?;
                let found = page["content"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "This server sent no notifications. Check the instance URL in the settings."))?;
                let (now, room) = (Utc::now(), kit::room(found.len()));
                screen["rows"] = found.iter().take(kit::MOST).filter_map(|notification| show::read(notification, room, now)).collect();
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "detail" => detail(screen, view),
            "create" | "plan" => form(screen, view),
            "projects" | "tasks" => pick(screen, view),
            _ => list(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        (screen["kind"] == "list").then(|| Choice { tooltip: "Notification kind", key: "filter", selected: text(screen, "filter"), reload: true, keep: None }.build(view, &kit::options(&KINDS)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let title = text(&data, "title").to_owned();
        let (notification, task) = (format!("notifications/{}", net::part(text(&data, "id"))), format!("tasks/{}", net::part(text(&data, "task"))));
        let has_task = !text(&data, "task").is_empty();
        let (path, body, done) = match verb {
            "delete" => {
                let (question, message) = if has_task { ("Delete this task?", format!("The task \"{title}\" is deleted, not only its notification.")) } else { ("Delete this notification?", format!("\"{title}\" leaves the inbox.")) };
                if !kit::confirm(ctx, question, &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                (if has_task { task } else { notification }, json!({"status": "Deleted"}), if has_task { "Deleted the task" } else { "Deleted the notification" })
            }
            "unsubscribe" => {
                if !kit::confirm(ctx, "Unsubscribe?", &format!("You get no more notifications about \"{title}\"."), "Unsubscribe").await? {
                    return Ok(After::Stay);
                }
                (notification, json!({"status": "Unsubscribed"}), "Unsubscribed from the notification")
            }
            "snooze" => {
                let until = snoozed_until(Utc::now(), Local::now().hour()).ok_or("This computer has no usable date")?;
                (notification, json!({"snoozed_until": until.to_rfc3339_opts(SecondsFormat::Millis, true)}), "Snoozed the notification")
            }
            "complete" if has_task => (task, json!({"status": "Done"}), "Completed the task"),
            "choose" => return Ok(After::Give(1, json!({"project": data["project"]}), None)),
            "find-project" => {
                kit::typed(screen, payload);
                return Ok(After::Push(json!({"kind": "projects", "server": true})));
            }
            "link" => {
                Api::of(payload)?.change(Method::PATCH, &notification, json!({"status": "Deleted", "task_id": data["to"]})).await?;
                return Ok(After::Done("Linked the notification to the task".into(), title));
            }
            "create" => {
                kit::typed(screen, payload);
                let name = kit::entry(payload, "title").to_owned();
                let mut body = planned(screen, payload, if name.is_empty() { vec![("title".into(), "Enter a title".into())] } else { vec![] })?;
                body["title"] = json!(name);
                Api::of(payload)?.change(Method::POST, &format!("{notification}/task"), body).await?;
                return Ok(After::Done("Created the task".into(), kit::line(&name)));
            }
            "plan" if has_task => {
                kit::typed(screen, payload);
                let mut body = planned(screen, payload, vec![])?;
                body["project"] = body["project"]["name"].clone();
                Api::of(payload)?.change(Method::PATCH, &task, body).await?;
                return Ok(After::Done("Planned the task".into(), title));
            }
            _ => return Err(Fault::unknown()),
        };
        Api::of(payload)?.change(Method::PATCH, &path, body).await?;
        Ok(After::Changed(done.into(), title))
    }
}

/// Gives the last added action a shortcut with these modifiers.
fn keyed(view: &mut View, modifier: &str, key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": [modifier], "key": key});
    }
}

fn list(screen: &Value, view: &mut View) -> Page {
    let again = kit::refresh(view);
    let (found, more) = kit::matching(screen, |row| format!("{} {} {}", text(row, "title"), text(row, "subtitle"), text(row, "label")));
    let rows = found.into_iter().map(|row| {
        let data = json!({"id": row["id"], "title": row["title"], "task": row["task"]});
        let screen = |kind: &str| {
            let mut screen = data.clone();
            screen["kind"] = json!(kind);
            screen
        };
        let mut actions = vec![view.action("Show Details", "push", json!({"kind": "detail", "row": row}))];
        if let Some(url) = row["url"].as_str() {
            actions.push(view.action("Open in Browser", "open", url));
            kit::key(view, "enter");
        }
        actions.push(kit::danger(view, "Delete Notification", "delete", data.clone()));
        keyed(view, "ctrl", "d");
        actions.push(view.action("Unsubscribe from Notification", "unsubscribe", data.clone()));
        keyed(view, "ctrl", "u");
        actions.push(view.action("Snooze", "snooze", data.clone()));
        keyed(view, "ctrl", "s");
        if text(row, "task").is_empty() {
            actions.push(view.action("Create Task…", "push", screen("create")));
            keyed(view, "ctrl", "t");
            let mut tasks = screen("tasks");
            tasks["server"] = json!(true);
            actions.push(view.action("Link to Task…", "push", tasks));
            keyed(view, "ctrl", "l");
        } else {
            actions.push(view.action("Complete Task", "complete", data.clone()));
            keyed(view, "ctrl", "c");
            actions.push(view.action("Plan Task…", "push", screen("plan")));
            keyed(view, "ctrl", "t");
        }
        actions.push(again.clone());
        let accessories = kit::array(&row["accessories"]).to_vec();
        Row { id: text(row, "id"), title: text(row, "title"), subtitle: text(row, "subtitle"), icon: kit::glyph(text(row, "icon")), accessories, actions }.build()
    });
    let (title, message) = if text(screen, "query").trim().is_empty() { ("Inbox Zero 🎉", "There are no new notifications.") } else { ("No Matches", "No notification fits these words.") };
    let rows = kit::rows_or(rows.collect(), title, message, std::slice::from_ref(&again));
    Page::new("Universal Inbox", kit::list(rows, kit::searched("Filter notifications", screen, more)))
}

fn detail(screen: &Value, view: &mut View) -> Page {
    let row = &screen["row"];
    let mut actions: Vec<String> = row["url"].as_str().map(|url| view.action("Open in Browser", "open", url)).into_iter().collect();
    for link in kit::array(&row["links"]) {
        if let (Some(title), Some(url)) = (link[0].as_str(), link[1].as_str().filter(|url| !url.is_empty())) {
            actions.push(view.action(title, "open", url));
        }
    }
    let known = kit::array(&row["facts"]).iter().filter_map(|pair| Some(kit::fact(pair[0].as_str()?, pair[1].as_str()?)));
    let facts: Vec<(String, String)> = std::iter::once(kit::fact("Type", text(row, "label"))).chain(known).collect();
    Page::new(text(row, "title"), kit::detail(text(row, "markdown"), &facts, actions))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let create = screen["kind"] == "create";
    let title = text(screen, "title");
    let project = Some(text(&screen["project"], "name")).filter(|name| !name.is_empty()).unwrap_or("None yet. Use the action Choose Project.");
    let priorities = json!([["1", "Priority 1"], ["2", "Priority 2"], ["3", "Priority 3"], ["4", "Priority 4"]]);
    let children = vec![
        if create { kit::input("title", "Task Title", screen, title, "Enter a title") } else { kit::describe("Task Title", title) },
        kit::describe("Project", project),
        kit::field("DatePicker", "dueAt", "Due", screen, json!(Local::now().date_naive().to_string()), json!({"type": "date", "placeholder": "2027-01-31, tomorrow or fri"})),
        kit::field("Dropdown", "priority", "Priority", screen, json!("4"), json!({"options": priorities})),
    ];
    let data = json!({"id": screen["id"], "title": title, "task": screen["task"]});
    let (label, verb) = if create { ("Create Task", "create") } else { ("Plan Task", "plan") };
    let actions = vec![view.submit(label, verb, data), view.submit("Choose Project…", "find-project", Value::Null)];
    kit::key(view, "p");
    Page::new(label, kit::form(children, actions))
}

/// A list that searches on the server: projects for the form, or tasks to link to.
fn pick(screen: &Value, view: &mut View) -> Page {
    let again = kit::refresh(view);
    let projects = screen["kind"] == "projects";
    let rows = kit::array(&screen["rows"]).iter().map(|row| {
        let (id, name) = if projects { ("source_id", "name") } else { ("id", "title") };
        let action = if projects { view.action("Choose Project", "choose", json!({"project": row})) } else { view.action("Link to Task", "link", json!({"id": screen["id"], "title": screen["title"], "to": row["id"]})) };
        Row { id: text(row, id), title: text(row, name), subtitle: text(row, "project"), icon: kit::glyph(if projects { "📁" } else { "☑️" }), actions: vec![action, again.clone()], ..Row::default() }.build()
    });
    let rows = kit::rows_or(rows.collect(), if projects { "No Projects" } else { "No Tasks" }, "Type a part of the name.", std::slice::from_ref(&again));
    let (title, hint) = if projects { ("Choose a Project", "Search projects") } else { ("Link to a Task", "Search tasks") };
    Page::new(title, kit::list(rows, kit::searched(hint, screen, false)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Inbox, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snooze_ends_in_the_future() {
        let until = |now: &str, hour: u32| snoozed_until(now.parse().unwrap(), hour).unwrap().to_rfc3339_opts(SecondsFormat::Millis, true);
        assert_eq!(until("2026-12-24T10:00:00Z", 10), "2026-12-25T06:00:00.000Z");
        assert_eq!(until("2026-12-24T03:00:00Z", 3), "2026-12-24T06:00:00.000Z");
        // Three in the morning in Almaty is still the day before in Greenwich.
        assert_eq!(until("2026-12-24T22:00:00Z", 3), "2026-12-25T06:00:00.000Z");
        assert_eq!(until("2026-12-31T10:00:00Z", 10), "2027-01-01T06:00:00.000Z");
    }

    #[test]
    fn a_plan_needs_a_project_and_a_day_to_come() {
        let form = |due: &str| json!({"formValues": {"dueAt": due, "priority": "2"}});
        let mut screen = json!({"project": {"name": "Inbox", "source_id": "1"}});
        assert_eq!(planned(&mut screen, &form(""), vec![]).unwrap(), json!({"project": {"name": "Inbox", "source_id": "1"}, "priority": 2}));
        let plan = planned(&mut screen, &form("2099-01-31T10:00"), vec![]).unwrap();
        assert_eq!(plan["due_at"]["type"], "DateTimeWithTz");
        let at: DateTime<Utc> = text(&plan["due_at"], "content").parse().unwrap();
        assert_eq!(at.with_timezone(&Local).date_naive().to_string(), "2099-01-31");
        for bad in ["2001-01-01", "someday"] {
            assert_eq!(planned(&mut screen, &form(bad), vec![]).unwrap_err().title, "Check the Form", "{bad}");
        }
        assert_eq!(planned(&mut json!({}), &form(""), vec![]).unwrap_err().title, "Choose a Project");
    }
}
