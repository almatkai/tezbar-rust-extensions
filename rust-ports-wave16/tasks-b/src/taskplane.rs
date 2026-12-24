//! Taskplane: workspaces, their tasks and new tasks.
use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::{time, vault};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://supertasks-api.fly.dev";
const SITE: &str = "https://app.taskplane.app";
const STORE: &str = "taskplane";
const CLOSED: &str = "In December 2026 the address of the Taskplane server no longer existed. Signing in works only if the service comes back.";

struct Taskplane<'a> {
    command: &'a str,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "sign-out" {
        return if op == "extension:run-command" { sign_out(ctx).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Taskplane { command }, ctx, op, payload, state).await
}

async fn sign_out(ctx: &ExtensionContext) -> CoreResult {
    if token(ctx).await?.is_none() {
        return Ok(sdk::no_view("You are not signed in to Taskplane"));
    }
    if !kit::confirm(ctx, "Sign out of Taskplane?", "You need your password to sign in again.", "Sign Out").await? {
        return Ok(sdk::no_view("Still signed in"));
    }
    vault::clear(ctx, STORE).await?;
    Ok(sdk::no_view("Signed out of Taskplane"))
}

async fn token(ctx: &ExtensionContext) -> Result<Option<String>, String> {
    Ok(vault::load(ctx, STORE).await?["token"].as_str().map(str::to_owned))
}

async fn service(ctx: &ExtensionContext) -> Result<Service, Fault> {
    let token = token(ctx).await?.ok_or(Fault { status: 401, ..Fault::titled("Not Signed In", "Sign in to Taskplane first.") })?;
    Ok(Service::new("Authorization", format!("Bearer {token}"), &token))
}

/// The token in the answer to a sign-in: JSON or plain text.
fn given_token(body: &str) -> Option<String> {
    let token = serde_json::from_str::<String>(body).unwrap_or_else(|_| body.trim().to_owned());
    (!token.is_empty() && token.len() < 4096 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.=+/~".contains(&b))).then_some(token)
}

async fn sign_in(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let (email, password) = (kit::entry(payload, "email"), text(&payload["formValues"], "password"));
    let mut wrong = vec![];
    if email.is_empty() {
        wrong.push(("email", "Enter your email".to_owned()));
    }
    if password.is_empty() {
        wrong.push(("password", "Enter your password".to_owned()));
    }
    if !wrong.is_empty() {
        return Err(kit::invalid(screen, payload, &wrong));
    }
    let reply = web::Request::post(format!("{API}/auth/login"), json!({"email": email, "password": password})).send().await?;
    if (400..429).contains(&reply.status) {
        return Err(Fault::titled("Not Signed In", "Taskplane did not accept the email and password."));
    }
    let body = reply.success()?.text();
    let token = given_token(&body).ok_or("Taskplane sent an answer this extension does not understand")?;
    vault::update(ctx, STORE, move |saved| {
        *saved = json!({"token": token});
        Ok(())
    })
    .await?;
    screen["values"] = Value::Null;
    Ok(After::Reload)
}

impl Taskplane<'_> {
    async fn fetch(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let service = service(ctx).await?;
        match text(screen, "kind") {
            "workspaces" | "create" => {
                let all = kit::listed(&service.get(&format!("{API}/organizations")).await?, "")?;
                let row = |o: &Value| json!({"id": kit::id(&o["id"]), "name": kit::short(text(o, "name")), "members": kit::array(&o["users"]).len()});
                screen["rows"] = all.iter().map(row).collect();
            }
            "tasks" => {
                let url = format!("{API}/organizations/{}/tasks", kit::part(text(screen, "workspace")));
                screen["rows"] = json!(kit::listed(&service.get(&url).await?, "")?);
            }
            _ => {}
        }
        Ok(())
    }
}

