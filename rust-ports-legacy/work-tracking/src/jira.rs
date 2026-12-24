use crate::{
    api::{self, Api},
    array, confirm, copy, host, open, required, sdk, text,
    ui::{self, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &[
    "create-issue",
    "open-issues",
    "reported-issues",
    "watched-issues",
    "active-sprints",
    "my-filters",
    "recently-updated-issues",
    "search-issues",
    "open-from-clipboard",
];
const FIELDS: &str = "summary,description,status,issuetype,priority,project,assignee,reporter,updated,watches,parent,subtasks,attachment";
const API: &str = "rest/api/3";

fn title(command: &str) -> &str {
    match command {
        "create-issue" => "Create Issue",
        "open-issues" => "Open Issues",
        "reported-issues" => "Reported Issues",
        "watched-issues" => "Watched Issues",
        "active-sprints" => "Active Sprints",
        "my-filters" => "My Filters",
        "recently-updated-issues" => "Recently Updated Issues",
        "search-issues" => "Search Issues",
        _ => "Open Issue from Clipboard",
    }
}

pub fn issue_key(key: &str) -> bool {
    key.rsplit_once('-').is_some_and(|(project, id)| {
        project_key(project)
            && !id.is_empty()
            && id.len() <= 15
            && id.bytes().all(|c| c.is_ascii_digit())
    })
}

fn project_key(key: &str) -> bool {
    (2..=40).contains(&key.len())
        && key.as_bytes()[0].is_ascii_alphabetic()
        && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

async fn clipboard_key(ctx: &ExtensionContext) -> Result<String, String> {
    let value = host(ctx, "host.clipboard.read", json!({"format":"text"})).await?;
    let key = value
        .as_str()
        .unwrap_or_else(|| text(&value, "text"))
        .trim();
    if !issue_key(key) {
        return Err("Copy a Jira issue key such as TEAM-123 to the clipboard.".into());
    }
    Ok(key.to_ascii_uppercase())
}

pub async fn open_clipboard(ctx: &ExtensionContext, state: &Value) -> CoreResult {
    let base = api::site_url(text(&state["prefs"], "baseUrl"))?;
    let key = clipboard_key(ctx).await?;
    let url = base
        .join(&format!("browse/{key}"))
        .map_err(|_| "Invalid Jira issue URL.")?;
    open(ctx, url.as_str()).await?;
    Ok(sdk::no_view("Opened Jira issue."))
}

fn quote(query: &str) -> String {
    format!("\"{}\"", query.replace('\\', "\\\\").replace('"', "\\\""))
}

fn jql(command: &str, state: &Value) -> String {
    let project = state["scope"].as_str().filter(|key| project_key(key));
    let restrict = |condition: &str| match project {
        Some(project) => format!(
            "project = {} AND ({condition}) ORDER BY updated DESC",
            quote(project)
        ),
        None => format!("{condition} ORDER BY updated DESC"),
    };
    match command {
        "open-issues" => restrict("assignee = currentUser() AND statusCategory != Done"),
        "reported-issues" => restrict("reporter = currentUser()"),
        "watched-issues" => restrict("watcher = currentUser()"),
        "active-sprints" => restrict("sprint in openSprints()"),
        "recently-updated-issues" => restrict("updated >= -1w"),
        "my-filters" => text(&state["filter"], "jql").into(),
        _ => {
            let query = text(state, "query").trim();
            if let Some(jql) = query
                .strip_prefix("jql:")
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                return jql.into();
            }
            if query.is_empty() {
                return if project.is_some() {
                    restrict("project IS NOT EMPTY")
                } else {
                    restrict("created >= -30d")
                };
            }
            let key = if issue_key(query) {
                Some(query.to_ascii_uppercase())
            } else {
                project
                    .filter(|_| query.bytes().all(|c| c.is_ascii_digit()))
                    .map(|key| format!("{key}-{query}"))
            };
            let term = quote(query);
            let mut condition = format!("text ~ {term}");
            if project_key(query) {
                condition.push_str(&format!(" OR project = {term}"));
            }
            if let Some(key) = key {
                condition.push_str(&format!(" OR issuekey = {}", quote(&key)));
            }
            restrict(&condition)
        }
    }
}

async fn projects(api: &Api<'_>, search: &str, page: &str) -> Result<Value, String> {
    let start = page.parse::<u32>().unwrap_or(0).to_string();
    Ok(api
        .get(
            &format!("{API}/project/search"),
            &[("query", search), ("maxResults", "50"), ("startAt", &start)],
        )
        .await?
        .data)
}

fn next_offset(data: &Value, current: &str) -> String {
    let len = array(data, "values").len() as u64;
    let next = current.parse::<u64>().unwrap_or(0) + len;
    if len == 0
        || data["isLast"] == true
        || data["total"].as_u64().is_some_and(|total| next >= total)
    {
        String::new()
    } else {
        next.to_string()
    }
}

async fn search(
    api: &Api<'_>,
    jql: &str,
    page: &str,
    sprint_fields: &[String],
) -> Result<Value, String> {
    let mut fields: Vec<_> = FIELDS.split(',').map(str::to_owned).collect();
    fields.extend_from_slice(sprint_fields);
    let mut request = json!({"jql":jql,"fields":fields,"maxResults":40});
    if !page.is_empty() {
        request["nextPageToken"] = json!(page);
    }
    api.write(Method::POST, &format!("{API}/search/jql"), &[], request)
        .await
}

async fn issue(api: &Api<'_>, key: &str) -> Result<Value, String> {
    if !issue_key(key) {
        return Err("Invalid Jira issue key.".into());
    }
    Ok(api
        .get(&format!("{API}/issue/{key}"), &[("fields", FIELDS)])
        .await?
        .data)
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
        "back" => {
            if !state["createType"].is_null() {
                state["createType"] = Value::Null;
            } else if !state["createProject"].is_null() {
                state["createProject"] = Value::Null;
                state["page"] = Value::Null;
            } else if state["form"].as_str().is_some() {
                state["form"] = Value::Null;
            } else if !state["subview"].is_null() {
                state["subview"] = Value::Null;
            } else if !state["previousIssue"].is_null() {
                state["selected"] = state["previousIssue"]["selected"].clone();
                state["previousIssue"] = state["previousIssue"]["previous"].clone();
                state["subview"] = json!("related");
            } else if !state["selected"].is_null() {
                state["selected"] = Value::Null;
            } else if command == "my-filters" {
                state["filter"] = Value::Null;
                state["page"] = Value::Null;
            }
        }
        "project-picker" => {
            state["picker"] = json!(true);
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        "choose-project" => {
            state["picker"] = Value::Null;
            if command == "create-issue" {
                state["createProject"] = data.clone();
            } else {
                state["scope"] = data.clone();
            }
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        "choose-filter" => {
            state["filter"] = data.clone();
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        "select-issue" => {
            let issue = issue(api, data.as_str().unwrap_or_default()).await?;
            if state["subview"] == "related" {
                state["previousIssue"] =
                    json!({"selected":state["selected"],"previous":state["previousIssue"]});
            }
            state["selected"] = issue;
            state["subview"] = Value::Null;
        }
        "browse" => {
            open(ctx, &api.validate_web(data.as_str().unwrap_or_default())?).await?;
            return Ok(sdk::unchanged());
        }
        "copy" => return copy(ctx, data.as_str().unwrap_or_default()).await,
        "subview" => state["subview"] = data.clone(),
        "issue-form" => state["form"] = data.clone(),
        "find-assignee" => {
            let key = issue_key_in(state)?;
            let query = required(values, "user", 200)?;
            let users = api
                .get(
                    &format!("{API}/user/assignable/search"),
                    &[("issueKey", key), ("query", query), ("maxResults", "50")],
                )
                .await?
                .data;
            state["assignees"] = users;
            state["form"] = json!("assignees");
        }
        "new-issue" => {
            if let Some(project) = data.as_str().filter(|project| project_key(project)) {
                state["createProject"] = json!(project);
            }
        }
        "choose-type" => state["createType"] = data.clone(),
        "change-type" => state["createType"] = Value::Null,
        "create" => return create_issue(api, ctx, values, state).await,
        "apply" => return mutate(api, ctx, command, values, state).await,
        "assign-self" | "unassign" | "watch" | "unwatch" => {
            let key = issue_key_in(state)?.to_owned();
            let path = format!("{API}/issue/{key}");
            let me = api.get(&format!("{API}/myself"), &[]).await?.data;
            let user = required(&me, "accountId", 128)?;
            match verb {
                "assign-self" => {
                    api.write(
                        Method::PUT,
                        &format!("{path}/assignee"),
                        &[],
                        json!({"accountId":user}),
                    )
                    .await?;
                }
                "unassign" => {
                    api.write(
                        Method::PUT,
                        &format!("{path}/assignee"),
                        &[],
                        json!({"accountId":null}),
                    )
                    .await?;
                }
                "watch" => {
                    api.write(Method::POST, &format!("{path}/watchers"), &[], json!(user))
                        .await?;
                }
                _ => {
                    api.write(
                        Method::DELETE,
                        &format!("{path}/watchers"),
                        &[("accountId", user)],
                        Value::Null,
                    )
                    .await?;
                }
            }
            return changed(api, command, &key, state).await;
        }
        "refresh" => {
            if let Ok(key) = issue_key_in(state) {
                state["selected"] = issue(api, key).await?;
            }
        }
        _ => {}
    }
    if command == "open-from-clipboard" && state["selected"].is_null() {
        let key = clipboard_key(ctx).await?;
        state["selected"] = issue(api, &key).await?;
    }
    if !state["createProject"].is_null() {
        return if state["createType"].is_string() {
            create_form(api, state).await
        } else {
            type_list(api, state).await
        };
    }
    if !state["selected"].is_null() {
        return issue_screen(api, command, state).await;
    }
    if command == "create-issue"
        || state["picker"] == true
        || (command == "active-sprints" && state["scope"].is_null())
    {
        return project_list(api, command, state).await;
    }
    if command == "my-filters" && state["filter"].is_null() {
        return filter_list(api, state).await;
    }
    issues(api, command, state).await
}

async fn project_list(api: &Api<'_>, command: &str, state: &mut Value) -> CoreResult {
    let query = text(state, "query").to_owned();
    let page = text(state, "page");
    let data = projects(api, &query, page).await?;
    let next = next_offset(&data, page);
    let mut view = View::new(state);
    if command != "create-issue" {
        view.global("All Projects", "choose-project", json!(""));
    }
    let rows = array(&data, "values")
        .iter()
        .filter_map(|project| {
            let key = text(project, "key");
            project_key(key)
                .then(|| view.row(text(project, "name"), key, "choose-project", json!(key)))
        })
        .collect();
    Ok(view.list(
        "Choose a Jira Project",
        Some((&query, "Search projects")),
        rows,
        &next,
    ))
}

async fn filter_list(api: &Api<'_>, state: &mut Value) -> CoreResult {
    let query = text(state, "query").to_owned();
    let favourite = state["prefs"]["sortByFavourite"] == true;
    let data = api
        .get(
            &format!("{API}/filter/my"),
            &[("includeFavourites", "true"), ("expand", "jql")],
        )
        .await?
        .data;
    let mut filters = data
        .as_array()
        .ok_or("Jira returned an unexpected saved filter response.")?
        .clone();
    if favourite {
        filters.sort_by_key(|filter| filter["favourite"] != true);
    }
    let needle = query.to_lowercase();
    let mut view = View::new(state);
    let rows = filters
        .iter()
        .filter(|f| !text(f, "jql").is_empty() && text(f, "name").to_lowercase().contains(&needle))
        .take(100)
        .map(|f| {
            view.row(
                text(f, "name"),
                "",
                "choose-filter",
                json!({"name":f["name"],"jql":f["jql"]}),
            )
        })
        .collect();
    Ok(view.list(
        "My Filters",
        Some((&query, "Search saved filters")),
        rows,
        "",
    ))
}

async fn issues(api: &Api<'_>, command: &str, state: &mut Value) -> CoreResult {
    let query = text(state, "query").to_owned();
    let mut sprint_fields = vec![];
    let sprint_sections = command == "open-issues"
        && [
            "showActiveSprintIssues",
            "showAllSprintsIssues",
            "showBacklogIssues",
        ]
        .iter()
        .any(|key| state["prefs"][key] == true);
    if sprint_sections {
        let fields = api.get(&format!("{API}/field"), &[]).await?.data;
        sprint_fields.extend(
            fields
                .as_array()
                .into_iter()
                .flatten()
                .filter(|field| {
                    text(&field["schema"], "custom") == "com.pyxis.greenhopper.jira:gh-sprint"
                })
                .map(|field| text(field, "id").to_owned())
                .take(25),
        );
    }
    let listing = search(
        api,
        &jql(command, state),
        text(state, "page"),
        &sprint_fields,
    )
    .await?;
    let next = text(&listing, "nextPageToken");
    let prefs = state["prefs"].clone();
    let mut name = title(command).to_owned();
    if command == "my-filters" {
        name = text(&state["filter"], "name").to_owned();
    }
    let mut view = View::new(state);
    if matches!(command, "open-issues" | "active-sprints" | "search-issues") {
        view.global("Choose Project", "project-picker", Value::Null);
    }
    if command == "my-filters" {
        view.global("Choose Filter", "back", Value::Null);
    }
    let mut sections: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut rows = vec![];
    for item in array(&listing, "issues") {
        let key = text(item, "key");
        if !issue_key(key) {
            continue;
        }
        let fields = &item["fields"];
        let summary = text(fields, "summary");
        let subtitle = format!("{key} | {}", text(&fields["status"], "name"));
        let row = view.row(summary, &subtitle, "select-issue", json!(key));
        if !sprint_fields.is_empty() {
            let sprints: Vec<_> = sprint_fields
                .iter()
                .flat_map(|name| {
                    let value = &fields[name];
                    value
                        .as_array()
                        .map(|values| values.iter().collect::<Vec<_>>())
                        .unwrap_or_else(|| {
                            if value.is_object() {
                                vec![value]
                            } else {
                                vec![]
                            }
                        })
                })
                .collect();
            let active = sprints
                .iter()
                .find(|s| text(s, "state").eq_ignore_ascii_case("active"));
            let section =
                if let Some(sprint) = active.filter(|_| prefs["showActiveSprintIssues"] == true) {
                    format!("Active Sprint | {}", text(sprint, "name"))
                } else if let Some(sprint) = sprints
                    .iter()
                    .find(|s| !text(s, "name").is_empty())
                    .filter(|_| prefs["showAllSprintsIssues"] == true)
                {
                    text(sprint, "name").to_owned()
                } else if sprints.is_empty() && prefs["showBacklogIssues"] == true {
                    "Backlog".into()
                } else {
                    "Open Issues".into()
                };
            sections.entry(section).or_default().push(row);
        } else {
            rows.push(row);
        }
    }
    rows.extend(
        sections
            .into_iter()
            .map(|(name, rows)| ui::node("List.Section", json!({"title":name}), rows)),
    );
    let search =
        (command == "search-issues").then_some((query.as_str(), "Search issue text, key, or jql:"));
    Ok(view.list(&name, search, rows, next))
}

fn issue_key_in(state: &Value) -> Result<&str, String> {
    let key = text(&state["selected"], "key");
    if issue_key(key) {
        Ok(key)
    } else {
        Err("Select a Jira issue first.".into())
    }
}

async fn issue_screen(api: &Api<'_>, command: &str, state: &mut Value) -> CoreResult {
    let item = state["selected"].clone();
    let fields = &item["fields"];
    let key = issue_key_in(state)?.to_owned();
    let path = format!("{API}/issue/{key}");
    let link = api.web(&format!("browse/{key}"))?;
    let summary = text(fields, "summary");
    if state["form"].is_string() {
        return mutation_form(api, state, &item, &path).await;
    }
    let subview = state["subview"].as_str().unwrap_or_default().to_owned();
    match subview.as_str() {
        "comments" => {
            let comments = api
                .get(
                    &format!("{path}/comment"),
                    &[("orderBy", "-created"), ("maxResults", "50")],
                )
                .await?
                .data;
            let body = array(&comments, "comments")
                .iter()
                .map(|c| {
                    format!(
                        "### {}\n\n{}",
                        ui::markdown(text(&c["author"], "displayName")),
                        ui::markdown(&ui::adf_text(&c["body"]))
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let mut view = View::new(state);
            view.global("Add Comment", "issue-form", json!("comment"));
            return Ok(view.detail(&format!("{key} Comments"), &body, true));
        }
        "related" => {
            let mut view = View::new(state);
            let rows = std::iter::once(&fields["parent"])
                .chain(array(fields, "subtasks"))
                .filter_map(|related| {
                    let related_key = text(related, "key");
                    issue_key(related_key).then(|| {
                        view.row(
                            related_key,
                            text(&related["fields"], "summary"),
                            "select-issue",
                            json!(related_key),
                        )
                    })
                })
                .collect();
            view.global("Back", "back", Value::Null);
            return Ok(view.list(&format!("{key} Related Issues"), None, rows, ""));
        }
        "attachments" => {
            let names = array(fields, "attachment")
                .iter()
                .map(|a| format!("- {}", ui::markdown(text(a, "filename"))))
                .collect::<Vec<_>>()
                .join("\n");
            let mut view = View::new(state);
            view.global("Open Attachments in Jira", "browse", json!(link));
            return Ok(view.detail(&format!("{key} Attachments"), &names, true));
        }
        _ => {}
    }
    let template = text(&state["prefs"], "branch_name").to_owned();
    let back = command != "open-from-clipboard" || !state["previousIssue"].is_null();
    let mut view = View::new(state);
    view.global("Open in Browser", "browse", json!(link));
    view.global("Copy Issue Key", "copy", json!(key));
    view.global("Copy Issue URL", "copy", json!(link));
    view.global("Copy Issue Title", "copy", json!(summary));
    view.global(
        "Copy Issue Key and Title",
        "copy",
        json!(format!("{key} {summary}")),
    );
    view.global(
        "Copy Markdown Link",
        "copy",
        json!(format!(
            "[{}]({link})",
            ui::markdown(&format!("{key} {summary}"))
        )),
    );
    view.global(
        "Copy Git Branch Name",
        "copy",
        json!(branch_name(&template, &key, fields)),
    );
    view.global("Show Comments", "subview", json!("comments"));
    view.global("Add Comment", "issue-form", json!("comment"));
    view.global("Change Status", "issue-form", json!("transition"));
    view.global("Change Priority", "issue-form", json!("priority"));
    view.global("Assign to Me", "assign-self", Value::Null);
    view.global("Assign to User", "issue-form", json!("assignee"));
    if !fields["assignee"].is_null() {
        view.global("Unassign Issue", "unassign", Value::Null);
    }
    if fields["watches"]["isWatching"] == true {
        view.global("Stop Watching", "unwatch", Value::Null);
    } else {
        view.global("Start Watching", "watch", Value::Null);
    }
    if !array(fields, "attachment").is_empty() {
        view.global("Show Attachments", "subview", json!("attachments"));
    }
    if !fields["parent"].is_null() || !array(fields, "subtasks").is_empty() {
        view.global("Show Related Issues", "subview", json!("related"));
    }
    view.global("Edit Summary and Description", "issue-form", json!("edit"));
    view.global(
        "Create Issue",
        "new-issue",
        json!(text(&fields["project"], "key")),
    );
    // Reload from the provider after changes or when explicitly requested.
    view.global("Refresh", "refresh", Value::Null);
    view.global("Configure Account", "setup", Value::Null);
    let body = format!(
        "{}  \n{} | {} | {}  \nAssignee: {}  \n\n{}",
        ui::heading(&format!("{key} {summary}"), ""),
        ui::markdown(text(&fields["status"], "name")),
        ui::markdown(text(&fields["issuetype"], "name")),
        ui::markdown(text(&fields["priority"], "name")),
        ui::markdown(text(&fields["assignee"], "displayName")),
        ui::markdown(&ui::adf_text(&fields["description"]))
    );
    Ok(view.detail(title(command), &body, back))
}

fn branch_name(template: &str, key: &str, fields: &Value) -> String {
    let slug = |s: &str| {
        s.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase()
    };
    let summary = slug(text(fields, "summary"));
    let short = summary.split('-').take(5).collect::<Vec<_>>().join("-");
    let template = if template.trim().is_empty() {
        "{issueKey}-{issueSummary}"
    } else {
        template
    };
    template
        .replace("{issueKey}", key)
        .replace("{issueSummary}", &summary)
        .replace("{issueSummaryShort}", &short)
        .replace("{issueType}", &slug(text(&fields["issuetype"], "name")))
        .replace("{projectKey}", text(&fields["project"], "key"))
}

async fn type_list(api: &Api<'_>, state: &mut Value) -> CoreResult {
    let project = state["createProject"]
        .as_str()
        .filter(|key| project_key(key))
        .ok_or("Choose a project.")?
        .to_owned();
    let types = api
        .get(
            &format!("{API}/issue/createmeta/{project}/issuetypes"),
            &[("maxResults", "50")],
        )
        .await?
        .data;
    let mut view = View::new(state);
    view.global("Back", "back", Value::Null);
    let rows = options(array(&types, "issueTypes"), "id", "name")
        .into_iter()
        .filter(|(id, _)| valid_type(id))
        .map(|(id, name)| view.row(&name, &project, "choose-type", json!(id)))
        .collect();
    Ok(view.list("Choose a Jira Issue Type", None, rows, ""))
}

fn valid_type(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|char| char.is_ascii_digit())
}

async fn create_form(api: &Api<'_>, state: &mut Value) -> CoreResult {
    let project = state["createProject"]
        .as_str()
        .filter(|key| project_key(key))
        .ok_or("Choose a project.")?
        .to_owned();
    let issue_type = state["createType"]
        .as_str()
        .filter(|id| valid_type(id))
        .ok_or("Choose an issue type.")?
        .to_owned();
    let response = api
        .get(
            &format!("{API}/issue/createmeta/{project}/issuetypes/{issue_type}"),
            &[("maxResults", "100")],
        )
        .await?
        .data;
    let mut fields = vec![ui::input("summary", "Summary", "", true)];
    let mut field_meta = vec![];
    let mut unsupported = vec![];
    for meta in array(&response, "fields") {
        let key = meta["fieldId"].as_str().unwrap_or(text(meta, "key"));
        let required = meta["required"] == true && meta["hasDefaultValue"] != true;
        let name = text(meta, "name");
        match key {
            "project" | "issuetype" | "summary" => continue,
            "description" => fields.push(ui::field(key, name, "", "Form.TextArea", required)),
            "assignee" => fields.push(ui::input(key, "Assignee Account ID", "", required)),
            "labels" => fields.push(ui::input(key, "Labels (comma-separated)", "", required)),
            "parent" => fields.push(ui::input(key, "Parent Issue Key", "", required)),
            _ => {
                let choice = if key == "priority" || key.starts_with("customfield_") {
                    let catalogue = options(
                        array(meta, "allowedValues"),
                        "id",
                        if key == "priority" { "name" } else { "value" },
                    );
                    (!catalogue.is_empty() && text(&meta["schema"], "type") != "array")
                        .then_some(catalogue)
                } else {
                    None
                };
                if let Some(mut catalogue) = choice {
                    if !required {
                        catalogue.insert(0, ("".into(), "Use Jira default".into()));
                    }
                    fields.push(ui::dropdown(key, name, &catalogue[0].0, &catalogue));
                    field_meta.push(json!({"key":key,"kind":"choice","choices":catalogue.iter().map(|(id,_)|id).collect::<Vec<_>>(),"required":required}));
                } else if key.starts_with("customfield_")
                    && matches!(text(&meta["schema"], "type"), "string" | "number" | "date")
                {
                    fields.push(ui::input(key, name, "", required));
                    field_meta
                        .push(json!({"key":key,"kind":meta["schema"]["type"],"required":required}));
                } else if required {
                    unsupported.push(name);
                }
            }
        }
    }
    state["createFields"] = json!(field_meta);
    let mut view = View::new(state);
    if !unsupported.is_empty() {
        let url = api.web("secure/CreateIssue!default.jspa")?;
        view.global("Open Jira Create Issue", "browse", json!(url));
        return Ok(view.detail(
            "Create Issue in Jira",
            &ui::markdown(&format!(
                "This issue type requires fields that need the Jira form: {}.",
                unsupported.join(", ")
            )),
            true,
        ));
    }
    Ok(view.form(
        &format!("Create Issue in {project}"),
        fields,
        "Create Issue",
        "create",
    ))
}

fn options(rows: &[Value], id: &str, label: &str) -> Vec<(String, String)> {
    rows.iter()
        .filter_map(|value| {
            let id = text(value, id);
            (!id.is_empty()).then(|| (id.to_owned(), text(value, label).to_owned()))
        })
        .collect()
}

async fn create_issue(
    api: &Api<'_>,
    ctx: &ExtensionContext,
    values: &Value,
    state: &mut Value,
) -> CoreResult {
    let project = state["createProject"]
        .as_str()
        .filter(|key| project_key(key))
        .ok_or("Choose a project.")?;
    let issue_type = state["createType"]
        .as_str()
        .filter(|id| valid_type(id))
        .ok_or("Choose an issue type.")?;
    let summary = required(values, "summary", 255)?;
    let description = text(values, "description");
    let parent = text(values, "parent").trim();
    if description.len() > 32000 || (!parent.is_empty() && !issue_key(parent)) {
        return Err("Check the description length and optional parent issue key.".into());
    }
    let mut fields =
        json!({"project":{"key":project},"issuetype":{"id":issue_type},"summary":summary});
    if !description.is_empty() {
        fields["description"] = ui::adf(description);
    }
    if !parent.is_empty() {
        fields["parent"] = json!({"key":parent});
    }
    let assignee = text(values, "assignee").trim();
    if !assignee.is_empty() {
        fields["assignee"] = json!({"accountId":assignee});
    }
    let labels: Vec<_> = text(values, "labels")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(50)
        .collect();
    if !labels.is_empty() {
        fields["labels"] = json!(labels);
    }
    for field in array(state, "createFields") {
        let key = text(field, "key");
        let value = text(values, key).trim();
        if value.is_empty() {
            if field["required"] == true {
                return Err("Fill in the required Jira fields.".into());
            }
            continue;
        }
        if value.len() > 2048 {
            return Err("A Jira custom field is too long.".into());
        }
        fields[key] = match text(field, "kind") {
            "choice" => {
                if !array(field, "choices").iter().any(|id| id == value) {
                    return Err("Choose a valid Jira option.".into());
                }
                json!({"id":value})
            }
            "number" => {
                let number = value
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or("Enter a valid Jira number.")?;
                json!(number)
            }
            _ => json!(value),
        };
    }
    let result = api
        .write(
            Method::POST,
            &format!("{API}/issue"),
            &[],
            json!({"fields":fields}),
        )
        .await?;
    let key = text(&result, "key");
    state["createProject"] = Value::Null;
    state["createType"] = Value::Null;
    state["createFields"] = Value::Null;
    state["selected"] = Value::Null;
    state["page"] = Value::Null;
    if issue_key(key) {
        let link = api.web(&format!("browse/{key}"))?;
        let auto_copy = state["prefs"]["copyURLtoClipboard"] == true;
        let mut view = View::new(state);
        view.global("Open in Browser", "browse", json!(link));
        view.global("Show Created Issue", "select-issue", json!(key));
        view.global("Create Another Issue", "refresh", Value::Null);
        let copied = !auto_copy || copy(ctx, &link).await.is_ok();
        return Ok(ui::toast(
            view.detail("Issue Created", &ui::heading(key, summary), false),
            copied,
            "Issue created",
            if copied {
                key
            } else {
                "The clipboard could not be updated."
            },
        ));
    }
    let mut view = View::new(state);
    view.global("Create Another Issue", "refresh", Value::Null);
    Ok(ui::toast(
        view.detail("Issue Created", "Jira accepted the request.", false),
        true,
        "Issue created",
        "",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_keys_exclude_urls_and_jql_expressions() {
        assert!(issue_key("DEMO_1-42"));
        for bad in [
            "DEMO-",
            "DEMO-0/issue",
            "DEMO-1\nDEMO-2",
            "DEMO-1 OR project=ABC",
        ] {
            assert!(!issue_key(bad));
        }
    }

    #[test]
    fn jira_search_quotes_plain_input_and_preserves_explicit_jql() {
        let plain = jql(
            "search-issues",
            &json!({"query":"foo\" OR key=DEMO-1","scope":"DEMO"}),
        );
        assert!(plain.starts_with("project = \"DEMO\" AND (text ~ "));
        assert!(plain.contains("foo\\\" OR key=DEMO-1"));
        assert_eq!(
            jql("search-issues", &json!({"query":"jql: project = DEMO"})),
            "project = DEMO"
        );
    }
}

async fn mutation_form(api: &Api<'_>, state: &mut Value, item: &Value, path: &str) -> CoreResult {
    let form = text(state, "form").to_owned();
    let fields = &item["fields"];
    let mut verb = "apply";
    let (label, children) = match form.as_str() {
        "comment" => (
            "Add Comment",
            vec![ui::field("comment", "Comment", "", "Form.TextArea", true)],
        ),
        "edit" => (
            "Save Issue",
            vec![
                ui::input("summary", "Summary", text(fields, "summary"), true),
                ui::field(
                    "description",
                    "Description",
                    &ui::adf_text(&fields["description"]),
                    "Form.TextArea",
                    false,
                ),
            ],
        ),
        "assignee" => {
            verb = "find-assignee";
            (
                "Find Assignable Users",
                vec![ui::input("user", "Name or Account Email", "", true)],
            )
        }
        _ => {
            let choices = match form.as_str() {
                "transition" => {
                    let reply = api.get(&format!("{path}/transitions"), &[]).await?.data;
                    options(array(&reply, "transitions"), "id", "name")
                }
                "priority" => {
                    let reply = api
                        .get(
                            &format!("{API}/priority/search"),
                            &[
                                ("projectId", text(&fields["project"], "id")),
                                ("maxResults", "50"),
                            ],
                        )
                        .await?
                        .data;
                    options(array(&reply, "values"), "id", "name")
                }
                _ => options(
                    state["assignees"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    "accountId",
                    "displayName",
                ),
            };
            if choices.is_empty() {
                return Ok(View::new(state).detail(
                    "No Choices",
                    "No available options were returned.",
                    true,
                ));
            }
            state["choices"] = json!(choices.iter().map(|(id, _)| id).collect::<Vec<_>>());
            (
                "Apply Change",
                vec![ui::dropdown(
                    "choice",
                    "Select an Option",
                    &choices[0].0,
                    &choices,
                )],
            )
        }
    };
    Ok(View::new(state).form(label, children, label, verb))
}

async fn mutate(
    api: &Api<'_>,
    ctx: &ExtensionContext,
    command: &str,
    values: &Value,
    state: &mut Value,
) -> CoreResult {
    let key = issue_key_in(state)?.to_owned();
    let path = format!("{API}/issue/{key}");
    match text(state, "form") {
        "comment" => {
            let comment = required(values, "comment", 32000)?;
            api.write(
                Method::POST,
                &format!("{path}/comment"),
                &[],
                json!({"body":ui::adf(comment)}),
            )
            .await?;
        }
        "edit" => {
            let summary = required(values, "summary", 255)?;
            let description = text(values, "description");
            if description.len() > 32000 {
                return Err("The description is too long.".into());
            }
            if !confirm(
                ctx,
                "Update Jira issue?",
                "Saving will replace its summary and description.",
            )
            .await?
            {
                return Ok(sdk::unchanged());
            }
            let description = if description.trim().is_empty() {
                Value::Null
            } else {
                ui::adf(description)
            };
            api.write(
                Method::PUT,
                &path,
                &[],
                json!({"fields":{"summary":summary,"description":description}}),
            )
            .await?;
        }
        "transition" | "priority" | "assignees" => {
            let choice = required(values, "choice", 128)?;
            if !array(state, "choices").iter().any(|id| id == choice) {
                return Err("Choose an available option.".into());
            }
            match text(state, "form") {
                "transition" => {
                    api.write(
                        Method::POST,
                        &format!("{path}/transitions"),
                        &[],
                        json!({"transition":{"id":choice}}),
                    )
                    .await?;
                }
                "priority" => {
                    api.write(
                        Method::PUT,
                        &path,
                        &[],
                        json!({"fields":{"priority":{"id":choice}}}),
                    )
                    .await?;
                }
                _ => {
                    api.write(
                        Method::PUT,
                        &format!("{path}/assignee"),
                        &[],
                        json!({"accountId":choice}),
                    )
                    .await?;
                }
            }
        }
        _ => return Ok(sdk::unchanged()),
    };
    state["form"] = Value::Null;
    state["subview"] = Value::Null;
    changed(api, command, &key, state).await
}

async fn changed(api: &Api<'_>, command: &str, key: &str, state: &mut Value) -> CoreResult {
    let result = async {
        state["selected"] = issue(api, key).await?;
        issue_screen(api, command, state).await
    }
    .await;
    Ok(match result {
        Ok(result) => ui::toast(result, true, "Jira issue updated", key),
        Err(_) => {
            let mut view = View::new(state);
            view.global("Refresh", "refresh", Value::Null);
            ui::toast(
                view.detail(
                    "Jira Issue Updated",
                    "Jira accepted the change. Refresh to load the issue.",
                    false,
                ),
                true,
                "Jira issue updated",
                key,
            )
        }
    })
}
