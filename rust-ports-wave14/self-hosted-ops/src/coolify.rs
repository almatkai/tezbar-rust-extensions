//! Coolify: servers, resources, projects, teams, private keys and deployments of one instance.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, show, stamp, text, After, App, Fault, Page, Row, View},
    tray::{Menu, Source},
};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const NAME: &str = "Coolify";
/// How many deployments of each application the search looks at.
const HISTORY: usize = 100;
/// Requests at the same time, one per application.
const PARALLEL: usize = 6;

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let base = api::address(text(preferences, "coolify_url"), NAME)?;
    let token = api::key(preferences, "api_token", NAME, "API token")?;
    Ok(Api::new(NAME, base, "Authorization", token))
}

struct Coolify {
    api: Result<Api, Fault>,
    command: String,
}

/// The state of a resource without the health part, for example `running` of `running:healthy`.
fn state_of(resource: &Value) -> &str {
    text(resource, "status").split([':', ' ', '(']).next().unwrap_or_default()
}

fn healthy(resource: &Value) -> bool {
    let status = text(resource, "status");
    status.contains("healthy") && !status.contains("unhealthy")
}

fn is_up(resource: &Value) -> bool {
    matches!(state_of(resource), "running" | "starting" | "restarting" | "degraded")
}

fn state_colour(resource: &Value) -> &'static str {
    match state_of(resource) {
        "running" => "green",
        "starting" | "restarting" | "degraded" => "yellow",
        _ => "red",
    }
}

/// The API groups every kind of database under one path.
fn endpoint(kind: &str) -> String {
    if kind.starts_with("standalone-") { "databases".into() } else { format!("{}s", segment(kind)) }
}

fn deployment_colour(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "finished" | "success" => "green",
        "queued" => "secondaryText",
        "in_progress" | "running" => "orange",
        "failed" | "error" | "cancelled" | "cancelled-by-user" => "red",
        _ => "primaryText",
    }
}

/// The newest deployments of all applications, and how many applications gave no answer.
async fn deployments(api: Api, take: usize) -> Result<(Vec<Value>, usize), Fault> {
    let resources = api.get("api/v1/resources").await?;
    let applications: Vec<String> = array(&resources)
        .iter()
        .filter(|r| text(r, "type") == "application")
        .map(|r| id(&r["uuid"]))
        .filter(|uuid| !uuid.is_empty())
        .collect();
    let api = Arc::new(api);
    let answers = kit::fan_out(applications, PARALLEL, move |uuid| {
        let api = api.clone();
        async move { api.get(&format!("api/v1/deployments/applications/{}?take={take}", segment(&uuid))).await }
    })
    .await;
    let (mut found, mut failed, mut fault) = (vec![], 0, None);
    let mut answered = false;
    for answer in answers {
        match answer {
            Ok(history) => {
                answered = true;
                found.extend(array(&history["deployments"]).iter().map(slim));
            }
            Err(error) => {
                failed += 1;
                fault = Some(error);
            }
        }
    }
    if let Some(fault) = fault.filter(|_| !answered) {
        return Err(fault);
    }
    found.sort_by_key(|d| std::cmp::Reverse(kit::when(text(d, "created_at"))));
    Ok((found, failed))
}

/// Deployments carry their whole build log. Only what is shown is kept.
fn slim(deployment: &Value) -> Value {
    let names = ["deployment_uuid", "application_name", "server_name", "status", "created_at", "deployment_url", "commit_message"];
    names.iter().map(|name| ((*name).to_owned(), deployment[*name].clone())).collect::<serde_json::Map<_, _>>().into()
}

/// The address of a page the server names by its path or in full.
fn page_address(base: &str, path: &str) -> String {
    url::Url::parse(base).and_then(|base| base.join(path)).map(String::from).unwrap_or_default()
}

impl Coolify {
    fn base(&self) -> &str {
        self.api.as_ref().map(|api| api.base.as_str()).unwrap_or_default()
    }

