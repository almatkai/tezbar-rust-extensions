use crate::{
    api::{Api, Reply},
    array, confirm, copy, number, open, required, sdk, text,
    ui::{self, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &[
    "issue_my",
    "issue_search",
    "issue_create",
    "mr_my",
    "mr_search",
    "mr_create",
    "user_search",
    "todos",
    "reviews",
    "group_search",
    "project_search",
    "project_starred",
    "project_view",
    "pipeline_my",
    "group_my",
    "epics",
    "epic_search",
    "event_my",
    "status",
    "commits_my",
    "todomenubar",
    "mrmenu",
    "issuemenu",
];
const API: &str = "api/v4";

pub fn title(command: &str) -> &'static str {
    match command {
        "issue_my" => "My Open Issues",
        "issue_search" => "Search Issues",
        "issue_create" => "Create Issue",
        "mr_my" => "My Merge Requests",
        "mr_search" => "Search Merge Requests",
        "mr_create" => "Create Merge Request",
        "user_search" => "Search User",
        "todos" => "My Todos",
        "reviews" => "My Reviews",
        "group_search" => "Search Groups",
        "project_search" => "Search Projects",
        "project_starred" => "My Starred Projects",
        "project_view" => "Show Project",
        "pipeline_my" => "My Pipelines",
        "group_my" => "My Groups",
        "epics" => "Epics",
        "epic_search" => "Search Epics",
        "event_my" => "Recent Activities",
        "status" => "Set Status",
        "commits_my" => "My Recent Commits",
        "todomenubar" => "Todos Menu Bar",
        "mrmenu" => "Merge Requests Menu Bar",
        "issuemenu" => "Issues Menu Bar",
        "branches" => "Branches",
        "project-commits" => "Commits",
        "project-pipelines" => "Pipelines",
        "jobs" => "Jobs",
        "project-issues" => "Issues",
        "project-mrs" => "Merge Requests",
        "group-projects" => "Group Projects",
        "group-epics" => "Group Epics",
        "notes" => "Comments",
        _ => "GitLab",
    }
}

fn display(item: &Value, kind: &str) -> String {
    match kind {
        "pipeline" => format!(
            "#{}  {}",
            number(item, "id").unwrap_or_default(),
            text(item, "ref")
        ),
        "todo" => format!(
            "{} · {}",
            text(item, "action_name"),
            text(&item["target"], "title")
        ),
        "event" => {
            let name = text(item, "target_title");
            let name = if name.is_empty() {
                text(&item["push_data"], "ref")
            } else {
                name
            };
            format!("{} {}", text(item, "action_name"), name)
        }
        _ => ["title", "name", "username", "path_with_namespace"]
            .iter()
            .find_map(|key| {
                let value = text(item, key);
                (!value.is_empty()).then_some(value.to_owned())
            })
            .unwrap_or_else(|| "GitLab item".into()),
    }
}

fn subtitle(item: &Value, kind: &str, show_group: bool) -> String {
    match kind {
        "issue" | "mr" => format!(
            "{} · {}",
            text(&item["references"], "full"),
            text(item, "state")
        ),
        "project" if !show_group => text(item, "path").into(),
        "project" => text(item, "path_with_namespace").into(),
        "group" => text(item, "full_path").into(),
        "user" => format!("@{}", text(item, "username")),
        "pipeline" | "job" => format!("{} · {}", text(item, "project_name"), text(item, "status")),
        "todo" | "event" => text(item, "created_at").into(),
        "commit" => format!(
            "{} · {}",
            text(item, "project_name"),
            text(item, "short_id")
        ),
        _ => text(item, "state").into(),
    }
}

fn item_link(api: &Api<'_>, kind: &str, item: &Value) -> Option<String> {
    let keys = match kind {
        "todo" => ["target_url", "web_url"],
        _ => ["web_url", "target_url"],
    };
    keys.into_iter()
        .find_map(|key| api.validate_web(text(item, key)).ok())
}

async fn rest_list(
    api: &Api<'_>,
    path: &str,
    page: &str,
    count: &str,
    query: &[(&str, &str)],
) -> Result<Reply, String> {
    let page = page.parse::<u32>().unwrap_or(1).max(1).to_string();
    let mut params = vec![("page", page.as_str()), ("per_page", count)];
    params.extend_from_slice(query);
    let mut reply = api.get(&format!("{API}/{path}"), &params).await?;
    let rows = reply
        .data
        .as_array()
        .ok_or("GitLab returned an unexpected list response.")?;
    // GitLab.com can omit pagination headers. A full page can still have a successor.
    if reply.next.is_empty() && rows.len() == count.parse::<usize>().unwrap_or(40) {
        reply.next = (page.parse::<u64>().unwrap_or(1) + 1).to_string();
    }
    Ok(reply)
}

fn reply_rows(reply: Reply) -> (Vec<Value>, String) {
    (
        reply.data.as_array().cloned().unwrap_or_default(),
        reply.next,
    )
}

async fn user_id(api: &Api<'_>) -> Result<String, String> {
    number(&api.get(&format!("{API}/user"), &[]).await?.data, "id")
        .map(|id| id.to_string())
        .ok_or("GitLab did not return your user ID.".into())
}

async fn merge_requests(
    api: &Api<'_>,
    scope: &str,
    page: &str,
    query: &str,
    state: &str,
    labels: &str,
    active: bool,
) -> Result<Reply, String> {
    let mut params = vec![
        ("state", state),
        ("order_by", "updated_at"),
        ("sort", "desc"),
    ];
    if !query.is_empty() {
        params.push(("search", query));
    }
    if !labels.is_empty() {
        params.push(("labels", labels));
    }
    if active {
        params.push(("non_archived", "true"));
    }
    if scope == "reviews_for_me" {
        let id = user_id(api).await?;
        params.push(("scope", "all"));
        params.push(("reviewer_id", &id));
        return rest_list(api, "merge_requests", page, "40", &params).await;
    }
    params.push(("scope", scope));
    rest_list(api, "merge_requests", page, "40", &params).await
}

async fn all_my_mrs(
    api: &Api<'_>,
    page: &str,
    query: &str,
    state: &str,
    prefs: &Value,
) -> Result<(Vec<Value>, String), String> {
    let active = prefs["hideArchived"] == true;
    let (assigned, authored, reviews) = tokio::try_join!(
        merge_requests(
            api,
            "assigned_to_me",
            page,
            query,
            state,
            text(prefs, "assignedLabels"),
            active
        ),
        merge_requests(
            api,
            "created_by_me",
            page,
            query,
            state,
            text(prefs, "createdLabels"),
            active
        ),
        merge_requests(
            api,
            "reviews_for_me",
            page,
            query,
            state,
            text(prefs, "reviewLabels"),
            active
        ),
    )?;
    let mut seen = HashSet::new();
    let mut rows = vec![];
    let next = [&assigned, &authored, &reviews]
        .iter()
        .find_map(|r| (!r.next.is_empty()).then(|| r.next.clone()))
        .unwrap_or_default();
    for (section, reply) in [
        ("Assigned to Me", assigned),
        ("Created by Me", authored),
        ("Reviews for Me", reviews),
    ] {
        for row in reply.data.as_array().into_iter().flatten() {
            if let Some(id) = number(row, "id") {
                if seen.insert(id) {
                    let mut row = row.clone();
                    row["port_section"] = json!(section);
                    rows.push(row);
                }
            }
        }
    }
    Ok((rows, next))
}

pub async fn menu_rows(
    api: &Api<'_>,
    command: &str,
    prefs: &Value,
) -> Result<(Vec<Value>, &'static str), String> {
    match command {
        "todomenubar" => {
            let (rows, _) =
                reply_rows(rest_list(api, "todos", "", "40", &[("state", "pending")]).await?);
            Ok((filter_todos(rows, prefs), "todo"))
        }
        "mrmenu" => Ok((all_my_mrs(api, "", "", "opened", prefs).await?.0, "mr")),
        _ => {
            let mut params = vec![("state", "opened"), ("scope", "assigned_to_me")];
            let labels = text(prefs, "includeLabels");
            let exclude = text(prefs, "excludeLabels");
            if !labels.is_empty() {
                params.push(("labels", labels));
            }
            if !exclude.is_empty() {
                params.push(("not[labels]", exclude));
            }
            if prefs["hideArchived"] == true {
                params.push(("non_archived", "true"));
            }
            Ok((
                reply_rows(rest_list(api, "issues", "", "40", &params).await?).0,
                "issue",
            ))
        }
    }
}

fn filter_todos(rows: Vec<Value>, prefs: &Value) -> Vec<Value> {
    let exclude = text(prefs, "excludeTodoAuthorUsernames");
    rows.into_iter()
        .filter(|item| {
            let author = text(&item["author"], "username");
            !exclude
                .split(',')
                .any(|name| !author.is_empty() && name.trim().eq_ignore_ascii_case(author))
        })
        .collect()
}

pub fn menu_title(item: &Value, kind: &str) -> String {
    display(item, kind)
}
pub fn menu_link(api: &Api<'_>, item: &Value, kind: &str) -> Option<String> {
    item_link(api, kind, item)
}

fn selected_path(kind: &str, item: &Value) -> Result<String, String> {
    let id = number(item, "id").ok_or("Invalid GitLab item ID.")?;
    match kind {
        "issue" | "mr" | "pipeline" | "job" => {
            let project = number(item, "project_id").ok_or("Invalid GitLab project ID.")?;
            let group = match kind {
                "issue" => "issues",
                "mr" => "merge_requests",
                "pipeline" => "pipelines",
                _ => "jobs",
            };
            let entry = if matches!(kind, "issue" | "mr") {
                number(item, "iid").ok_or("Invalid GitLab item number.")?
            } else {
                id
            };
            Ok(format!("{API}/projects/{project}/{group}/{entry}"))
        }
        "project" => Ok(format!("{API}/projects/{id}")),
        "group" => Ok(format!("{API}/groups/{id}")),
        _ => Err("This GitLab item has no detail endpoint.".into()),
    }
}

async fn fresh(api: &Api<'_>, selection: &Value) -> Result<Value, String> {
    let kind = text(selection, "kind");
    let item = &selection["item"];
    if !matches!(kind, "issue" | "mr" | "project" | "group" | "pipeline") {
        return Ok(selection.clone());
    }
    let mut data = api.get(&selected_path(kind, item)?, &[]).await?.data;
    if kind == "pipeline" {
        data["project_id"] = item["project_id"].clone();
        data["project_name"] = item["project_name"].clone();
    }
    Ok(json!({"kind":kind,"item":data}))
}

pub async fn command(
    api: &Api<'_>,
    ctx: &ExtensionContext,
    command: &str,
    verb: &str,
    data: &Value,
    values: &Value,
    state: &mut Value,
) -> CoreResult {
    match verb {
        "select" => {
            state["selected"] = fresh(api, data).await?;
        }
        "choose-create" => {
            state["createProject"] = data.clone();
            state["page"] = Value::Null;
        }
        "epic-group" => {
            state["scope"] = json!({"kind":"group-epics","parent":{"kind":"group","item":data},"fromPicker":true});
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        "issue-project" => {
            state["scope"] = json!({"kind":"project-issues","parent":{"kind":"project","item":data},
                "fromPicker":true,"previous":state["scope"]});
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        "issue-project-picker" => {
            state["scope"] = json!({"kind":"issue-projects","fromPicker":true});
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        "browse" => {
            open(ctx, &api.validate_web(data.as_str().unwrap_or_default())?).await?;
            return Ok(sdk::unchanged());
        }
        "copy" => return copy(ctx, data.as_str().unwrap_or_default()).await,
        "back" => {
            if state["form"].is_string() {
                state["form"] = Value::Null;
            } else if !state["createProject"].is_null() {
                state["createProject"] = Value::Null;
            } else if !state["selected"].is_null() {
                state["selected"] = Value::Null;
            } else if !state["scope"].is_null() {
                state["selected"] = if state["scope"]["fromPicker"] == true {
                    Value::Null
                } else {
                    state["scope"]["parent"].clone()
                };
                state["scope"] = state["scope"]["previous"].clone();
                state["page"] = Value::Null;
                state["query"] = json!("");
            }
        }
        "sublist" => {
            state["scope"] =
                json!({"kind":data,"parent":state["selected"],"previous":state["scope"]});
            state["selected"] = Value::Null;
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        "form" => state["form"] = data.clone(),
        "state-filter" => {
            state["filter"] = data.clone();
            state["page"] = Value::Null;
        }
        "scope-filter" => {
            state["mrScope"] = data.clone();
            state["page"] = Value::Null;
        }
        "submit-create" => return create(api, command, values, state).await,
        "set-status" | "clear-status" => return change_status(api, ctx, verb, values, state).await,
        "submit-note" => {
            let path = selected_path(text(&state["selected"], "kind"), &state["selected"]["item"])?;
            let note = required(values, "comment", 32_000)?;
            api.write(
                Method::POST,
                &format!("{path}/notes"),
                &[],
                json!({"body":note}),
            )
            .await?;
            state["form"] = Value::Null;
            return Ok(ui::toast(
                detail(api, state).await?,
                true,
                "Comment added",
                "",
            ));
        }
        "done-all" | "done" | "add-todo" | "close" | "reopen" | "merge" | "approve"
        | "unapprove" | "star" | "unstar" | "cancel-pipeline" | "retry-pipeline" => {
            return mutation(api, ctx, command, verb, state).await;
        }
        "refresh" if !state["selected"].is_null() => {
            state["selected"] = fresh(api, &state["selected"]).await?
        }
        _ => {}
    }
    if command == "status" {
        return status_form(api, state).await;
    }
    if !state["createProject"].is_null() {
        return create_form(api, command, state).await;
    }
    if command == "project_view" && state["scope"].is_null() && state["selected"].is_null() {
        let project =
            number(&state["args"], "projectId").ok_or("Enter a numeric GitLab Project ID.")?;
        let item = api
            .get(&format!("{API}/projects/{project}"), &[])
            .await?
            .data;
        state["selected"] = json!({"kind":"project","item":item});
    }
    if !state["selected"].is_null() {
        return if state["form"] == "comment" {
            Ok(View::new(state).form(
                "Add Comment",
                vec![ui::field("comment", "Comment", "", "Form.TextArea", true)],
                "Add Comment",
                "submit-note",
            ))
        } else {
            detail(api, state).await
        };
    }
    list(api, command, state).await
}

async fn detail(api: &Api<'_>, state: &mut Value) -> CoreResult {
    let selection = state["selected"].clone();
    let kind = text(&selection, "kind");
    let item = &selection["item"];
    let name = display(item, kind);
    let mut view = View::new(state);
    if let Some(url) = item_link(api, kind, item) {
        view.global("Open in Browser", "browse", json!(url));
        view.global("Copy Link", "copy", json!(url));
        view.global(
            "Copy Markdown Link",
            "copy",
            json!(format!("[{}]({url})", ui::markdown(&name))),
        );
    }
    match kind {
        "issue" | "mr" => {
            let status = text(item, "state");
            if status == "opened" {
                view.global("Close", "close", Value::Null);
                if kind == "mr" && sha(text(item, "sha")) {
                    view.global("Merge", "merge", Value::Null);
                    view.global("Approve", "approve", Value::Null);
                    view.global("Remove Approval", "unapprove", Value::Null);
                }
            } else if status == "closed" {
                view.global("Reopen", "reopen", Value::Null);
            }
            view.global("Show Comments", "sublist", json!("notes"));
            view.global("Add Comment", "form", json!("comment"));
            view.global("Add to Todos", "add-todo", Value::Null);
        }
        "todo" => {
            view.global("Mark as Done", "done", Value::Null);
        }
        "project" => {
            for (label, destination) in [
                ("Show Issues", "project-issues"),
                ("Show Merge Requests", "project-mrs"),
                ("Show Branches", "branches"),
                ("Show Commits", "project-commits"),
                ("Show Pipelines", "project-pipelines"),
            ] {
                view.global(label, "sublist", json!(destination));
            }
            view.global("Star Project", "star", Value::Null);
            view.global("Unstar Project", "unstar", Value::Null);
        }
        "group" => {
            view.global("Show Projects", "sublist", json!("group-projects"));
            view.global("Show Epics", "sublist", json!("group-epics"));
        }
        "pipeline" => {
            view.global("Show Jobs", "sublist", json!("jobs"));
            if matches!(
                text(item, "status"),
                "running" | "pending" | "created" | "waiting_for_resource"
            ) {
                view.global("Cancel Pipeline", "cancel-pipeline", Value::Null);
            }
            if matches!(text(item, "status"), "failed" | "canceled") {
                view.global("Retry Pipeline", "retry-pipeline", Value::Null);
            }
        }
        _ => {}
    }
    view.global("Refresh", "refresh", Value::Null);
    view.global("Configure Account", "setup", Value::Null);
    let content = ["description", "message", "body", "bio"]
        .into_iter()
        .find_map(|key| {
            let value = text(item, key);
            (!value.is_empty()).then_some(value)
        })
        .unwrap_or_default();
    let body = format!(
        "{}\n\n{}",
        ui::heading(&name, &subtitle(item, kind, true)),
        ui::markdown(content)
    );
    Ok(view.detail(&name, &body, true))
}

async fn list(api: &Api<'_>, command: &str, state: &mut Value) -> CoreResult {
    let scope = state["scope"].clone();
    let active = scope["kind"].as_str().unwrap_or(command);
    let query = text(state, "query").to_owned();
    let page = text(state, "page");
    let prefs = state["prefs"].clone();
    let filter = state["filter"]
        .as_str()
        .unwrap_or(
            if matches!(active, "issue_search" | "mr_search" | "group-epics") {
                "all"
            } else {
                "opened"
            },
        )
        .to_owned();
    let mr_scope = state["mrScope"]
        .as_str()
        .unwrap_or(text(&state["args"], "scope"));
    let mr_scope = match mr_scope {
        "assigned_to_me" => "assigned_to_me",
        "created_by_me" => "created_by_me",
        "reviews_for_me" => "reviews_for_me",
        _ => "all",
    };
    let mut unavailable = false;
    let (rows, next, kind) = match active {
        "mr_my" | "mr_search" | "reviews" => {
            let (rows, next) = if active == "mr_my" && mr_scope == "all" {
                all_my_mrs(api, page, &query, &filter, &prefs).await?
            } else {
                let scope = if active == "reviews" {
                    "reviews_for_me"
                } else {
                    mr_scope
                };
                reply_rows(merge_requests(api, scope, page, &query, &filter, "", false).await?)
            };
            (rows, next, "mr")
        }
        "issue_search" if !query.is_empty() => {
            let mut params = vec![("scope", "issues"), ("search", query.as_str())];
            if filter != "all" {
                params.push(("state", &filter));
            }
            let reply = match rest_list(api, "search", page, "40", &params).await {
                Ok(reply) => Ok(reply),
                Err(_) => {
                    rest_list(
                        api,
                        "issues",
                        page,
                        "40",
                        &[("scope", "all"), ("search", &query), ("state", &filter)],
                    )
                    .await
                }
            };
            unavailable = reply.is_err();
            let (rows, next) = reply.map(reply_rows).unwrap_or_default();
            (rows, next, "issue")
        }
        "pipeline_my" => (recent_pipelines(api).await?, String::new(), "pipeline"),
        "commits_my" | "event_my" => {
            let (rows, next) = activity(api, active == "commits_my", page).await?;
            (
                rows,
                next,
                if active == "commits_my" {
                    "commit"
                } else {
                    "event"
                },
            )
        }
        "group-epics" => {
            let result = epics(
                api,
                &scope["parent"]["item"],
                &query,
                page,
                &filter,
                command == "epic_search",
            )
            .await?;
            (result.0, result.1, "epic")
        }
        _ => {
            let (path, params, kind) = list_route(active, &filter, &query, &scope, &prefs)?;
            let reply = rest_list(api, &path, page, "40", &params).await;
            let (mut rows, next) = if active == "issue_search" && reply.is_err() {
                // Some GitLab.com instances disable the global list. Keep search and the project picker available.
                unavailable = true;
                (Vec::new(), String::new())
            } else {
                reply_rows(reply?)
            };
            if kind == "todo" {
                rows = filter_todos(rows, &prefs);
            }
            let parent = &scope["parent"]["item"];
            if kind == "pipeline" || kind == "job" {
                let project = if kind == "pipeline" {
                    &parent["id"]
                } else {
                    &parent["project_id"]
                };
                for row in &mut rows {
                    row["project_id"] = project.clone();
                    row["project_name"] = json!(text(parent, "name"));
                }
            }
            if kind == "issue" || kind == "mr" {
                if let Some(project) = number(parent, "id") {
                    for row in &mut rows {
                        if row["project_id"].is_null() {
                            row["project_id"] = json!(project);
                        }
                    }
                }
            }
            if matches!(kind, "commit" | "branch") {
                for row in &mut rows {
                    if let Some(link) = item_link(api, "project", parent) {
                        let raw = if kind == "commit" && sha(text(row, "id")) {
                            format!("{link}/-/commit/{}", text(row, "id"))
                        } else {
                            text(&row["commit"], "web_url").to_owned()
                        };
                        if api.validate_web(&raw).is_ok() {
                            row["web_url"] = json!(raw);
                        }
                    }
                }
            }
            (rows, next, kind)
        }
    };
    let mut view = View::new(state);
    if scope.is_object() {
        view.global("Back", "back", Value::Null);
    }
    if active == "issue_search" {
        view.global(
            "Search within a Project",
            "issue-project-picker",
            Value::Null,
        );
    }
    if active == "todos" && !rows.is_empty() {
        view.global("Mark All as Done", "done-all", Value::Null);
    }
    if matches!(
        active,
        "issue_search" | "project-issues" | "mr_search" | "mr_my" | "group-epics" | "project-mrs"
    ) {
        for (value, label) in [
            ("opened", "Show Open"),
            ("closed", "Show Closed"),
            ("all", "Show All States"),
        ] {
            if filter != value {
                view.global(label, "state-filter", json!(value));
            }
        }
        if kind == "mr" && filter != "merged" {
            view.global("Show Merged", "state-filter", json!("merged"));
        }
    }
    if active == "mr_my" {
        for (value, label) in [
            ("all", "All My Merge Requests"),
            ("assigned_to_me", "Assigned to Me"),
            ("created_by_me", "Created by Me"),
            ("reviews_for_me", "Reviews for Me"),
        ] {
            if mr_scope != value {
                view.global(label, "scope-filter", json!(value));
            }
        }
    }
    let mut nodes = vec![];
    let mut section = String::new();
    let mut children = vec![];
    let show_group = prefs["showRepositoryGroupName"].as_bool().unwrap_or(true);
    for item in rows {
        let label = display(&item, kind);
        let secondary = subtitle(&item, kind, show_group);
        let next_section = text(&item, "port_section");
        if section != next_section && !children.is_empty() {
            nodes.push(ui::node(
                "List.Section",
                json!({"title":section}),
                std::mem::take(&mut children),
            ));
        }
        section = next_section.into();
        let row = match active {
            "issue_create" | "mr_create" => view.row(&label, &secondary, "choose-create", item),
            "epics" | "epic_search" => view.row(&label, &secondary, "epic-group", item),
            "issue-projects" => view.row(&label, &secondary, "issue-project", item),
            _ => view.row(
                &label,
                &secondary,
                "select",
                json!({"kind":kind,"item":item}),
            ),
        };
        if section.is_empty() {
            nodes.push(row);
        } else {
            children.push(row);
        }
    }
    if !children.is_empty() {
        nodes.push(ui::node("List.Section", json!({"title":section}), children));
    }
    if unavailable {
        nodes.push(ui::node(
            "List.EmptyView",
            json!({"title":"Global issue search is unavailable",
            "description":"Search within a project from the action panel."}),
            vec![],
        ));
    }
    let placeholder = match active {
        "epics" => Some("Choose a group to browse its epics"),
        "epic_search" => Some("Choose a group to search epics you created"),
        "issue_create" | "mr_create" | "issue-projects" => Some("Search projects"),
        "notes" | "todos" | "pipeline_my" | "event_my" | "commits_my" | "project-commits"
        | "project-pipelines" | "jobs" => None,
        _ => Some("Search GitLab"),
    };
    Ok(view.list(
        title(active),
        placeholder.map(|label| (query.as_str(), label)),
        nodes,
        &next,
    ))
}

fn list_route<'a>(
    command: &str,
    filter: &'a str,
    query: &'a str,
    scope: &Value,
    prefs: &Value,
) -> Result<(String, Vec<(&'a str, &'a str)>, &'static str), String> {
    let mut params = Vec::new();
    let parent = &scope["parent"]["item"];
    let parent_kind = text(&scope["parent"], "kind");
    let id = || number(parent, "id").ok_or("Choose a GitLab project or group first.");
    let (path, kind) = match command {
        "issue_my" => {
            params.extend([("scope", "assigned_to_me"), ("state", "opened")]);
            ("issues".into(), "issue")
        }
        "issue_search" => {
            params.extend([("scope", "all"), ("state", filter)]);
            ("issues".into(), "issue")
        }
        "user_search" => {
            params.push(("active", "true"));
            ("users".into(), "user")
        }
        "todos" => {
            params.push(("state", "pending"));
            ("todos".into(), "todo")
        }
        "project_search" | "project_starred" | "issue_create" | "mr_create" | "issue-projects" => {
            if command == "project_starred" {
                params.push(("starred", "true"));
            }
            if matches!(command, "issue_create" | "mr_create" | "issue-projects") {
                params.extend([("membership", "true"), ("archived", "false")]);
            }
            if command == "project_search" && prefs["active"] == true {
                params.push(("archived", "false"));
            }
            ("projects".into(), "project")
        }
        "group_search" | "group_my" | "epics" | "epic_search" => {
            if command != "group_search" {
                params.push(("min_access_level", "10"));
            }
            if command == "group_my" && prefs["flatlist"] != true {
                params.push(("top_level_only", "true"));
            }
            ("groups".into(), "group")
        }
        "group-projects" => (format!("groups/{}/projects", id()?), "project"),
        "project-issues" => {
            params.push(("state", filter));
            (format!("projects/{}/issues", id()?), "issue")
        }
        "project-mrs" => {
            params.push(("state", filter));
            (format!("projects/{}/merge_requests", id()?), "mr")
        }
        "branches" => (format!("projects/{}/repository/branches", id()?), "branch"),
        "project-commits" => (format!("projects/{}/repository/commits", id()?), "commit"),
        "project-pipelines" => (format!("projects/{}/pipelines", id()?), "pipeline"),
        "jobs" => {
            let project = number(parent, "project_id").ok_or("Invalid project ID.")?;
            (
                format!("projects/{project}/pipelines/{}/jobs", id()?),
                "job",
            )
        }
        "notes" => {
            let path = selected_path(parent_kind, parent)?;
            (
                format!(
                    "{}/notes",
                    path.strip_prefix("api/v4/").ok_or("Invalid notes path.")?
                ),
                "note",
            )
        }
        _ => return Err("Unsupported GitLab view.".into()),
    };
    if !query.is_empty()
        && matches!(
            kind,
            "issue" | "project" | "group" | "user" | "mr" | "branch"
        )
    {
        params.push(("search", query));
    }
    Ok((path, params, kind))
}

async fn epics(
    api: &Api<'_>,
    group: &Value,
    query: &str,
    page: &str,
    state: &str,
    authored: bool,
) -> Result<(Vec<Value>, String), String> {
    let group_id = number(group, "id").ok_or("Choose a GitLab group.")?;
    let path = text(group, "full_path");
    let author = if authored {
        let user = api.get(&format!("{API}/user"), &[]).await?.data;
        Some(required(&user, "username", 128)?.to_owned())
    } else {
        None
    };
    // Older self-managed instances still expose epics through REST.
    if !page.starts_with("cursor:") {
        let mut params = vec![
            ("state", state),
            ("search", query),
            ("include_descendant_groups", "true"),
        ];
        if let Some(author) = author.as_deref() {
            params.push(("author_username", author));
        }
        if let Ok(reply) = rest_list(
            api,
            &format!("groups/{group_id}/epics"),
            page,
            "40",
            &params,
        )
        .await
        {
            return Ok(reply_rows(reply));
        }
    }
    let graph = "query TezbarEpics($path: ID!, $after: String, $search: String, $author: String) {
        group(fullPath: $path) {
            workItems(types: [EPIC], first: 40, after: $after, search: $search, authorUsername: $author, includeDescendants: true) {
                nodes { iid title state description webUrl }
                pageInfo { hasNextPage endCursor }
            }
        }
    }";
    let reply = api
        .graphql(
            graph,
            json!({"path":path,"after":page.strip_prefix("cursor:"),
        "search":(!query.is_empty()).then_some(query),"author":author}),
        )
        .await?;
    let connection = &reply["group"]["workItems"];
    if !connection.is_object() {
        return Err("The selected group does not expose the epics feature.".into());
    }
    let mut rows = array(connection, "nodes").to_vec();
    for row in &mut rows {
        row["web_url"] = row["webUrl"].clone();
    }
    rows.retain(|row| {
        state == "all"
            || text(row, "state").eq_ignore_ascii_case(state)
            || (state == "opened" && text(row, "state").eq_ignore_ascii_case("open"))
    });
    let next = text(&connection["pageInfo"], "endCursor");
    Ok((
        rows,
        if connection["pageInfo"]["hasNextPage"] == true && !next.is_empty() {
            format!("cursor:{next}")
        } else {
            String::new()
        },
    ))
}

async fn recent_pipelines(api: &Api<'_>) -> Result<Vec<Value>, String> {
    let projects = rest_list(
        api,
        "projects",
        "",
        "20",
        &[
            ("membership", "true"),
            ("archived", "false"),
            ("order_by", "last_activity_at"),
            ("min_access_level", "20"),
        ],
    )
    .await?
    .data;
    let requests = projects
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|project| {
            let id = number(project, "id")?;
            Some(async move {
                let mut reply = rest_list(
                    api,
                    &format!("projects/{id}/pipelines"),
                    "",
                    "5",
                    &[("order_by", "updated_at")],
                )
                .await?;
                let rows = reply
                    .data
                    .as_array_mut()
                    .ok_or("Invalid pipeline response.")?;
                for row in rows {
                    row["project_id"] = json!(id);
                    row["project_name"] = project["name"].clone();
                    row["port_section"] = project["path_with_namespace"].clone();
                }
                Ok::<_, String>(reply_rows(reply).0)
            })
        });
    let mut rows = vec![];
    let mut successful = 0;
    for result in futures_util::future::join_all(requests).await {
        if let Ok(mut projects) = result {
            rows.append(&mut projects);
            successful += 1;
        }
    }
    if successful == 0 && projects.as_array().is_some_and(|p| !p.is_empty()) {
        return Err("GitLab could not list pipelines for the recent projects.".into());
    }
    Ok(rows)
}

fn sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn web_path(link: &str, tail: &[&str]) -> Option<String> {
    let mut url = url::Url::parse(link).ok()?;
    {
        let mut path = url.path_segments_mut().ok()?;
        for segment in tail {
            if segment.is_empty() || matches!(*segment, "." | "..") {
                return None;
            }
            path.push(segment);
        }
    }
    Some(url.into())
}

async fn activity(
    api: &Api<'_>,
    commits: bool,
    page: &str,
) -> Result<(Vec<Value>, String), String> {
    let params = if commits {
        vec![("action", "pushed")]
    } else {
        vec![]
    };
    let (events, next) = reply_rows(rest_list(api, "events", page, "20", &params).await?);
    let ids: HashSet<_> = events
        .iter()
        .filter_map(|event| number(event, "project_id"))
        .collect();
    let requests = ids.into_iter().map(|id| async move {
        let result = api.get(&format!("{API}/projects/{id}"), &[]).await.ok();
        (
            id,
            result.and_then(|r| {
                item_link(api, "project", &r.data)
                    .map(|url| (url, text(&r.data, "name").to_owned()))
            }),
        )
    });
    let projects: HashMap<_, _> = futures_util::future::join_all(requests)
        .await
        .into_iter()
        .filter_map(|(id, project)| project.map(|project| (id, project)))
        .collect();
    let requests = events.into_iter().map(|mut event| {
        let projects = &projects;
        async move {
            let Some(id) = number(&event,"project_id") else {return if commits {vec![]} else {vec![event]};};
            let Some((link,name)) = projects.get(&id) else {return if commits {vec![]} else {vec![event]};};
            let push = &event["push_data"];
            let to = text(push,"commit_to");
            let from = text(push,"commit_from");
            if !commits {
                let target = number(&event,"target_iid").map(|iid|iid.to_string()).unwrap_or_default();
                let url = match text(&event,"target_type") {
                    "Issue" => web_path(link,&["-","issues",&target]),
                    "MergeRequest" => web_path(link,&["-","merge_requests",&target]),
                    _ if sha(to) => web_path(link,&["-","commit",to]),
                    _ => None,
                }.unwrap_or_else(||link.clone());
                event["web_url"] = json!(url);
                return vec![event];
            }
            if !sha(to) || !matches!(text(&event,"action_name"),"pushed to"|"pushed new") {return vec![];}
            let mut rows = Vec::new();
            if sha(from) && from != to && !from.bytes().all(|b| b == b'0') {
                let compare = api.get(&format!("{API}/projects/{id}/repository/compare"),&[("from",from),("to",to),("straight","true")]).await;
                if let Ok(reply) = compare {rows.extend(array(&reply.data,"commits").iter().take(50).cloned());}
            }
            if rows.is_empty() {
                rows.push(json!({"id":to,"short_id":&to[..8],"title":text(push,"commit_title"),"created_at":event["created_at"]}));
            }
            for row in &mut rows {
                row["project_name"] = json!(name);
                if sha(text(row,"id")) {
                    row["web_url"] = json!(web_path(link,&["-","commit",text(row,"id")]));
                }
            }
            rows
        }
    });
    let mut seen = HashSet::new();
    let rows = futures_util::future::join_all(requests)
        .await
        .into_iter()
        .flatten()
        .filter(|row| {
            !commits || seen.insert((text(row, "web_url").to_owned(), text(row, "id").to_owned()))
        })
        .take(100)
        .collect();
    Ok((rows, next))
}

fn checkbox(id: &str, title: &str) -> Value {
    ui::node(
        "Form.Checkbox",
        json!({"id":id,"title":title,"label":title,"defaultValue":false}),
        vec![],
    )
}

async fn create_form(api: &Api<'_>, command: &str, state: &mut Value) -> CoreResult {
    let project = &state["createProject"];
    let project_id = number(project, "id").ok_or("Choose a project.")?;
    let name = text(project, "path_with_namespace").to_owned();
    let merge = command == "mr_create";
    let mut fields = vec![
        ui::input("title", "Title", "", true),
        ui::field("description", "Description", "", "Form.TextArea", false),
        ui::input("labels", "Labels (comma-separated)", "", false),
        ui::input("assignees", "Assignee IDs (comma-separated)", "", false),
        ui::input("milestone", "Milestone ID (optional)", "", false),
    ];
    if merge {
        let branches = rest_list(
            api,
            &format!("projects/{project_id}/repository/branches"),
            "",
            "50",
            &[],
        )
        .await?
        .data;
        let branch_names: Vec<_> = branches
            .as_array()
            .into_iter()
            .flatten()
            .map(|branch| text(branch, "name"))
            .filter(|name| !name.is_empty())
            .collect();
        // Free text allows exact branches beyond the first page.
        let default = text(project, "default_branch");
        fields.push(ui::input("source", "Source Branch", "", true));
        fields.push(ui::input("target", "Target Branch", default, true));
        if !branch_names.is_empty() {
            let names = branch_names
                .iter()
                .take(12)
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            fields.push(ui::node(
                "Form.Description",
                json!({"text":format!("Recent branch choices: {names}")}),
                vec![],
            ));
        }
        fields.push(ui::input(
            "reviewers",
            "Reviewer IDs (comma-separated)",
            "",
            false,
        ));
        fields.push(checkbox("removeSource", "Remove Source Branch on Merge"));
        fields.push(checkbox("squash", "Squash Commits on Merge"));
    } else {
        fields.push(checkbox("confidential", "Confidential Issue"));
    }
    Ok(View::new(state).form(
        &format!("{} in {name}", title(command)),
        fields,
        title(command),
        "submit-create",
    ))
}

fn numeric_list(values: &Value, field: &str) -> Result<Vec<u64>, String> {
    text(values, field)
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .take(30)
        .map(|v| {
            v.parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("Enter numeric {field} IDs."))
        })
        .collect()
}

async fn create(api: &Api<'_>, command: &str, values: &Value, state: &mut Value) -> CoreResult {
    let project = number(&state["createProject"], "id").ok_or("Choose a project.")?;
    let title = required(values, "title", 255)?;
    let merge = command == "mr_create";
    let description = text(values, "description");
    let labels = text(values, "labels").trim();
    if description.len() > 64_000 || labels.len() > 2000 {
        return Err("Check the description and labels length.".into());
    }
    let assignees = numeric_list(values, "assignees")?;
    let mut body = json!({"title":title,"description":description,"labels":labels});
    if !assignees.is_empty() {
        body["assignee_ids"] = json!(assignees);
    }
    if !text(values, "milestone").trim().is_empty() {
        body["milestone_id"] =
            json!(number(values, "milestone").ok_or("Enter a numeric milestone ID.")?);
    }
    let endpoint = if merge {
        let source = required(values, "source", 1024)?;
        let target = required(values, "target", 1024)?;
        if source == target {
            return Err("Choose two different branches.".into());
        }
        body["source_branch"] = json!(source);
        body["target_branch"] = json!(target);
        let reviewers = numeric_list(values, "reviewers")?;
        if !reviewers.is_empty() {
            body["reviewer_ids"] = json!(reviewers);
        }
        if values["removeSource"] == true {
            body["remove_source_branch"] = json!(true);
        }
        if values["squash"] == true {
            body["squash"] = json!(true);
        }
        "merge_requests"
    } else {
        body["confidential"] = json!(values["confidential"] == true);
        "issues"
    };
    let mut created = api
        .write(
            Method::POST,
            &format!("{API}/projects/{project}/{endpoint}"),
            &[],
            body,
        )
        .await?;
    state["createProject"] = Value::Null;
    if created.is_object() && created["project_id"].is_null() {
        created["project_id"] = json!(project);
    }
    let label = if merge {
        "Merge request created"
    } else {
        "Issue created"
    };
    let kind = if merge { "mr" } else { "issue" };
    if created.is_object() {
        state["selected"] = json!({"kind":kind,"item":created});
        return Ok(ui::toast(detail(api, state).await?, true, label, ""));
    }
    let mut view = View::new(state);
    view.global("Create Another", "refresh", Value::Null);
    Ok(ui::toast(
        view.detail(label, "GitLab accepted the request.", false),
        true,
        label,
        "",
    ))
}

async fn status_form(api: &Api<'_>, state: &mut Value) -> CoreResult {
    let reply = api.get(&format!("{API}/user/status"), &[]).await?.data;
    let intervals: Vec<_> = [
        ("never", "Keep until cleared"),
        ("30_minutes", "30 minutes"),
        ("3_hours", "3 hours"),
        ("8_hours", "8 hours"),
        ("1_day", "1 day"),
        ("3_days", "3 days"),
        ("7_days", "7 days"),
        ("30_days", "30 days"),
    ]
    .into_iter()
    .map(|(id, title)| (id.into(), title.into()))
    .collect();
    let mut view = View::new(state);
    view.global("Clear Status", "clear-status", Value::Null);
    view.global("Configure Account", "setup", Value::Null);
    Ok(view.form(
        "GitLab Status",
        vec![
            ui::input("message", "Status Message", text(&reply, "message"), false),
            ui::input("emoji", "Emoji Name", text(&reply, "emoji"), false),
            ui::dropdown("expires", "Clear Status After", "never", &intervals),
        ],
        "Save Status",
        "set-status",
    ))
}

async fn change_status(
    api: &Api<'_>,
    ctx: &ExtensionContext,
    verb: &str,
    values: &Value,
    state: &mut Value,
) -> CoreResult {
    let body = if verb == "clear-status" {
        if !confirm(
            ctx,
            "Clear GitLab status?",
            "This clears your current profile status.",
        )
        .await?
        {
            return Ok(sdk::unchanged());
        }
        json!({})
    } else {
        let message = text(values, "message").trim();
        let emoji = text(values, "emoji").trim().trim_matches(':');
        if message.chars().count() > 100
            || emoji.len() > 80
            || !emoji
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-+".contains(&b))
        {
            return Err("Enter a status of up to 100 characters and an emoji name.".into());
        }
        let mut status = json!({"message":message});
        if !emoji.is_empty() {
            status["emoji"] = json!(emoji);
        }
        let expires = text(values, "expires");
        if matches!(
            expires,
            "30_minutes" | "3_hours" | "8_hours" | "1_day" | "3_days" | "7_days" | "30_days"
        ) {
            status["clear_status_after"] = json!(expires);
        }
        status
    };
    api.write(Method::PUT, &format!("{API}/user/status"), &[], body)
        .await?;
    let mut view = View::new(state);
    view.global("Edit Status", "refresh", Value::Null);
    view.global("Configure Account", "setup", Value::Null);
    Ok(ui::toast(
        view.detail("GitLab Status", "Your status was updated.", false),
        true,
        "Status updated",
        "",
    ))
}

async fn mutation(
    api: &Api<'_>,
    ctx: &ExtensionContext,
    command: &str,
    verb: &str,
    state: &mut Value,
) -> CoreResult {
    let selection = &state["selected"];
    let item = &selection["item"];
    let kind = text(selection, "kind");
    let rest = || selected_path(kind, item);
    let (title, method, path, body) = match verb {
        "done-all" => (
            "Mark all GitLab Todos as done",
            Method::POST,
            format!("{API}/todos/mark_as_done"),
            Value::Null,
        ),
        "done" => {
            let id = number(item, "id").ok_or("Select a todo first.")?;
            (
                "Mark Todo as done",
                Method::POST,
                format!("{API}/todos/{id}/mark_as_done"),
                Value::Null,
            )
        }
        "close" | "reopen" => (
            "Change GitLab item state",
            Method::PUT,
            rest()?,
            json!({"state_event":verb}),
        ),
        "merge" if sha(text(item, "sha")) => (
            "Merge GitLab merge request",
            Method::PUT,
            format!("{}/merge", rest()?),
            json!({"sha":item["sha"]}),
        ),
        "approve" if sha(text(item, "sha")) => (
            "Approve merge request",
            Method::POST,
            format!("{}/approve", rest()?),
            json!({"sha":item["sha"]}),
        ),
        "unapprove" => (
            "Remove GitLab approval",
            Method::POST,
            format!("{}/unapprove", rest()?),
            Value::Null,
        ),
        "add-todo" => (
            "Add GitLab Todo",
            Method::POST,
            format!("{}/todo", rest()?),
            Value::Null,
        ),
        "star" | "unstar" => (
            "Change GitLab project star",
            Method::POST,
            format!("{}/{verb}", rest()?),
            Value::Null,
        ),
        "cancel-pipeline" => (
            "Cancel GitLab pipeline",
            Method::POST,
            format!("{}/cancel", rest()?),
            Value::Null,
        ),
        "retry-pipeline" => (
            "Retry GitLab pipeline",
            Method::POST,
            format!("{}/retry", rest()?),
            Value::Null,
        ),
        _ => return Err("The selected change is unavailable.".into()),
    };
    if matches!(
        verb,
        "done-all" | "close" | "merge" | "cancel-pipeline" | "retry-pipeline" | "approve"
    ) && !confirm(ctx, &format!("{title}?"), &display(item, kind)).await?
    {
        return Ok(sdk::unchanged());
    }
    api.write(method, &path, &[], body).await?;
    let after = async {
        if matches!(verb, "done" | "done-all") {
            state["selected"] = Value::Null;
            state["page"] = Value::Null;
            list(api, command, state).await
        } else {
            state["selected"] = fresh(api, &state["selected"]).await?;
            detail(api, state).await
        }
    }
    .await;
    Ok(match after {
        Ok(reply) => ui::toast(reply, true, "GitLab updated", ""),
        Err(_) => {
            let mut view = View::new(state);
            view.global("Refresh", "refresh", Value::Null);
            ui::toast(
                view.detail(
                    "GitLab Updated",
                    "GitLab accepted the change. Refresh to load the current state.",
                    false,
                ),
                true,
                "GitLab updated",
                "",
            )
        }
    })
}
