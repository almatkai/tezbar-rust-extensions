use crate::ui::{self, Screen};
use chrono::{Days, Local, NaiveDate, TimeZone};
use reqwest::{Client, Method, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tezbar_extension_sdk::{
    no_view, open, unchanged, BoxFuture, CoreResult, Extension, ExtensionContext,
};
use url::Url;

const API: &str = "https://api.ticktick.com/open/v1/";
const DOCS: &str = "https://developer.ticktick.com/docs/index.html#/openapi";
const SETUP: &str = "Enter your own TickTick API token in Tezbar Extensions. In the TickTick web app, open Settings, Account, API Token.";
const AUTH: &str = "TickTick rejected the API token or its scopes. Check the token and permissions in Tezbar Extensions.";
const PRIORITIES: &[(&str, &str)] = &[("0", "None"), ("1", "Low"), ("3", "Medium"), ("5", "High")];

pub struct TickTick {
    origin: Url,
    client: Client,
}

struct Account<'a> {
    port: &'a TickTick,
    token: &'a str,
    key: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Project {
    id: String,
    name: String,
    #[serde(default)]
    closed: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Task {
    id: String,
    project_id: String,
    title: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    is_all_day: bool,
    #[serde(default)]
    priority: u8,
    #[serde(default)]
    status: u8,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
}

#[derive(Deserialize, Serialize)]
struct Snapshot {
    projects: Vec<Project>,
    tasks: Vec<Task>,
    capped: bool,
}

#[derive(Deserialize, Serialize)]
enum Action {
    Settings,
    Documentation,
    Reload,
    Create,
    Edit(Task),
    Save(Option<Task>),
    Complete(Task),
    Delete(Task),
    Open(Task),
    Back,
}

impl TickTick {
    pub fn production() -> Result<Self, String> {
        Self::new(API)
    }

    #[cfg(feature = "fixture-network")]
    pub fn loopback(address: std::net::SocketAddrV4) -> Result<Self, String> {
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err("The fixture must use an IPv4 loopback address.".into());
        }
        Self::new(&format!("http://{address}/open/v1/"))
    }

    fn new(origin: &str) -> Result<Self, String> {
        let mut client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(12));
        if origin.starts_with("http://") {
            client = client.no_proxy();
        }
        Ok(Self {
            origin: Url::parse(origin).map_err(|_| "Invalid TickTick API endpoint.")?,
            client: client
                .build()
                .map_err(|_| "Could not initialize the TickTick client.")?,
        })
    }

    async fn run(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        if matches!(
            operation,
            "extension:dispose-session" | "extension:load-more"
        ) {
            return Ok(unchanged());
        }
        let prefs = &payload["preferences"];
        let token = ui::string(prefs, "accessToken").trim();
        if command == "quickAdd" && operation == "extension:run-command" && token.is_empty() {
            return Err(SETUP.into());
        }
        let account = Account {
            port: self,
            token,
            key: format!("{:x}", Sha256::digest(token)),
        };
        if operation == "extension:run-command" || state["account"] != account.key {
            *state = json!({"account":account.key,"query":""});
            if operation == "extension:invoke-action" {
                return Err("The TickTick credentials changed. Reopen this command.".into());
            }
        }
        if operation == "extension:invoke-action" {
            let action = ui::invoke(payload, state)?;
            match action {
                Action::Settings => {
                    ctx.host(
                        "host.settings.open",
                        json!({"surface":"settings-extensions"}),
                    )
                    .await?;
                    return Ok(unchanged());
                }
                Action::Documentation => {
                    open(ctx, DOCS).await?;
                    return Ok(unchanged());
                }
                _ if token.is_empty() => return Ok(setup(state, SETUP)),
                _ => {
                    return self
                        .act(ctx, command, account, state, payload, action)
                        .await
                }
            }
        }
        if token.is_empty() {
            return Ok(setup(state, SETUP));
        }
        match operation {
            "extension:run-command" if command == "quickAdd" => {
                let arguments = &payload["argumentValues"];
                let mut body = task_body(
                    &json!({"title":ui::title(arguments,"text")?,"content":ui::input(arguments,"description",12000)?,
                        "due":default_date(prefs),"priority":"0"}),
                    None,
                    &[],
                )?;
                body["projectId"] = json!(inbox_id(prefs)?);
                account.write(Method::POST, &["task"], Some(&body)).await?;
                Ok(no_view("Task created."))
            }
            "extension:run-command" | "extension:refresh-session" => {
                if operation == "extension:run-command" {
                    state["query"] = json!(ui::input(payload, "searchText", 512)?);
                }
                self.load(command, &account, prefs, state).await
            }
            "extension:search-text-changed"
                if command != "create"
                    && state.get("snapshot").is_some()
                    && state["form"] != true =>
            {
                state["query"] = json!(ui::input(payload, "searchText", 512)?);
                let mut data = snapshot(state)?;
                self.refresh_tasks(command, &account, prefs, state, &mut data)
                    .await
            }
            "extension:search-text-changed" => Ok(unchanged()),
            _ => Err("Unsupported TickTick operation.".into()),
        }
    }

    async fn load(
        &self,
        command: &str,
        account: &Account<'_>,
        prefs: &Value,
        state: &mut Value,
    ) -> CoreResult {
        state["form"] = json!(false);
        state.as_object_mut().unwrap().remove("snapshot");
        let result = async {
            let projects = account.projects().await?;
            if command == "create" {
                let snapshot = Snapshot {
                    projects,
                    tasks: Vec::new(),
                    capped: false,
                };
                state["snapshot"] = json!(snapshot);
                return Ok(form(
                    state,
                    None,
                    &snapshot.projects,
                    &default_date(prefs),
                    true,
                ));
            }
            let mut data = Snapshot {
                projects,
                tasks: Vec::new(),
                capped: false,
            };
            self.refresh_tasks(command, account, prefs, state, &mut data)
                .await
        };
        match result.await {
            Err(error) if error == AUTH => Ok(setup(state, AUTH)),
            other => other,
        }
    }

    async fn refresh_tasks(
        &self,
        command: &str,
        account: &Account<'_>,
        prefs: &Value,
        state: &mut Value,
        data: &mut Snapshot,
    ) -> CoreResult {
        let query = ui::string(state, "query").trim();
        let tasks = account.tasks(command, prefs, query).await?;
        data.capped = query.is_empty() && tasks.len() == 200;
        data.tasks = tasks;
        state["snapshot"] = json!(data);
        Ok(render(state, command, data))
    }

    async fn act(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        account: Account<'_>,
        state: &mut Value,
        payload: &Value,
        action: Action,
    ) -> CoreResult {
        let prefs = &payload["preferences"];
        let mut data = match action {
            Action::Reload => return self.load(command, &account, prefs, state).await,
            _ => snapshot(state)?,
        };

        let message = match action {
            Action::Create => {
                return Ok(form(
                    state,
                    None,
                    &data.projects,
                    &default_date(prefs),
                    command == "create",
                ))
            }
            Action::Edit(task) => return Ok(form(state, Some(task), &data.projects, "", false)),
            Action::Save(existing) => {
                let mut body =
                    task_body(&payload["formValues"], existing.as_ref(), &data.projects)?;
                if let Some(task) = existing {
                    if body.as_object().is_some_and(|fields| fields.len() > 2) {
                        account
                            .write(Method::POST, &["task", safe_id(&task.id)?], Some(&body))
                            .await?;
                    }
                    "Task saved."
                } else {
                    if body.get("projectId").is_none() {
                        body["projectId"] = json!(inbox_id(prefs)?);
                    }
                    account.write(Method::POST, &["task"], Some(&body)).await?;
                    "Task created."
                }
            }
            Action::Complete(task) => {
                account
                    .write(
                        Method::POST,
                        &[
                            "project",
                            safe_id(&task.project_id)?,
                            "task",
                            safe_id(&task.id)?,
                            "complete",
                        ],
                        None,
                    )
                    .await?;
                "Task completed."
            }
            Action::Delete(task) => {
                if !ui::confirmed(ctx, "Delete TickTick task?", &task.title).await? {
                    return Ok(unchanged());
                }
                account
                    .write(
                        Method::DELETE,
                        &[
                            "project",
                            safe_id(&task.project_id)?,
                            "task",
                            safe_id(&task.id)?,
                        ],
                        None,
                    )
                    .await?;
                "Task deleted."
            }
            Action::Open(task) => {
                let target = format!(
                    "https://ticktick.com/webapp/#p/{}/tasks/{}",
                    safe_id(&task.project_id)?,
                    safe_id(&task.id)?
                );
                open(ctx, &target).await?;
                return Ok(unchanged());
            }
            Action::Back => {
                state["form"] = json!(false);
                return Ok(render(state, command, &data));
            }
            _ => return Err("Unsupported TickTick action.".into()),
        };
        state["actions"] = json!({});
        state["form"] = json!(false);
        let mut reply = if command == "create" {
            let mut screen = Screen::new();
            let create = screen.action("Add Another Task", Action::Create);
            screen.row(message, "", &[create]);
            screen.list(state, "Add Task", "Filter actions")
        } else {
            match self
                .refresh_tasks(command, &account, prefs, state, &mut data)
                .await
            {
                Ok(updated) => updated,
                Err(_) => {
                    state.as_object_mut().unwrap().remove("snapshot");
                    let mut screen = Screen::new();
                    let reload = screen.action("Reload Tasks", Action::Reload);
                    screen.row(message, "Reload the list to see the update.", &[reload]);
                    screen.list(state, command_title(command), "Filter actions")
                }
            }
        };
        reply["message"] = json!(message);
        Ok(reply)
    }
}

