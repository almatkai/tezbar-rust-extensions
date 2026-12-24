use crate::{
    array, confirm, http, notice, read_setting, required, text, ui, with_notice, write_setting,
    Command, Port, REFRESH, RUN, SEARCH,
};
use chrono::{DateTime, Duration, Utc};
use reqwest::{Client, Method, RequestBuilder};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

const WORKSPACE: &str = "active-workspace";
const ENTRIES: &str = "time_entries";

pub struct Toggl<'a> {
    client: &'a Client,
    base: Url,
    token: &'a str,
}

impl<'a> Toggl<'a> {
    pub fn new(client: &'a Client, prefs: &'a Value) -> Result<Self, String> {
        Ok(Self {
            client,
            base: http::api("https://api.track.toggl.com/api/v9/", "/toggl/")?,
            token: required(
                prefs,
                "togglApiToken",
                "Toggl API token in extension preferences",
            )?,
        })
    }

    fn request(&self, method: Method, parts: &[&str]) -> RequestBuilder {
        self.client
            .request(method, http::endpoint(&self.base, parts))
            .basic_auth(self.token, Some("api_token"))
    }

    async fn get(&self, parts: &[&str]) -> CoreResult {
        http::send(self.request(Method::GET, parts)).await
    }

    pub async fn current(&self) -> CoreResult {
        self.get(&["me", ENTRIES, "current"]).await
    }

    pub async fn stop(&self) -> Result<bool, String> {
        let running = self.current().await?;
        if running.is_null() {
            return Ok(false);
        }
        let (workspace, entry) = entry_ids(&running)?;
        http::send(
            self.request(
                Method::PATCH,
                &["workspaces", &workspace, ENTRIES, &entry, "stop"],
            )
            .json(&json!({})),
        )
        .await?;
        Ok(true)
    }

    async fn entries(&self, prefs: &Value) -> CoreResult {
        let days = text(prefs, "timeEntriesLookbackDays")
            .parse::<i64>()
            .unwrap_or(14)
            .clamp(1, 60);
        let now = Utc::now();
        http::send(self.request(Method::GET, &["me", ENTRIES]).query(&[
            ("start_date", (now - Duration::days(days)).to_rfc3339()),
            ("end_date", now.to_rfc3339()),
        ]))
        .await
    }
}

fn id(value: &Value) -> Result<String, String> {
    value
        .as_u64()
        .filter(|id| *id > 0)
        .map(|id| id.to_string())
        .ok_or_else(|| "Provider returned an invalid Toggl ID.".into())
}

fn entry_ids(entry: &Value) -> Result<(String, String), String> {
    Ok((id(&entry["workspace_id"])?, id(&entry["id"])?))
}

fn numeric_input(value: &str, label: &str) -> Result<u64, String> {
    value
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| format!("Enter a valid {label}."))
}

fn workspace_url(workspace: &Value) -> Option<Url> {
    let org = id(&workspace["organization_id"]).ok()?;
    let workspace = id(&workspace["id"]).ok()?;
    http::link(&format!(
        "https://track.toggl.com/organizations/{org}/workspaces/{workspace}"
    ))
}

async fn selection(port: &Port, ctx: &ExtensionContext) -> Result<String, String> {
    let _guard = port.settings.lock().await;
    read_setting(&ctx.paths.data_dir, WORKSPACE)
}

fn options(rows: &[Value]) -> Vec<(String, String)> {
    rows.iter()
        .filter_map(|row| Some((id(&row["id"]).ok()?, ui::clean(text(row, "name"), 100))))
        .collect()
}

fn selected_workspace(
    selected: String,
    workspaces: &[Value],
    default: &Value,
) -> Result<String, String> {
    for candidate in [selected, id(default).unwrap_or_default()] {
        if workspaces
            .iter()
            .any(|row| id(&row["id"]).as_deref() == Ok(&candidate))
        {
            return Ok(candidate);
        }
    }
    id(&workspaces
        .first()
        .ok_or("No accessible Toggl workspaces.")?["id"])
}