    fn open(&self, view: &mut View, path: &str) -> String {
        let action = view.action("Open in Coolify", "open", format!("{}/{path}", self.base()));
        kit::key(view, "o");
        action
    }

    fn servers(&self, screen: &Value, view: &mut View) -> Page {
        let words = |s: &Value| format!("{} {} {}", text(s, "name"), text(s, "description"), text(s, "ip"));
        let window = kit::window(screen, array(&screen["rows"]), words);
        let add = json!({"kind": "new-server"});
        let rows = window.rows.iter().map(|server| {
            let uuid = id(&server["uuid"]);
            let (reachable, usable) = (flag(server, "is_reachable"), flag(server, "is_usable"));
            let (tint, word) = match (reachable, usable) {
                (true, true) => ("green", "Ready"),
                (false, false) => ("red", "Unreachable"),
                (true, false) => ("yellow", "Not usable"),
                (false, true) => ("yellow", "Not reachable"),
            };
            Row {
                id: &uuid,
                title: text(server, "name"),
                subtitle: text(server, "description"),
                icon: kit::icon("hard-drive-16", tint),
                accessories: vec![kit::tag(word, tint), kit::note(id(&server["ip"]))],
                actions: vec![
                    view.action("View Details", "push", json!({"kind": "server", "uuid": uuid, "name": server["name"]})),
                    view.action("View Resources", "push", json!({"kind": "server-resources", "uuid": uuid, "name": server["name"]})),
                    view.action("Add Server", "push", add.clone()),
                    self.open(view, &format!("server/{}", segment(&uuid))),
                    kit::refresh(view),
                ],
                ..Row::default()
            }
            .build()
        });
        let mut children = vec![kit::section("Servers", window.total, rows.collect())];
        if window.is_empty() {
            let ids = [view.action("Add Server", "push", add), kit::refresh(view)];
            children = vec![window.nothing("No Servers", "Add a server to run your resources on.", &ids)];
        }
        Page::new("Servers", window.list("Search servers", children, json!({})))
    }

    /// Resources of the instance, of one server or of one environment.
    fn resources(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        let words = |r: &Value| format!("{} {} {} {}", text(r, "name"), text(r, "type"), text(r, "status"), server_name(r));
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows = window.rows.iter().map(|resource| {
            let uuid = id(&resource["uuid"]);
            let mut actions = vec![];
            let mut accessories = vec![];
            if kind == "environment" {
                if matches!(text(resource, "type"), "applications" | "services") {
                    actions.push(view.action("View Environment Variables", "push",
                        json!({"kind": "envs", "type": resource["type"], "uuid": uuid, "name": resource["name"]})));
                }
            } else {
                accessories.push(kit::tag(kit::words(state_of(resource)), state_colour(resource)));
                if is_up(resource) && !healthy(resource) {
                    accessories.push(kit::tag("Not healthy", "yellow"));
                }
            }
            if kind == "server-resources" {
                accessories.push(kit::note(stamp(text(resource, "created_at"))));
            }
            if kind == "resources" {
                accessories.push(kit::note(server_name(resource)));
                let target = |verb: &str| json!({"path": endpoint(text(resource, "type")), "uuid": uuid, "name": resource["name"], "do": verb});
                if is_up(resource) {
                    actions.push(view.action("Redeploy", "control", target("restart")));
                    actions.push(kit::danger(view, "Stop", "control", target("stop")));
                } else {
                    actions.push(view.action("Deploy", "control", target("start")));
                }
                let mut form = target("delete");
                form["kind"] = json!("delete-resource");
                actions.push(kit::danger(view, "Delete…", "push", form));
            }
            actions.push(kit::refresh(view));
            Row {
                id: &uuid,
                title: text(resource, "name"),
                subtitle: text(resource, "type"),
                icon: kit::icon("circle-filled-16", if kind == "environment" { "secondaryText" } else { state_colour(resource) }),
                accessories,
                actions,
                ..Row::default()
            }
            .build()
        });
        let title = match kind {
            "resources" => "Resources".to_owned(),
            _ => format!("Resources of {}", text(screen, "name")),
        };
        let mut children = vec![kit::section(&title, window.total, rows.collect())];
        if window.is_empty() {
            let ids = [view.action("Add in Coolify", "open", format!("{}/", self.base())), kit::refresh(view)];
            children = vec![window.nothing("No Resources", "Resources are added in Coolify itself.", &ids)];
        }
        Page::new(title, window.list("Search resources", children, json!({})))
    }