impl App for Taskplane<'_> {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": if self.command == "create-task" { "create" } else { "workspaces" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["login"] = json!(false);
        match self.fetch(ctx, screen).await {
            Err(Fault { status: 401, .. }) => {
                screen["login"] = json!(true);
                Ok(())
            }
            other => other.map_err(|fault| Fault { settings: false, ..fault }),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["login"] == true {
            return login(screen, view);
        }
        match text(screen, "kind") {
            "create" => create(screen, view),
            "tasks" => tasks(screen, view),
            "task" => task(screen, view),
            _ => workspaces(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let task = kit::part(&kit::id(&data["id"]));
        match verb {
            "login" => sign_in(ctx, payload, screen).await,
            "create" => save(ctx, payload, screen).await,
            "complete" => {
                let done = data["done"] == true;
                let changed = service(ctx).await?.send(Method::PUT, &format!("{API}/tasks/{task}"), Some(json!({"isCompleted": done}))).await?;
                if let (Some(item), Some(changed)) = (screen["item"].as_object_mut(), changed.as_object()) {
                    item.extend(changed.clone());
                }
                Ok(After::Changed(if done { "Task Completed" } else { "Task Reopened" }.into(), String::new()))
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete this task?", &ui::clean_line(text(&data, "title"), 200), "Delete").await? {
                    return Ok(After::Stay);
                }
                service(ctx).await?.send(Method::DELETE, &format!("{API}/tasks/{task}"), None).await?;
                let said = "Task Deleted".to_owned();
                Ok(if screen["kind"] == "task" { After::Done(said, String::new()) } else { After::Changed(said, String::new()) })
            }
            _ => Err(Fault::unknown()),
        }
    }
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let (title, workspace) = (kit::entry(payload, "title"), kit::entry(payload, "organization"));
    let due = time::typed_date(kit::entry(payload, "dueDate"));
    let mut wrong = vec![];
    if title.is_empty() {
        wrong.push(("title", "Enter a title".to_owned()));
    }
    if workspace.is_empty() {
        wrong.push(("organization", "Choose a workspace".into()));
    }
    if due.is_none() {
        wrong.push(("dueDate", format!("Enter {}", time::DAY_HINT)));
    }
    let Some(due) = due.filter(|_| wrong.is_empty()) else {
        return Err(kit::invalid(screen, payload, &wrong));
    };
    let assign = payload["formValues"]["autoAssign"] == true;
    let body = json!({"data": {"isCompleted": false, "title": title, "description": text(&payload["formValues"], "description"), "dueDate": due, "priority": kit::entry(payload, "priority")}});
    let url = format!("{API}/organizations/{}/tasks?autoAssign={assign}", kit::part(workspace));
    let made = service(ctx).await?.send(Method::POST, &url, Some(body)).await?;
    Ok(After::Finished(json!({"title": "Task Created", "message": ui::clean_line(title, 300), "links": [["Open Task", link(workspace, &made)]]})))
}

fn link(workspace: &str, task: &Value) -> String {
    format!("{SITE}/{}/tasks?{}", kit::part(workspace), kit::query(&[("task", &kit::id(&task["ref"]))]))
}

fn login(screen: &Value, view: &mut View) -> Page {
    let actions = vec![view.submit("Sign In", "login", Value::Null), view.action("Open Taskplane Website", "open", "https://taskplane.app")];
    let fields = vec![
        kit::describe("Taskplane", CLOSED),
        kit::field("TextField", "email", "Email", screen, json!(""), json!({"required": true, "placeholder": "you@example.com"})),
        kit::field("PasswordField", "password", "Password", screen, json!(""), json!({"required": true})),
    ];
    Page::new("Sign In to Taskplane", kit::form(fields, actions))
}

fn workspaces(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let mut rows = vec![];
    for workspace in kit::array(&screen["rows"]) {
        let (id, name) = (text(workspace, "id"), text(workspace, "name"));
        let show = view.action("Show Tasks", "push", json!({"kind": "tasks", "workspace": id, "name": name}));
        let members = kit::count(workspace["members"].as_u64().unwrap_or_default() as usize, "member");
        rows.push(Row { id, title: name, icon: kit::icon("building", "secondarytext"), accessories: vec![kit::note(members)], actions: vec![show, refresh.clone()], ..Row::default() }.build());
    }
    Page::new("Workspaces", kit::list(kit::rows_or(rows, "No Workspaces", "Make one on the Taskplane website.", &[refresh]), json!({"searchBarPlaceholder": "Search workspaces"})))
}

fn task_actions(view: &mut View, workspace: &str, task: &Value) -> Vec<String> {
    let done = task["isCompleted"] == true;
    let actions = vec![
        view.action("Open in Taskplane", "open", link(workspace, task)),
        view.action(if done { "Mark as Not Completed" } else { "Mark as Completed" }, "complete", json!({"id": task["id"], "done": !done})),
        kit::danger(view, "Delete Task", "delete", json!({"id": task["id"], "title": task["title"]})),
    ];
    actions
}