async fn workspace_data(
    port: &Port,
    input: &Command<'_>,
    api: &Toggl<'_>,
) -> Result<(Value, String), String> {
    let profile = api.get(&["me"]).await?;
    let workspaces = api.get(&["me", "workspaces"]).await?;
    let workspace = selected_workspace(
        selection(port, input.ctx).await?,
        array(&workspaces)?,
        &profile["default_workspace_id"],
    )?;
    Ok((workspaces, workspace))
}

pub fn entry_title(entry: &Value) -> &str {
    let description = text(entry, "description");
    if description.is_empty() {
        "Untitled Time Entry"
    } else {
        description
    }
}

pub fn elapsed(entry: &Value) -> String {
    let seconds = if entry["duration"].as_i64().unwrap_or(0) < 0 {
        DateTime::parse_from_rfc3339(text(entry, "start"))
            .map(|start| Utc::now().signed_duration_since(start).num_seconds())
            .unwrap_or(0)
    } else {
        entry["duration"].as_i64().unwrap_or(0)
    }
    .max(0);
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
}

pub async fn handle(port: &Port, command: &str, input: &mut Command<'_>) -> CoreResult {
    let prefs = input.prefs();
    let api = Toggl::new(&port.client, &prefs)?;
    if command == "stopTimeEntry" {
        return if input.operation == RUN {
            stop_notice(&api).await
        } else {
            Ok(sdk::unchanged())
        };
    }
    match input.verb() {
        "stop" => {
            let stopped = api.stop().await?;
            return Ok(with_notice(
                entries(input, &api, &prefs, command).await?,
                if stopped {
                    "Timer Stopped"
                } else {
                    "No Running Timer"
                },
            ));
        }
        "deleteEntry" => {
            if !confirm(
                input.ctx,
                "Delete Time Entry?",
                "The entry will be removed from Toggl Track.",
            )
            .await?
            {
                return Ok(sdk::unchanged());
            }
            let (workspace, entry) = entry_ids(input.data())?;
            http::send(api.request(Method::DELETE, &["workspaces", &workspace, ENTRIES, &entry]))
                .await?;
            input.state["actions"] = Value::Null;
            return Ok(with_notice(
                entries(input, &api, &prefs, command).await?,
                "Time Entry Deleted",
            ));
        }
        "entryForm" => {
            let data = input.data().clone();
            return entry_form(port, input, &api, &prefs, data).await;
        }
        "saveEntry" => {
            let updated = save_entry(input, &api).await?;
            return Ok(updated);
        }
        "chooseWorkspace" => {
            let workspace = input.data().as_str().ok_or("Workspace is unavailable.")?;
            {
                let _guard = port.settings.lock().await;
                write_setting(&input.ctx.paths.data_dir, WORKSPACE, workspace)?;
            }
            return Ok(with_notice(
                workspaces(port, input, &api).await?,
                "Default Workspace Selected",
            ));
        }
        _ => {}
    }
    if (input.state["editing"].is_object() || input.state["editingEntity"] == true)
        && matches!(input.operation, SEARCH | REFRESH)
    {
        return Ok(sdk::unchanged());
    }
    input.state["editing"] = Value::Null;
    match command {
        "createTimeEntry" if input.verb() != "back" => {
            entry_form(port, input, &api, &prefs, Value::Null).await
        }
        "manageWorkspaces" => workspaces(port, input, &api).await,
        "manageTags" => manage(port, input, &api, Entity::Tag).await,
        "manageClients" => manage(port, input, &api, Entity::Client).await,
        "manageProjects" => manage(port, input, &api, Entity::Project).await,
        _ => entries(input, &api, &prefs, command).await,
    }
}

async fn stop_notice(api: &Toggl<'_>) -> CoreResult {
    Ok(notice(if api.stop().await? {
        "Timer Stopped"
    } else {
        "No Running Timer"
    }))
}