    fn deployments(&self, screen: &Value, view: &mut View) -> Page {
        let words = |d: &Value| ["application_name", "server_name", "status", "commit_message"].map(|k| text(d, k)).join(" ");
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows = window.rows.iter().map(|deployment| {
            let status = text(deployment, "status");
            Row {
                id: text(deployment, "deployment_uuid"),
                title: text(deployment, "application_name"),
                subtitle: text(deployment, "server_name"),
                icon: kit::icon("dot-16", deployment_colour(status)),
                accessories: vec![kit::tag(status, deployment_colour(status)), kit::note(stamp(text(deployment, "created_at")))],
                actions: vec![
                    view.action("Open Deployment", "open", page_address(self.base(), text(deployment, "deployment_url"))),
                    kit::refresh(view),
                ],
                ..Row::default()
            }
            .build()
        });
        let mut children = vec![kit::section("Recent Deployments", window.total, rows.collect())];
        let failed = screen["failed"].as_u64().unwrap_or(0);
        if window.is_empty() {
            let ids = [kit::refresh(view)];
            children = vec![window.nothing("No Deployments", "No application has been deployed yet.", &ids)];
        } else if failed > 0 {
            let actions = vec![kit::refresh(view)];
            let title = format!("{failed} application(s) gave no answer");
            children.insert(0, Row { id: "failed", title: &title, subtitle: "Their deployments are missing here", icon: kit::icon("warning-16", "orange"), actions, ..Row::default() }.build());
        }
        Page::new("Deployments", window.list("Search deployments", children, json!({})))
    }

    fn teams(&self, screen: &Value, view: &mut View) -> Page {
        let members = text(screen, "kind") == "members";
        let words = |t: &Value| format!("{} {} {}", text(t, "name"), text(t, "description"), text(t, "email"));
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows = window.rows.iter().map(|row| {
            let key = id(&row["id"]);
            let mut actions = vec![];
            let mut accessories = vec![];
            if members {
                let on = !row["two_factor_confirmed_at"].is_null();
                accessories.push(kit::tag(if on { "2FA on" } else { "2FA off" }, if on { "green" } else { "red" }));
                actions.push(kit::copy(view, "Copy Email", text(row, "email"), "Email copied"));
            } else {
                actions.push(view.action("View Members", "push", json!({"kind": "members", "id": key, "name": row["name"]})));
            }
            actions.push(kit::refresh(view));
            Row {
                id: &key,
                title: text(row, "name"),
                subtitle: text(row, if members { "email" } else { "description" }),
                icon: kit::icon(if members { "person-16" } else { "two-people-16" }, "primaryText"),
                accessories,
                actions,
                ..Row::default()
            }
            .build()
        });
        let title = if members { format!("Members of {}", text(screen, "name")) } else { "Teams".into() };
        let mut children = vec![kit::section(&title, window.total, rows.collect())];
        if window.is_empty() {
            let ids = [kit::refresh(view)];
            children = vec![window.nothing("Nobody Here", "Coolify returned an empty list.", &ids)];
        }
        Page::new(title, window.list(if members { "Search members" } else { "Search teams" }, children, json!({})))
    }

