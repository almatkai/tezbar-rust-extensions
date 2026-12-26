//! Super Productivity: tasks, projects and tags through the REST API of the program on this
//! computer. Whatever changes something there is sent exactly once.
mod quick;

use crate::kit::{self, text, After, App, Choice, Errors, Fault, Page, Row, View};
use crate::net::{self, Service};
use crate::tray::{self, Menu, Wish};
use chrono::{Datelike, Days, NaiveDate};
pub use quick::due;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const HOME: &str = "http://127.0.0.1:3876";
const LOOK: &str = "Refresh and look before you try again.";
const HOUR: f64 = 3_600_000.0;
const BUCKETS: [&str; 6] = ["Overdue", "Today", "Tomorrow", "This Week", "Later", "No Due Date"];
const UNDATED: usize = 5;

const COLORS: [(&str, &str); 19] = [
    ("", "None"),
    ("#e57373", "Red"),
    ("#f06292", "Pink"),
    ("#ba68c8", "Purple"),
    ("#9575cd", "Deep Purple"),
    ("#7986cb", "Indigo"),
    ("#64b5f6", "Blue"),
    ("#4fc3f7", "Light Blue"),
    ("#4dd0e1", "Cyan"),
    ("#4db6ac", "Teal"),
    ("#81c784", "Green"),
    ("#aed581", "Light Green"),
    ("#dce775", "Lime"),
    ("#fff176", "Yellow"),
    ("#ffd54f", "Amber"),
    ("#ffb74d", "Orange"),
    ("#ff8a65", "Deep Orange"),
    ("#a1887f", "Brown"),
    ("#bdbdbd", "Grey"),
];

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

fn base(raw: &str) -> Result<String, Fault> {
    let raw = Some(raw.trim()).filter(|raw| !raw.is_empty()).unwrap_or(HOME);
    net::server(raw).ok_or_else(|| Fault::setup("Check the API Address", format!("The API Base URL in the settings has to be a plain address such as {HOME}.")))
}

struct Api {
    base: String,
    token: String,
}

impl Api {
    fn new(preferences: &Value, token: &Value) -> Result<Self, Fault> {
        let payload = json!({"preferences": {"accessToken": token}});
        let token = if kit::pref(&payload, "accessToken").is_empty() { String::new() } else { kit::token(&payload, "accessToken", "Access Token", "")? };
        Ok(Self { base: base(text(preferences, "apiBaseUrl"))?, token })
    }

    fn of(payload: &Value) -> Result<Self, Fault> {
        Self::new(&payload["preferences"], &payload["preferences"]["accessToken"])
    }

    fn service(&self) -> Service {
        let reason = |answer: &Value| answer["error"]["message"].as_str().or_else(|| answer["error"].as_str()).map(str::to_owned);
        Service { name: "Super Productivity", reason, secret: self.token.clone() }
    }

    fn request(&self, method: Method, path: &str) -> Request {
        let request = Request::new(method, format!("{}{path}", self.base)).header("Content-Type", "application/json").limit(16 * 1024 * 1024);
        let request = if self.base.starts_with("http://") { request.allow_http() } else { request };
        if self.token.is_empty() { request } else { request.bearer(&self.token) }
    }

    /// `{"ok": true, "data": ...}`, or the reason why not.
    fn open(&self, answer: Value) -> Result<Value, Fault> {
        if answer.is_null() || answer["ok"] == true {
            return Ok(answer["data"].clone());
        }
        let why = (self.service().reason)(&answer).map(|why| kit::line(&why));
        let why = if self.token.is_empty() { why } else { why.map(|why| why.replace(&self.token, "•••")) };
        Err(Fault::titled("Request Refused", why.map_or_else(|| "Super Productivity gave an answer that is not from its REST API.".into(), |why| format!("Super Productivity: {why}"))))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let answer = self.service().read(|| self.request(Method::GET, path)).await.map_err(away)?;
        self.open(answer)
    }

    async fn list(&self, path: &str) -> Result<Vec<Value>, Fault> {
        match self.get(path).await? {
            Value::Array(list) => Ok(list),
            _ => Err(Fault::titled("Unexpected Answer", "Super Productivity sent no list.")),
        }
    }