async fn entries(
    input: &mut Command<'_>,
    api: &Toggl<'_>,
    prefs: &Value,
    command: &str,
) -> CoreResult {
    let (running, history) = tokio::try_join!(api.current(), api.entries(prefs))?;
    let history = array(&history)?;
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    if command != "updateTimeEntry" {
        view.global("Create Time Entry", "entryForm", Value::Null);
    }
    for entry in std::iter::once(&running)
        .filter(|entry| !entry.is_null())
        .chain(
            history
                .iter()
                .filter(|entry| running.is_null() || entry["id"] != running["id"]),
        )
        .take(200)
    {
        if entry_ids(entry).is_err() {
            continue;
        }
        let active = !running.is_null() && entry["id"] == running["id"];
        let mut actions = Vec::new();
        if active {
            actions.push(view.action("Stop Timer", "stop", Value::Null));
        }
        actions.push(view.action("Edit Time Entry", "entryForm", entry.clone()));
        if !active && command != "updateTimeEntry" {
            actions.push(view.action("Continue Time Entry","entryForm",json!({
                "description":entry["description"],"workspace_id":entry["workspace_id"],"project_id":entry["project_id"],"tags":entry["tags"],"billable":entry["billable"]
            })));
            actions.push(view.action("Delete Time Entry", "deleteEntry", entry.clone()));
        }
        let label = if active {
            format!("Running · {}", elapsed(entry))
        } else {
            format!(
                "{} · {}",
                text(entry, "start").get(..10).unwrap_or(""),
                elapsed(entry)
            )
        };
        rows.push(view.row(entry_title(entry), &label, actions));
    }
    Ok(view.list(
        input.state,
        if command == "updateTimeEntry" {
            "Update Time Entry"
        } else {
            "Time Entries"
        },
        None,
        rows,
        "No Time Entries",
    ))
}