    fn projects(&self, screen: &Value, view: &mut View) -> Page {
        let words = |p: &Value| format!("{} {}", text(p, "name"), text(p, "description"));
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows = window.rows.iter().map(|project| {
            let uuid = id(&project["uuid"]);
            Row {
                id: &uuid,
                title: text(project, "name"),
                subtitle: text(project, "description"),
                icon: kit::icon("box-16", "purple"),
                actions: vec![
                    view.action("View Environments", "push", json!({"kind": "environments", "uuid": uuid, "name": project["name"]})),
                    view.action("Update Project", "push",
                        json!({"kind": "project-form", "uuid": uuid, "name": project["name"], "description": project["description"]})),
                    view.action("Add Project", "push", json!({"kind": "project-form"})),
                    kit::danger(view, "Delete Project", "delete-project", json!({"uuid": uuid, "name": project["name"]})),
                    self.open(view, &format!("project/{}", segment(&uuid))),
                    kit::refresh(view),
                ],
                ..Row::default()
            }
            .build()
        });
        let mut children = vec![kit::section("Projects", window.total, rows.collect())];
        if window.is_empty() {
            let ids = [view.action("Add Project", "push", json!({"kind": "project-form"})), kit::refresh(view)];
            children = vec![window.nothing("No Projects", "Add a project to group your resources.", &ids)];
        }
        Page::new("Projects", window.list("Search projects", children, json!({})))
    }

    fn environments(&self, screen: &Value, view: &mut View) -> Page {
        let words = |e: &Value| format!("{} {}", text(e, "name"), text(e, "description"));
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows = window.rows.iter().map(|environment| {
            let key = id(&environment["id"]);
            Row {
                id: &key,
                title: text(environment, "name"),
                subtitle: text(environment, "description"),
                icon: kit::icon("layers-16", "blue"),
                accessories: vec![kit::note(stamp(text(environment, "updated_at")))],
                actions: vec![
                    view.action("View Resources", "push",
                        json!({"kind": "environment", "project": screen["uuid"], "name": environment["name"]})),
                    kit::refresh(view),
                ],
                ..Row::default()
            }
            .build()
        });
        let title = format!("Environments of {}", text(screen, "name"));
        let mut children = vec![kit::section(&title, window.total, rows.collect())];
        if window.is_empty() {
            let ids = [kit::refresh(view)];
            children = vec![window.nothing("No Environments", "Environments are added in Coolify itself.", &ids)];
        }
        Page::new(title, window.list("Search environments", children, json!({})))
    }

    fn variables(&self, screen: &Value, view: &mut View) -> Page {
        let shown = screen["shown"] == true;
        let window = kit::window(screen, array(&screen["rows"]), |e| text(e, "key").to_owned());
        let rows = window.rows.iter().map(|variable| {
            let key = id(&variable["uuid"]);
            let value = variable["value"].as_str().unwrap_or_default();
            let mut row = Row {
                id: &key,
                title: text(variable, "key"),
                icon: kit::icon("key-16", "primaryText"),
                actions: vec![
                    kit::copy(view, "Copy Value", value, "Value copied"),
                    kit::copy(view, "Copy Name", text(variable, "key"), "Name copied"),
                    view.action(if shown { "Hide Values" } else { "Show Values" }, "toggle", Value::Null),
                    kit::refresh(view),
                ],
                ..Row::default()
            }
            .build();
            let markdown = if shown { kit::code(value, 20_000) } else { "The value is hidden. Use Show Values to see it.".into() };
            kit::aside(&mut row, &markdown, &[
                ("Build variable", show(&variable["is_build_time"])),
                ("Literal", show(&variable["is_literal"])),
                ("Multiline", show(&variable["is_multiline"])),
                ("Preview", show(&variable["is_preview"])),
            ]);
            row
        });
        let title = format!("Variables of {}", text(screen, "name"));
        let mut children = vec![kit::section(&title, window.total, rows.collect())];
        let mut extra = json!({"isShowingDetail": true});
        if window.is_empty() {
            let ids = [kit::refresh(view)];
            children = vec![window.nothing("No Variables", "This resource has no environment variables.", &ids)];
            extra = json!({});
        }
        Page::new(title, window.list("Search variables", children, extra))
    }