impl Extension for TickTick {
    fn id(&self) -> &'static str {
        "com.tezbar.native.ticktick"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &[
            "index",
            "next7Days",
            "inbox",
            "search",
            "create",
            "quickAdd",
        ]
    }
    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(self.run(ctx, command, operation, payload, state))
    }
}

impl Account<'_> {
    async fn request(
        &self,
        method: Method,
        path: &[&str],
        body: Option<&Value>,
        writing: bool,
    ) -> Result<reqwest::Response, String> {
        let mut url = self.port.origin.clone();
        url.path_segments_mut()
            .map_err(|_| "Invalid TickTick API URL.")?
            .pop_if_empty()
            .extend(path);
        let mut request = self
            .port
            .client
            .request(method, url)
            .bearer_auth(self.token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|_| {
            if writing {
                "TickTick did not confirm the update. Check the task in TickTick before retrying."
            } else {
                "Could not reach TickTick."
            }
        })?;
        match response.status() {
            status if status.is_success() => Ok(response),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(AUTH.into()),
            StatusCode::TOO_MANY_REQUESTS => {
                Err("TickTick rate limited the command. Wait and reload.".into())
            }
            status if writing && status.is_server_error() => {
                Err("TickTick did not confirm the update. Check the task before retrying.".into())
            }
            status => Err(format!("TickTick returned HTTP {}.", status.as_u16())),
        }
    }

    async fn read<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &[&str],
        body: Option<&Value>,
    ) -> Result<T, String> {
        self.request(method, path, body, false)
            .await?
            .json()
            .await
            .map_err(|_| "TickTick returned an unexpected response.".into())
    }

    async fn write(
        &self,
        method: Method,
        path: &[&str],
        body: Option<&Value>,
    ) -> Result<(), String> {
        self.request(method, path, body, true).await?;
        Ok(())
    }

    async fn projects(&self) -> Result<Vec<Project>, String> {
        let mut projects = self
            .read::<Vec<Project>>(Method::GET, &["project"], None)
            .await?;
        projects.retain(|project| !project.closed && safe_id(&project.id).is_ok());
        Ok(projects)
    }

    async fn tasks(&self, command: &str, prefs: &Value, query: &str) -> Result<Vec<Task>, String> {
        let mut body = json!({"status":[0]});
        let endpoint = if query.is_empty() {
            if command == "inbox" {
                body["projectIds"] = json!([inbox_id(prefs)?]);
            }
            "filter"
        } else {
            body["keywords"] = json!(query);
            "search"
        };
        let mut tasks = self
            .read::<Vec<Task>>(Method::POST, &["task", endpoint], Some(&body))
            .await?;
        tasks.retain(|task| {
            task.status == 0 && safe_id(&task.id).is_ok() && safe_id(&task.project_id).is_ok()
        });
        Ok(tasks)
    }
}

