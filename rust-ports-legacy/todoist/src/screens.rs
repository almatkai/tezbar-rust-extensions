use crate::{
    api::Account,
    forms,
    port::{focused_id, user_id},
    view::{enabled, id, list, shorten, string, Action, Route, View},
};
use chrono::{Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const VISIBLE: usize = 120;

pub(crate) async fn render(
    ctx: &ExtensionContext,
    account: &Account<'_>,
    prefs: &Value,
    state: &mut Value,
    route: &Route,
) -> CoreResult {
    if matches!(route, Route::Menu) {
        return menu(ctx, account, prefs, state).await;
    }
    let can_go_back = !list(&state["history"]).is_empty();
    let mut view = View::new();
    let title = match route {
        Route::Home(mode) => {
            let completed = mode == "completed";
            let items = tasks(account, mode, None, "").await?;
            task_rows(&mut view, &items, completed)?;
            for (key, name) in [
                ("today", "Today"),
                ("inbox", "Inbox"),
                ("upcoming", "Upcoming"),
                ("completed", "Completed"),
            ] {
                if key != mode {
                    view.nav(&format!("Switch to {name}"), "", Route::Home(key.into()));
                }
            }
            view.nav("Browse Projects", "", Route::Projects);
            view.nav("Browse Labels", "", Route::Labels);
            view.nav("Browse Filters", "", Route::Filters);
            match mode.as_str() {
                "inbox" => "Inbox",
                "upcoming" => "Upcoming",
                "completed" => "Completed · Last 30 Days",
                _ => "Today",
            }
            .into()
        }
        Route::Projects => {
            let counts = enabled(prefs, "showTaskCount", false);
            let load_tasks = async {
                if counts {
                    account.pages("tasks", &[]).await
                } else {
                    Ok(Vec::new())
                }
            };
            let (projects, tasks) = tokio::try_join!(account.pages("projects", &[]), load_tasks)?;
            let mut by_project = HashMap::new();
            for task in &tasks {
                *by_project.entry(string(task, "project_id")).or_insert(0) += 1;
            }
            for project in projects.iter().take(VISIBLE) {
                let key = id(string(project, "id"))?.to_owned();
                let name = string(project, "name");
                let subtitle = if counts {
                    format!(
                        "{} active tasks",
                        by_project.get(key.as_str()).copied().unwrap_or(0)
                    )
                } else {
                    string(project, "description").to_owned()
                };
                view.nav(name, &subtitle, Route::Project(key));
            }
            limit(&mut view, projects.len());
            "Projects".into()
        }
        Route::Project(project_id) => {
            let project_path = format!("projects/{project_id}");
            let query = [("project_id", project_id.as_str())];
            let (project, sections, tasks) = tokio::try_join!(
                account.get(&project_path),
                account.pages("sections", &query),
                account.pages("tasks", &query),
            )?;
            task_rows(&mut view, &tasks, false)?;
            for section in sections.iter().take(VISIBLE) {
                let name = string(section, "name");
                view.nav(
                    name,
                    "Section",
                    Route::TaskList {
                        key: "section_id".into(),
                        title: name.into(),
                        value: id(string(section, "id"))?.into(),
                    },
                );
            }
            let open = view.action(
                "Open Project in Todoist",
                Action::Open {
                    kind: "project".into(),
                    id: project_id.clone(),
                },
            );
            view.row("Open Project in Todoist", "", &[open]);
            view.nav(
                "Project Comments",
                "",
                Route::Comments {
                    key: "project_id".into(),
                    id: project_id.clone(),
                },
            );
            string(&project, "name").into()
        }
        Route::Labels => {
            let labels = account.pages("labels", &[]).await?;
            for label in labels.iter().take(VISIBLE) {
                label_row(&mut view, label);
            }
            limit(&mut view, labels.len());
            "Labels".into()
        }
        Route::Filters => {
            let sync = account.sync_read(&["filters"]).await?;
            let mut filters: Vec<_> = sync["filters"]
                .as_array()
                .ok_or("Todoist returned no saved-filter data.")?
                .iter()
                .filter(|filter| !enabled(filter, "is_deleted", false))
                .collect();
            filters.sort_by_key(|filter| filter["item_order"].as_i64().unwrap_or_default());
            for filter in filters.iter().take(VISIBLE) {
                let name = string(filter, "name");
                let query = string(filter, "query");
                let show = view.action(
                    "Show Filter Tasks",
                    Action::Navigate(Route::TaskList {
                        key: "query".into(),
                        title: name.into(),
                        value: query.into(),
                    }),
                );
                let open = view.action(
                    "Open Filter in Todoist",
                    Action::Open {
                        kind: "filter".into(),
                        id: id(string(filter, "id"))?.into(),
                    },
                );
                view.row(name, query, &[show, open]);
            }
            limit(&mut view, filters.len());
            "Filters".into()
        }
        Route::TaskList { key, title, value } => {
            let items = match key.as_str() {
                "query" => filter_tasks(account, value).await?,
                "section_id" | "label" => account.pages("tasks", &[(key, value)]).await?,
                _ => return Err("Unknown Todoist task view.".into()),
            };
            task_rows(&mut view, &items, false)?;
            title.clone()
        }
        Route::Task {
            id: task_id,
            completed,
        } => {
            let task = account.get(&format!("tasks/{task_id}")).await?;
            task_detail(&mut view, &task, *completed)?;
            shorten(string(&task, "content"), 160)
        }
        Route::Comments { key, id } => {
            let comments = account.pages("comments", &[(key, id)]).await?;
            for comment in comments.iter().take(VISIBLE) {
                view.row(
                    string(comment, "content"),
                    string(comment, "posted_at"),
                    &[],
                );
            }
            limit(&mut view, comments.len());
            view.nav(
                "Add Comment",
                "",
                Route::CommentForm {
                    key: key.clone(),
                    id: id.clone(),
                },
            );
            "Comments".into()
        }
        Route::Search => return search(account, state, view).await,
        Route::TaskForm(task_id) => {
            let (task, choices, destinations) = if let Some(id) = task_id {
                (
                    account.get(&format!("tasks/{id}")).await?,
                    Vec::new(),
                    Value::Null,
                )
            } else {
                let (choices, lookup) = forms::destinations(account).await?;
                (Value::Null, choices, lookup)
            };
            let submit = forms::task_form(&mut view, task_id.clone(), &task, choices, destinations);
            let title = if task_id.is_some() {
                "Edit Task"
            } else {
                "Create Task"
            };
            return Ok(form(state, title, view, submit, can_go_back));
        }
        Route::MoveTask(id) => {
            let (choices, destinations) = forms::destinations(account).await?;
            let submit = forms::move_form(&mut view, id.clone(), choices, destinations);
            return Ok(form(state, "Move Task", view, submit, can_go_back));
        }
        Route::CommentForm { key, id } => {
            view.children
                .push(forms::field("content", "Comment", "", true, true));
            let submit = view.submit(
                "Add Comment",
                Action::SaveComment {
                    key: key.clone(),
                    id: id.clone(),
                },
            );
            return Ok(form(state, "Add Comment", view, submit, can_go_back));
        }
        Route::ProjectForm => {
            let projects = account.pages("projects", &[]).await?;
            let submit = forms::project_form(&mut view, &projects)?;
            return Ok(form(state, "Create Project", view, submit, can_go_back));
        }
        Route::CreatedTask => {
            view.nav("Create Another Task", "", Route::TaskForm(None));
            "Task Created".into()
        }
        Route::CreatedProject => {
            view.nav("Create Another Project", "", Route::ProjectForm);
            view.nav("Show Projects", "", Route::Projects);
            "Project Created".into()
        }
        Route::Menu => unreachable!("menu is rendered separately"),
    };
    if view.children.is_empty() {
        view.children
            .push(json!({"type":"List.EmptyView","props":{"title":"No Todoist items"}}));
    }
    let refresh = view.action("Refresh", Action::Refresh);
    let props = navigation(
        &mut view,
        json!({"searchBarPlaceholder":"Filter this view"}),
        vec![refresh],
        can_go_back,
    );
    Ok(view.finish(state, &title, "List", props))
}

fn form(
    state: &mut Value,
    title: &str,
    mut view: View,
    submit: String,
    can_go_back: bool,
) -> Value {
    let props = navigation(&mut view, json!({}), vec![submit], can_go_back);
    view.finish(state, title, "Form", props)
}

fn navigation(
    view: &mut View,
    mut props: Value,
    mut actions: Vec<String>,
    can_go_back: bool,
) -> Value {
    if can_go_back {
        let back = view.action("Back", Action::Back);
        props["backActionId"] = json!(back);
        actions.push(back);
    }
    props["actionIds"] = json!(actions);
    props
}

async fn tasks(
    account: &Account<'_>,
    mode: &str,
    days: Option<u32>,
    filter: &str,
) -> Result<Vec<Value>, String> {
    match mode {
        "inbox" => {
            let projects = account.pages("projects", &[]).await?;
            let inbox = projects
                .iter()
                .find(|p| enabled(p, "inbox_project", false))
                .ok_or("Todoist did not return an Inbox project.")?;
            account
                .pages("tasks", &[("project_id", id(string(inbox, "id"))?)])
                .await
        }
        "completed" => {
            let now = Utc::now();
            let since = (now - Duration::days(30)).to_rfc3339_opts(SecondsFormat::Secs, true);
            let until = now.to_rfc3339_opts(SecondsFormat::Secs, true);
            account
                .pages(
                    "tasks/completed/by_completion_date",
                    &[("since", &since), ("until", &until)],
                )
                .await
        }
        "filter" => filter_tasks(account, filter).await,
        "upcoming" => {
            let query = days.map_or_else(
                || "today | due after: today".to_owned(),
                |n| format!("{n} days"),
            );
            filter_tasks(account, &query).await
        }
        _ => filter_tasks(account, "today | overdue").await,
    }
}

async fn filter_tasks(account: &Account<'_>, query: &str) -> Result<Vec<Value>, String> {
    if query.trim().is_empty() {
        return Err("Enter a Todoist query in the filter preferences.".into());
    }
    account.pages("tasks/filter", &[("query", query)]).await
}

fn task_subtitle(task: &Value) -> String {
    let mut parts = Vec::new();
    let due = string(&task["due"], "date");
    let completed = string(task, "completed_at");
    let deadline = string(&task["deadline"], "date");
    if !due.is_empty() {
        parts.push(format!("Due {due}"));
    }
    if !deadline.is_empty() {
        parts.push(format!("Deadline {deadline}"));
    }
    if !completed.is_empty() {
        parts.push(format!("Completed {completed}"));
    }
    if let Some(priority @ 1..=4) = task["priority"].as_u64() {
        parts.push(format!("P{}", 5 - priority));
    }
    parts.join(" · ")
}

fn task_rows(view: &mut View, items: &[Value], completed: bool) -> Result<(), String> {
    for task in items.iter().take(VISIBLE) {
        task_row(view, task, completed)?;
    }
    limit(view, items.len());
    Ok(())
}

fn task_row(view: &mut View, task: &Value, completed: bool) -> Result<(), String> {
    let key = id(string(task, "id"))?.to_owned();
    let detail = view.action(
        "Show Task",
        Action::Navigate(Route::Task {
            id: key.clone(),
            completed,
        }),
    );
    let open = view.action(
        "Open Task in Todoist",
        Action::Open {
            kind: "task".into(),
            id: key.clone(),
        },
    );
    let mut actions = vec![detail, open];
    if enabled(task, "checked", false) {
        actions.push(view.action(
            "Reopen Task",
            Action::Complete {
                id: key,
                reopen: true,
            },
        ));
    } else if !completed {
        actions.push(view.action(
            "Complete Task",
            Action::Complete {
                id: key.clone(),
                reopen: false,
            },
        ));
        actions.push(view.action("Focus Task", Action::Focus(key)));
    }
    view.row(string(task, "content"), &task_subtitle(task), &actions);
    Ok(())
}

fn task_detail(view: &mut View, task: &Value, completed: bool) -> Result<(), String> {
    let id = id(string(task, "id"))?.to_owned();
    let open = view.action(
        "Open Task in Todoist",
        Action::Open {
            kind: "task".into(),
            id: id.clone(),
        },
    );
    let mut actions = vec![open];
    if enabled(task, "checked", false) {
        actions.push(view.action(
            "Reopen Task",
            Action::Complete {
                id: id.clone(),
                reopen: true,
            },
        ));
    } else if !completed {
        actions.push(view.action(
            "Complete Task",
            Action::Complete {
                id: id.clone(),
                reopen: false,
            },
        ));
        actions.push(view.action("Focus Task", Action::Focus(id.clone())));
        actions.push(view.action(
            "Edit Task",
            Action::Navigate(Route::TaskForm(Some(id.clone()))),
        ));
        actions.push(view.action("Move Task", Action::Navigate(Route::MoveTask(id.clone()))));
        actions.push(view.action("Delete Task", Action::DeleteTask(id.clone())));
    }
    view.row(string(task, "content"), &task_subtitle(task), &actions);
    if !string(task, "description").is_empty() {
        view.row(string(task, "description"), "Description", &[]);
    }
    view.nav(
        "Task Comments",
        "",
        Route::Comments {
            key: "task_id".into(),
            id,
        },
    );
    Ok(())
}

fn label_row(view: &mut View, label: &Value) {
    let name = string(label, "name");
    view.nav(
        &format!("@{name}"),
        "Label",
        Route::TaskList {
            key: "label".into(),
            title: name.into(),
            value: name.into(),
        },
    );
}

fn limit(view: &mut View, count: usize) {
    if count > VISIBLE {
        view.row(
            &format!("Showing {VISIBLE} of {count} items"),
            "Use a narrower view to see other items.",
            &[],
        );
    }
}

async fn search(account: &Account<'_>, state: &mut Value, mut view: View) -> CoreResult {
    if state["search"].is_null() {
        let (tasks, projects, labels, sync) = tokio::try_join!(
            account.pages("tasks", &[]),
            account.pages("projects", &[]),
            account.pages("labels", &[]),
            account.sync_read(&["notes"]),
        )?;
        let notes = sync["notes"]
            .as_array()
            .ok_or("Todoist returned no task-comment data.")?;
        state["search"] = json!({"tasks":tasks,"projects":projects,"labels":labels,
            "notes":notes,"project_notes":sync["project_notes"]});
    }
    let query = string(state, "query").to_lowercase();
    let data = &state["search"];
    let mut count = 0;
    for (key, title, detail) in [
        ("tasks", "content", "description"),
        ("projects", "name", "description"),
        ("labels", "name", "name"),
        ("notes", "content", "content"),
        ("project_notes", "content", "content"),
    ] {
        for item in list(&data[key]).iter().filter(|item| {
            !enabled(item, "is_deleted", false)
                && (string(item, title).to_lowercase().contains(&query)
                    || string(item, detail).to_lowercase().contains(&query))
        }) {
            count += 1;
            if count > VISIBLE {
                continue;
            }
            match key {
                "tasks" => task_row(&mut view, item, false)?,
                "projects" => view.nav(
                    string(item, title),
                    "Project",
                    Route::Project(id(string(item, "id"))?.into()),
                ),
                "labels" => label_row(&mut view, item),
                _ => {
                    let (field, target) = if key == "notes" {
                        ("task_id", "item_id")
                    } else {
                        ("project_id", "project_id")
                    };
                    let key = id(string(item, target))?.to_owned();
                    let comments = view.action(
                        "Show Comments",
                        Action::Navigate(Route::Comments {
                            key: field.into(),
                            id: key,
                        }),
                    );
                    view.row(string(item, title), "Comment", &[comments]);
                }
            }
        }
    }
    limit(&mut view, count);
    if count == 0 {
        view.children
            .push(json!({"type":"List.EmptyView","props":{"title":"No matching Todoist items"}}));
    }
    let refresh = view.action("Refresh", Action::Refresh);
    let props = navigation(
        &mut view,
        json!({
            "filtering":false,"__hasServerSearch":true,
            "searchBarPlaceholder":"Search tasks, projects, labels and comments"
        }),
        vec![refresh],
        !list(&state["history"]).is_empty(),
    );
    Ok(view.finish(state, "Search Todoist", "List", props))
}

async fn menu(
    ctx: &ExtensionContext,
    account: &Account<'_>,
    prefs: &Value,
    state: &mut Value,
) -> CoreResult {
    let days = string(prefs, "upcomingDays")
        .parse::<u32>()
        .ok()
        .filter(|days| (1..=365).contains(days))
        .unwrap_or(7);
    let mode = match string(prefs, "view") {
        view @ ("inbox" | "today" | "filter") => view,
        _ => "upcoming",
    };
    let width = string(prefs, "taskWidth")
        .parse::<usize>()
        .unwrap_or(40)
        .clamp(8, 120);
    let mut view = View::new();
    let focused = focused_id(ctx, &user_id(account).await?).await?;
    let mut title = String::new();
    if let Some(id) = focused {
        let task = match account.get(&format!("tasks/{id}")).await {
            Ok(task) => Some(task),
            Err(error) if error == "This Todoist item is unavailable." => None,
            Err(error) => return Err(error),
        };
        if let Some(task) = task
            .filter(|task| !enabled(task, "checked", false) && !enabled(task, "is_deleted", false))
        {
            title = shorten(string(&task, "content"), width);
            let open = view.action(
                "Open Focused Task",
                Action::Open {
                    kind: "task".into(),
                    id,
                },
            );
            view.menu_item(&format!("Focused · {title}"), Some(&open));
        }
        let unfocus = view.action("Unfocus Current Task", Action::Unfocus);
        view.menu_item("Unfocus Current Task", Some(&unfocus));
    }
    let items = tasks(account, mode, Some(days), string(prefs, "filter")).await;
    match items {
        Ok(mut items) => {
            if enabled(prefs, "sortByPriority", true) {
                items.sort_by_key(|task| std::cmp::Reverse(task["priority"].as_u64().unwrap_or(1)));
            }
            if title.is_empty() {
                title = if enabled(prefs, "showNextTask", false) && !items.is_empty() {
                    shorten(string(&items[0], "content"), width)
                } else if enabled(prefs, "hideMenuBarCount", false) {
                    "Todoist".into()
                } else {
                    format!("Todoist {}", items.len())
                };
            }
            for task in items.iter().take(30) {
                let key = id(string(task, "id"))?.to_owned();
                let name = shorten(string(task, "content"), width);
                let open = view.action(
                    &format!("Open {name}"),
                    Action::Open {
                        kind: "task".into(),
                        id: key.clone(),
                    },
                );
                view.menu_item(&name, Some(&open));
                let focus = view.action(&format!("Focus {name}"), Action::Focus(key));
                view.menu_item(&format!("Focus {name}"), Some(&focus));
            }
        }
        Err(error) if error == crate::api::AUTH_REJECTED => return Err(error),
        Err(error) => view.menu_item(&error, None),
    }
    let refresh = view.action("Refresh", Action::Refresh);
    view.menu_item("Refresh", Some(&refresh));
    if title.is_empty() {
        title = "Todoist".into();
    }
    let mut result = view.finish(
        state,
        "Menu Bar Tasks",
        "MenuBarExtra",
        json!({"title":title}),
    );
    result["refreshMs"] = json!(600000);
    Ok(result)
}