    fn keys(&self, screen: &Value, view: &mut View) -> Page {
        let words = |k: &Value| format!("{} {} {}", text(k, "name"), text(k, "description"), text(k, "fingerprint"));
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows = window.rows.iter().map(|key| {
            let uuid = id(&key["uuid"]);
            let route = if uuid.is_empty() { id(&key["id"]) } else { uuid.clone() };
            Row {
                id: &uuid,
                title: text(key, "name"),
                subtitle: text(key, "description"),
                icon: kit::icon("key-16", "yellow"),
                accessories: vec![kit::note(if flag(key, "is_git_related") { "Git" } else { "" })],
                actions: vec![
                    kit::copy(view, "Copy Public Key", text(key, "public_key"), "Public key copied"),
                    view.action("Copy Private Key", "copy-key", json!({"uuid": uuid})),
                    view.action("Show Private Key", "push", json!({"kind": "key", "uuid": uuid, "name": key["name"]})),
                    self.open(view, &format!("security/private-key/{}", segment(&route))),
                    kit::refresh(view),
                ],
                ..Row::default()
            }
            .build()
        });
        let mut children = vec![kit::section("Private Keys", window.total, rows.collect())];
        if window.is_empty() {
            let ids = [kit::refresh(view)];
            children = vec![window.nothing("No Private Keys", "Keys are added in Coolify itself.", &ids)];
        }
        Page::new("Private Keys", window.list("Search keys", children, json!({})))
    }

    fn server_form(&self, screen: &Value, view: &mut View) -> Page {
        let options: Vec<Value> = array(&screen["keys"]).iter().map(|k| json!([id(&k["uuid"]), text(k, "name")])).collect();
        let fields = vec![
            kit::field("TextField", "name", "Name", screen, json!(""), json!({"required": true})),
            kit::field("TextField", "description", "Description", screen, json!(""), json!({})),
            kit::field("TextField", "ip", "IP Address or Domain", screen, json!(""), json!({"required": true, "placeholder": "server.example.com"})),
            kit::field("TextField", "port", "SSH Port", screen, json!("22"), json!({"required": true})),
            kit::field("TextField", "user", "User", screen, json!("root"), json!({"required": true})),
            kit::field("Dropdown", "private_key_uuid", "Private Key", screen, options.first().map_or(json!(""), |o| o[0].clone()), json!({"options": options})),
            kit::field("Checkbox", "is_build_server", "Build Server", screen, json!(false), json!({"label": "Use it to build images"})),
        ];
        let submit = view.submit("Add Server", "create-server", Value::Null);
        Page::new("Add Server", kit::form(fields, vec![submit]))
    }

    fn project_form(&self, screen: &Value, view: &mut View) -> Page {
        let existing = screen["uuid"].is_string();
        let title = if existing { "Update Project" } else { "Add Project" };
        let mut fields = vec![
            kit::field("TextField", "name", "Name", screen, json!(text(screen, "name")), json!({"required": true})),
            kit::field("TextField", "description", "Description", screen, json!(text(screen, "description")), json!({})),
        ];
        if !existing {
            fields.push(kit::describe("", "The project starts with one environment, production."));
        }
        let submit = view.submit(title, "save-project", screen["uuid"].clone());
        Page::new(title, kit::form(fields, vec![submit]))
    }

    fn delete_form(&self, screen: &Value, view: &mut View) -> Page {
        let check = |id: &str, title: &str, label: &str| kit::field("Checkbox", id, title, screen, json!(true), json!({"label": label}));
        let fields = vec![
            kit::describe("Resource", text(screen, "name")),
            check("delete_volumes", "Volumes", "Delete its volumes and the data in them"),
            check("delete_connected_networks", "Networks", "Delete networks made for it"),
            check("delete_configurations", "Configuration", "Delete its configuration files on the server"),
            check("docker_cleanup", "Docker", "Clean up unused Docker data afterwards"),
        ];
        let submit = view.submit("Delete Resource", "delete-resource", json!({"path": screen["path"], "uuid": screen["uuid"], "name": screen["name"]}));
        Page::new("Delete Resource", kit::form(fields, vec![submit]))
    }
}