    async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let request = self.request(method, path);
        let request = match body {
            Some(body) => request.body(tezbar_port_kit::web::Body::Json(body)),
            None => request,
        };
        let answer = self.service().change(request, LOOK).await?;
        self.open(answer)
    }

    async fn start(&self, id: &str) -> Result<(), Fault> {
        self.change(Method::POST, &format!("/tasks/{}/start", net::part(id)), None).await.map(drop)
    }

    async fn stop(&self) -> Result<(), Fault> {
        self.change(Method::POST, "/task-control/stop", None).await.map(drop)
    }

    async fn names(&self) -> Result<(Vec<Value>, Vec<Value>), Fault> {
        let (projects, tags) = tokio::join!(self.list("/projects"), self.list("/tags"));
        Ok((named(&projects?), named(&tags?)))
    }

    /// The task that is being tracked, and the first active ones.
    async fn tracked(&self, most: usize) -> Result<(Option<Current>, Vec<Value>), Fault> {
        let (current, tasks) = tokio::join!(self.get("/task-control/current"), self.list("/tasks?source=active"));
        let tasks = tasks?.iter().take(most).filter_map(|task| short(task, &[], &[])).collect();
        Ok((Current::read(&current?, today()), tasks))
    }
}

fn away(fault: Fault) -> Fault {
    if fault.title != "No Connection" {
        return fault;
    }
    Fault::titled("Super Productivity Does Not Answer", "Start Super Productivity and turn on its Local REST API under Settings → Misc, then refresh. The address is in the extension settings.")
        .with("Open Settings", "settings", Value::Null)
}

/// `{id, title}` and what else is shown of projects and tags.
fn named(list: &[Value]) -> Vec<Value> {
    let short = |entry: &Value| {
        let id = entry["id"].as_str().filter(|id| !id.is_empty())?;
        Some(json!({"id": id, "title": kit::line(text(entry, "title")), "color": color(text(entry, "color"))}))
    };
    list.iter().filter_map(short).collect()
}

fn color(raw: &str) -> &str {
    let hex = raw.strip_prefix('#').unwrap_or_default();
    if matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()) { raw } else { "" }
}

fn title_of<'a>(list: &'a [Value], id: &str) -> Option<&'a str> {
    list.iter().find(|entry| text(entry, "id") == id).map(|entry| text(entry, "title"))
}

/// What the lists show of a task.
fn short(task: &Value, projects: &[Value], tags: &[Value]) -> Option<Value> {
    let id = task["id"].as_str().filter(|id| !id.is_empty())?;
    let project = text(task, "projectId");
    let project = if project.is_empty() { "Inbox" } else { title_of(projects, project).unwrap_or(project) };
    let tags: Vec<String> = kit::array(&task["tagIds"]).iter().filter_map(|id| title_of(tags, id.as_str()?)).map(|title| format!("#{title}")).collect();
    let day: String = text(task, "dueDay").chars().take(10).collect();
    Some(json!({
        "id": id, "title": kit::line(text(task, "title")), "project": project, "tags": tags.join(" "),
        "estimate": task["timeEstimate"].as_f64().unwrap_or(0.0), "spent": task["timeSpent"].as_f64().unwrap_or(0.0),
        "due": due::iso(&day).map(|day| day.to_string()), "done": task["isDone"] == true,
    }))
}

