use crate::ui::{self, Screen};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{
    no_view, unchanged, BoxFuture, CoreResult, Extension, ExtensionContext,
};

#[cfg(any(test, target_os = "macos"))]
const SCRIPT: &str = include_str!("things.js");
const BETA_APP: &str = "com.culturedcode.ThingsMac.beta";
const STABLE_APP: &str = "com.culturedcode.ThingsMac";
const LISTS: &[(&str, &str, &str)] = &[
    ("today", "Today", "TMTodayListSource"),
    ("inbox", "Inbox", "TMInboxListSource"),
    ("anytime", "Anytime", "TMNextListSource"),
    ("upcoming", "Upcoming", "TMCalendarListSource"),
    ("someday", "Someday", "TMSomedayListSource"),
];

pub struct Things;

#[derive(Clone, Deserialize, Serialize)]
struct Item {
    id: String,
    name: String,
    kind: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    due: String,
    #[serde(default)]
    group: String,
}

#[derive(Deserialize, Serialize)]
enum Action {
    Open(String),
    Edit(Item),
    Save(Option<Item>, bool, Vec<String>),
    Add(bool),
    Status(Item, String),
    Reload,
    Back,
}

impl Extension for Things {
    fn id(&self) -> &'static str {
        "com.tezbar.native.things"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &[
            "show-today-list",
            "show-inbox-list",
            "show-anytime-list",
            "show-upcoming-list",
            "show-someday-list",
            "add-new-todo",
            "add-new-project",
            "quick-find",
            "show-today-in-menu-bar",
            "quick-add-todo",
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
        Box::pin(run(ctx, command, operation, payload, state))
    }
}

async fn run(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if let Some(response) = ui::idle(operation) {
        return Ok(response);
    }
    let prefs = &payload["preferences"];
    let app = if ui::string(prefs, "thingsAppIdentifier") == BETA_APP {
        BETA_APP
    } else {
        STABLE_APP
    };
    if operation == "extension:run-command" {
        *state = json!({"app":app});
    } else if state["app"] != app {
        return Err("The selected Things installation changed. Reopen the command.".into());
    }
    match operation {
        "extension:run-command" if command == "quick-add-todo" => {
            let url = save_url(&payload["argumentValues"], None, false, &[], "")?;
            open_url(app, &url).await?;
            if prefs["shouldCloseMainWindow"].as_bool().unwrap_or(true) {
                let _ = ctx
                    .host("host.window.visibility", json!({"visible":false}))
                    .await;
            }
            Ok(no_view("To-do sent to Things."))
        }
        "extension:run-command" | "extension:refresh-session" => {
            load(state, app, command, prefs).await
        }
        "extension:invoke-action" => {
            let action = ui::invoke(payload, state)?;
            match action {
                Action::Open(id) => {
                    open_url(app, &things_url("show", &[("id", &id)])).await?;
                    Ok(unchanged())
                }
                Action::Edit(item) => {
                    let project = item.kind == "project";
                    let destinations = destinations(app, project).await?;
                    Ok(form(state, Some(item), project, &destinations, false))
                }
                Action::Save(item, project, allowed) => {
                    let token = ui::string(prefs, "authToken").trim();
                    let url = save_url(
                        &payload["formValues"],
                        item.as_ref(),
                        project,
                        &allowed,
                        token,
                    )?;
                    open_url(app, &url).await?;
                    let mut screen = Screen::new();
                    let back = screen.action("Reload Things", Action::Reload);
                    let add = screen.action(
                        if project {
                            "Add Another Project"
                        } else {
                            "Add Another To-Do"
                        },
                        Action::Add(project),
                    );
                    let message = if item.is_some() {
                        "Update sent to Things."
                    } else if project {
                        "Project sent to Things."
                    } else {
                        "To-do sent to Things."
                    };
                    screen.row(
                        message,
                        "Things applies the request in the app.",
                        &[back, add],
                    );
                    let mut view = screen.list(state, "Things", "Filter actions");
                    view["message"] = json!(message);
                    Ok(view)
                }
                Action::Add(project) => {
                    let destinations = destinations(app, project).await?;
                    Ok(form(
                        state,
                        None,
                        project,
                        &destinations,
                        matches!(command, "add-new-project" | "add-new-todo"),
                    ))
                }
                Action::Status(item, status) => {
                    automation(
                        app,
                        json!({"operation":"status","id":item.id,"kind":item.kind,"status":status}),
                    )
                    .await?;
                    let mut view = load(state, app, command, prefs).await.unwrap_or_else(|_| {
                        let mut screen = Screen::new();
                        let reload = screen.action("Reload Things", Action::Reload);
                        if command == "show-today-in-menu-bar" {
                            screen.menu_item("Reload Things", Some(&reload));
                            return screen.finish(
                                state,
                                "Things",
                                "MenuBarExtra",
                                json!({"title":"Things"}),
                            );
                        }
                        screen.row("Reload Things", "Status updated.", &[reload]);
                        screen.list(state, "Things", "Filter actions")
                    });
                    view["message"] = json!("Status updated.");
                    Ok(view)
                }
                Action::Reload | Action::Back => load(state, app, command, prefs).await,
            }
        }
        _ => Err("Unsupported Things operation.".into()),
    }
}