fn flag(value: &Value, name: &str) -> bool {
    value[name] == true || value[name] == 1
}

fn server_name(resource: &Value) -> &str {
    resource["server"]["name"].as_str().or(resource["destination"]["server"]["name"].as_str()).unwrap_or_default()
}

/// Everything but the private part.
fn without_secret(mut keys: Value) -> Value {
    for key in keys.as_array_mut().into_iter().flatten() {
        if let Some(key) = key.as_object_mut() {
            key.remove("private_key");
        }
    }
    keys
}

async fn private_key(api: &Api, uuid: &str) -> Result<String, Fault> {
    let keys = api.get("api/v1/security/keys").await?;
    array(&keys)
        .iter()
        .find(|k| id(&k["uuid"]) == uuid)
        .and_then(|k| k["private_key"].as_str())
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Fault::titled("No Private Key", "Coolify did not send it. Reading keys needs an API token with the permission read:sensitive."))
}

impl App for Coolify {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": match self.command.as_str() {
            "search-deployments" => "deployments",
            "private-keys" => "keys",
            other => other,
        }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let uuid = segment(text(screen, "uuid"));
        let rows = match text(screen, "kind") {
            "servers" => api.get("api/v1/servers").await?,
            "server" => {
                screen["data"] = api.get(&format!("api/v1/servers/{uuid}")).await?;
                return Ok(());
            }
            "server-resources" => api.get(&format!("api/v1/servers/{uuid}/resources")).await?,
            "new-server" => {
                screen["keys"] = without_secret(api.get("api/v1/security/keys").await?);
                return Ok(());
            }
            "resources" => api.get("api/v1/resources").await?,
            "deployments" => {
                let (rows, failed) = deployments(api.clone(), HISTORY).await?;
                screen["failed"] = json!(failed);
                Value::Array(rows)
            }
            "teams" => api.get("api/v1/teams").await?,
            "members" => api.get(&format!("api/v1/teams/{}/members", segment(text(screen, "id")))).await?,
            "projects" => api.get("api/v1/projects").await?,
            "environments" => api.get(&format!("api/v1/projects/{uuid}")).await?["environments"].clone(),
            "environment" => {
                let path = format!("api/v1/projects/{}/{}", segment(text(screen, "project")), segment(text(screen, "name")));
                grouped(&api.get(&path).await?)
            }
            "envs" => api.get(&format!("api/v1/{}/{uuid}/envs", segment(text(screen, "type")))).await?,
            "keys" => without_secret(api.get("api/v1/security/keys").await?),
            "key" => {
                screen["data"] = json!(private_key(api, text(screen, "uuid")).await?);
                return Ok(());
            }
            _ => return Ok(()),
        };
        if !rows.is_array() && !rows.is_null() {
            return Err(Fault::titled("Unexpected Answer", "Coolify did not send a list. Is it up to date?"));
        }
        screen["rows"] = rows;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "servers" => self.servers(screen, view),
            "resources" | "server-resources" | "environment" => self.resources(screen, view),
            "deployments" => self.deployments(screen, view),
            "teams" | "members" => self.teams(screen, view),
            "projects" => self.projects(screen, view),
            "environments" => self.environments(screen, view),
            "envs" => self.variables(screen, view),
            "keys" => self.keys(screen, view),
            "new-server" => self.server_form(screen, view),
            "project-form" => self.project_form(screen, view),
            "delete-resource" => self.delete_form(screen, view),
            "key" => {
                let key = text(screen, "data");
                let actions = vec![kit::copy(view, "Copy Private Key", key, "Private key copied")];
                Page::new(text(screen, "name"), kit::detail(&kit::code(key, 20_000), &[], actions))
            }
            _ => {
                let data = &screen["data"];
                let raw = serde_json::to_string_pretty(data).unwrap_or_default();
                let actions = vec![
                    self.open(view, &format!("server/{}", segment(text(screen, "uuid")))),
                    kit::copy(view, "Copy as JSON", &raw, "Details copied"),
                    kit::refresh(view),
                ];
                let port = id(&data["port"]);
                let rows = [
                    ("Address", id(&data["ip"])),
                    ("Port", port),
                    ("User", text(data, "user").to_owned()),
                    ("Proxy", format!("{} {}", text(&data["proxy"], "type"), text(&data["proxy"], "status")).trim().to_owned()),
                    ("Updated", stamp(text(data, "updated_at"))),
                ];
                Page::new(text(screen, "name"), kit::detail(&kit::code(&raw, 60_000), &rows, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let form = &payload["formValues"];
        let (uuid, name) = (segment(text(&data, "uuid")), text(&data, "name"));
        match verb {
            "toggle" => {
                screen["shown"] = json!(screen["shown"] != true);
                Ok(After::Redraw)
            }
            "copy-key" => {
                let key = private_key(api, text(&data, "uuid")).await?;
                Ok(After::Reply(tezbar_port_kit::ui::copy_text(ctx, &key, "Private key copied").await?))
            }
            "control" => {
                let (what, message) = match text(&data, "do") {
                    "stop" => ("Stop", "It will not be reachable until it is deployed again."),
                    "restart" => ("Redeploy", "It may be unavailable while it restarts."),
                    _ => ("Deploy", ""),
                };
                if !message.is_empty() && !kit::confirm(ctx, &format!("{what} {name}?"), message, what).await? {
                    return Ok(After::Stay);
                }
                let path = format!("api/v1/{}/{uuid}/{}", text(&data, "path"), segment(text(&data, "do")));
                let answer = api.write(Method::GET, &path, None).await?;
                let said = text(&answer, "message");
                Ok(After::Changed(format!("{what}: {name}"), if said.is_empty() { "Coolify accepted the request".into() } else { said.into() }))
            }
            "delete-resource" => {
                let options = ["delete_volumes", "delete_connected_networks", "delete_configurations", "docker_cleanup"];
                kit::typed(screen, payload);
                let lost = if form["delete_volumes"] == true { "Its volumes and the data in them are deleted too. " } else { "" };
                if !kit::confirm(ctx, &format!("Delete {name}?"), &format!("{lost}This cannot be undone."), "Delete").await? {
                    return Ok(After::Stay);
                }
                let query: Vec<String> = options.iter().map(|o| format!("{o}={}", form[*o] == true)).collect();
                let path = format!("api/v1/{}/{uuid}?{}", text(&data, "path"), query.join("&"));
                let answer = api.write(Method::DELETE, &path, None).await?;
                Ok(After::Done(format!("Deleted {name}"), text(&answer, "message").into()))
            }
            "delete-project" => {
                if !kit::confirm(ctx, &format!("Delete the project {name}?"), "This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &format!("api/v1/projects/{uuid}"), None).await?;
                Ok(After::Changed(format!("Deleted {name}"), String::new()))
            }
            "save-project" => {
                let name = text(form, "name").trim();
                if name.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
                }
                kit::typed(screen, payload);
                let body = json!({"name": name, "description": text(form, "description").trim()});
                match data.as_str() {
                    Some(uuid) => api.write(Method::PATCH, &format!("api/v1/projects/{}", segment(uuid)), Some(body)).await?,
                    None => api.write(Method::POST, "api/v1/projects", Some(body)).await?,
                };
                Ok(After::Done(format!("Saved {name}"), String::new()))
            }
            "create-server" => {
                let value = |key: &str| text(form, key).trim().to_owned();
                let mut errors = vec![];
                for (key, error) in [("name", "Enter a name"), ("ip", "Enter an address"), ("user", "Enter a user"), ("private_key_uuid", "Add a private key in Coolify first")] {
                    if value(key).is_empty() {
                        errors.push((key, error.to_owned()));
                    }
                }
                let port = value("port").parse::<u16>().ok().filter(|p| *p > 0);
                if port.is_none() {
                    errors.push(("port", "Enter a number from 1 to 65535".into()));
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                let body = json!({
                    "name": value("name"), "description": value("description"), "ip": value("ip"), "port": port, "user": value("user"),
                    "private_key_uuid": value("private_key_uuid"), "is_build_server": form["is_build_server"] == true,
                });
                api.write(Method::POST, "api/v1/servers", Some(body)).await?;
                Ok(After::Done(format!("Added {}", value("name")), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// An environment lists its resources in one array per kind.
fn grouped(environment: &Value) -> Value {
    environment
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(kind, list)| Some((kind, list.as_array()?)))
        .flat_map(|(kind, list)| {
            list.iter().filter(|r| r["uuid"].is_string()).map(move |r| json!({"uuid": r["uuid"], "name": r["name"], "status": r["status"], "type": kind}))
        })
        .collect()
}

/// The menu bar command.
pub struct Deployments;

impl Source for Deployments {
    const KEY: &'static str = "menu-bar-deployments";
    const NAME: &'static str = "Coolify Deployments";
    const EVERY: Duration = Duration::from_secs(15 * 60);

    async fn build(_ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let limit = limit(preferences);
        let api = connect(preferences).map_err(|fault| fault.message)?;
        let base = api.base.clone();
        let (rows, _) = deployments(api, limit).await.map_err(|fault| fault.message)?;
        let mut menu = Menu::named("Recent Coolify deployments");
        menu.label("Recent Deployments");
        for row in rows.iter().take(limit) {
            let title = format!("{} – {}, {}", text(row, "application_name"), text(row, "status").replace(['_', '-'], " "), kit::since(text(row, "created_at"), Utc::now()));
            menu.action(&title, json!({"open": page_address(&base, text(row, "deployment_url"))}));
        }
        if rows.is_empty() {
            menu.label("No deployments found");
        }
        menu.separator();
        menu.command("Search Deployments", "search-deployments");
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        tezbar_port_kit::ui::open_url(ctx, text(data, "open")).await.map(|_| ())
    }
}

fn limit(preferences: &Value) -> usize {
    text(preferences, "maxDeployments").trim().parse().ok().filter(|n| *n > 0).unwrap_or(10).min(50)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == Deployments::KEY {
        if op != "extension:run-command" {
            return Ok(tezbar_extension_sdk::unchanged());
        }
        connect(preferences).map_err(|fault| fault.message)?;
        return crate::tray::enable::<Deployments>(ctx, preferences).await;
    }
    let app = Coolify { api: connect(preferences), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_kinds_map_to_api_paths() {
        assert_eq!(endpoint("application"), "applications");
        assert_eq!(endpoint("service"), "services");
        assert_eq!(endpoint("standalone-postgresql"), "databases");
        assert_eq!(endpoint("a/b"), "a%2Fbs");
    }

    #[test]
    fn states_are_read_with_and_without_health() {
        let state = |s: &str| json!({"status": s});
        assert!(is_up(&state("running:healthy")) && healthy(&state("running:healthy")));
        assert!(is_up(&state("running (unhealthy)")) && !healthy(&state("running:unhealthy")));
        assert!(!is_up(&state("exited:unhealthy")) && !is_up(&json!({})));
        assert_eq!(state_colour(&state("starting:unknown")), "yellow");
    }

    #[test]
    fn an_environment_is_flattened_and_keys_lose_their_secret() {
        let rows = grouped(&json!({"id": 1, "name": "production", "applications": [{"uuid": "a", "name": "Сайт"}], "redis": [], "services": [{"uuid": "s"}, {}]}));
        assert_eq!(array(&rows).iter().map(|r| text(r, "type")).collect::<Vec<_>>(), ["applications", "services"]);
        assert_eq!(without_secret(json!([{"name": "k", "private_key": "x"}])), json!([{"name": "k"}]));
    }

    #[test]
    fn deployment_links_stay_on_the_server() {
        assert_eq!(page_address("https://c.example", "/project/1/x"), "https://c.example/project/1/x");
        assert_eq!(limit(&json!({"maxDeployments": "abc"})), 10);
        assert_eq!(limit(&json!({"maxDeployments": " 3 "})), 3);
    }
}