async fn entry_form(
    port: &Port,
    input: &mut Command<'_>,
    api: &Toggl<'_>,
    prefs: &Value,
    entry: Value,
) -> CoreResult {
    let (workspaces, default) = workspace_data(port, input, api).await?;
    let created = id(&entry["id"]).is_err();
    let workspace = id(&entry["workspace_id"]).unwrap_or(default);
    let mut view = ui::View::default();
    view.global("Back", "back", Value::Null);
    let mut fields = vec![ui::input(
        "description",
        "Description",
        text(&entry, "description"),
        false,
    )];
    if created && entry["workspace_id"].is_null() {
        let choices = options(array(&workspaces)?);
        fields.push(ui::dropdown("workspace", "Workspace", &workspace, choices));
    }
    if prefs["showProjectsInForm"] != false {
        // IDs are used to disambiguate same-named projects and support moving a draft to another workspace.
        fields.push(ui::input(
            "project",
            "Project ID (optional)",
            &id(&entry["project_id"]).unwrap_or_default(),
            false,
        ));
    }
    if prefs["showTagsInForm"] != false {
        let tags = entry["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        fields.push(ui::input("tags", "Tags (comma-separated)", &tags, false));
    }
    let start = if created {
        Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    } else {
        text(&entry, "start").to_owned()
    };
    fields.extend([
        ui::input("start", "Start (ISO 8601 with offset)", &start, true),
        ui::input(
            "stop",
            "End (blank to keep timer running)",
            text(&entry, "stop"),
            false,
        ),
        ui::dropdown(
            "billable",
            "Billable",
            if entry["billable"] == true {
                "true"
            } else {
                "false"
            },
            vec![("false".into(), "No".into()), ("true".into(), "Yes".into())],
        ),
    ]);
    input.state["editing"] = json!({"workspace":workspace,"entry":entry});
    Ok(view.form(
        input.state,
        if created {
            "Create Time Entry"
        } else {
            "Edit Time Entry"
        },
        fields,
        "Save Time Entry",
        "saveEntry",
    ))
}

async fn save_entry(input: &mut Command<'_>, api: &Toggl<'_>) -> CoreResult {
    let editing = &input.state["editing"];
    let entry = &editing["entry"];
    let form = input.form();
    let workspace_value = if entry["workspace_id"].is_null() && !text(form, "workspace").is_empty()
    {
        numeric_input(text(form, "workspace"), "workspace ID")?
    } else {
        numeric_input(text(editing, "workspace"), "workspace ID")?
    };
    let workspace = workspace_value.to_string();
    let start = DateTime::parse_from_rfc3339(text(form, "start"))
        .map_err(|_| "Enter an ISO 8601 start with a timezone offset.")?;
    let stop = text(form, "stop").trim();
    let (stop, duration) = if stop.is_empty() {
        if entry["stop"].is_string() {
            return Err("Enter an end for this completed time entry. Use Continue Time Entry to start a new timer.".into());
        }
        (Value::Null, -1)
    } else {
        let end = DateTime::parse_from_rfc3339(stop)
            .map_err(|_| "Enter an ISO 8601 end with a timezone offset.")?;
        let seconds = (end - start).num_seconds();
        if seconds <= 0 {
            return Err("End time must follow start time.".into());
        }
        (json!(end.to_rfc3339()), seconds)
    };
    let project = match form.get("project").and_then(Value::as_str).map(str::trim) {
        Some("") => Value::Null,
        Some(value) => json!(numeric_input(value, "project ID")?),
        None => entry["project_id"].clone(),
    };
    let tags = match form.get("tags").and_then(Value::as_str) {
        Some(value) => json!(value
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .collect::<Vec<_>>()),
        None => entry
            .get("tags")
            .cloned()
            .filter(Value::is_array)
            .unwrap_or_else(|| json!([])),
    };
    let body = json!({
        "workspace_id":workspace_value, "description":ui::clean(text(form,"description"),3000),
        "start":start.to_rfc3339(), "stop":stop, "duration":duration, "project_id":project,
        "tags":tags, "billable":text(form,"billable") == "true", "created_with":"Tezbar"
    });
    let request = match id(&entry["id"]) {
        Ok(entry) => api.request(Method::PUT, &["workspaces", &workspace, ENTRIES, &entry]),
        Err(_) => {
            if duration < 0
                && !api.current().await?.is_null()
                && !confirm(
                    input.ctx,
                    "Start a New Timer?",
                    "Toggl Track will stop the currently running timer.",
                )
                .await?
            {
                return Ok(sdk::unchanged());
            }
            api.request(Method::POST, &["workspaces", &workspace, ENTRIES])
        }
    };
    http::send(request.json(&body)).await?;
    // Invalidate the submit route immediately so an old form cannot repeat a successful write.
    input.state["actions"] = Value::Null;
    input.state["editing"] = Value::Null;
    let mut view = ui::View::default();
    view.global("Back to Time Entries", "back", Value::Null);
    Ok(with_notice(
        view.detail(input.state, "Time Entry Saved", text(&body, "description")),
        "Time Entry Saved",
    ))
}

async fn workspaces(port: &Port, input: &mut Command<'_>, api: &Toggl<'_>) -> CoreResult {
    let (workspaces, selected) = workspace_data(port, input, api).await?;
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    for workspace in array(&workspaces)? {
        let Ok(id) = id(&workspace["id"]) else {
            continue;
        };
        let mut actions = vec![view.action(
            "Use This Workspace for New Entries",
            "chooseWorkspace",
            json!(id),
        )];
        if let Some(url) = workspace_url(workspace) {
            actions.extend(ui::links(&mut view, "Open Workspace", &url));
        }
        rows.push(view.row(
            text(workspace, "name"),
            if id == selected { "Selected" } else { "" },
            actions,
        ));
    }
    Ok(view.list(input.state, "Workspaces", None, rows, "No Workspaces"))
}

#[derive(Clone, Copy)]
enum Entity {
    Tag,
    Client,
    Project,
}

impl Entity {
    fn path(self) -> &'static str {
        match self {
            Self::Tag => "tags",
            Self::Client => "clients",
            Self::Project => "projects",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Tag => "Tag",
            Self::Client => "Client",
            Self::Project => "Project",
        }
    }
}