/// `1h 30m`; nothing for no time at all.
fn span(ms: f64) -> String {
    // A saturating cast: what is not a number becomes 0.
    let minutes = (ms / 60_000.0).round().max(0.0) as u64;
    match (minutes / 60, minutes % 60) {
        (0, 0) if ms > 0.0 => "under 1m".into(),
        (0, 0) => String::new(),
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// Where a date belongs in the scheduled list. A week ends on Sunday.
fn bucket(day: Option<NaiveDate>, today: NaiveDate) -> usize {
    let Some(day) = day else { return UNDATED };
    let days = (day - today).num_days();
    let left = 6 - i64::from(today.weekday().num_days_from_monday());
    match days {
        ..=-1 => 0,
        0 => 1,
        1 => 2,
        _ if days <= left => 3,
        _ => 4,
    }
}

fn day_name(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ if day.year() == today.year() => day.format("%a, %b %-d").to_string(),
        _ => day.format("%a, %b %-d, %Y").to_string(),
    }
}

/// The task that is being tracked.
struct Current {
    id: String,
    title: String,
    today: f64,
    total: f64,
}

impl Current {
    fn read(task: &Value, today: NaiveDate) -> Option<Self> {
        let id = task["id"].as_str().filter(|id| !id.is_empty())?;
        Some(Self {
            id: id.to_owned(),
            title: kit::line(text(task, "title")),
            today: task["timeSpentOnDay"][today.to_string().as_str()].as_f64().unwrap_or(0.0),
            total: task["timeSpent"].as_f64().unwrap_or(0.0),
        })
    }
}

struct Tasks;

impl App for Tasks {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "create-task" => json!({"kind": "create"}),
            "quick-add" => json!({"kind": "quick"}),
            command => json!({"kind": command, "local": true, "filter": if command == "view-scheduled" { "no" } else { "all" }}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let api = Api::of(payload)?;
        // A running menu bar item goes on with the settings of today; if that fails it keeps the old ones.
        let _ = tray::follow(ctx, wish(payload)).await;
        let kind = text(screen, "kind").to_owned();
        match kind.as_str() {
            "create" | "quick" => {
                let (projects, tags) = api.names().await?;
                screen["projects"] = json!(projects);
                screen["tags"] = json!(tags);
            }
            "tag-form" => {}
            "view-tags" => screen["rows"] = json!(named(&api.list("/tags").await?)),
            "view-projects" => screen["rows"] = json!(named(&api.list("/projects").await?)),
            "current-task" => {
                let (current, tasks) = api.tracked(20).await?;
                let id = current.as_ref().map(|current| current.id.clone()).unwrap_or_default();
                screen["current"] = current.map_or(Value::Null, |c| json!({"id": c.id, "title": c.title, "today": c.today, "total": c.total}));
                screen["rows"] = tasks.into_iter().filter(|task| text(task, "id") != id).collect();
            }
            kind => {
                let mut query = vec![("source", if kind == "view-archived" { "archived" } else { "active" })];
                match kind {
                    "view-today" => query.push(("tagId", "TODAY")),
                    "project" => query.push(("projectId", text(screen, "project"))),
                    "view-tasks" => match text(screen, "filter").split_once(':') {
                        Some(("project", id)) => query.push(("projectId", id)),
                        Some(("tag", id)) => query.push(("tagId", id)),
                        _ => {}
                    },
                    _ => {}
                }
                let path = net::address("/tasks", &query);
                let ((projects, tags), tasks) = if matches!(kind, "view-today" | "project") {
                    ((vec![], vec![]), api.list(&path).await?)
                } else {
                    let (names, tasks) = tokio::join!(api.names(), api.list(&path));
                    let names = names?;
                    // The menu keeps its entries when the tasks cannot be loaded.
                    screen["projects"] = json!(names.0);
                    screen["tags"] = json!(names.1);
                    (names, tasks?)
                };
                let mut rows: Vec<Value> = tasks.iter().filter_map(|task| short(task, &projects, &tags)).collect();
                if kind == "view-scheduled" {
                    rows.sort_by(|a, b| (a["due"].is_null(), text(a, "due")).cmp(&(b["due"].is_null(), text(b, "due"))));
                }
                screen["rows"] = json!(rows);
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "create" => create_form(screen, view),
            "quick" => quick_form(screen, view),
            "tag-form" => tag_form(screen, view),
            "view-tags" => tags(screen, view),
            "view-projects" => projects(screen, view),
            "current-task" => current(screen, view),
            _ => tasks(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let selected = text(screen, "filter");
        match text(screen, "kind") {
            "view-scheduled" => {
                let options = kit::options(&[("no", "Scheduled only"), ("yes", "Include undated")]);
                Some(Choice { tooltip: "Tasks without a date", key: "filter", selected, reload: false, keep: None }.build(view, &options))
            }
            "view-tasks" => {
                let mut options = kit::options(&[("all", "All")]);
                options.extend(kit::array(&screen["projects"]).iter().map(|p| (format!("project:{}", text(p, "id")), text(p, "title").to_owned())));
                options.extend(kit::array(&screen["tags"]).iter().map(|t| (format!("tag:{}", text(t, "id")), format!("#{}", text(t, "title")))));
                Some(Choice { tooltip: "Project or tag", key: "filter", selected, reload: true, keep: None }.build(view, &options))
            }
            _ => None,
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "typed" {
            screen["values"] = json!({"quickInput": ui::bounded(text(&payload["formValues"], "value"), 4000)});
            screen["errors"] = Value::Null;
            return Ok(After::Redraw);
        }
        let api = Api::of(payload)?;
        let (id, title) = (text(&data, "id"), kit::line(text(&data, "title")));
        let path = format!("/tasks/{}", net::part(id));
        let ask = match verb {
            "archive" => Some(("Archive this task?", format!("\"{title}\" moves to the archive."), "Archive")),
            "delete" => Some(("Delete this task?", format!("\"{title}\" is gone for good."), "Delete")),
            "delete-tag" => Some(("Delete this tag?", format!("\"{title}\" is gone for good. The tasks that have it stay."), "Delete")),
            _ => None,
        };
        if let Some((question, message, button)) = ask {
            if !kit::confirm(ctx, question, &message, button).await? {
                return Ok(After::Stay);
            }
        }
        let done = match verb {
            "start" => {
                api.start(id).await?;
                "Started tracking"
            }
            "stop" => {
                api.stop().await?;
                "Stopped tracking"
            }
            "complete" => {
                api.change(Method::PATCH, &path, Some(json!({"isDone": true}))).await?;
                "Completed the task"
            }
            "archive" => {
                api.change(Method::POST, &format!("{path}/archive"), None).await?;
                "Archived the task"
            }
            "restore" => {
                api.change(Method::POST, &format!("{path}/restore"), None).await?;
                "Restored the task"
            }
            "delete" => {
                api.change(Method::DELETE, &path, None).await?;
                "Deleted the task"
            }
            "delete-tag" => {
                api.change(Method::DELETE, &format!("/tags/{}", net::part(id)), None).await?;
                "Deleted the tag"
            }
            "create" => return create(&api, payload, screen).await,
            "quick" => return quick_add(&api, payload, screen).await,
            "create-tag" => {
                kit::typed(screen, payload);
                let title = kit::entry(payload, "title").to_owned();
                let errors: Errors = if title.is_empty() { vec![("title".into(), "Enter a name for the tag".into())] } else { vec![] };
                kit::check(screen, errors)?;
                let mut body = json!({"title": title});
                let color = color(kit::entry(payload, "color"));
                if !color.is_empty() {
                    body["color"] = json!(color);
                }
                api.change(Method::POST, "/tags", Some(body)).await?;
                return Ok(After::Done("Created the tag".into(), kit::line(&title)));
            }
            _ => return Err(Fault::unknown()),
        };
        // The menu bar item shows the new state at once.
        tray::wake();
        Ok(After::Changed(done.into(), title))
    }
}

fn compact(fields: Vec<(&str, Value)>) -> Value {
    let given = fields.into_iter().filter(|(_, value)| !value.is_null() && *value != "" && *value != json!([]));
    Value::Object(given.map(|(name, value)| (name.to_owned(), value)).collect::<Map<_, _>>())
}

async fn create(api: &Api, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let mut errors: Errors = vec![];
    let title = kit::entry(payload, "title").to_owned();
    if title.is_empty() {
        errors.push(("title".into(), "Enter a title".into()));
    }
    let raw = kit::entry(payload, "dueDay");
    // The app may add a time to the day.
    let day = due::parse(raw, today()).or_else(|| due::iso(raw.split(['T', ' ']).next().unwrap_or_default()));
    if day.is_none() && !raw.is_empty() {
        errors.push(("dueDay".into(), "Enter a day such as 2027-01-31, tomorrow or fri".into()));
    }
    let hours = kit::entry(payload, "timeEstimateHours");
    let estimate = kit::number(hours).filter(|hours| *hours > 0.0 && *hours <= 100_000.0);
    if estimate.is_none() && !hours.is_empty() {
        errors.push(("timeEstimateHours".into(), "Enter hours above 0, such as 1.5".into()));
    }
    kit::check(screen, errors)?;
    let body = compact(vec![
        ("title", json!(title)),
        ("notes", json!(kit::entry(payload, "notes"))),
        ("projectId", json!(kit::entry(payload, "projectId"))),
        ("tagIds", json!(kit::entries(payload, "tagIds"))),
        ("dueDay", json!(day.map(|day| day.to_string()))),
        ("timeEstimate", estimate.map_or(Value::Null, |hours| quick::whole(hours * HOUR))),
    ]);
    api.change(Method::POST, "/tasks", Some(body)).await?;
    Ok(After::Done("Created the task".into(), kit::line(&title)))
}

async fn quick_add(api: &Api, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let parsed = quick::parse(kit::entry(payload, "quickInput"), kit::array(&screen["projects"]), kit::array(&screen["tags"]), today());
    let errors: Errors = if parsed.title.is_empty() { vec![("quickInput".into(), "Enter a title for the task".into())] } else { vec![] };
    kit::check(screen, errors)?;
    let mut tags = parsed.tags.clone();
    for title in &parsed.new_tags {
        let made = api.change(Method::POST, "/tags", Some(json!({"title": title}))).await?;
        let id = made["id"].as_str().filter(|id| !id.is_empty()).ok_or_else(|| Fault::titled("No Confirmation", format!("Super Productivity did not confirm the tag {title}. The task was not created. {LOOK}")))?;
        tags.push((id.to_owned(), title.clone()));
        // If something fails from here on, the next attempt finds the tag instead of making it again.
        if let Some(known) = screen["tags"].as_array_mut() {
            known.push(json!({"id": id, "title": title, "color": ""}));
        }
    }
    let body = compact(vec![
        ("title", json!(parsed.title)),
        ("projectId", json!(parsed.project.as_ref().map(|(id, _)| id))),
        ("tagIds", tags.iter().map(|(id, _)| json!(id)).collect()),
        ("dueDay", json!(parsed.due.map(|day| day.to_string()))),
        ("timeEstimate", parsed.estimate.map_or(Value::Null, quick::whole)),
    ]);
    api.change(Method::POST, "/tasks", Some(body)).await?;
    let made = parsed.new_tags.len();
    let extra = if made > 0 { format!(" · {}", kit::count(made, "new tag")) } else { String::new() };
    Ok(After::Done("Created the task".into(), format!("{}{extra}", kit::line(&parsed.title))))
}

fn options(first: Option<(&str, &str)>, list: &Value) -> Value {
    let first = first.map(|(value, title)| json!([value, title]));
    first.into_iter().chain(kit::array(list).iter().map(|entry| json!([entry["id"], entry["title"]]))).collect()
}

fn create_form(screen: &Value, view: &mut View) -> Page {
    let children = vec![
        kit::input("title", "Title", screen, "", "What needs to be done?"),
        kit::field("TextArea", "notes", "Notes", screen, json!(""), json!({"placeholder": "Details"})),
        kit::field("Dropdown", "projectId", "Project", screen, json!(""), json!({"options": options(Some(("", "None (Inbox)")), &screen["projects"])})),
        kit::field("TagPicker", "tagIds", "Tags", screen, json!([]), json!({"options": options(None, &screen["tags"])})),
        kit::field("DatePicker", "dueDay", "Due Date", screen, Value::Null, json!({"type": "date", "placeholder": "2027-01-31, tomorrow or fri"})),
        kit::input("timeEstimateHours", "Time Estimate (hours)", screen, "", "1.5"),
    ];
    let actions = vec![view.submit("Create Task", "create", Value::Null), kit::refresh(view)];
    Page::new("Create Task", kit::form(children, actions))
}

fn quick_form(screen: &Value, view: &mut View) -> Page {
    let mut field = kit::input("quickInput", "Task", screen, "", "Buy milk +Shopping #groceries @tomorrow 30m");
    field["props"]["actionId"] = json!(view.callback("typed", Value::Null));
    let mut children = vec![field, ui::node("Form.Separator", json!({}), vec![])];
    let input = text(&screen["values"], "quickInput");
    if !input.trim().is_empty() {
        let parsed = quick::parse(input, kit::array(&screen["projects"]), kit::array(&screen["tags"]), today());
        children.push(kit::describe("Preview", &preview(&parsed)));
    }
    children.push(kit::describe("Syntax", "+project   #tag   @today, @tomorrow, @fri, @2027-01-31   30m, 1h, 1.5h"));
    let actions = vec![view.submit("Create Task", "quick", Value::Null), kit::refresh(view)];
    Page::new("Quick Add Task", kit::form(children, actions))
}

fn preview(parsed: &quick::Parsed) -> String {
    let mut parts = vec![];
    if !parsed.title.is_empty() {
        parts.push(format!("📝 {}", parsed.title));
    }
    if let Some((_, project)) = &parsed.project {
        parts.push(format!("📁 {project}"));
    }
    let known = parsed.tags.iter().map(|(_, title)| format!("#{title}"));
    let tags: Vec<String> = known.chain(parsed.new_tags.iter().map(|title| format!("#{title} (new)"))).collect();
    if !tags.is_empty() {
        parts.push(format!("🏷️ {}", tags.join(", ")));
    }
    if let Some(day) = parsed.due {
        parts.push(format!("📅 {}", day_name(day, today())));
    }
    if let Some(ms) = parsed.estimate {
        parts.push(format!("⏱️ {}", span(ms)));
    }
    parts.extend(parsed.unknown.iter().map(|word| format!("⚠️ {word} is not known and is left out")));
    kit::line(&parts.join("  •  "))
}

fn tag_form(screen: &Value, view: &mut View) -> Page {
    let colors: Vec<Value> = COLORS.iter().map(|(value, title)| json!([value, title])).collect();
    let children = vec![
        kit::input("title", "Tag Name", screen, "", "Urgent"),
        kit::field("Dropdown", "color", "Color", screen, json!(""), json!({"options": colors})),
    ];
    Page::new("Create Tag", kit::form(children, vec![view.submit("Create Tag", "create-tag", Value::Null)]))
}

fn tags(screen: &Value, view: &mut View) -> Page {
    let add = view.action("Create Tag", "push", json!({"kind": "tag-form"}));
    kit::key(view, "n");
    let again = kit::refresh(view);
    let (found, more) = kit::matching(screen, |tag| format!("{} {}", text(tag, "title"), text(tag, "color")));
    let rows = found.into_iter().map(|tag| {
        let color = text(tag, "color");
        let delete = kit::danger(view, "Delete Tag", "delete-tag", json!({"id": tag["id"], "title": tag["title"]}));
        kit::key(view, "backspace");
        let icon = if color.is_empty() { kit::glyph("🏷") } else { json!({"source": "●", "tintColor": color}) };
        Row { id: text(tag, "id"), title: text(tag, "title"), icon, accessories: vec![kit::tag(color, color)], actions: vec![add.clone(), delete, again.clone()], ..Row::default() }.build()
    });
    let rows = kit::rows_or(rows.collect(), "No Tags", "Create a tag to sort your tasks.", &[add.clone(), again.clone()]);
    Page::new("Tags", kit::list(rows, kit::searched("Search tags", screen, more)))
}

fn projects(screen: &Value, view: &mut View) -> Page {
    let again = kit::refresh(view);
    let (found, more) = kit::matching(screen, |project| text(project, "title").to_owned());
    let rows = found.into_iter().map(|project| {
        let open = view.action("View Tasks", "push", json!({"kind": "project", "local": true, "project": project["id"], "title": project["title"]}));
        Row { id: text(project, "id"), title: text(project, "title"), icon: kit::glyph("📁"), actions: vec![open, again.clone()], ..Row::default() }.build()
    });
    let rows = kit::rows_or(rows.collect(), "No Projects", "Projects are made in Super Productivity.", std::slice::from_ref(&again));
    Page::new("Projects", kit::list(rows, kit::searched("Search projects", screen, more)))
}

fn start(view: &mut View, task: &Value) -> String {
    let spent = span(task["spent"].as_f64().unwrap_or(0.0));
    let title = if spent.is_empty() { "Start Tracking".into() } else { format!("Resume Tracking ({spent} spent)") };
    view.action(&title, "start", json!({"id": task["id"], "title": task["title"]}))
}

fn current(screen: &Value, view: &mut View) -> Page {
    let again = kit::refresh(view);
    let (tracked, query) = (&screen["current"], text(screen, "query"));
    let mut sections = vec![];
    if tracked.is_object() && kit::fits(query, text(tracked, "title")) {
        let stop = view.action("Stop Tracking", "stop", json!({"title": tracked["title"]}));
        let time = |name: &str| Some(span(tracked[name].as_f64().unwrap_or(0.0))).filter(|time| !time.is_empty()).unwrap_or_else(|| "0m".into());
        let accessories = vec![kit::note(format!("{} today", time("today"))), kit::note(format!("{} in all", time("total")))];
        let row = Row { id: "current", title: text(tracked, "title"), icon: json!({"source": "▶", "tintColor": "raycast-green"}), accessories, actions: vec![stop, again.clone()], ..Row::default() };
        sections.push(ui::section("Tracking Now", vec![row.build()]));
    } else if !tracked.is_object() && query.is_empty() {
        let row = Row { id: "none", title: "No task is being tracked", icon: kit::glyph("⏸"), actions: vec![again.clone()], ..Row::default() };
        sections.push(ui::section("Tracking Now", vec![row.build()]));
    }
    let (found, more) = kit::matching(screen, |task| text(task, "title").to_owned());
    let rows: Vec<Value> = found
        .into_iter()
        .map(|task| {
            let actions = vec![start(view, task), again.clone()];
            Row { id: text(task, "id"), title: text(task, "title"), icon: kit::glyph("○"), accessories: vec![kit::note(span(task["estimate"].as_f64().unwrap_or(0.0)))], actions, ..Row::default() }.build()
        })
        .collect();
    if !rows.is_empty() {
        sections.push(ui::section("Start Tracking", rows));
    }
    let rows = kit::rows_or(sections, "No Task Found", "Try other words.", &[again]);
    Page::new("Current Task", kit::list(rows, kit::searched("Search tasks to start", screen, more)))
}

fn task_row(view: &mut View, kind: &str, task: &Value, again: &str) -> Value {
    let data = json!({"id": task["id"], "title": task["title"]});
    let mut actions = vec![];
    if kind == "view-archived" {
        actions.push(view.action("Restore", "restore", data.clone()));
    } else {
        actions.push(start(view, task));
        actions.push(view.action("Mark Complete", "complete", data.clone()));
        if let Some(action) = view.actions.last_mut() {
            action["shortcut"] = json!({"modifiers": ["cmd", "shift"], "key": "c"});
        }
        if kind != "project" {
            actions.push(view.action("Archive", "archive", data.clone()));
            kit::key(view, "e");
        }
    }
    if kind != "project" {
        actions.push(kit::danger(view, if kind == "view-archived" { "Delete Permanently" } else { "Delete" }, "delete", data));
        kit::key(view, "backspace");
    }
    actions.push(again.to_owned());
    let due = due::iso(text(task, "due"));
    let today = today();
    let day = due.map(|day| day_name(day, today)).unwrap_or_default();
    let color = if due.is_some_and(|day| day < today) && kind != "view-archived" { "raycast-red" } else { "raycast-secondary-text" };
    let mut accessories = vec![kit::note(if task["done"] == true { "✓ Done" } else { "" }), kit::note(text(task, "tags"))];
    if kind == "view-today" {
        let spent = span(task["spent"].as_f64().unwrap_or(0.0));
        accessories.push(kit::note(if spent.is_empty() { spent } else { format!("{spent} spent") }));
    }
    let estimate = span(task["estimate"].as_f64().unwrap_or(0.0));
    accessories.push(kit::note(if estimate.is_empty() { estimate } else { format!("est. {estimate}") }));
    accessories.push(kit::tag(day, color));
    let subtitle = if matches!(kind, "view-today" | "project") { "" } else { text(task, "project") };
    Row { id: text(task, "id"), title: text(task, "title"), subtitle, icon: kit::glyph("○"), accessories, actions }.build()
}

fn tasks(screen: &Value, view: &mut View) -> Page {
    let (kind, today) = (text(screen, "kind"), today());
    let again = kit::refresh(view);
    let query = text(screen, "query");
    let undated = kind != "view-scheduled" || screen["filter"] == "yes";
    let place = |task: &Value| bucket(due::iso(text(task, "due")), today);
    let words = |task: &Value| {
        let bucket = if kind == "view-scheduled" { BUCKETS.get(place(task)).copied().unwrap_or_default() } else { "" };
        format!("{} {} {} {bucket}", text(task, "title"), text(task, "project"), text(task, "tags"))
    };
    let (found, more) = kit::chosen(screen, |task| (undated || !task["due"].is_null()) && kit::fits(query, &words(task)));
    let rows: Vec<Value> = if kind == "view-scheduled" {
        let part = |(number, title): (usize, &&str)| {
            let rows: Vec<Value> = found.iter().filter(|task| place(task) == number).map(|task| task_row(view, kind, task, &again)).collect();
            (!rows.is_empty()).then(|| ui::section(title, rows))
        };
        BUCKETS.iter().enumerate().filter_map(part).collect()
    } else {
        found.into_iter().map(|task| task_row(view, kind, task, &again)).collect()
    };
    let project = format!("Tasks in {}", text(screen, "title"));
    let (title, hint, none) = match kind {
        "view-today" => ("Today's Tasks", "Search today's tasks", "Nothing is planned for today."),
        "view-scheduled" => ("Scheduled Tasks", "Search scheduled tasks", "No task has a due date. The menu beside the search field also shows tasks without one."),
        "view-archived" => ("Archived Tasks", "Search archived tasks", "Tasks that you archive appear here."),
        "project" => (project.as_str(), "Search tasks", "This project has no active tasks."),
        _ => ("Tasks", "Search tasks", "There are no active tasks here. Create Task adds one."),
    };
    let message = if query.trim().is_empty() { none } else { "No task fits these words." };
    let rows = kit::rows_or(rows, "No Tasks", message, std::slice::from_ref(&again));
    Page::new(title, kit::list(rows, kit::searched(hint, screen, more)))
}

/// The task that is being tracked, in the menu bar.
pub struct Tracking;

fn wish(payload: &Value) -> Wish {
    let preferences = &payload["preferences"];
    Wish { access: json!({"token": preferences["accessToken"]}), preferences: json!({"apiBaseUrl": preferences["apiBaseUrl"]}) }
}

fn said(fault: Fault) -> String {
    format!("{}: {}", fault.title, fault.message)
}

fn shortened(title: &str, most: usize) -> String {
    if title.chars().count() <= most { title.to_owned() } else { title.chars().take(most.saturating_sub(1)).chain(['…']).collect() }
}

impl tray::Source for Tracking {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "Super Productivity";
    const EVERY: Duration = Duration::from_secs(30);

    async fn build(_: &ExtensionContext, wish: &Wish) -> Result<Option<Menu>, String> {
        let api = Api::new(&wish.preferences, &wish.access["token"]).map_err(said)?;
        let (current, tasks) = api.tracked(10).await.map_err(|fault| fault.title)?;
        let id = current.as_ref().map(|current| current.id.clone()).unwrap_or_default();
        let mut menu = match &current {
            Some(current) => {
                let time = Some(span(current.today)).filter(|time| !time.is_empty()).unwrap_or_else(|| "0m".into());
                let mut menu = Menu::named(&format!("Tracking {} · {time} today", current.title));
                menu.title = format!("{} {time}", shortened(&current.title, 20));
                menu.label("Tracking Now");
                menu.command(&format!("{} · {time} today", current.title), "current-task");
                menu.action("Stop Tracking", json!({"do": "stop"}));
                menu
            }
            None => {
                let mut menu = Menu::named("Super Productivity: nothing is being tracked");
                menu.title = "⏸".into();
                menu.label("Nothing Is Being Tracked");
                menu
            }
        };
        let others: Vec<&Value> = tasks.iter().filter(|task| text(task, "id") != id).collect();
        if !others.is_empty() {
            menu.separator();
            menu.label("Start Tracking");
        }
        for task in others {
            menu.action(text(task, "title"), json!({"do": "start", "id": task["id"]}));
        }
        menu.separator();
        menu.command("Open Current Task", "current-task");
        menu.command("Quick Add Task", "quick-add");
        Ok(Some(menu))
    }

    async fn clicked(_: &ExtensionContext, wish: &Wish, data: &Value) -> Result<(), String> {
        let api = Api::new(&wish.preferences, &wish.access["token"]).map_err(said)?;
        let done = match text(data, "do") {
            "stop" => api.stop().await,
            "start" => api.start(text(data, "id")).await,
            _ => Err(Fault::unknown()),
        };
        done.map_err(said)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "menu-bar" {
        return kit::serve(&Tasks, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Api::of(payload).map_err(said)?;
    tray::enable::<Tracking>(ctx, wish(payload)).await
}

/// The day after `today` that has this distance.
fn ahead(today: NaiveDate, days: u64) -> Option<NaiveDate> {
    today.checked_add_days(Days::new(days))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(raw: &str) -> NaiveDate {
        due::iso(raw).unwrap()
    }

    #[test]
    fn the_address_is_plain() {
        assert_eq!(base("").unwrap(), HOME);
        assert_eq!(base("https://sp.example.com/api/").unwrap(), "https://sp.example.com/api");
        assert!(base("127.0.0.1:3876").unwrap_err().settings);
    }

    #[test]
    fn times_read_well() {
        let shown = |minutes: f64| span(minutes * 60_000.0);
        assert_eq!([shown(0.0), shown(0.2), shown(20.0), shown(60.0), shown(90.0), shown(-5.0), span(f64::NAN)], ["", "under 1m", "20m", "1h", "1h 30m", "", ""]);
    }

    #[test]
    fn a_week_ends_on_sunday() {
        // A Wednesday.
        let today = day("2026-12-23");
        let place = |raw| bucket(due::iso(raw), today);
        assert_eq!(["2026-12-22", "2026-12-23", "2026-12-24", "2026-12-27", "2026-12-28", ""].map(place), [0, 1, 2, 3, 4, 5]);
        assert_eq!(bucket(Some(day("2026-12-28")), day("2026-12-27")), 2);
        assert_eq!(bucket(Some(day("2026-12-29")), day("2026-12-27")), 4);
    }

    #[test]
    fn tasks_are_cut_to_what_is_shown() {
        let projects = named(&[json!({"id": "p", "title": "Дом\u{1b}"}), json!({"title": "no id"})]);
        let tags = named(&[json!({"id": "t", "title": "urgent", "color": "red;x"})]);
        assert_eq!((projects.len(), &tags[0]["color"]), (1, &json!("")));
        let task = short(&json!({"id": "1", "title": "A\nb", "projectId": "p", "tagIds": ["t", "gone", 5], "dueDay": "2026-12-24T10:00", "timeSpent": 60000, "notes": "secret"}), &projects, &tags).unwrap();
        assert_eq!(task, json!({"id": "1", "title": "A b", "project": "Дом", "tags": "#urgent", "estimate": 0.0, "spent": 60000.0, "due": "2026-12-24", "done": false}));
        assert_eq!(short(&json!({"id": "1", "projectId": "gone"}), &projects, &tags).unwrap()["project"], "gone");
        assert!(short(&json!([]), &projects, &tags).is_none());
    }

    #[test]
    fn only_the_time_of_today_counts_as_today() {
        let task = json!({"id": "1", "title": "x", "timeSpent": 9.0, "timeSpentOnDay": {"2026-12-23": 5.0, "2026-12-22": 4.0}});
        let current = Current::read(&task, day("2026-12-23")).unwrap();
        assert_eq!((current.today, current.total), (5.0, 9.0));
        assert!(Current::read(&Value::Null, day("2026-12-23")).is_none());
    }

    #[test]
    fn long_titles_are_cut_between_characters() {
        assert_eq!(shortened("Задача на сегодня и завтра", 10), "Задача на…");
        assert_eq!(shortened("short", 10), "short");
    }
}