fn tasks(screen: &Value, view: &mut View) -> Page {
    let workspace = text(screen, "workspace");
    let refresh = kit::refresh(view);
    let mut rows = vec![];
    for task in kit::array(&screen["rows"]) {
        let done = task["isCompleted"] == true;
        let mut actions = vec![view.action("Show Task", "push", json!({"kind": "task", "workspace": workspace, "item": task}))];
        actions.extend(task_actions(view, workspace, task));
        actions.push(refresh.clone());
        rows.push(
            Row {
                id: &kit::id(&task["id"]),
                title: text(task, "title"),
                subtitle: &format!("#{}", kit::id(&task["ref"])),
                icon: kit::icon(if done { "check" } else { "circle" }, if done { "#22C55E" } else { "secondarytext" }),
                accessories: vec![kit::note(time::field_date(text(task, "dueDate")))],
                actions,
                ..Row::default()
            }
            .build(),
        );
    }
    Page::new(text(screen, "name"), kit::list(kit::rows_or(rows, "No Tasks", "This workspace has no task yet.", &[refresh]), json!({"searchBarPlaceholder": "Search tasks"})))
}

fn task(screen: &Value, view: &mut View) -> Page {
    let task = &screen["item"];
    let actions = task_actions(view, text(screen, "workspace"), task);
    let names = |list: &Value, name: &dyn Fn(&Value) -> String| kit::array(list).iter().map(name).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ");
    let or_none = |s: String| if s.is_empty() { "None".to_owned() } else { s };
    let facts = [
        ("Completed", kit::show(&json!(task["isCompleted"] == true))),
        ("Tags", names(&task["tags"], &|tag| text(tag, "title").to_owned())),
        ("Members", names(&task["members"], &|member| text(&member["account"], "name").to_owned())),
        ("Due", or_none(time::field_date(text(task, "dueDate")))),
        ("Priority", or_none(kit::show(if task["priority"].is_null() { &task["Priority"] } else { &task["priority"] }))),
        ("Subtasks", kit::show(&task["_count"]["subTasks"])),
        ("Comments", kit::show(&task["_count"]["comments"])),
        ("Opened", kit::stamp(text(task, "createdAt"))),
        ("Changed", kit::stamp(text(task, "updatedAt"))),
    ];
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(task, "title")), kit::prose(text(task, "description")));
    Page::new(format!("#{}", kit::id(&task["ref"])), kit::detail(&markdown, &facts, actions))
}

fn create(screen: &Value, view: &mut View) -> Page {
    let send = view.submit("Create Task", "create", Value::Null);
    let workspaces: Vec<Value> = kit::pairs(&screen["rows"], "name").iter().map(|(id, name)| json!([id, name])).collect();
    let first = workspaces.first().map(|w| w[0].clone()).unwrap_or_default();
    let priorities = json!([["", "None"], ["Low", "Low"], ["Medium", "Medium"], ["High", "High"]]);
    let fields = vec![
        kit::field("Dropdown", "organization", "Workspace", screen, first, json!({"options": workspaces})),
        kit::field("TextField", "title", "Title", screen, json!(""), json!({"required": true, "placeholder": "What has to be done"})),
        kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "Markdown works here"})),
        kit::date_field("dueDate", "Due", screen, ""),
        kit::field("Dropdown", "priority", "Priority", screen, json!(""), json!({"options": priorities})),
        kit::field("Checkbox", "autoAssign", "Members", screen, json!(false), json!({"label": "Assign to me"})),
    ];
    Page::new("New Task", kit::form(fields, vec![send]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_come_as_json_or_text() {
        assert_eq!(given_token("\"ab.c-d_1\"").as_deref(), Some("ab.c-d_1"));
        assert_eq!(given_token(" ab.c \n").as_deref(), Some("ab.c"));
        for bad in ["", "\"\"", "<html>", "{\"a\":1}", "токен"] {
            assert_eq!(given_token(bad), None, "{bad}");
        }
    }

    #[test]
    fn links_name_the_task() {
        assert_eq!(link("o/1", &json!({"ref": 7})), "https://app.taskplane.app/o%2F1/tasks?task=7");
    }
}