async fn manage(
    port: &Port,
    input: &mut Command<'_>,
    api: &Toggl<'_>,
    entity: Entity,
) -> CoreResult {
    let title = entity.title();
    let (workspaces, default) = workspace_data(port, input, api).await?;
    let workspace = if input.verb() == "entityWorkspace" {
        input.data().as_str().unwrap_or(&default).to_owned()
    } else {
        let saved = text(input.state, "entityWorkspace");
        if saved.is_empty() {
            default
        } else {
            saved.to_owned()
        }
    };
    input.state["entityWorkspace"] = json!(workspace);
    let kind = entity.path();
    let mut view = ui::View::default();
    match input.verb() {
        "entityWorkspaces" => {
            let mut rows = Vec::new();
            for (id, name) in options(array(&workspaces)?) {
                let select = view.action("Select Workspace", "entityWorkspace", json!(id));
                rows.push(view.row(&name, "", vec![select]));
            }
            return Ok(view.list(input.state, "Select Workspace", None, rows, "No Workspaces"));
        }
        "entityForm" => {
            let record = input.data().clone();
            input.state["entityId"] = record["id"].clone();
            input.state["editingEntity"] = json!(true);
            view.global("Back", "back", Value::Null);
            return Ok(view.form(
                input.state,
                &format!(
                    "{} {title}",
                    if record.is_null() { "Create" } else { "Rename" }
                ),
                vec![ui::input("name", "Name", text(&record, "name"), true)],
                "Save",
                "saveEntity",
            ));
        }
        "saveEntity" => {
            let name = required(input.form(), "name", "name")?;
            let wid = numeric_input(&workspace, "workspace ID")?;
            let mut body = json!({"name":name});
            body[if matches!(entity, Entity::Client) {
                "wid"
            } else {
                "workspace_id"
            }] = json!(wid);
            let request = match id(&input.state["entityId"]) {
                Ok(id) => api.request(Method::PUT, &["workspaces", &workspace, kind, &id]),
                Err(_) => api.request(Method::POST, &["workspaces", &workspace, kind]),
            };
            http::send(request.json(&body)).await?;
            input.state["actions"] = Value::Null;
        }
        "deleteEntity" => {
            if !confirm(
                input.ctx,
                &format!("Delete {title}?"),
                "This removes the selected item in Toggl Track.",
            )
            .await?
            {
                return Ok(sdk::unchanged());
            }
            let id = id(input.data())?;
            let mut request = api.request(Method::DELETE, &["workspaces", &workspace, kind, &id]);
            if matches!(entity, Entity::Project) {
                request = request.query(&[("teDeletionMode", "unassign")]);
            }
            http::send(request).await?;
            input.state["actions"] = Value::Null;
        }
        _ => {}
    }
    input.state["editingEntity"] = Value::Null;
    let records = api.get(&["workspaces", &workspace, kind]).await?;
    let name = array(&workspaces)?
        .iter()
        .find(|item| id(&item["id"]).as_deref() == Ok(&workspace))
        .map(|item| text(item, "name"))
        .unwrap_or("");
    view.global(&format!("Create {title}"), "entityForm", Value::Null);
    view.global("Choose Workspace", "entityWorkspaces", Value::Null);
    let mut rows = Vec::new();
    for record in array(&records)?.iter().take(250) {
        if id(&record["id"]).is_err() {
            continue;
        }
        let edit = view.action(&format!("Rename {title}"), "entityForm", record.clone());
        let delete = view.action(
            &format!("Delete {title}"),
            "deleteEntity",
            record["id"].clone(),
        );
        let mut actions = vec![edit, delete];
        if matches!(entity, Entity::Project) {
            actions.push(view.action("Copy Project ID", "copy", json!(id(&record["id"])?)));
        }
        rows.push(view.row(text(record, "name"), name, actions));
    }
    Ok(view.list(
        input.state,
        &format!("{title}s"),
        None,
        rows,
        &format!("No {title}s"),
    ))
}
