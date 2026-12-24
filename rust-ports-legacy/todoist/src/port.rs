use crate::{
    api::{Account, AUTH_REJECTED},
    forms,
    view::{enabled, id, string, Action, Route, View},
    Api,
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{
    no_view, open, read_store, unchanged, update_store, BoxFuture, CoreResult, Extension,
    ExtensionContext,
};

pub(crate) const COMMANDS: &[&str] = &[
    "home",
    "search",
    "create-task",
    "quick-add-task",
    "create-project",
    "menu-bar",
    "show-projects",
    "show-labels",
    "show-filters",
    "unfocus-current-task",
    "open-focused-task",
];
const SETUP: &str = "Copy your personal API token from Todoist → Settings → Integrations → Developer, then enter it in Tezbar’s Todoist preferences and reopen this command.";
pub(crate) const TOKEN_PAGE: &str = "https://app.todoist.com/app/settings/integrations/developer";
pub(crate) const WEB: &str = "https://todoist.com/app";
const FOCUS_STORE: &str = "todoist-focus";

pub struct Port {
    api: Api,
}

impl Port {
    pub fn new(api: Api) -> Self {
        Self { api }
    }

    async fn run(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        if operation == "extension:dispose-session" {
            return Ok(unchanged());
        }
        if operation == "extension:run-command" {
            *state = json!({"history":[]});
        }
        let prefs = &payload["preferences"];
        let token = string(prefs, "token").trim();
        let missing = token.is_empty();
        let account = self.api.account(token);
        if operation == "extension:invoke-action" {
            let action_id = string(payload, "actionId");
            let action: Action = serde_json::from_value(state["actions"][action_id].clone())
                .map_err(|_| "This Todoist action has expired. Refresh and try again.")?;
            if matches!(action, Action::Settings) {
                ctx.host(
                    "host.settings.open",
                    json!({"surface":"settings-extensions"}),
                )
                .await
                .map_err(|_| "Open Tezbar Settings → Extensions → Todoist.")?;
                return Ok(unchanged());
            }
            if let Action::Open { kind, id: key } = &action {
                let url = if kind == "token-settings" {
                    TOKEN_PAGE.to_owned()
                } else {
                    link(kind, key)?
                };
                open(ctx, &url)
                    .await
                    .map_err(|_| "Tezbar could not open Todoist.")?;
                return Ok(unchanged());
            }
            if missing {
                return Err(SETUP.into());
            }
            return self
                .act(ctx, &account, prefs, state, action, &payload["formValues"])
                .await;
        }

        if operation == "extension:run-command" {
            let route = match command {
                "home" => Route::Home(match string(prefs, "view") {
                    view @ ("inbox" | "completed" | "upcoming") => view.into(),
                    _ => "today".into(),
                }),
                "search" => Route::Search,
                "create-task" => Route::TaskForm(None),
                "create-project" => Route::ProjectForm,
                "show-projects" => Route::Projects,
                "show-labels" => Route::Labels,
                "show-filters" => Route::Filters,
                "menu-bar" => Route::Menu,
                "quick-add-task" | "unfocus-current-task" | "open-focused-task" => {
                    if missing {
                        return Err(SETUP.into());
                    }
                    return self
                        .no_view(ctx, &account, prefs, command, &payload["argumentValues"])
                        .await;
                }
                _ => return Err("Unknown Todoist command.".into()),
            };
            state["route"] = json!(route);
            if matches!(route, Route::Search) {
                state["query"] = json!(forms::input(payload, "searchText", 512)?);
            }
        }
        let route = current(state)?;
        if missing {
            return Ok(setup(state, &route, SETUP));
        }
        match operation {
            "extension:search-text-changed" if matches!(route, Route::Search) => {
                state["query"] = json!(forms::input(payload, "searchText", 512)?);
            }
            "extension:search-text-changed" | "extension:load-more" => return Ok(unchanged()),
            "extension:refresh-session" => state["search"] = Value::Null,
            "extension:run-command" => {}
            _ => return Err("Unsupported Todoist operation.".into()),
        }
        render(ctx, &account, prefs, state, &route).await
    }

    async fn no_view(
        &self,
        ctx: &ExtensionContext,
        account: &Account<'_>,
        prefs: &Value,
        command: &str,
        args: &Value,
    ) -> CoreResult {
        match command {
            "quick-add-task" => {
                let text = forms::required(args, "text", 500, "Enter a task to add.")?;
                let description = forms::input(args, "description", 16000)?;
                let text = if description.is_empty() {
                    text.to_owned()
                } else {
                    format!("{text} // {description}")
                };
                account
                    .write(
                        Method::POST,
                        "tasks/quick",
                        Some(json!({"text":text,"auto_reminder":true})),
                    )
                    .await?;
                Ok(no_view(&after_write(ctx, prefs, "Task created.").await))
            }
            "unfocus-current-task" => {
                set_focus(ctx, &user_id(account).await?, None).await?;
                Ok(no_view("No task is focused."))
            }
            _ => {
                let Some(id) = focused_id(ctx, &user_id(account).await?).await? else {
                    return Err("No task is focused.".into());
                };
                let task = account.get(&format!("tasks/{id}")).await?;
                require_active(&task)?;
                open(ctx, &link("task", &id)?)
                    .await
                    .map_err(|_| "Tezbar could not open Todoist.")?;
                Ok(no_view("Opened focused task."))
            }
        }
    }

    async fn act(
        &self,
        ctx: &ExtensionContext,
        account: &Account<'_>,
        prefs: &Value,
        state: &mut Value,
        action: Action,
        fields: &Value,
    ) -> CoreResult {
        let mut route = current(state)?;
        let mut message = None;
        match action {
            Action::Navigate(next) => {
                push(state, &route)?;
                route = next;
            }
            Action::Back => route = pop(state)?.ok_or("Already at the Todoist command root.")?,
            Action::Refresh => state["search"] = Value::Null,
            Action::SaveTask {
                id,
                initial,
                destinations,
            } => {
                let body = forms::task_body(fields, &initial, &destinations, id.is_some())?;
                if let Some(id) = id {
                    if body.as_object().is_some_and(|b| !b.is_empty()) {
                        account
                            .write(Method::POST, &format!("tasks/{id}"), Some(body))
                            .await?;
                    }
                    route = pop(state)?.unwrap_or(Route::Task {
                        id,
                        completed: false,
                    });
                    message = Some("Task saved.".to_owned());
                } else {
                    account.write(Method::POST, "tasks", Some(body)).await?;
                    route = Route::CreatedTask;
                    message = Some(after_write(ctx, prefs, "Task created.").await);
                }
            }
            Action::SaveProject { parents } => {
                account
                    .write(
                        Method::POST,
                        "projects",
                        Some(forms::project_body(fields, &parents)?),
                    )
                    .await?;
                route = Route::CreatedProject;
                message = Some("Project created.".to_owned());
            }
            Action::MoveTask { id, destinations } => {
                let destination = &destinations[string(fields, "destination")];
                let body = if let Some(section) = destination["section_id"].as_str() {
                    json!({"section_id":section})
                } else if let Some(project) = destination["project_id"].as_str() {
                    json!({"project_id":project})
                } else {
                    return Err("Choose a destination from the form.".into());
                };
                account
                    .write(Method::POST, &format!("tasks/{id}/move"), Some(body))
                    .await?;
                route = pop(state)?.unwrap_or(Route::Task {
                    id,
                    completed: false,
                });
                message = Some("Task moved.".to_owned());
            }
            Action::SaveComment { key, id } => {
                let content = forms::required(fields, "content", 12000, "Enter a comment.")?;
                let body = json!({(key.clone()):id,"content":content});
                account.write(Method::POST, "comments", Some(body)).await?;
                route = pop(state)?.unwrap_or(Route::Comments { key, id });
                message = Some("Comment added.".to_owned());
            }
            Action::Complete { id, reopen } => {
                let path = if reopen { "reopen" } else { "close" };
                account
                    .write(Method::POST, &format!("tasks/{id}/{path}"), None)
                    .await?;
                if matches!(route, Route::Task { .. }) {
                    route = pop(state)?.unwrap_or(Route::Home("today".into()));
                }
                message = Some(
                    if reopen {
                        "Task reopened."
                    } else {
                        "Task completed."
                    }
                    .to_owned(),
                );
            }
            Action::DeleteTask(id) => {
                let confirmation = ctx
                    .host(
                        "host.dialog.confirm",
                        json!({
                            "title":"Delete task?","message":"This removes the task from Todoist."
                        }),
                    )
                    .await
                    .map_err(|_| "Tezbar could not confirm the deletion.")?;
                if confirmation["response"].as_u64() != Some(1) {
                    return Ok(unchanged());
                }
                account
                    .write(Method::DELETE, &format!("tasks/{id}"), None)
                    .await?;
                if matches!(route, Route::Task { .. }) {
                    route = pop(state)?.unwrap_or(Route::Home("today".into()));
                }
                message = Some("Task deleted.".to_owned());
            }
            Action::Focus(id) => {
                require_active(&account.get(&format!("tasks/{id}")).await?)?;
                set_focus(ctx, &user_id(account).await?, Some(id)).await?;
                message = Some("Task focused.".to_owned());
            }
            Action::Unfocus => {
                set_focus(ctx, &user_id(account).await?, None).await?;
                message = Some("No task is focused.".to_owned());
            }
            Action::Settings | Action::Open { .. } => {
                unreachable!("host actions are handled before account actions")
            }
        }
        state["route"] = json!(route);
        if message.is_some() {
            state["search"] = Value::Null;
        }
        let result = render(ctx, account, prefs, state, &route).await;
        if let Some(message) = message {
            let mut result = result.unwrap_or_else(|_| reload_failed(state, &route));
            result["message"] = json!(message);
            return Ok(result);
        }
        result
    }
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        "com.tezbar.native.todoist"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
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

fn current(state: &Value) -> Result<Route, String> {
    serde_json::from_value(state["route"].clone()).map_err(|_| "No Todoist view is open.".into())
}

fn push(state: &mut Value, route: &Route) -> Result<(), String> {
    let history = state["history"]
        .as_array_mut()
        .ok_or("Invalid Todoist view history.")?;
    if history.len() >= 16 {
        return Err("Too many nested Todoist views. Go back and try again.".into());
    }
    history.push(json!(route));
    Ok(())
}

fn pop(state: &mut Value) -> Result<Option<Route>, String> {
    state["history"]
        .as_array_mut()
        .and_then(Vec::pop)
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "Invalid Todoist view history.".into())
}

async fn render(
    ctx: &ExtensionContext,
    account: &Account<'_>,
    prefs: &Value,
    state: &mut Value,
    route: &Route,
) -> CoreResult {
    match crate::screens::render(ctx, account, prefs, state, route).await {
        Err(error) if error == AUTH_REJECTED => Ok(setup(state, route, AUTH_REJECTED)),
        result => result,
    }
}

fn setup(state: &mut Value, route: &Route, text: &str) -> Value {
    let mut view = View::new();
    let preferences = view.action("Open Tezbar Preferences", Action::Settings);
    let token = view.action(
        "Open Todoist Token Settings",
        Action::Open {
            kind: "token-settings".into(),
            id: String::new(),
        },
    );
    if matches!(route, Route::Menu) {
        view.menu_item(text, None);
        view.menu_item("Open Tezbar Preferences", Some(&preferences));
        view.menu_item("Open Todoist Token Settings", Some(&token));
        return view.finish(
            state,
            "Todoist setup",
            "MenuBarExtra",
            json!({"title":"Todoist setup"}),
        );
    }
    view.row("Connect Todoist", text, &[preferences, token]);
    view.finish(state, "Connect Todoist", "List", json!({}))
}

fn reload_failed(state: &mut Value, route: &Route) -> Value {
    let mut view = View::new();
    let refresh = view.action("Refresh", Action::Refresh);
    let text = "The update succeeded. Refresh to reload the view.";
    if matches!(route, Route::Menu) {
        view.menu_item(text, Some(&refresh));
        return view.finish(
            state,
            "Menu Bar Tasks",
            "MenuBarExtra",
            json!({"title":"Todoist"}),
        );
    }
    view.row("Refresh Todoist", text, &[refresh]);
    view.finish(state, "Todoist", "List", json!({}))
}

async fn after_write(ctx: &ExtensionContext, prefs: &Value, message: &str) -> String {
    if enabled(prefs, "shouldCloseMainWindow", false)
        && ctx
            .host("host.window.visibility", json!({"visible":false}))
            .await
            .is_err()
    {
        return format!("{message} Tezbar could not close the window.");
    }
    message.into()
}

pub(crate) fn link(kind: &str, value: &str) -> Result<String, String> {
    let key = id(value)?;
    match kind {
        "task" | "project" | "filter" | "label" => Ok(format!("{WEB}/{kind}/{key}")),
        _ => Err("Unknown Todoist link.".into()),
    }
}

pub(crate) async fn user_id(account: &Account<'_>) -> Result<String, String> {
    Ok(id(string(&account.get("user").await?, "id"))?.to_owned())
}

pub(crate) async fn focused_id(
    ctx: &ExtensionContext,
    user: &str,
) -> Result<Option<String>, String> {
    let store = read_store(ctx, FOCUS_STORE)
        .await
        .map_err(|_| "Could not read Todoist focus state.")?;
    store[user]
        .as_str()
        .map(id)
        .transpose()
        .map(|key| key.map(str::to_owned))
}

async fn set_focus(ctx: &ExtensionContext, user: &str, task: Option<String>) -> Result<(), String> {
    let user = user.to_owned();
    update_store(ctx, FOCUS_STORE, move |state| {
        let values = state
            .as_object_mut()
            .ok_or("Invalid Todoist focus state.")?;
        if let Some(task) = task {
            values.insert(user, json!(task));
        } else {
            values.remove(&user);
        }
        Ok(())
    })
    .await
    .map_err(|_| "Could not save Todoist focus state.")?;
    Ok(())
}

fn require_active(task: &Value) -> Result<(), String> {
    id(string(task, "id"))?;
    if enabled(task, "checked", false) || enabled(task, "is_deleted", false) {
        return Err("The focused task is no longer active.".into());
    }
    Ok(())
}