async fn load(state: &mut Value, app: &str, command: &str, prefs: &Value) -> CoreResult {
    if matches!(command, "add-new-project" | "add-new-todo") {
        let project = command == "add-new-project";
        let choices = destinations(app, project).await?;
        return Ok(form(state, None, project, &choices, true));
    }
    let menu = command == "show-today-in-menu-bar";
    let find = command == "quick-find";
    let list_name = if menu {
        "today"
    } else {
        command
            .strip_prefix("show-")
            .and_then(|name| name.strip_suffix("-list"))
            .unwrap_or_default()
    };
    let list = LISTS.iter().find(|entry| entry.0 == list_name);
    let read = if find {
        json!({"operation":"find"})
    } else {
        let (_, _, list_id) = list.ok_or("Unknown Things list.")?;
        json!({"operation":"list","id":list_id})
    };
    let response = automation(app, read).await?;
    let mut items: Vec<Item> =
        serde_json::from_value(response).map_err(|_| "Things returned an unexpected list.")?;
    items.retain(|item| !item.id.is_empty() && !item.name.is_empty());
    let mut screen = Screen::new();
    let reload = screen.action("Reload Things", Action::Reload);
    if menu {
        let first = items
            .iter()
            .find(|item| item.status == "open")
            .map(|item| item.name.as_str());
        let title: String = if prefs["displayTodo"].as_bool().unwrap_or(true) {
            first.unwrap_or("Things")
        } else {
            "Things"
        }
        .chars()
        .take(45)
        .collect();
        for item in items.iter().filter(|item| item.status == "open").take(100) {
            let complete =
                screen.action("Complete", Action::Status(item.clone(), "completed".into()));
            screen.menu_item(&format!("Complete: {}", item.name), Some(&complete));
        }
        if prefs["shouldShowShortcuts"].as_bool().unwrap_or(true) {
            for (id, label, _) in LISTS {
                let open = screen.action(label, Action::Open((*id).to_owned()));
                screen.menu_item(label, Some(&open));
            }
        }
        screen.menu_item("Reload Things", Some(&reload));
        return Ok(screen.finish(
            state,
            "Show Today in Menu Bar",
            "MenuBarExtra",
            json!({"title":title}),
        ));
    }
    let add = screen.action("Add New To-Do", Action::Add(false));
    if prefs["groupByProjectOrArea"].as_bool().unwrap_or(true) && !find {
        items.sort_by_key(|item| item.group.to_lowercase());
    }
    for item in &items {
        let open = screen.action("Show in Things", Action::Open(item.id.clone()));
        let mut actions = vec![open];
        if item.kind != "area" {
            actions.push(screen.action("Edit", Action::Edit(item.clone())));
            if item.status == "open" {
                actions.push(
                    screen.action("Complete", Action::Status(item.clone(), "completed".into())),
                );
                actions.push(screen.action(
                    "Cancel To-Do or Project",
                    Action::Status(item.clone(), "canceled".into()),
                ));
            } else {
                actions.push(screen.action("Reopen", Action::Status(item.clone(), "open".into())));
            }
        }
        actions.extend([add.clone(), reload.clone()]);
        let subtitle = [&item.kind, &item.group, &item.due, &item.tags, &item.notes]
            .into_iter()
            .filter(|text| !text.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" / ");
        screen.row(&item.name, &subtitle, &actions);
    }
    if screen.children.is_empty() {
        screen.row("No items", "", &[add, reload]);
    }
    Ok(screen.list(
        state,
        list.map(|entry| entry.1).unwrap_or("Quick Find"),
        "Search by title, project, area, tags or notes",
    ))
}

