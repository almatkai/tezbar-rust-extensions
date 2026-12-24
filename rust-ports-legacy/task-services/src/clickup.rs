use crate::{acknowledge, Recovery, 
    api::{web_url, Account, Api, Destination},
    date_to_unix_ms, filter_matches, item_id, open_copy_actions, save_account, text, ui, Action,
    Provider, Screen, SessionState,
};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Team {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Space {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub task_count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClickUpList {
    pub id: String,
    pub name: String,
    pub space_name: String,
    pub folder_name: String,
    pub task_count: u64,
    pub url: String,
    pub statuses: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClickUpTask {
    pub id: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub priority: String,
    pub due_date: Option<String>,
    pub url: String,
    pub list_id: String,
    pub assignees: Vec<String>,
    pub subtasks: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClickUpDoc {
    pub id: String,
    pub name: String,
    pub public: bool,
    pub workspace_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClickUpDocPage {
    pub id: String,
    pub name: String,
    pub content: String,
    pub workspace_id: String,
    pub doc_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ClickUpScreen {
    Teams {
        teams: Vec<Team>,
        for_docs: bool,
    },
    Spaces {
        team_name: String,
        spaces: Vec<Space>,
    },
    SpaceContents {
        space_name: String,
        folders: Vec<Folder>,
        lists: Vec<ClickUpList>,
    },
    FolderLists {
        folder_name: String,
        lists: Vec<ClickUpList>,
    },
    AllLists {
        lists: Vec<ClickUpList>,
        picking_default: bool,
    },
    ListTasks {
        list_id: String,
        list_name: String,
        statuses: Vec<String>,
        tasks: Vec<ClickUpTask>,
        is_default: bool,
    },
    MyTasks {
        user_id: String,
        teams: Vec<Team>,
        scope: String,
        due_only: bool,
        has_default_list: bool,
        default_list_id: Option<String>,
        tasks: Vec<ClickUpTask>,
    },
    TaskDetail {
        task: ClickUpTask,
        statuses: Vec<String>,
    },
    CreateTaskForm {
        list_id: String,
        list_name: String,
        statuses: Vec<String>,
        can_change_default: bool,
    },
    EditTaskForm {
        task: ClickUpTask,
    },
    StatusForm {
        task_id: String,
        list_id: String,
        current_status: String,
        statuses: Vec<String>,
    },
    Docs {
        team_id: String,
        team_name: String,
        docs: Vec<ClickUpDoc>,
    },
    DocPages {
        doc_name: String,
        pages: Vec<ClickUpDocPage>,
    },
    DocPageDetail {
        title: String,
        content: String,
        url: Option<String>,
        page_id: String,
    },
}

fn parse_count(val: &Value) -> u64 {
    val.as_u64()
        .or_else(|| val.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0)
}

fn parse_teams(val: &Value) -> Vec<Team> {
    val["teams"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    Some(Team {
                        id: item_id(t, "id")?,
                        name: text(t, "name").to_owned(),
                    })
                })
                .take(ui::ROWS)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_spaces(val: &Value) -> Vec<Space> {
    val["spaces"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    Some(Space {
                        id: item_id(s, "id")?,
                        name: text(s, "name").to_owned(),
                    })
                })
                .take(ui::ROWS)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_statuses(val: &Value) -> Vec<String> {
    val["statuses"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let name = text(s, "status");
                    (!name.is_empty()).then(|| name.to_owned())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_list(item: &Value, space_name: &str, folder_name: &str) -> Option<ClickUpList> {
    let id = item_id(item, "id")?;
    let url = web_url(Provider::ClickUp, text(item, "url")).unwrap_or_default();
    let folder = if !folder_name.is_empty() {
        folder_name.to_owned()
    } else {
        text(&item["folder"], "name").to_owned()
    };
    Some(ClickUpList {
        id,
        name: text(item, "name").to_owned(),
        space_name: space_name.to_owned(),
        folder_name: folder,
        task_count: parse_count(&item["task_count"]),
        url,
        statuses: parse_statuses(item),
    })
}

fn parse_lists(val: &Value, space_name: &str, folder_name: &str) -> Vec<ClickUpList> {
    val["lists"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|item| parse_list(item, space_name, folder_name))
                .take(ui::ROWS)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_task(item: &Value, fallback_list_id: &str) -> Option<ClickUpTask> {
    let id = item_id(item, "id")?;
    let url = web_url(Provider::ClickUp, text(item, "url")).unwrap_or_default();
    let status = text(&item["status"], "status").to_owned();
    let priority = text(&item["priority"], "priority").to_owned();
    let due_date = item["due_date"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| item["due_date"].as_i64().map(|n| n.to_string()));
    let list_id = item_id(&item["list"], "id").unwrap_or_else(|| fallback_list_id.to_owned());
    let assignees = item["assignees"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    let u = text(a, "username");
                    (!u.is_empty()).then(|| u.to_owned())
                })
                .collect()
        })
        .unwrap_or_default();
    let subtasks = item["subtasks"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|st| {
                    let name = text(st, "name");
                    (!name.is_empty()).then(|| name.to_owned())
                })
                .collect()
        })
        .unwrap_or_default();
    let desc = match text(item, "markdown_description") {
        "" => text(item, "description").to_owned(),
        md => md.to_owned(),
    };
    Some(ClickUpTask {
        id,
        name: text(item, "name").to_owned(),
        description: desc,
        status,
        priority,
        due_date,
        url,
        list_id,
        assignees,
        subtasks,
    })
}

fn parse_tasks(val: &Value, fallback_list_id: &str) -> Vec<ClickUpTask> {
    val["tasks"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|item| parse_task(item, fallback_list_id))
                .take(ui::ROWS)
                .collect()
        })
        .unwrap_or_default()
}

fn collect_doc_pages(
    items: &[Value],
    workspace_id: &str,
    doc_id: &str,
    out: &mut Vec<ClickUpDocPage>,
) {
    for item in items {
        if out.len() >= ui::ROWS {
            break;
        }
        if let Some(id) = item_id(item, "id") {
            out.push(ClickUpDocPage {
                id,
                name: text(item, "name").to_owned(),
                content: text(item, "content").to_owned(),
                workspace_id: workspace_id.to_owned(),
                doc_id: doc_id.to_owned(),
            });
        }
        if let Some(nested) = item["pages"].as_array() {
            collect_doc_pages(nested, workspace_id, doc_id, out);
        }
    }
}

async fn fetch_teams(api: &Api<'_>) -> Result<Vec<Team>, String> {
    Ok(parse_teams(&api.get("/api/v2/team", &[]).await?))
}

async fn fetch_spaces(api: &Api<'_>, team_id: &str) -> Result<Vec<Space>, String> {
    let val = api
        .get(
            &format!("/api/v2/team/{team_id}/space"),
            &[("archived", "false")],
        )
        .await?;
    Ok(parse_spaces(&val))
}

async fn fetch_list_meta(api: &Api<'_>, list_id: &str) -> Result<ClickUpList, String> {
    let val = api.get(&format!("/api/v2/list/{list_id}"), &[]).await?;
    parse_list(&val, "", "").ok_or_else(|| "ClickUp returned an invalid list.".into())
}

async fn fetch_list_tasks(api: &Api<'_>, list_id: &str) -> Result<Vec<ClickUpTask>, String> {
    let val = api
        .get(
            &format!("/api/v2/list/{list_id}/task"),
            &[("archived", "false")],
        )
        .await?;
    Ok(parse_tasks(&val, list_id))
}

async fn fetch_all_lists(api: &Api<'_>) -> Result<Vec<ClickUpList>, String> {
    let teams = fetch_teams(api).await?;
    let mut all = Vec::new();
    for team in teams.into_iter().take(4) {
        let spaces = fetch_spaces(api, &team.id).await?;
        for space in spaces.into_iter().take(8) {
            let folderless = api
                .get(
                    &format!("/api/v2/space/{}/list", space.id),
                    &[("archived", "false")],
                )
                .await?;
            all.extend(parse_lists(&folderless, &space.name, ""));
            let folders_val = api
                .get(
                    &format!("/api/v2/space/{}/folder", space.id),
                    &[("archived", "false")],
                )
                .await?;
            if let Some(folders) = folders_val["folders"].as_array() {
                for folder in folders.iter().take(12) {
                    if let Some(fid) = item_id(folder, "id") {
                        let fname = text(folder, "name");
                        if folder["lists"].is_array() {
                            all.extend(parse_lists(folder, &space.name, fname));
                        } else {
                            let flists = api
                                .get(
                                    &format!("/api/v2/folder/{fid}/list"),
                                    &[("archived", "false")],
                                )
                                .await?;
                            all.extend(parse_lists(&flists, &space.name, fname));
                        }
                    }
                    if all.len() >= 100 {
                        all.truncate(100);
                        return Ok(all);
                    }
                }
            }
        }
    }
    Ok(all)
}

async fn fetch_my_tasks(
    api: &Api<'_>,
    user_id: &str,
    teams: &[Team],
    scope: &str,
    default_list_id: Option<&str>,
    due_only: bool,
) -> Result<Vec<ClickUpTask>, String> {
    let mut tasks = if scope == "list" {
        if let Some(list_id) = default_list_id.filter(|s| crate::id(s)) {
            let val = api
                .get(
                    &format!("/api/v2/list/{list_id}/task"),
                    &[("archived", "false"), ("assignees[]", user_id)],
                )
                .await?;
            parse_tasks(&val, list_id)
        } else {
            Vec::new()
        }
    } else if let Some(team) = teams.first() {
        let val = api
            .get(
                &format!("/api/v2/team/{}/task", team.id),
                &[("archived", "false"), ("assignees[]", user_id)],
            )
            .await?;
        parse_tasks(&val, "")
    } else {
        Vec::new()
    };
    if due_only {
        tasks.retain(|t| t.due_date.is_some());
    }
    Ok(tasks)
}

pub(crate) async fn open(api: &Api<'_>, session: &mut SessionState) -> CoreResult {
    session.history.clear();
    session.query.clear();
    let default_list = api.account.default_list.clone();
    let screen = match session.command.as_str() {
        "explore" => ClickUpScreen::Teams {
            teams: fetch_teams(api).await?,
            for_docs: false,
        },
        "explore-docs" => ClickUpScreen::Teams {
            teams: fetch_teams(api).await?,
            for_docs: true,
        },
        "capture" => {
            if let Some(dest) = default_list {
                let meta = fetch_list_meta(api, &dest.id).await?;
                ClickUpScreen::CreateTaskForm {
                    list_id: dest.id,
                    list_name: meta.name,
                    statuses: meta.statuses,
                    can_change_default: true,
                }
            } else {
                ClickUpScreen::AllLists {
                    lists: fetch_all_lists(api).await?,
                    picking_default: true,
                }
            }
        }
        "view-default-list" => {
            if let Some(dest) = default_list {
                let meta = fetch_list_meta(api, &dest.id).await?;
                let tasks = fetch_list_tasks(api, &dest.id).await?;
                ClickUpScreen::ListTasks {
                    list_id: dest.id,
                    list_name: meta.name,
                    statuses: meta.statuses,
                    tasks,
                    is_default: true,
                }
            } else {
                ClickUpScreen::AllLists {
                    lists: fetch_all_lists(api).await?,
                    picking_default: true,
                }
            }
        }
        "my-tasks" => {
            let user_id = api.user().await?;
            let teams = fetch_teams(api).await?;
            let has_default_list = default_list.is_some();
            let default_list_id = default_list.map(|d| d.id);
            let scope = if has_default_list {
                "list".to_owned()
            } else {
                "workspace".to_owned()
            };
            let tasks = fetch_my_tasks(
                api,
                &user_id,
                &teams,
                &scope,
                default_list_id.as_deref(),
                false,
            )
            .await?;
            ClickUpScreen::MyTasks {
                user_id,
                teams,
                scope,
                due_only: false,
                has_default_list,
                default_list_id,
                tasks,
            }
        }
        "lists" => ClickUpScreen::AllLists {
            lists: fetch_all_lists(api).await?,
            picking_default: false,
        },
        _ => return Err("Unknown ClickUp command.".into()),
    };
    session.screen = Screen::ClickUp(screen);
    Ok(render(session))
}

pub(crate) async fn refresh(api: &Api<'_>, session: &mut SessionState) -> CoreResult {
    let current = match &session.screen {
        Screen::ClickUp(s) => s.clone(),
        _ => return Ok(render(session)),
    };
    let updated = match current {
        ClickUpScreen::Teams { for_docs, .. } => ClickUpScreen::Teams {
            teams: fetch_teams(api).await?,
            for_docs,
        },
        ClickUpScreen::AllLists { picking_default, .. } => ClickUpScreen::AllLists {
            lists: fetch_all_lists(api).await?,
            picking_default,
        },
        ClickUpScreen::ListTasks {
            list_id,
            list_name,
            statuses,
            is_default,
            ..
        } => ClickUpScreen::ListTasks {
            tasks: fetch_list_tasks(api, &list_id).await?,
            list_id,
            list_name,
            statuses,
            is_default,
        },
        ClickUpScreen::MyTasks {
            user_id,
            teams,
            scope,
            due_only,
            has_default_list,
            default_list_id,
            ..
        } => ClickUpScreen::MyTasks {
            tasks: fetch_my_tasks(
                api,
                &user_id,
                &teams,
                &scope,
                default_list_id.as_deref(),
                due_only,
            )
            .await?,
            user_id,
            teams,
            scope,
            due_only,
            has_default_list,
            default_list_id,
        },
        ClickUpScreen::TaskDetail { task, statuses } => {
            let val = api
                .get(
                    &format!("/api/v2/task/{}", task.id),
                    &[("include_subtasks", "true")],
                )
                .await?;
            let refreshed = parse_task(&val, &task.list_id)
                .ok_or_else(|| "ClickUp returned an invalid task.".to_string())?;
            ClickUpScreen::TaskDetail {
                task: refreshed,
                statuses,
            }
        }
        other => other,
    };
    session.screen = Screen::ClickUp(updated);
    Ok(render(session))
}

pub(crate) async fn handle_action(
    ctx: &ExtensionContext,
    client: &Client,
    account: &mut Account,
    session: &mut SessionState,
    action: Action,
    values: &Value,
) -> CoreResult {
    let api = Api { client, account };
    match action {
        Action::ClickUpOpenSpaces { team_id, team_name } => {
            let spaces = fetch_spaces(&api, &team_id).await?;
            session.push(Screen::ClickUp(ClickUpScreen::Spaces { team_name, spaces }));
            Ok(render(session))
        }
        Action::ClickUpOpenFoldersAndLists {
            space_id,
            space_name,
        } => {
            let folders_val = api
                .get(
                    &format!("/api/v2/space/{space_id}/folder"),
                    &[("archived", "false")],
                )
                .await?;
            let folders = folders_val["folders"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|f| {
                            Some(Folder {
                                id: item_id(f, "id")?,
                                name: text(f, "name").to_owned(),
                                task_count: parse_count(&f["task_count"]),
                            })
                        })
                        .take(ui::ROWS)
                        .collect()
                })
                .unwrap_or_default();
            let lists_val = api
                .get(
                    &format!("/api/v2/space/{space_id}/list"),
                    &[("archived", "false")],
                )
                .await?;
            let lists = parse_lists(&lists_val, &space_name, "");
            session.push(Screen::ClickUp(ClickUpScreen::SpaceContents {
                space_name,
                folders,
                lists,
            }));
            Ok(render(session))
        }
        Action::ClickUpOpenFolderLists {
            folder_id,
            folder_name,
        } => {
            let val = api
                .get(
                    &format!("/api/v2/folder/{folder_id}/list"),
                    &[("archived", "false")],
                )
                .await?;
            let lists = parse_lists(&val, "", &folder_name);
            session.push(Screen::ClickUp(ClickUpScreen::FolderLists {
                folder_name,
                lists,
            }));
            Ok(render(session))
        }
        Action::ClickUpOpenListTasks { list_id, list_name } => {
            let meta = fetch_list_meta(&api, &list_id).await?;
            let tasks = fetch_list_tasks(&api, &list_id).await?;
            session.push(Screen::ClickUp(ClickUpScreen::ListTasks {
                list_id,
                list_name,
                statuses: meta.statuses,
                tasks,
                is_default: false,
            }));
            Ok(render(session))
        }
        Action::ClickUpOpenTaskDetail { task_id, list_id } => {
            let val = api
                .get(
                    &format!("/api/v2/task/{task_id}"),
                    &[("include_subtasks", "true")],
                )
                .await?;
            let task = parse_task(&val, &list_id)
                .ok_or_else(|| "ClickUp returned an invalid task.".to_string())?;
            let statuses = if crate::id(&task.list_id) {
                fetch_list_meta(&api, &task.list_id)
                    .await
                    .map(|l| l.statuses)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            session.push(Screen::ClickUp(ClickUpScreen::TaskDetail { task, statuses }));
            Ok(render(session))
        }
        Action::ClickUpOpenCreateTaskForm { list_id, list_name } => {
            let meta = fetch_list_meta(&api, &list_id).await?;
            session.push(Screen::ClickUp(ClickUpScreen::CreateTaskForm {
                list_id,
                list_name,
                statuses: meta.statuses,
                can_change_default: false,
            }));
            Ok(render(session))
        }
        Action::ClickUpSubmitCreateTask { list_id } => {
            let name = text(values, "name").trim();
            if name.is_empty() {
                return Err("Task name is required.".into());
            }
            if !crate::id(&list_id) {
                return Err("Invalid ClickUp list ID.".into());
            }
            let mut body = Map::new();
            body.insert("name".into(), json!(name));
            let desc = text(values, "description").trim();
            if !desc.is_empty() {
                body.insert("description".into(), json!(desc));
            }
            if let Some(due_ms) = date_to_unix_ms(text(values, "dueDate"))? {
                body.insert("due_date".into(), json!(due_ms));
            }
            let prio = text(values, "priority").trim();
            if !prio.is_empty() {
                let p: u64 = prio
                    .parse()
                    .ok()
                    .filter(|n| (1..=4).contains(n))
                    .ok_or_else(|| "Invalid priority value.".to_string())?;
                body.insert("priority".into(), json!(p));
            }
            let status = text(values, "status").trim();
            if !status.is_empty() {
                body.insert("status".into(), json!(status));
            }
            api.write(
                Method::POST,
                &format!("/api/v2/list/{list_id}/task"),
                Some(Value::Object(body)),
            )
            .await?;
            if session.pop() {
                let view = refresh(&api, session).await;
                Ok(acknowledge(session, view, Recovery::Current, "Task Created", name))
            } else {
                Ok(ui::with_toast(render(session), "Task Created", name, true))
            }
        }
        Action::ClickUpOpenEditTaskForm { task_id, list_id } => {
            let val = api
                .get(
                    &format!("/api/v2/task/{task_id}"),
                    &[("include_subtasks", "false")],
                )
                .await?;
            let task = parse_task(&val, &list_id)
                .ok_or_else(|| "ClickUp returned an invalid task.".to_string())?;
            session.push(Screen::ClickUp(ClickUpScreen::EditTaskForm { task }));
            Ok(render(session))
        }
        Action::ClickUpSubmitEditTask { task_id, .. } => {
            let name = text(values, "name").trim();
            if name.is_empty() {
                return Err("Task name is required.".into());
            }
            let mut body = Map::new();
            body.insert("name".into(), json!(name));
            let desc = text(values, "description").trim();
            body.insert("description".into(), json!(desc));
            let prio = text(values, "priority").trim();
            if !prio.is_empty() {
                let p: u64 = prio
                    .parse()
                    .ok()
                    .filter(|n| (1..=4).contains(n))
                    .ok_or_else(|| "Invalid priority value.".to_string())?;
                body.insert("priority".into(), json!(p));
            }
            api.write(
                Method::PUT,
                &format!("/api/v2/task/{task_id}"),
                Some(Value::Object(body)),
            )
            .await?;
            session.pop();
            let view = refresh(&api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Task Updated", name))
        }
        Action::ClickUpOpenStatusForm {
            task_id,
            list_id,
            current_status,
        } => {
            let meta = fetch_list_meta(&api, &list_id).await?;
            session.push(Screen::ClickUp(ClickUpScreen::StatusForm {
                task_id,
                list_id,
                current_status,
                statuses: meta.statuses,
            }));
            Ok(render(session))
        }
        Action::ClickUpSubmitStatus { task_id, .. } => {
            let status = text(values, "status").trim();
            if status.is_empty() {
                return Err("Choose a status.".into());
            }
            api.write(
                Method::PUT,
                &format!("/api/v2/task/{task_id}"),
                Some(json!({"status": status})),
            )
            .await?;
            session.pop();
            let view = refresh(&api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Status Updated", status))
        }
        Action::ClickUpOpenChooseDefaultList => {
            let lists = fetch_all_lists(&api).await?;
            session.push(Screen::ClickUp(ClickUpScreen::AllLists {
                lists,
                picking_default: true,
            }));
            Ok(render(session))
        }
        Action::ClickUpSetDefaultList { list_id, list_name } => {
            if !crate::id(&list_id) {
                return Err("Invalid ClickUp list ID.".into());
            }
            let was_picking = matches!(
                &session.screen,
                Screen::ClickUp(ClickUpScreen::AllLists {
                    picking_default: true,
                    ..
                })
            );
            account.default_list = Some(Destination {
                id: list_id.clone(),
                name: list_name.clone(),
            });
            save_account(ctx, account)?;
            let view = if was_picking {
                open(&Api { client, account }, session).await
            } else {
                Ok(render(session))
            };
            Ok(acknowledge(session, view, Recovery::Reopen, "Default List Saved", &list_name))
        }
        Action::ClickUpOpenDocs { team_id, team_name } => {
            let val = api
                .get(&format!("/api/v3/workspaces/{team_id}/docs"), &[])
                .await?;
            let docs = val["docs"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|d| {
                            Some(ClickUpDoc {
                                id: item_id(d, "id")?,
                                name: text(d, "name").to_owned(),
                                public: d["public"].as_bool().unwrap_or(false),
                                workspace_id: team_id.clone(),
                            })
                        })
                        .take(ui::ROWS)
                        .collect()
                })
                .unwrap_or_default();
            session.push(Screen::ClickUp(ClickUpScreen::Docs {
                team_id,
                team_name,
                docs,
            }));
            Ok(render(session))
        }
        Action::ClickUpOpenDocPages {
            team_id,
            doc_id,
            doc_name,
        } => {
            let val = api
                .get(
                    &format!("/api/v3/workspaces/{team_id}/docs/{doc_id}/pages"),
                    &[],
                )
                .await?;
            let mut pages = Vec::new();
            let items = val.as_array().ok_or("ClickUp returned an invalid page list.")?;
            collect_doc_pages(items, &team_id, &doc_id, &mut pages);
            session.push(Screen::ClickUp(ClickUpScreen::DocPages { doc_name, pages }));
            Ok(render(session))
        }
        Action::ClickUpOpenPageDetail {
            title,
            content,
            url,
            page_id,
        } => {
            session.push(Screen::ClickUp(ClickUpScreen::DocPageDetail {
                title,
                content,
                url,
                page_id,
            }));
            Ok(render(session))
        }
        Action::ClickUpMyTasksSelectScope => {
            let next_scope = text(values, "value").to_owned();
            if !matches!(next_scope.as_str(), "list" | "workspace") {
                return Err("Invalid scope selection.".into());
            }
            if let Screen::ClickUp(ClickUpScreen::MyTasks {
                user_id,
                teams,
                scope,
                due_only,
                default_list_id,
                tasks,
                ..
            }) = &mut session.screen
            {
                *scope = next_scope;
                *tasks = fetch_my_tasks(
                    &api,
                    user_id,
                    teams,
                    scope,
                    default_list_id.as_deref(),
                    *due_only,
                )
                .await?;
            }
            Ok(render(session))
        }
        Action::ClickUpMyTasksToggleDueOnly => {
            if let Screen::ClickUp(ClickUpScreen::MyTasks {
                user_id,
                teams,
                scope,
                due_only,
                default_list_id,
                tasks,
                ..
            }) = &mut session.screen
            {
                *due_only = !*due_only;
                *tasks = fetch_my_tasks(
                    &api,
                    user_id,
                    teams,
                    scope,
                    default_list_id.as_deref(),
                    *due_only,
                )
                .await?;
            }
            Ok(render(session))
        }
        _ => Err("Unsupported ClickUp action.".into()),
    }
}

fn task_row(view: &mut ui::View, task: &ClickUpTask) -> Value {
    let mut accessories = Vec::new();
    if !task.priority.is_empty() {
        accessories.push(ui::accessory_tag(&task.priority));
    }
    if !task.status.is_empty() {
        accessories.push(ui::accessory_text(&task.status));
    }
    let mut actions = vec![(
        "View Details".to_owned(),
        Action::ClickUpOpenTaskDetail {
            task_id: task.id.clone(),
            list_id: task.list_id.clone(),
        },
    )];
    if crate::id(&task.list_id) {
        actions.push((
            "Change Status".to_owned(),
            Action::ClickUpOpenStatusForm {
                task_id: task.id.clone(),
                list_id: task.list_id.clone(),
                current_status: task.status.clone(),
            },
        ));
    }
    actions.push((
        "Edit Task".to_owned(),
        Action::ClickUpOpenEditTaskForm {
            task_id: task.id.clone(),
            list_id: task.list_id.clone(),
        },
    ));
    actions.extend(open_copy_actions(
        Provider::ClickUp,
        &task.url,
        "Open in ClickUp",
        "Copy URL",
        "Task URL copied.",
    ));
    actions.push((
        "Copy Task ID".to_owned(),
        Action::CopyText {
            label: "Task ID copied.".into(),
            content: task.id.clone(),
        },
    ));
    view.row_actions(&task.name, &task.assignees.join(", "), accessories, actions)
}

fn list_row(view: &mut ui::View, list: &ClickUpList, picking_default: bool) -> Value {
    let acc = vec![ui::accessory_text(&format!("{} tasks", list.task_count))];
    let mut actions = if picking_default {
        vec![(
            "Set as Default List".to_owned(),
            Action::ClickUpSetDefaultList {
                list_id: list.id.clone(),
                list_name: list.name.clone(),
            },
        )]
    } else {
        vec![
            (
                "View Tasks".to_owned(),
                Action::ClickUpOpenListTasks {
                    list_id: list.id.clone(),
                    list_name: list.name.clone(),
                },
            ),
            (
                "Set as Default List".to_owned(),
                Action::ClickUpSetDefaultList {
                    list_id: list.id.clone(),
                    list_name: list.name.clone(),
                },
            ),
            (
                "Create Task".to_owned(),
                Action::ClickUpOpenCreateTaskForm {
                    list_id: list.id.clone(),
                    list_name: list.name.clone(),
                },
            ),
        ]
    };
    actions.extend(open_copy_actions(
        Provider::ClickUp,
        &list.url,
        "Open in ClickUp",
        "Copy URL",
        "List URL copied.",
    ));
    actions.push((
        "Copy List ID".to_owned(),
        Action::CopyText {
            label: "List ID copied.".into(),
            content: list.id.clone(),
        },
    ));
    view.row_actions(&list.name, &list.folder_name, acc, actions)
}

pub(crate) fn render(session: &mut SessionState) -> Value {
    let screen = match &session.screen {
        Screen::ClickUp(s) => s.clone(),
        _ => return Value::Null,
    };
    let can_go_back = !session.history.is_empty();
    let mut view = ui::View::new(session, can_go_back);

    let (rendered, bindings) = match screen {
        ClickUpScreen::Teams { teams, for_docs } => {
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let rows = teams
                .iter()
                .filter(|t| filter_matches(&session.query, &[&t.name]))
                .map(|t| {
                    let act = if for_docs {
                        Action::ClickUpOpenDocs {
                            team_id: t.id.clone(),
                            team_name: t.name.clone(),
                        }
                    } else {
                        Action::ClickUpOpenSpaces {
                            team_id: t.id.clone(),
                            team_name: t.name.clone(),
                        }
                    };
                    let label = if for_docs { "View Docs" } else { "View Spaces" };
                    let mut actions = vec![(label.to_owned(), act)];
                    actions.extend(open_copy_actions(
                        Provider::ClickUp,
                        &format!("https://app.clickup.com/{}", t.id),
                        "Open in ClickUp",
                        "Copy URL",
                        "Workspace URL copied.",
                    ));
                    view.row_actions(&t.name, "", vec![], actions)
                })
                .collect();
            let title = if for_docs {
                "Docs Explorer"
            } else {
                "Tasks Explorer"
            };
            view.list_with_bindings(
                title,
                rows,
                "Search workspaces",
                Some(&session.query),
                false,
                None,
                "No Workspaces Found",
                "No ClickUp workspaces available for this token.",
            )
        }
        ClickUpScreen::Spaces { team_name, spaces } => {
            let rows = spaces
                .iter()
                .filter(|s| filter_matches(&session.query, &[&s.name]))
                .map(|s| {
                    view.row(
                        &s.name,
                        &team_name,
                        "View Space",
                        Action::ClickUpOpenFoldersAndLists {
                            space_id: s.id.clone(),
                            space_name: s.name.clone(),
                        },
                    )
                })
                .collect();
            view.list_with_bindings(
                &team_name,
                rows,
                "Filter spaces",
                Some(&session.query),
                false,
                None,
                "No Spaces Found",
                "This workspace has no active spaces.",
            )
        }
        ClickUpScreen::SpaceContents {
            space_name,
            folders,
            lists,
        } => {
            let mut sections = Vec::new();
            let folder_rows: Vec<Value> = folders
                .iter()
                .filter(|f| filter_matches(&session.query, &[&f.name]))
                .map(|f| {
                    view.row_actions(
                        &f.name,
                        "Folder",
                        vec![ui::accessory_text(&format!("{} tasks", f.task_count))],
                        vec![(
                            "View Lists".to_owned(),
                            Action::ClickUpOpenFolderLists {
                                folder_id: f.id.clone(),
                                folder_name: f.name.clone(),
                            },
                        )],
                    )
                })
                .collect();
            if !folder_rows.is_empty() {
                sections.push(ui::section("Folders", "", folder_rows));
            }
            let list_rows: Vec<Value> = lists
                .iter()
                .filter(|l| filter_matches(&session.query, &[&l.name]))
                .map(|l| list_row(&mut view, l, false))
                .collect();
            if !list_rows.is_empty() {
                sections.push(ui::section("Lists", "", list_rows));
            }
            view.list_with_bindings(
                &space_name,
                sections,
                "Filter folders and lists",
                Some(&session.query),
                false,
                None,
                "Empty Space",
                "No folders or lists found in this space.",
            )
        }
        ClickUpScreen::FolderLists { folder_name, lists } => {
            let rows = lists
                .iter()
                .filter(|l| filter_matches(&session.query, &[&l.name]))
                .map(|l| list_row(&mut view, l, false))
                .collect();
            view.list_with_bindings(
                &folder_name,
                rows,
                "Filter lists",
                Some(&session.query),
                false,
                None,
                "No Lists",
                "This folder has no lists.",
            )
        }
        ClickUpScreen::AllLists {
            lists,
            picking_default,
            ..
        } => {
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let mut grouped: BTreeMap<String, Vec<&ClickUpList>> = BTreeMap::new();
            for l in &lists {
                if filter_matches(&session.query, &[&l.name, &l.space_name, &l.folder_name]) {
                    let key = if l.space_name.is_empty() {
                        "Lists".to_owned()
                    } else {
                        l.space_name.clone()
                    };
                    grouped.entry(key).or_default().push(l);
                }
            }
            let sections = grouped
                .into_iter()
                .map(|(space, items)| {
                    let sub = format!("{} lists", items.len());
                    let rows = items
                        .into_iter()
                        .map(|l| list_row(&mut view, l, picking_default))
                        .collect();
                    ui::section(&space, &sub, rows)
                })
                .collect();
            let title = if picking_default {
                "Choose Default ClickUp List"
            } else {
                "Browse Lists"
            };
            view.list_with_bindings(
                title,
                sections,
                "Search lists",
                Some(&session.query),
                false,
                None,
                "No Lists Found",
                "No lists found in your ClickUp workspace.",
            )
        }
        ClickUpScreen::ListTasks {
            list_id,
            list_name,
            tasks,
            is_default,
            ..
        } => {
            view.global(
                "Create Task",
                Action::ClickUpOpenCreateTaskForm {
                    list_id: list_id.clone(),
                    list_name: list_name.clone(),
                },
            );
            if is_default {
                view.global(
                    "Change Default List",
                    Action::ClickUpOpenChooseDefaultList,
                );
            }
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let rows = tasks
                .iter()
                .filter(|t| filter_matches(&session.query, &[&t.name, &t.status, &t.description]))
                .map(|t| task_row(&mut view, t))
                .collect();
            view.list_with_bindings(
                &list_name,
                rows,
                "Search tasks",
                Some(&session.query),
                false,
                None,
                "No Tasks",
                "This list has no active tasks.",
            )
        }
        ClickUpScreen::MyTasks {
            scope,
            due_only,
            has_default_list,
            tasks,
            ..
        } => {
            view.global(
                if due_only {
                    "Show All Open Tasks"
                } else {
                    "Show Due Dates Only"
                },
                Action::ClickUpMyTasksToggleDueOnly,
            );
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let mut scope_opts = vec![("workspace".to_owned(), "Entire Workspace".to_owned())];
            if has_default_list {
                scope_opts.insert(0, ("list".to_owned(), "Default List".to_owned()));
            }
            let accessory = Some(view.search_dropdown(
                "Scope",
                &scope,
                &scope_opts,
                Action::ClickUpMyTasksSelectScope,
            ));
            let rows = tasks
                .iter()
                .filter(|t| filter_matches(&session.query, &[&t.name, &t.status, &t.description]))
                .map(|t| task_row(&mut view, t))
                .collect();
            view.list_with_bindings(
                "My Tasks",
                rows,
                "Filter my tasks",
                Some(&session.query),
                false,
                accessory,
                "No Tasks Assigned",
                "No open tasks assigned to you in this scope.",
            )
        }
        ClickUpScreen::TaskDetail { task, .. } => {
            if crate::id(&task.list_id) {
                view.global(
                    "Change Status",
                    Action::ClickUpOpenStatusForm {
                        task_id: task.id.clone(),
                        list_id: task.list_id.clone(),
                        current_status: task.status.clone(),
                    },
                );
            }
            view.global(
                "Edit Task",
                Action::ClickUpOpenEditTaskForm {
                    task_id: task.id.clone(),
                    list_id: task.list_id.clone(),
                },
            );
            for (label, act) in open_copy_actions(
                Provider::ClickUp,
                &task.url,
                "Open in ClickUp",
                "Copy URL",
                "Task URL copied.",
            ) {
                view.global(&label, act);
            }
            view.global(
                "Copy Task ID",
                Action::CopyText {
                    label: "Task ID copied.".into(),
                    content: task.id.clone(),
                },
            );
            let mut md = format!("# {}\n", ui::markdown(&task.name));
            if !task.status.is_empty() {
                md.push_str(&format!("\n**Status:** {}\n", ui::markdown(&task.status)));
            }
            if !task.priority.is_empty() {
                md.push_str(&format!("**Priority:** {}\n", ui::markdown(&task.priority)));
            }
            if !task.assignees.is_empty() {
                md.push_str(&format!(
                    "**Assignees:** {}\n",
                    ui::markdown(&task.assignees.join(", "))
                ));
            }
            if !task.description.is_empty() {
                md.push_str(&format!(
                    "\n## Description\n\n{}\n",
                    ui::markdown(&task.description)
                ));
            }
            if !task.subtasks.is_empty() {
                md.push_str("\n## Subtasks\n\n");
                for st in &task.subtasks {
                    md.push_str(&format!("- {}\n", ui::markdown(st)));
                }
            }
            view.detail_markdown_bindings(&task.name, &md)
        }
        ClickUpScreen::CreateTaskForm {
            list_id,
            list_name,
            statuses,
            can_change_default,
        } => {
            if can_change_default {
                view.global(
                    "Change Default List",
                    Action::ClickUpOpenChooseDefaultList,
                );
            }
            view.global("Disconnect Account", Action::Disconnect);
            let prio_opts = vec![
                ("".to_owned(), "No Priority".to_owned()),
                ("1".to_owned(), "Urgent".to_owned()),
                ("2".to_owned(), "High".to_owned()),
                ("3".to_owned(), "Normal".to_owned()),
                ("4".to_owned(), "Low".to_owned()),
            ];
            let mut fields = vec![
                ui::description(&format!("Target list: {list_name}")),
                ui::field_with(
                    "name",
                    "Name",
                    "Form.TextField",
                    "Buy toothpaste...",
                    true,
                    None,
                ),
                ui::field_with(
                    "description",
                    "Description",
                    "Form.TextArea",
                    "Optional task description",
                    false,
                    None,
                ),
                ui::field_with(
                    "dueDate",
                    "Due Date",
                    "Form.DatePicker",
                    "YYYY-MM-DD",
                    false,
                    None,
                ),
                ui::dropdown_with("priority", "Priority", "", &prio_opts, None),
            ];
            if !statuses.is_empty() {
                let mut status_opts = vec![("".to_owned(), "Default Status".to_owned())];
                status_opts.extend(statuses.iter().map(|s| (s.clone(), s.clone())));
                fields.push(ui::dropdown_with("status", "Status", "", &status_opts, None));
            }
            view.form_with_bindings(
                &format!("Create Task in {list_name}"),
                fields,
                "Create Task",
                Action::ClickUpSubmitCreateTask { list_id },
            )
        }
        ClickUpScreen::EditTaskForm { task } => {
            let prio_opts = vec![
                ("".to_owned(), "Keep Priority".to_owned()),
                ("1".to_owned(), "Urgent".to_owned()),
                ("2".to_owned(), "High".to_owned()),
                ("3".to_owned(), "Normal".to_owned()),
                ("4".to_owned(), "Low".to_owned()),
            ];
            let fields = vec![
                ui::field_with(
                    "name",
                    "Name",
                    "Form.TextField",
                    "Task name",
                    true,
                    Some(&task.name),
                ),
                ui::field_with(
                    "description",
                    "Description",
                    "Form.TextArea",
                    "Description",
                    false,
                    Some(&task.description),
                ),
                ui::dropdown_with("priority", "Priority", "", &prio_opts, None),
            ];
            view.form_with_bindings(
                "Edit Task",
                fields,
                "Save Task",
                Action::ClickUpSubmitEditTask {
                    task_id: task.id,
                    list_id: task.list_id,
                },
            )
        }
        ClickUpScreen::StatusForm {
            task_id,
            list_id,
            current_status,
            statuses,
        } => {
            let opts: Vec<(String, String)> = statuses
                .iter()
                .map(|s| (s.clone(), s.clone()))
                .collect();
            let fields = vec![ui::dropdown_with(
                "status",
                "Status",
                &current_status,
                &opts,
                None,
            )];
            view.form_with_bindings(
                "Change Status",
                fields,
                "Update Status",
                Action::ClickUpSubmitStatus { task_id, list_id },
            )
        }
        ClickUpScreen::Docs {
            team_id,
            team_name,
            docs,
        } => {
            let rows = docs
                .iter()
                .filter(|d| filter_matches(&session.query, &[&d.name]))
                .map(|d| {
                    let acc = vec![ui::accessory_tag(if d.public {
                        "Public"
                    } else {
                        "Private"
                    })];
                    let mut actions = vec![(
                        "Browse Pages".to_owned(),
                        Action::ClickUpOpenDocPages {
                            team_id: d.workspace_id.clone(),
                            doc_id: d.id.clone(),
                            doc_name: d.name.clone(),
                        },
                    )];
                    let url = format!("https://app.clickup.com/{team_id}/docs/{}", d.id);
                    actions.extend(open_copy_actions(
                        Provider::ClickUp,
                        &url,
                        "Open in ClickUp",
                        "Copy URL",
                        "Doc URL copied.",
                    ));
                    actions.push((
                        "Copy Doc ID".to_owned(),
                        Action::CopyText {
                            label: "Doc ID copied.".into(),
                            content: d.id.clone(),
                        },
                    ));
                    view.row_actions(&d.name, "", acc, actions)
                })
                .collect();
            view.list_with_bindings(
                &format!("{team_name} / Docs"),
                rows,
                "Search docs",
                Some(&session.query),
                false,
                None,
                "No Docs Found",
                "No ClickUp docs found in this workspace.",
            )
        }
        ClickUpScreen::DocPages { doc_name, pages } => {
            let rows = pages
                .iter()
                .filter(|p| filter_matches(&session.query, &[&p.name, &p.content]))
                .map(|p| {
                    let url = format!(
                        "https://app.clickup.com/{}/docs/{}/{}",
                        p.workspace_id, p.doc_id, p.id
                    );
                    view.row(
                        &p.name,
                        &ui::clean(&p.content, 80),
                        "Read Page",
                        Action::ClickUpOpenPageDetail {
                            title: p.name.clone(),
                            content: p.content.clone(),
                            url: Some(url),
                            page_id: p.id.clone(),
                        },
                    )
                })
                .collect();
            view.list_with_bindings(
                &doc_name,
                rows,
                "Search pages",
                Some(&session.query),
                false,
                None,
                "No Pages",
                "This doc has no pages.",
            )
        }
        ClickUpScreen::DocPageDetail {
            title,
            content,
            url,
            page_id,
        } => {
            if let Some(u) = url {
                for (label, act) in open_copy_actions(
                    Provider::ClickUp,
                    &u,
                    "Open in ClickUp",
                    "Copy URL",
                    "Page URL copied.",
                ) {
                    view.global(&label, act);
                }
            }
            view.global(
                "Copy Page ID",
                Action::CopyText {
                    label: "Page ID copied.".into(),
                    content: page_id,
                },
            );
            let md = if content.is_empty() {
                format!("# {}\n\n_No page content returned._", ui::markdown(&title))
            } else {
                format!("# {}\n\n{}", ui::markdown(&title), ui::markdown(&content))
            };
            view.detail_markdown_bindings(&title, &md)
        }
    };
    session.bindings = bindings;
    rendered
}
