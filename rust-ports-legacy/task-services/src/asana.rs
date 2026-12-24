use crate::{acknowledge, Recovery, 
    api::{web_url, Api},
    confirm, filter_matches, item_id, open_copy_actions, text, ui, validate_date, Action,
    Provider, Screen, SessionState,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workspace {
    pub gid: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamedItem {
    pub gid: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub gid: String,
    pub name: String,
    pub completed: bool,
    pub due_on: Option<String>,
    pub start_on: Option<String>,
    pub permalink_url: String,
    pub assignee_name: String,
    pub section_gid: String,
    pub section_name: String,
    pub projects: Vec<(String, String, Option<String>)>,
    pub tags: Vec<(String, String)>,
    pub parent_name: Option<String>,
    pub notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AsanaScreen {
    MyTasks {
        workspaces: Vec<Workspace>,
        workspace_id: String,
        tasks: Vec<Task>,
        show_completed: bool,
    },
    TaskDetail {
        workspace_id: String,
        task: Task,
        subtasks: Vec<Task>,
    },
    CreateTask {
        workspaces: Vec<Workspace>,
        workspace_id: String,
        projects: Vec<NamedItem>,
        project_id: String,
        sections: Vec<NamedItem>,
        users: Vec<NamedItem>,
        tags: Vec<NamedItem>,
        parent_task: Option<(String, String)>,
    },
    RenameForm {
        task_id: String,
        current_name: String,
    },
    AssigneeForm {
        task_id: String,
        users: Vec<NamedItem>,
    },
    DueDateForm {
        task_id: String,
        current_due: String,
    },
    AddProjectForm {
        task_id: String,
        projects: Vec<NamedItem>,
    },
    SectionForm {
        task_id: String,
        sections: Vec<NamedItem>,
    },
    AddTagForm {
        task_id: String,
        tags: Vec<NamedItem>,
    },
}

const TASK_FIELDS: &str = "gid,id,name,due_on,due_at,start_on,completed,projects.gid,projects.name,assignee_section.gid,assignee_section.name,permalink_url,assignee.name,memberships.project.gid,memberships.project.name,memberships.section.name,tags.gid,tags.name,parent.name";

fn parse_named(value: &Value) -> Vec<NamedItem> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let gid = item_id(item, "gid").or_else(|| item_id(item, "id"))?;
            Some(NamedItem {
                gid,
                name: text(item, "name").to_owned(),
            })
        })
        .take(100)
        .collect()
}

fn parse_tasks(value: &Value) -> Vec<Task> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| parse_task(item))
        .take(ui::ROWS)
        .collect()
}