async fn destinations(app: &str, project: bool) -> Result<Vec<Item>, String> {
    let data = automation(app, json!({"operation":"destinations","onlyAreas":project})).await?;
    serde_json::from_value(data).map_err(|_| "Things returned unexpected destinations.".into())
}

fn form(
    state: &mut Value,
    item: Option<Item>,
    project: bool,
    destinations: &[Item],
    root: bool,
) -> Value {
    let mut screen = Screen::new();
    let schedule_label = if item.is_some() {
        "Start (leave blank to keep current start)"
    } else {
        "Start (e.g. today, someday or YYYY-MM-DD)"
    };
    screen.children.extend([
        ui::field(
            "title",
            "Title",
            item.as_ref().map_or("", |item| &item.name),
            true,
            false,
        ),
        ui::field(
            "notes",
            "Notes",
            item.as_ref().map_or("", |item| &item.notes),
            false,
            true,
        ),
        ui::field("when", schedule_label, "", false, false),
        ui::field(
            "deadline",
            "Deadline (YYYY-MM-DD)",
            item.as_ref().map_or("", |item| &item.due),
            false,
            false,
        ),
        ui::field(
            "tags",
            "Tags (comma separated)",
            item.as_ref().map_or("", |item| &item.tags),
            false,
            false,
        ),
    ]);
    if !project {
        let title = if item.is_some() {
            "Append checklist items (one per line)"
        } else {
            "Checklist (one item per line)"
        };
        screen
            .children
            .push(ui::field("checklist", title, "", false, true));
    } else if item.is_none() {
        screen.children.push(ui::field(
            "todos",
            "Project to-dos (one per line)",
            "",
            false,
            true,
        ));
    }
    let initial_dest = if item.is_some() {
        "Keep current"
    } else if project {
        "No area"
    } else {
        "Inbox (default)"
    };
    let mut choices = vec![("", initial_dest)];
    choices.extend(
        destinations
            .iter()
            .map(|item| (item.id.as_str(), item.name.as_str())),
    );
    screen.children.push(ui::dropdown(
        "destination",
        if project { "Area" } else { "Project or area" },
        "",
        &choices,
    ));
    let label = if item.is_some() {
        "Save Changes"
    } else if project {
        "Add Project"
    } else {
        "Add To-Do"
    };
    let submit = screen.submit(
        label,
        Action::Save(
            item,
            project,
            destinations.iter().map(|item| item.id.clone()).collect(),
        ),
    );
    if root {
        screen.form(state, label, &submit)
    } else {
        let back = screen.action("Back", Action::Back);
        screen.form_with_back(state, label, &submit, &back)
    }
}

fn save_url(
    fields: &Value,
    existing: Option<&Item>,
    project: bool,
    allowed: &[String],
    token: &str,
) -> Result<String, String> {
    let title = if fields.get("text").is_some() {
        ui::title(fields, "text")?
    } else {
        ui::title(fields, "title")?
    };
    let notes = ui::input(fields, "notes", 10000)?;
    let when = ui::input(fields, "when", 200)?.trim();
    let deadline = ui::input(fields, "deadline", 10)?.trim();
    let tags = ui::input(fields, "tags", 4000)?;
    let checklist = ui::input(fields, "checklist", 10000)?;
    if checklist.lines().count() > 100 {
        return Err("Things supports up to 100 checklist items.".into());
    }
    let checklist = checklist
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    ui::date(deadline)?;
    let target = ui::string(fields, "destination");
    if !target.is_empty() && !allowed.iter().any(|id| id == target) {
        return Err("Choose an available Things destination.".into());
    }
    let mut params = vec![("title", title), ("notes", notes), ("tags", tags)];
    if !when.is_empty() {
        params.push(("when", when));
    }
    if !deadline.is_empty() || existing.is_some() {
        params.push(("deadline", deadline));
    }
    if !target.is_empty() {
        params.push((if project { "area-id" } else { "list-id" }, target));
    }
    if !project && !checklist.is_empty() {
        params.push((
            if existing.is_some() {
                "append-checklist-items"
            } else {
                "checklist-items"
            },
            &checklist,
        ));
    }
    let project_todos = if project && existing.is_none() {
        ui::input(fields, "todos", 4000)?
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };
    if !project_todos.is_empty() {
        params.push(("to-dos", &project_todos));
    }
    let command = match (existing, project) {
        (Some(item), project) => {
            if token.is_empty() {
                return Err("Enter your Things URL token in Tezbar Extensions to edit an existing item. Find it in Things Settings, General, Enable Things URLs, Manage.".into());
            }
            params.extend([("auth-token", token), ("id", &item.id)]);
            if project {
                "update-project"
            } else {
                "update"
            }
        }
        (None, true) => "add-project",
        (None, false) => "add",
    };
    Ok(things_url(command, &params))
}