fn inbox_id(prefs: &Value) -> Result<&str, String> {
    let preference = ui::string(prefs, "inboxProjectId").trim();
    if preference.is_empty() {
        Ok("inbox")
    } else {
        safe_id(preference)
    }
}

fn safe_id(id: &str) -> Result<&str, String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err("Invalid TickTick project or task ID.".into());
    }
    Ok(id)
}

fn snapshot(state: &Value) -> Result<Snapshot, String> {
    serde_json::from_value(state["snapshot"].clone())
        .map_err(|_| "Reload TickTick to continue.".into())
}

fn setup(state: &mut Value, message: &str) -> Value {
    let mut screen = Screen::new();
    let settings = screen.action("Open Tezbar Settings", Action::Settings);
    let docs = screen.action("TickTick Open API Documentation", Action::Documentation);
    screen.row("Connect TickTick", message, &[settings, docs]);
    screen.list(state, "Connect TickTick", "Filter actions")
}

fn command_title(command: &str) -> &'static str {
    match command {
        "index" => "Today",
        "next7Days" => "Next 7 Days",
        "inbox" => "Inbox",
        _ => "Search Tasks",
    }
}

fn task_date(value: Option<&str>, all_day: bool) -> Option<NaiveDate> {
    let value = value?;
    if all_day {
        return value.get(..10).and_then(|day| ui::date(day).ok().flatten());
    }
    chrono::DateTime::parse_from_rfc3339(value)
        .or_else(|_| chrono::DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .map(|date| date.with_timezone(&Local).date_naive())
        .ok()
}

fn due(task: &Task) -> String {
    task_date(task.due_date.as_deref(), task.is_all_day)
        .map(|date| date.to_string())
        .unwrap_or_default()
}

fn default_date(prefs: &Value) -> String {
    let days = match ui::string(prefs, "defaultDate") {
        "today" => 0,
        "tomorrow" => 1,
        "dayAfterTomorrow" => 2,
        "nextWeek" => 7,
        _ => return String::new(),
    };
    (Local::now().date_naive() + Days::new(days)).to_string()
}

fn task_matches(task: &Task, command: &str, searching: bool, today: NaiveDate) -> bool {
    if searching {
        return true;
    }
    let date = task_date(task.start_date.as_deref(), task.is_all_day)
        .or_else(|| task_date(task.due_date.as_deref(), task.is_all_day));
    match command {
        "index" => date.is_some_and(|date| date <= today),
        "next7Days" => date.is_some_and(|date| date >= today && date < today + Days::new(7)),
        _ => true,
    }
}

fn render(state: &mut Value, command: &str, data: &Snapshot) -> Value {
    let mut screen = Screen::new();
    let searching = !ui::string(state, "query").trim().is_empty();
    let reload = screen.action("Reload Tasks", Action::Reload);
    let create = screen.action("Add Task", Action::Create);
    let today = Local::now().date_naive();
    for task in &data.tasks {
        let project = data
            .projects
            .iter()
            .find(|project| project.id == task.project_id)
            .map(|project| project.name.as_str())
            .unwrap_or_default();
        if !task_matches(task, command, searching, today) {
            continue;
        }
        let edit = screen.action("Edit Task", Action::Edit(task.clone()));
        let open = screen.action("Open in TickTick", Action::Open(task.clone()));
        let delete = screen.action("Delete Task", Action::Delete(task.clone()));
        let mut actions = vec![edit];
        if task.kind.as_deref() != Some("NOTE") {
            actions.push(screen.action("Complete Task", Action::Complete(task.clone())));
        }
        actions.extend([open, delete, create.clone(), reload.clone()]);
        let date = due(task);
        let tags = task.tags.as_deref().unwrap_or_default().join(", ");
        let subtitle = [
            project,
            &date,
            &tags,
            task.content.as_deref().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
        screen.row(&task.title, &subtitle, &actions);
    }
    if data.capped {
        screen.row(
            "200-task API limit",
            "Type a search to find tasks outside this result.",
            &[create.clone(), reload.clone()],
        );
    }
    if screen.children.is_empty() {
        screen.row("No matching tasks", "", &[create, reload]);
    }
    let placeholder = if command == "create" {
        "Filter actions"
    } else {
        "Search all active tasks"
    };
    screen.finish(
        state,
        command_title(command),
        "List",
        json!({
            "searchBarPlaceholder":placeholder,"filtering":false,"__hasServerSearch":true
        }),
    )
}

fn form(
    state: &mut Value,
    task: Option<Task>,
    projects: &[Project],
    default: &str,
    root: bool,
) -> Value {
    state["form"] = json!(true);
    let mut screen = Screen::new();
    let initial_due = task.as_ref().map(due).unwrap_or_else(|| default.to_owned());
    let priority = task.as_ref().map_or(0, |task| task.priority).to_string();
    let tags = task
        .as_ref()
        .and_then(|task| task.tags.as_deref())
        .unwrap_or_default()
        .join(", ");
    screen.children.extend([
        ui::field(
            "title",
            "Title",
            task.as_ref().map_or("", |task| &task.title),
            true,
            false,
        ),
        ui::field(
            "content",
            "Description",
            task.as_ref()
                .and_then(|task| task.content.as_deref())
                .unwrap_or_default(),
            false,
            true,
        ),
        ui::field("due", "Due date (YYYY-MM-DD)", &initial_due, false, false),
        ui::field("tags", "Tags (comma separated)", &tags, false, false),
        ui::dropdown("priority", "Priority", &priority, PRIORITIES),
    ]);
    let label = if task.is_some() {
        "Save Task"
    } else {
        "Add Task"
    };
    if task.is_none() {
        let mut choices = vec![("", "Inbox (default)")];
        choices.extend(
            projects
                .iter()
                .map(|project| (project.id.as_str(), project.name.as_str())),
        );
        screen
            .children
            .push(ui::dropdown("project", "List", "", &choices));
    }
    let submit = screen.submit(label, Action::Save(task));
    if root {
        screen.form(state, label, &submit)
    } else {
        let back = screen.action("Back", Action::Back);
        screen.form_with_back(state, label, &submit, &back)
    }
}

fn task_body(fields: &Value, task: Option<&Task>, projects: &[Project]) -> CoreResult {
    let priority = match ui::string(fields, "priority") {
        "" | "0" => 0,
        "1" => 1,
        "3" => 3,
        "5" => 5,
        _ => return Err("Choose an available priority.".into()),
    };
    let title = ui::title(fields, "title")?;
    let content = ui::input(fields, "content", 12000)?;
    let tags = fields
        .get("tags")
        .map(|_| {
            ui::input(fields, "tags", 2000).map(|text| {
                text.split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .collect::<Vec<_>>()
            })
        })
        .transpose()?;
    let date = ui::string(fields, "due").trim();
    let mut body = json!({});
    if let Some(task) = task {
        body["id"] = json!(safe_id(&task.id)?);
        body["projectId"] = json!(safe_id(&task.project_id)?);
        if title != task.title {
            body["title"] = json!(title);
        }
        if content != task.content.as_deref().unwrap_or_default() {
            body["content"] = json!(content);
        }
        if priority != task.priority {
            body["priority"] = json!(priority);
        }
        if let Some(tags) =
            tags.filter(|tags| tags.as_slice() != task.tags.as_deref().unwrap_or_default())
        {
            body["tags"] = json!(tags);
        }
        if date == due(task) {
            return Ok(body);
        }
    } else {
        body = json!({"title":title,"content":content,"priority":priority});
        if let Some(tags) = tags.filter(|tags| !tags.is_empty()) {
            body["tags"] = json!(tags);
        }
        let choice = ui::string(fields, "project");
        if !choice.is_empty() {
            if !projects.iter().any(|project| project.id == choice) {
                return Err("Choose an available TickTick list.".into());
            }
            body["projectId"] = json!(safe_id(choice)?);
        }
    }
    if let Some(day) = ui::date(date)? {
        let local = Local
            .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap())
            .earliest()
            .ok_or("The date is unavailable in the local time zone.")?;
        body["isAllDay"] = json!(true);
        body["startDate"] = json!(local.format("%Y-%m-%dT%H:%M:%S%z").to_string());
        body["dueDate"] = body["startDate"].clone();
    } else if task.is_some() {
        body["dueDate"] = Value::Null;
        body["startDate"] = Value::Null;
    }
    Ok(body)
}