fn parse_task(item: &Value) -> Option<Task> {
    let gid = item_id(item, "gid").or_else(|| item_id(item, "id"))?;
    let url = web_url(Provider::Asana, text(item, "permalink_url")).unwrap_or_default();
    let due_on = item["due_on"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            item["due_at"]
                .as_str()
                .map(|s| s.split('T').next().unwrap_or(s).to_owned())
        });
    let start_on = item["start_on"].as_str().map(str::to_owned);
    let section_gid = item_id(&item["assignee_section"], "gid").unwrap_or_else(|| "none".into());
    let section_name = match text(&item["assignee_section"], "name") {
        "" => "Tasks".to_owned(),
        s => s.to_owned(),
    };
    let mut projects = Vec::new();
    if let Some(memberships) = item["memberships"].as_array() {
        for m in memberships {
            if let Some(pgid) = item_id(&m["project"], "gid") {
                let pname = text(&m["project"], "name").to_owned();
                let sname = m["section"]["name"].as_str().map(str::to_owned);
                projects.push((pgid, pname, sname));
            }
        }
    } else if let Some(projs) = item["projects"].as_array() {
        for p in projs {
            if let Some(pgid) = item_id(p, "gid") {
                projects.push((pgid, text(p, "name").to_owned(), None));
            }
        }
    }
    let tags = item["tags"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    item_id(t, "gid").map(|gid| (gid, text(t, "name").to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    let html_notes = text(item, "html_notes");
    let notes = if !html_notes.is_empty() {
        ui::html_to_text(html_notes)
    } else {
        text(item, "notes").to_owned()
    };
    Some(Task {
        gid,
        name: text(item, "name").to_owned(),
        completed: item["completed"].as_bool().unwrap_or(false),
        due_on,
        start_on,
        permalink_url: url,
        assignee_name: text(&item["assignee"], "name").to_owned(),
        section_gid,
        section_name,
        projects,
        tags,
        parent_name: item["parent"]["name"].as_str().map(str::to_owned),
        notes,
    })
}

async fn fetch_workspaces(api: &Api<'_>) -> Result<Vec<Workspace>, String> {
    let val = api
        .get(
            "/api/1.0/workspaces",
            &[("opt_fields", "gid,name,is_organization")],
        )
        .await?;
    Ok(parse_named(&val["data"])
        .into_iter()
        .map(|n| Workspace {
            gid: n.gid,
            name: n.name,
        })
        .collect())
}

async fn fetch_workspace_meta(
    api: &Api<'_>,
    workspace_id: &str,
) -> Result<(Vec<NamedItem>, Vec<NamedItem>, Vec<NamedItem>), String> {
    let projects_val = api
        .get(
            &format!("/api/1.0/workspaces/{workspace_id}/typeahead"),
            &[
                ("workspace", workspace_id),
                ("resource_type", "project"),
                ("opt_fields", "gid,name"),
            ],
        )
        .await?;
    let users_val = api
        .get(
            "/api/1.0/users",
            &[
                ("workspace", workspace_id),
                ("opt_fields", "gid,name"),
                ("limit", "100"),
            ],
        )
        .await?;
    let tags_val = api
        .get(
            &format!("/api/1.0/workspaces/{workspace_id}/tags"),
            &[("opt_fields", "gid,name"), ("limit", "100")],
        )
        .await?;
    Ok((
        parse_named(&projects_val["data"]),
        parse_named(&users_val["data"]),
        parse_named(&tags_val["data"]),
    ))
}

async fn fetch_sections(api: &Api<'_>, project_id: &str) -> Result<Vec<NamedItem>, String> {
    if !crate::id(project_id) {
        return Ok(Vec::new());
    }
    let val = api
        .get(
            &format!("/api/1.0/projects/{project_id}/sections"),
            &[("opt_fields", "gid,name")],
        )
        .await?;
    Ok(parse_named(&val["data"]))
}

async fn fetch_my_tasks(
    api: &Api<'_>,
    workspace_id: &str,
    show_completed: bool,
) -> Result<Vec<Task>, String> {
    let utl = api
        .get(
            "/api/1.0/users/me/user_task_list",
            &[("workspace", workspace_id)],
        )
        .await?;
    let utl_id = item_id(&utl["data"], "gid")
        .ok_or_else(|| "Asana did not return a user task list.".to_string())?;
    let mut query = vec![("opt_fields", TASK_FIELDS), ("limit", "100")];
    if !show_completed {
        query.push(("completed_since", "now"));
    }
    let val = api
        .get(&format!("/api/1.0/user_task_lists/{utl_id}/tasks"), &query)
        .await?;
    Ok(parse_tasks(&val["data"]))
}

async fn fetch_task_detail(api: &Api<'_>, task_id: &str) -> Result<(Task, Vec<Task>), String> {
    let detail_fields = format!("{TASK_FIELDS},html_notes,notes");
    let val = api
        .get(
            &format!("/api/1.0/tasks/{task_id}"),
            &[("opt_fields", &detail_fields)],
        )
        .await?;
    let task = parse_task(&val["data"])
        .ok_or_else(|| "Asana returned an invalid task.".to_string())?;
    let subs = api
        .get(
            &format!("/api/1.0/tasks/{task_id}/subtasks"),
            &[("opt_fields", TASK_FIELDS)],
        )
        .await?;
    Ok((task, parse_tasks(&subs["data"])))
}

async fn build_create_task(
    api: &Api<'_>,
    workspaces: Vec<Workspace>,
    workspace_id: String,
    parent_task: Option<(String, String)>,
) -> Result<AsanaScreen, String> {
    let (projects, users, tags) = if crate::id(&workspace_id) {
        fetch_workspace_meta(api, &workspace_id).await?
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    Ok(AsanaScreen::CreateTask {
        workspaces,
        workspace_id,
        projects,
        project_id: String::new(),
        sections: Vec::new(),
        users,
        tags,
        parent_task,
    })
}

pub(crate) async fn open(api: &Api<'_>, session: &mut SessionState) -> CoreResult {
    session.history.clear();
    session.query.clear();
    let workspaces = fetch_workspaces(api).await?;
    let workspace_id = workspaces
        .first()
        .map(|w| w.gid.clone())
        .unwrap_or_default();
    let screen = match session.command.as_str() {
        "create-task" => build_create_task(api, workspaces, workspace_id, None).await?,
        "my-tasks" => {
            let show_completed = session.preferences["showCompletedTasks"]
                .as_bool()
                .unwrap_or(false);
            let tasks = if crate::id(&workspace_id) {
                fetch_my_tasks(api, &workspace_id, show_completed).await?
            } else {
                Vec::new()
            };
            AsanaScreen::MyTasks {
                workspaces,
                workspace_id,
                tasks,
                show_completed,
            }
        }
        _ => return Err("Unknown Asana command.".into()),
    };
    session.screen = Screen::Asana(screen);
    Ok(render(session))
}

pub(crate) async fn refresh(api: &Api<'_>, session: &mut SessionState) -> CoreResult {
    let current = match &session.screen {
        Screen::Asana(s) => s.clone(),
        _ => return Ok(render(session)),
    };
    let updated = match current {
        AsanaScreen::MyTasks {
            workspaces,
            workspace_id,
            show_completed,
            ..
        } => {
            let tasks = if crate::id(&workspace_id) {
                fetch_my_tasks(api, &workspace_id, show_completed).await?
            } else {
                Vec::new()
            };
            AsanaScreen::MyTasks {
                workspaces,
                workspace_id,
                tasks,
                show_completed,
            }
        }
        AsanaScreen::TaskDetail {
            workspace_id, task, ..
        } => {
            let (task, subtasks) = fetch_task_detail(api, &task.gid).await?;
            AsanaScreen::TaskDetail {
                workspace_id,
                task,
                subtasks,
            }
        }
        other => other,
    };
    session.screen = Screen::Asana(updated);
    Ok(render(session))
}

fn current_workspace_id(session: &SessionState) -> String {
    match &session.screen {
        Screen::Asana(AsanaScreen::MyTasks { workspace_id, .. })
        | Screen::Asana(AsanaScreen::TaskDetail { workspace_id, .. })
        | Screen::Asana(AsanaScreen::CreateTask { workspace_id, .. }) => workspace_id.clone(),
        _ => String::new(),
    }
}

pub(crate) async fn handle_action(
    ctx: &ExtensionContext,
    api: &Api<'_>,
    session: &mut SessionState,
    action: Action,
    values: &Value,
) -> CoreResult {
    match action {
        Action::AsanaSelectWorkspace => {
            let next_ws = text(values, "value").to_owned();
            if !crate::id(&next_ws) {
                return Err("Invalid Asana workspace ID.".into());
            }
            match &mut session.screen {
                Screen::Asana(AsanaScreen::MyTasks {
                    workspace_id,
                    tasks,
                    show_completed,
                    ..
                }) => {
                    *workspace_id = next_ws;
                    *tasks = fetch_my_tasks(api, workspace_id, *show_completed).await?;
                }
                Screen::Asana(AsanaScreen::CreateTask {
                    workspaces,
                    parent_task,
                    ..
                }) => {
                    let screen = build_create_task(
                        api,
                        workspaces.clone(),
                        next_ws,
                        parent_task.clone(),
                    )
                    .await?;
                    session.screen = Screen::Asana(screen);
                }
                _ => return Ok(sdk::unchanged()),
            }
            Ok(render(session))
        }
        Action::AsanaSelectProject => {
            let next_project = text(values, "value").to_owned();
            if let Screen::Asana(AsanaScreen::CreateTask {
                project_id,
                sections,
                ..
            }) = &mut session.screen
            {
                *project_id = next_project.clone();
                *sections = if next_project.is_empty() {
                    Vec::new()
                } else {
                    fetch_sections(api, &next_project).await?
                };
            }
            Ok(render(session))
        }
        Action::AsanaSubmitCreateTask => {
            let name = text(values, "name").trim();
            if name.is_empty() {
                return Err("Task name is required.".into());
            }
            let parent_id = match &session.screen {
                Screen::Asana(AsanaScreen::CreateTask { parent_task, .. }) => {
                    parent_task.as_ref().map(|(id, _)| id.clone())
                }
                _ => None,
            };
            let mut data = Map::new();
            data.insert("name".into(), json!(name));
            let workspace = text(values, "workspace").trim();
            if parent_id.is_none() {
                if !crate::id(workspace) {
                    return Err("Choose an Asana workspace.".into());
                }
                data.insert("workspace".into(), json!(workspace));
            }
            let notes = text(values, "notes").trim();
            if !notes.is_empty() {
                data.insert("notes".into(), json!(notes));
            }
            let assignee = text(values, "assignee").trim();
            if !assignee.is_empty() {
                if !crate::id(assignee) {
                    return Err("Invalid Asana assignee ID.".into());
                }
                data.insert("assignee".into(), json!(assignee));
            }
            let project = text(values, "project").trim();
            let section = text(values, "section").trim();
            if !project.is_empty() {
                if !crate::id(project) {
                    return Err("Invalid Asana project ID.".into());
                }
                if !section.is_empty() {
                    if !crate::id(section) {
                        return Err("Invalid Asana section ID.".into());
                    }
                    data.insert(
                        "memberships".into(),
                        json!([{"project": project, "section": section}]),
                    );
                } else {
                    data.insert("projects".into(), json!([project]));
                }
            }
            if let Some(due) = validate_date(text(values, "due_on"))? {
                data.insert("due_on".into(), json!(due));
            }
            if let Some(start) = validate_date(text(values, "start_on"))? {
                data.insert("start_on".into(), json!(start));
            }
            let tag = text(values, "tag").trim();
            if !tag.is_empty() && parent_id.is_none() {
                if !crate::id(tag) {
                    return Err("Invalid Asana tag ID.".into());
                }
                data.insert("tags".into(), json!([tag]));
            }
            let path = match &parent_id {
                Some(pid) => format!("/api/1.0/tasks/{pid}/subtasks"),
                None => "/api/1.0/tasks".into(),
            };
            api.write(Method::POST, &path, Some(json!({"data": data})))
                .await?;
            let title = if parent_id.is_some() { "Subtask Created" } else { "Task Created" };
            let view = if session.pop() {
                refresh(api, session).await
            } else {
                Ok(render(session))
            };
            Ok(acknowledge(session, view, Recovery::Current, title, name))
        }
        Action::AsanaToggleShowCompleted => {
            if let Screen::Asana(AsanaScreen::MyTasks {
                workspace_id,
                tasks,
                show_completed,
                ..
            }) = &mut session.screen
            {
                *show_completed = !*show_completed;
                if crate::id(workspace_id) {
                    *tasks = fetch_my_tasks(api, workspace_id, *show_completed).await?;
                }
            }
            Ok(render(session))
        }
        Action::AsanaOpenCreateTask => {
            let ws_id = current_workspace_id(session);
            let workspaces = fetch_workspaces(api).await?;
            let ws = if crate::id(&ws_id) {
                ws_id
            } else {
                workspaces
                    .first()
                    .map(|w| w.gid.clone())
                    .unwrap_or_default()
            };
            let screen = build_create_task(api, workspaces, ws, None).await?;
            session.push(Screen::Asana(screen));
            Ok(render(session))
        }
        Action::AsanaOpenTaskDetail(task_id) => {
            if !crate::id(&task_id) {
                return Err("Invalid Asana task ID.".into());
            }
            let ws_id = current_workspace_id(session);
            let (task, subtasks) = fetch_task_detail(api, &task_id).await?;
            session.push(Screen::Asana(AsanaScreen::TaskDetail {
                workspace_id: ws_id,
                task,
                subtasks,
            }));
            Ok(render(session))
        }
        Action::AsanaToggleComplete { task_id, completed } => {
            if !crate::id(&task_id) {
                return Err("Invalid Asana task ID.".into());
            }
            let next = !completed;
            api.write(
                Method::PUT,
                &format!("/api/1.0/tasks/{task_id}"),
                Some(json!({"data": {"completed": next}})),
            )
            .await?;
            let view = refresh(api, session).await;
            let label = if next {
                "Task Completed"
            } else {
                "Task Reopened"
            };
            Ok(acknowledge(session, view, Recovery::Current, label, ""))
        }
        Action::AsanaDeleteTask { task_id, task_name } => {
            if !crate::id(&task_id) {
                return Err("Invalid Asana task ID.".into());
            }
            if !confirm(ctx, "Delete task?", &task_name, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            api.write(Method::DELETE, &format!("/api/1.0/tasks/{task_id}"), None)
                .await?;
            if matches!(session.screen, Screen::Asana(AsanaScreen::TaskDetail { .. })) {
                session.pop();
            }
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Task Deleted", &task_name))
        }
        Action::AsanaOpenRenameForm {
            task_id,
            current_name,
        } => {
            session.push(Screen::Asana(AsanaScreen::RenameForm {
                task_id,
                current_name,
            }));
            Ok(render(session))
        }
        Action::AsanaSubmitRename(task_id) => {
            let name = text(values, "name").trim();
            if name.is_empty() {
                return Err("Task name is required.".into());
            }
            api.write(
                Method::PUT,
                &format!("/api/1.0/tasks/{task_id}"),
                Some(json!({"data": {"name": name}})),
            )
            .await?;
            session.pop();
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Task Renamed", name))
        }
        Action::AsanaOpenAssigneeForm { task_id } => {
            let ws = current_workspace_id(session);
            let (_, users, _) = fetch_workspace_meta(api, &ws).await?;
            session.push(Screen::Asana(AsanaScreen::AssigneeForm { task_id, users }));
            Ok(render(session))
        }
        Action::AsanaSubmitAssignee(task_id) => {
            let assignee = text(values, "assignee").trim();
            let assignee_val = if assignee.is_empty() {
                Value::Null
            } else {
                if !crate::id(assignee) {
                    return Err("Invalid Asana user ID.".into());
                }
                json!(assignee)
            };
            api.write(
                Method::PUT,
                &format!("/api/1.0/tasks/{task_id}"),
                Some(json!({"data": {"assignee": assignee_val}})),
            )
            .await?;
            session.pop();
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Assignee Updated", ""))
        }
        Action::AsanaOpenDueDateForm {
            task_id,
            current_due,
        } => {
            session.push(Screen::Asana(AsanaScreen::DueDateForm {
                task_id,
                current_due,
            }));
            Ok(render(session))
        }
        Action::AsanaSubmitDueDate(task_id) => {
            let due = validate_date(text(values, "due_on"))?;
            api.write(
                Method::PUT,
                &format!("/api/1.0/tasks/{task_id}"),
                Some(json!({"data": {"due_on": due}})),
            )
            .await?;
            session.pop();
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Due Date Updated", ""))
        }
        Action::AsanaOpenProjectForm { task_id } => {
            let ws = current_workspace_id(session);
            let (projects, _, _) = fetch_workspace_meta(api, &ws).await?;
            session.push(Screen::Asana(AsanaScreen::AddProjectForm {
                task_id,
                projects,
            }));
            Ok(render(session))
        }
        Action::AsanaSubmitAddProject(task_id) => {
            let project_id = text(values, "project").trim();
            if !crate::id(project_id) {
                return Err("Choose a project.".into());
            }
            api.write(
                Method::POST,
                &format!("/api/1.0/tasks/{task_id}/addProject"),
                Some(json!({"data": {"project": project_id}})),
            )
            .await?;
            session.pop();
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Project Added", ""))
        }
        Action::AsanaOpenSectionForm {
            task_id,
            project_id,
        } => {
            let sections = fetch_sections(api, &project_id).await?;
            session.push(Screen::Asana(AsanaScreen::SectionForm { task_id, sections }));
            Ok(render(session))
        }
        Action::AsanaSubmitSection(task_id) => {
            let section_id = text(values, "section").trim();
            if !crate::id(section_id) {
                return Err("Choose a section.".into());
            }
            api.write(
                Method::POST,
                &format!("/api/1.0/sections/{section_id}/addTask"),
                Some(json!({"data": {"task": task_id}})),
            )
            .await?;
            session.pop();
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Moved to Section", ""))
        }
        Action::AsanaOpenTagForm { task_id } => {
            let ws = current_workspace_id(session);
            let (_, _, tags) = fetch_workspace_meta(api, &ws).await?;
            session.push(Screen::Asana(AsanaScreen::AddTagForm { task_id, tags }));
            Ok(render(session))
        }
        Action::AsanaSubmitAddTag(task_id) => {
            let tag_id = text(values, "tag").trim();
            if !crate::id(tag_id) {
                return Err("Choose a tag.".into());
            }
            api.write(
                Method::POST,
                &format!("/api/1.0/tasks/{task_id}/addTag"),
                Some(json!({"data": {"tag": tag_id}})),
            )
            .await?;
            session.pop();
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Tag Added", ""))
        }
        Action::AsanaOpenSubtaskForm { parent_id } => {
            let ws_id = current_workspace_id(session);
            let workspaces = fetch_workspaces(api).await?;
            let ws = if crate::id(&ws_id) {
                ws_id
            } else {
                workspaces
                    .first()
                    .map(|w| w.gid.clone())
                    .unwrap_or_default()
            };
            let screen = build_create_task(
                api,
                workspaces,
                ws,
                Some((parent_id, "Subtask".into())),
            )
            .await?;
            session.push(Screen::Asana(screen));
            Ok(render(session))
        }
        _ => Err("Unsupported Asana action.".into()),
    }
}

fn task_row(view: &mut ui::View, task: &Task) -> Value {
    let mut subtitle_parts = Vec::new();
    for (_, pname, sname) in &task.projects {
        if let Some(sec) = sname {
            subtitle_parts.push(format!("{pname} / {sec}"));
        } else {
            subtitle_parts.push(pname.clone());
        }
    }
    if let Some(parent) = &task.parent_name {
        subtitle_parts.push(format!("Subtask of {parent}"));
    }
    let mut accessories = Vec::new();
    if task.completed {
        accessories.push(ui::accessory_tag("Done"));
    }
    if let Some(due) = &task.due_on {
        accessories.push(ui::accessory_text(&format!("Due {due}")));
    }
    if !task.tags.is_empty() {
        let tag_names: Vec<&str> = task.tags.iter().map(|(_, n)| n.as_str()).collect();
        accessories.push(ui::accessory_tag(&tag_names.join(", ")));
    }
    let mut actions = vec![
        (
            "View Details".to_owned(),
            Action::AsanaOpenTaskDetail(task.gid.clone()),
        ),
        (
            if task.completed {
                "Mark Incomplete"
            } else {
                "Mark Complete"
            }
            .to_owned(),
            Action::AsanaToggleComplete {
                task_id: task.gid.clone(),
                completed: task.completed,
            },
        ),
        (
            "Change Assignee".to_owned(),
            Action::AsanaOpenAssigneeForm {
                task_id: task.gid.clone(),
            },
        ),
        (
            "Change Due Date".to_owned(),
            Action::AsanaOpenDueDateForm {
                task_id: task.gid.clone(),
                current_due: task.due_on.clone().unwrap_or_default(),
            },
        ),
        (
            "Delete Task".to_owned(),
            Action::AsanaDeleteTask {
                task_id: task.gid.clone(),
                task_name: task.name.clone(),
            },
        ),
    ];
    actions.extend(open_copy_actions(
        Provider::Asana,
        &task.permalink_url,
        "Open in Asana",
        "Copy URL",
        "Task URL copied.",
    ));
    view.row_actions(&task.name, &subtitle_parts.join(" Р’В· "), accessories, actions)
}

pub(crate) fn render(session: &mut SessionState) -> Value {
    let screen = match &session.screen {
        Screen::Asana(s) => s.clone(),
        _ => return Value::Null,
    };
    let can_go_back = !session.history.is_empty();
    let mut view = ui::View::new(session, can_go_back);

    let (rendered, bindings) = match screen {
        AsanaScreen::MyTasks {
            workspaces,
            workspace_id,
            tasks,
            show_completed,
        } => {
            view.global("Create Task", Action::AsanaOpenCreateTask);
            view.global(
                if show_completed {
                    "Hide Completed Tasks"
                } else {
                    "Show Completed Tasks"
                },
                Action::AsanaToggleShowCompleted,
            );
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let accessory = if workspaces.len() > 1 {
                let opts: Vec<(String, String)> = workspaces
                    .iter()
                    .map(|w| (w.gid.clone(), w.name.clone()))
                    .collect();
                Some(view.search_dropdown(
                    "Change Workspace",
                    &workspace_id,
                    &opts,
                    Action::AsanaSelectWorkspace,
                ))
            } else {
                None
            };
            let mut grouped: BTreeMap<(String, String), Vec<&Task>> = BTreeMap::new();
            for task in &tasks {
                let project_names: Vec<&str> =
                    task.projects.iter().map(|(_, p, _)| p.as_str()).collect();
                let tag_names: Vec<&str> = task.tags.iter().map(|(_, t)| t.as_str()).collect();
                let mut fields = vec![task.name.as_str(), task.section_name.as_str()];
                fields.extend(project_names);
                fields.extend(tag_names);
                if filter_matches(&session.query, &fields) {
                    grouped
                        .entry((task.section_gid.clone(), task.section_name.clone()))
                        .or_default()
                        .push(task);
                }
            }
            let sections = grouped
                .into_iter()
                .map(|((_, sname), items)| {
                    let count = items.len();
                    let sub = if count == 1 {
                        "1 task".to_owned()
                    } else {
                        format!("{count} tasks")
                    };
                    let rows = items.into_iter().map(|t| task_row(&mut view, t)).collect();
                    ui::section(&sname, &sub, rows)
                })
                .collect();
            view.list_with_bindings(
                "My Tasks",
                sections,
                "Filter by task name, project, section, or tag",
                Some(&session.query),
                false,
                accessory,
                "No Tasks",
                "There are no matching Asana tasks assigned to you.",
            )
        }
        AsanaScreen::TaskDetail { task, subtasks, .. } => {
            view.global(
                if task.completed {
                    "Mark Incomplete"
                } else {
                    "Mark Complete"
                },
                Action::AsanaToggleComplete {
                    task_id: task.gid.clone(),
                    completed: task.completed,
                },
            );
            view.global(
                "Rename Task",
                Action::AsanaOpenRenameForm {
                    task_id: task.gid.clone(),
                    current_name: task.name.clone(),
                },
            );
            view.global(
                "Change Assignee",
                Action::AsanaOpenAssigneeForm {
                    task_id: task.gid.clone(),
                },
            );
            view.global(
                "Change Due Date",
                Action::AsanaOpenDueDateForm {
                    task_id: task.gid.clone(),
                    current_due: task.due_on.clone().unwrap_or_default(),
                },
            );
            view.global(
                "Add Project",
                Action::AsanaOpenProjectForm {
                    task_id: task.gid.clone(),
                },
            );
            if let Some((pid, _, _)) = task.projects.first() {
                view.global(
                    "Move to Section",
                    Action::AsanaOpenSectionForm {
                        task_id: task.gid.clone(),
                        project_id: pid.clone(),
                    },
                );
            }
            view.global(
                "Add Tag",
                Action::AsanaOpenTagForm {
                    task_id: task.gid.clone(),
                },
            );
            view.global(
                "Create Subtask",
                Action::AsanaOpenSubtaskForm {
                    parent_id: task.gid.clone(),
                },
            );
            view.global(
                "Delete Task",
                Action::AsanaDeleteTask {
                    task_id: task.gid.clone(),
                    task_name: task.name.clone(),
                },
            );
            for (label, act) in open_copy_actions(
                Provider::Asana,
                &task.permalink_url,
                "Open in Asana",
                "Copy URL",
                "Task URL copied.",
            ) {
                view.global(&label, act);
            }
            let mut md = format!("# {}\n", ui::markdown(&task.name));
            md.push_str(&format!(
                "\n**Status:** {}\n",
                if task.completed { "Completed" } else { "Open" }
            ));
            if !task.assignee_name.is_empty() {
                md.push_str(&format!(
                    "**Assignee:** {}\n",
                    ui::markdown(&task.assignee_name)
                ));
            }
            if let Some(due) = &task.due_on {
                md.push_str(&format!("**Due:** {}\n", ui::markdown(due)));
            }
            if let Some(start) = &task.start_on {
                md.push_str(&format!("**Start:** {}\n", ui::markdown(start)));
            }
            if !task.projects.is_empty() {
                let list: Vec<String> = task
                    .projects
                    .iter()
                    .map(|(_, p, s)| match s {
                        Some(sec) => format!("{p} ({sec})"),
                        None => p.clone(),
                    })
                    .collect();
                md.push_str(&format!(
                    "**Projects:** {}\n",
                    ui::markdown(&list.join(", "))
                ));
            }
            if !task.tags.is_empty() {
                let list: Vec<&str> = task.tags.iter().map(|(_, t)| t.as_str()).collect();
                md.push_str(&format!("**Tags:** {}\n", ui::markdown(&list.join(", "))));
            }
            if !task.notes.is_empty() {
                md.push_str(&format!("\n## Notes\n\n{}\n", ui::markdown(&task.notes)));
            }
            if !subtasks.is_empty() {
                md.push_str("\n## Subtasks\n\n");
                for st in &subtasks {
                    let mark = if st.completed { "[x]" } else { "[ ]" };
                    md.push_str(&format!("- {} {}\n", mark, ui::markdown(&st.name)));
                }
            }
            view.detail_markdown_bindings(&task.name, &md)
        }
        AsanaScreen::CreateTask {
            workspaces,
            workspace_id,
            projects,
            project_id,
            sections,
            users,
            tags,
            parent_task,
        } => {
            view.global("Disconnect Account", Action::Disconnect);
            let show_start = session.preferences["showStartDate"].as_bool().unwrap_or(true);
            let ws_cb = view.callback(Action::AsanaSelectWorkspace);
            let proj_cb = view.callback(Action::AsanaSelectProject);
            let ws_opts: Vec<(String, String)> = workspaces
                .iter()
                .map(|w| (w.gid.clone(), w.name.clone()))
                .collect();
            let mut proj_opts = vec![("".to_owned(), "No Project".to_owned())];
            proj_opts.extend(projects.iter().map(|p| (p.gid.clone(), p.name.clone())));
            let mut user_opts = vec![("".to_owned(), "Unassigned".to_owned())];
            user_opts.extend(users.iter().map(|u| (u.gid.clone(), u.name.clone())));
            let mut tag_opts = vec![("".to_owned(), "No Tag".to_owned())];
            tag_opts.extend(tags.iter().map(|t| (t.gid.clone(), t.name.clone())));

            let mut fields = Vec::new();
            if parent_task.is_none() {
                fields.push(ui::dropdown_with(
                    "workspace",
                    "Workspace",
                    &workspace_id,
                    &ws_opts,
                    Some(ws_cb),
                ));
            }
            fields.push(ui::field_with(
                "name",
                "Task Name",
                "Form.TextField",
                "Enter task name",
                true,
                None,
            ));
            fields.push(ui::field_with(
                "notes",
                "Description",
                "Form.TextArea",
                "Optional description",
                false,
                None,
            ));
            fields.push(ui::dropdown_with(
                "assignee",
                "Assignee",
                "",
                &user_opts,
                None,
            ));
            fields.push(ui::dropdown_with(
                "project",
                "Project",
                &project_id,
                &proj_opts,
                Some(proj_cb),
            ));
            if !project_id.is_empty() && !sections.is_empty() {
                let sec_opts: Vec<(String, String)> = sections
                    .iter()
                    .map(|s| (s.gid.clone(), s.name.clone()))
                    .collect();
                let first_sec = sec_opts.first().map(|(g, _)| g.as_str()).unwrap_or("");
                fields.push(ui::dropdown_with(
                    "section",
                    "Section",
                    first_sec,
                    &sec_opts,
                    None,
                ));
            }
            if show_start && parent_task.is_none() {
                fields.push(ui::field_with(
                    "start_on",
                    "Start Date",
                    "Form.DatePicker",
                    "YYYY-MM-DD",
                    false,
                    None,
                ));
            }
            fields.push(ui::field_with(
                "due_on",
                "Due Date",
                "Form.DatePicker",
                "YYYY-MM-DD",
                false,
                None,
            ));
            if parent_task.is_none() {
                fields.push(ui::dropdown_with("tag", "Tag", "", &tag_opts, None));
            }
            let title = if parent_task.is_some() {
                "Create Subtask"
            } else {
                "Create Task"
            };
            view.form_with_bindings(title, fields, title, Action::AsanaSubmitCreateTask)
        }
        AsanaScreen::RenameForm {
            task_id,
            current_name,
        } => {
            let fields = vec![ui::field_with(
                "name",
                "Task Name",
                "Form.TextField",
                "Enter new task name",
                true,
                Some(&current_name),
            )];
            view.form_with_bindings(
                "Rename Task",
                fields,
                "Save Name",
                Action::AsanaSubmitRename(task_id),
            )
        }
        AsanaScreen::AssigneeForm { task_id, users } => {
            let mut opts = vec![("".to_owned(), "Unassigned".to_owned())];
            opts.extend(users.iter().map(|u| (u.gid.clone(), u.name.clone())));
            let fields = vec![ui::dropdown_with("assignee", "Assignee", "", &opts, None)];
            view.form_with_bindings(
                "Change Assignee",
                fields,
                "Save Assignee",
                Action::AsanaSubmitAssignee(task_id),
            )
        }
        AsanaScreen::DueDateForm {
            task_id,
            current_due,
        } => {
            let fields = vec![ui::field_with(
                "due_on",
                "Due Date",
                "Form.DatePicker",
                "YYYY-MM-DD (leave blank to clear)",
                false,
                Some(&current_due),
            )];
            view.form_with_bindings(
                "Change Due Date",
                fields,
                "Save Due Date",
                Action::AsanaSubmitDueDate(task_id),
            )
        }
        AsanaScreen::AddProjectForm { task_id, projects } => {
            let opts: Vec<(String, String)> = projects
                .iter()
                .map(|p| (p.gid.clone(), p.name.clone()))
                .collect();
            let first = opts.first().map(|(g, _)| g.as_str()).unwrap_or("");
            let fields = vec![ui::dropdown_with("project", "Project", first, &opts, None)];
            view.form_with_bindings(
                "Add Project",
                fields,
                "Add Project",
                Action::AsanaSubmitAddProject(task_id),
            )
        }
        AsanaScreen::SectionForm { task_id, sections } => {
            let opts: Vec<(String, String)> = sections
                .iter()
                .map(|s| (s.gid.clone(), s.name.clone()))
                .collect();
            let first = opts.first().map(|(g, _)| g.as_str()).unwrap_or("");
            let fields = vec![ui::dropdown_with("section", "Section", first, &opts, None)];
            view.form_with_bindings(
                "Move to Section",
                fields,
                "Move Task",
                Action::AsanaSubmitSection(task_id),
            )
        }
        AsanaScreen::AddTagForm { task_id, tags } => {
            let opts: Vec<(String, String)> = tags
                .iter()
                .map(|t| (t.gid.clone(), t.name.clone()))
                .collect();
            let first = opts.first().map(|(g, _)| g.as_str()).unwrap_or("");
            let fields = vec![ui::dropdown_with("tag", "Tag", first, &opts, None)];
            view.form_with_bindings(
                "Add Tag",
                fields,
                "Add Tag",
                Action::AsanaSubmitAddTag(task_id),
            )
        }
    };
    session.bindings = bindings;
    rendered
}