fn things_url(command: &str, fields: &[(&str, &str)]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.extend_pairs(fields.iter().copied());
    format!("things:///{command}?{}", query.finish().replace('+', "%20"))
}

async fn open_url(app: &str, url: &str) -> Result<(), String> {
    automation(app, json!({"operation":"url","url":url})).await?;
    Ok(())
}

#[cfg(any(test, target_os = "macos"))]
fn script(app: &str, params: &Value) -> String {
    let args = json!({"app":app,"params":params})
        .to_string()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    format!("{SCRIPT}\nJSON.stringify(dispatch({args}));")
}

#[cfg(any(test, target_os = "macos"))]
async fn automation(app: &str, request: Value) -> CoreResult {
    use std::process::Stdio;
    use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

    let mut child = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-"])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not start macOS automation.")?;
    let mut input = child
        .stdin
        .take()
        .ok_or("Could not open macOS automation input.")?;
    let source = script(app, &request);
    let output = timeout(std::time::Duration::from_secs(25), async {
        input.write_all(source.as_bytes()).await?;
        drop(input);
        child.wait_with_output().await
    })
    .await
    .map_err(|_| "Things automation did not respond. Check Things before retrying.")?
    .map_err(|_| "macOS automation failed.")?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(if error.contains("-1743") {
            "Allow Tezbar to control Things in macOS System Settings, Privacy & Security, Automation."
        } else if error.contains("TEZBAR_STATUS_REJECTED") {
            "Things rejected the status change. For a repeating to-do, select its scheduled occurrence."
        } else {
            "Things could not process the request. Check that the selected Things installation is available and automation is enabled."
        }.into());
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| "Things returned invalid automation data.".into())
}

#[cfg(not(any(test, target_os = "macos")))]
async fn automation(_app: &str, _request: Value) -> CoreResult {
    Err("Things requires the macOS application.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_preserves_special_characters_and_checklist_lines() {
        let url = save_url(
            &json!({"text":"A & B + C","notes":"line 1\nline 2","checklist":"One\r\nTwo"}),
            None,
            false,
            &[],
            "",
        )
        .unwrap();
        assert!(url.starts_with("things:///add?"));
        assert!(url.contains("title=A%20%26%20B%20%2B%20C"));
        assert!(url.contains("checklist-items=One%0ATwo"));
        assert!(!url.contains("auth-token"));
        assert!(script(STABLE_APP, &json!({"operation":"url","url":url})).contains("dispatch({"));
    }

    #[test]
    fn projects_can_include_initial_todos() {
        let url = save_url(
            &json!({"title":"Project","todos":"One\nTwo","destination":"area-fixture"}),
            None,
            true,
            &["area-fixture".to_owned()],
            "",
        )
        .unwrap();
        assert!(url.starts_with("things:///add-project?"));
        assert!(url.contains("area-id=area-fixture"));
        assert!(url.contains("to-dos=One%0ATwo"));
    }

    #[test]
    fn update_appends_checklist_and_passes_blank_deadline() {
        let existing: Item =
            serde_json::from_value(json!({"id":"synthetic","name":"Old","kind":"todo"})).unwrap();
        let fields = json!({"title":"Updated","checklist":"New entry"});
        assert!(save_url(&fields, Some(&existing), false, &[], "").is_err());
        let url = save_url(&fields, Some(&existing), false, &[], "synthetic+token").unwrap();
        assert!(url.starts_with("things:///update?"));
        assert!(url.contains("auth-token=synthetic%2Btoken"));
        assert!(url.contains("deadline=&"));
        assert!(url.contains("append-checklist-items=New%20entry"));
    }
}
