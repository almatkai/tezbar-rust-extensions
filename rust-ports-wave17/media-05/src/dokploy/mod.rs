//! Dokploy: projects, services, deployments and servers of self-hosted Dokploy instances.
//!
//! `api` talks to an instance, `text` holds what needs no request, and the screens are divided
//! into `projects` (what an instance contains), `service` (one application, stack or database)
//! and `server` (Docker, storages and users). This file has the instances, the two lists over all
//! instances and the menu bar item.
mod api;
mod projects;
mod server;
mod service;
mod text;

use crate::kit::{self, After, App, Fault, Page, Row, View};
use crate::tray::{self, Menu, Source};
use api::{line, Api, Instance};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Bookmarks, the tag filters, what was used lately and the instance opened last. No keys.
const STORE: &str = "state";

struct Kind {
    /// The name in routes.
    name: &'static str,
    /// The list of an environment that holds this kind.
    list: &'static str,
    id: &'static str,
    glyph: &'static str,
    actions: &'static [&'static str],
}

const DATABASE: &[&str] = &["deploy", "rebuild", "start", "stop", "reload"];
const KINDS: [Kind; 8] = [
    Kind { name: "application", list: "applications", id: "applicationId", glyph: "🌐", actions: &["deploy", "redeploy", "start", "stop", "reload"] },
    Kind { name: "mariadb", list: "mariadb", id: "mariadbId", glyph: "🦭", actions: DATABASE },
    Kind { name: "mongo", list: "mongo", id: "mongoId", glyph: "🍃", actions: DATABASE },
    Kind { name: "mysql", list: "mysql", id: "mysqlId", glyph: "🐬", actions: DATABASE },
    Kind { name: "postgres", list: "postgres", id: "postgresId", glyph: "🐘", actions: DATABASE },
    Kind { name: "redis", list: "redis", id: "redisId", glyph: "🟥", actions: DATABASE },
    Kind { name: "libsql", list: "libsql", id: "libsqlId", glyph: "🪶", actions: DATABASE },
    Kind { name: "compose", list: "compose", id: "composeId", glyph: "🧩", actions: &["deploy", "redeploy", "start", "stop"] },
];

fn kind_of(service: &Value) -> Result<&'static Kind, Fault> {
    let name = ui::text(service, "type");
    KINDS.iter().find(|kind| kind.name == name).ok_or_else(|| Fault::from("This kind of service is not known"))
}

/// Only these two are built and deployed; they have domains, schedules and a history.
fn deployable(service: &Value) -> bool {
    matches!(ui::text(service, "type"), "application" | "compose")
}

fn count(scope: &Value) -> usize {
    KINDS.iter().map(|kind| kit::array(&scope[kind.list]).len()).sum()
}

/// The services of an environment as rows. `place` says where they are.
fn services(scope: &Value, place: &Value) -> Vec<Value> {
    let mut found = vec![];
    for kind in &KINDS {
        for one in kit::array(&scope[kind.list]) {
            let id = kit::id(&one[kind.id]);
            if id.is_empty() {
                continue;
            }
            // Dokploy allows a service without a name.
            let name = [line(one, "name"), line(one, "appName")].into_iter().find(|name| !name.is_empty()).unwrap_or_else(|| id.clone());
            let status = ui::text(one, if kind.name == "compose" { "composeStatus" } else { "applicationStatus" });
            found.push(kit::with(
                place.clone(),
                json!({
                    "type": kind.name, "id": id, "name": name, "appName": ui::text(one, "appName"), "status": status,
                    "description": ui::bounded(ui::text(one, "description"), 4000), "createdAt": one["createdAt"],
                }),
            ));
        }
    }
    found
}

fn place(instance: &Instance, project: &Value) -> Value {
    json!({"on": instance.id, "onName": instance.name, "panel": instance.url, "project": project["projectId"], "projectName": line(project, "name")})
}

/// Every service of a project, those of all its environments included.
fn all_services(project: &Value, place: &Value) -> Vec<Value> {
    if !project["environments"].is_array() {
        // Before version 0.25 a project had no environments.
        return services(project, &kit::with(place.clone(), json!({"env": "", "envName": place["projectName"]})));
    }
    let inside = |env: &Value| services(env, &kit::with(place.clone(), json!({"env": env["environmentId"], "envName": line(env, "name")})));
    kit::array(&project["environments"]).iter().flat_map(inside).collect()
}

/// Every service of an instance. The list of projects lacks names and states of databases, so each
/// project is fetched too.
async fn everything(instance: Instance) -> Result<Vec<Value>, Fault> {
    let api = Api::new(&instance)?;
    let projects = api.list("project.all", &[]).await?;
    let one = |project: &Value| {
        let (api, id) = (api.clone(), kit::id(&project["projectId"]));
        async move { api.get("project.one", &[("projectId", &id)]).await }
    };
    let mut found = vec![];
    for project in api::spread(kit::array(&projects).iter().map(one).collect()).await {
        let project = project?;
        found.extend(all_services(&project, &place(&instance, &project)));
    }
    Ok(found)
}

fn service_key(service: &Value) -> String {
    format!("{}-{}-{}", ui::text(service, "on"), ui::text(service, "type"), ui::text(service, "id"))
}

/// The panel page of a service.
fn service_page(service: &Value) -> Option<String> {
    let get = |name| ui::text(service, name);
    let tail = ["services", get("type"), get("id")];
    let mut path = vec!["dashboard", "project", get("project")];
    if !get("env").is_empty() {
        path.extend(["environment", get("env")]);
    }
    path.extend(tail);
    api::panel(get("panel"), &path)
}

fn status_icon(status: &str) -> Value {
    kit::tag(
        if status.is_empty() { "unknown" } else { status },
        match status {
            "done" => "green",
            "running" => "yellow",
            "error" => "red",
            _ => "secondary-text",
        },
    )
}

fn glyph(service: &Value) -> Value {
    kind_of(service).map_or(json!("📦"), |kind| json!(kind.glyph))
}

/// What can be done with a service wherever it is listed.
fn life_actions(view: &mut View, service: &Value) -> Vec<String> {
    let mut ids = vec![];
    for action in kind_of(service).map(|kind| kind.actions).unwrap_or_default() {
        let data = json!({"action": action, "service": service});
        ids.push(if *action == "stop" { kit::danger(view, "Stop", "life", data) } else { view.action(words(action).0, "life", data) });
    }
    ids
}

fn go(screen: Value, service: &Value) -> Value {
    json!({"visit": service_key(service), "screen": screen})
}

fn logs_screen(service: &Value) -> Value {
    // A stack has several containers; the user picks one first.
    if service["type"] == "compose" { kit::listing("containers", json!({"service": service})) } else { json!({"kind": "logs", "service": service}) }
}

fn website_actions(view: &mut View, service: &Value, page: Option<String>) -> Vec<String> {
    let mut ids = vec![];
    if deployable(service) {
        ids.push(view.action("Open Website", "site", service.clone()));
        kit::key(view, &["cmd"], "o");
    }
    if let Some(url) = page {
        ids.push(view.action("Open in Dokploy", "web", json!({"visit": service_key(service), "url": url})));
        kit::key(view, &["cmd", "shift"], "o");
    }
    ids
}

/// Title, what it is called when done, and the question before it.
fn words(action: &str) -> (&'static str, &'static str, &'static str) {
    match action {
        "deploy" => ("Deploy", "Deployed", "A new deployment starts and replaces what is running."),
        "redeploy" => ("Redeploy", "Redeployed", "The last version is built and started again and replaces what is running."),
        "rebuild" => ("Rebuild", "Rebuilt", "Dokploy sets the database up again from scratch. Everything stored in it is deleted."),
        "reload" => ("Reload", "Reloaded", "The service is restarted and is unreachable for a moment."),
        "stop" => ("Stop", "Stopped", "The service will be unreachable until it is started again."),
        _ => ("Start", "Started", ""),
    }
}

async fn life(ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
    let (service, action) = (&data["service"], ui::text(data, "action"));
    let kind = kind_of(service)?;
    if !kind.actions.contains(&action) {
        return Err("This service cannot do that".into());
    }
    let (title, past, question) = words(action);
    let name = ui::text(service, "name");
    if !question.is_empty() && !kit::confirm(ctx, &format!("{title} {name}?"), question, title).await? {
        return Ok(After::Stay);
    }
    visit(ctx, &service_key(service)).await?;
    let mut body = json!({kind.id: service["id"]});
    if action == "reload" {
        body["appName"] = service["appName"].clone();
    }
    let api = Api::of(ctx, ui::text(service, "on")).await?;
    api.post(&format!("{}.{action}", kind.name), body).await.map_err(|fault| Fault { title: format!("Could Not {title}"), ..fault })?;
    kit::changed(past, name)
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Remembers that something was used, so that it is listed earlier next time.
async fn visit(ctx: &ExtensionContext, key: &str) -> Result<(), Fault> {
    let key = key.to_owned();
    kit::change(ctx, STORE, move |state| {
        let now = now();
        if !state["recent"].is_object() {
            state["recent"] = json!({});
        }
        let Some(recent) = state["recent"].as_object_mut() else { return Ok(()) };
        let used = recent.get(&key).map_or(0., |entry| text::heat(entry, now));
        recent.insert(key, json!({"n": used + 1., "t": now}));
        // What faded away is forgotten.
        recent.retain(|_, entry| text::heat(entry, now) > 0.01);
        Ok(())
    })
    .await
}

/// The rows used often and lately first, the others in their own order.
fn ranked(mut rows: Vec<Value>, state: &Value, key: impl Fn(&Value) -> String) -> Value {
    let now = now();
    rows.sort_by(|a, b| {
        let heat = |row: &Value| text::heat(&state["recent"][key(row)], now);
        heat(b).total_cmp(&heat(a))
    });
    rows.into()
}

async fn opened(ctx: &ExtensionContext, id: &str) -> Result<(), Fault> {
    let id = id.to_owned();
    kit::change(ctx, STORE, move |state| {
        state["active"] = json!(id);
        Ok(())
    })
    .await
}

/// The menu for another instance on the screens that belong to one, when there are several.
fn instance_menu(screen: &Value, view: &mut View) -> Option<Value> {
    let all = kit::array(&screen["instances"]);
    if all.len() < 2 {
        return None;
    }
    let options = all.iter().map(|one| (ui::text(one, "id"), ui::text(one, "name")));
    Some(view.dropdown("Instance", ui::text(screen, "on"), "instance", options))
}

/// Fills in what a screen of one instance needs for its menu and its links.
async fn settle(ctx: &ExtensionContext, screen: &mut Value) -> Result<Api, Fault> {
    let all = api::instances(ctx).await?;
    screen["instances"] = all.iter().map(|one| json!({"id": one.id, "name": one.name})).collect();
    let on = ui::text(screen, "on");
    let instance = all.iter().find(|one| one.id == on).ok_or_else(|| Fault::titled("Instance Removed", "This instance is no longer saved in Tezbar."))?;
    (screen["panel"], screen["onName"]) = (json!(instance.url), json!(instance.name));
    Api::new(instance)
}

async fn copied(ctx: &ExtensionContext, text: &str, said: &str) -> Result<After, Fault> {
    Ok(After::Reply(ui::copy_text(ctx, text, said).await?))
}

/// The form values without the ones that must not come back in a view. The app keeps what is
/// typed in its fields by itself.
fn without(payload: &Value, secrets: &[&str]) -> Value {
    let mut payload = payload.clone();
    if let Some(values) = payload.get_mut("formValues").and_then(Value::as_object_mut) {
        values.retain(|name, _| !secrets.contains(&name.as_str()));
    }
    payload
}

fn milliseconds(raw: &Value) -> i64 {
    raw.as_str().and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok()).map_or(i64::MIN, |at| at.timestamp_millis())
}

/// Newest first; Dokploy does not promise an order.
fn newest(list: Value) -> Vec<Value> {
    let mut rows = match list {
        Value::Array(rows) => rows,
        _ => vec![],
    };
    rows.sort_by_key(|row| std::cmp::Reverse(milliseconds(&row["createdAt"])));
    rows
}

/// The parts of a deployment that are shown.
fn deployment(one: &Value) -> Value {
    json!({
        "deploymentId": kit::id(&one["deploymentId"]), "title": line(one, "title"), "description": line(one, "description"),
        "status": ui::text(one, "status"), "createdAt": one["createdAt"], "errorMessage": line(one, "errorMessage"),
        "rollbackId": one["rollbackId"], "pid": one["pid"],
    })
}

/// The latest deployment of each service of an instance.
async fn latest(instance: Instance) -> Result<Vec<Value>, Fault> {
    let api = Api::new(&instance)?;
    let central = match api.ask("deployment.allCentralized", json!({})).await {
        Ok(rows) => rows,
        // The route is newer than this Dokploy, or not for this key.
        Err(fault) if matches!(fault.title.as_str(), "Not Signed In" | "No Access" | "Not Found") => return latest_each(api, instance).await,
        Err(fault) => return Err(fault),
    };
    let mut found: Vec<Value> = vec![];
    let mut seen = std::collections::HashSet::new();
    for row in newest(api::only_list(central)?) {
        let kind = if row["application"].is_object() { "application" } else { "compose" };
        let one = &row[kind];
        let project = &one["environment"]["project"];
        let place = kit::with(place(&instance, project), json!({"env": one["environment"]["environmentId"], "envName": line(&one["environment"], "name")}));
        let list = if kind == "application" { "applications" } else { "compose" };
        for service in services(&json!({list: [one]}), &place) {
            if seen.insert(service_key(&service)) {
                found.push(kit::with(service, json!({"last": deployment(&row)})));
            }
        }
    }
    Ok(found)
}

async fn latest_each(api: Api, instance: Instance) -> Result<Vec<Value>, Fault> {
    let all: Vec<Value> = everything(instance).await?.into_iter().filter(deployable).collect();
    let jobs = all.iter().map(|service| {
        let (api, service) = (api.clone(), service.clone());
        async move { service::history(&api, &service).await }
    });
    let results = api::spread(jobs.collect()).await;
    let state = |result: Result<Vec<Value>, Fault>| match result {
        Ok(rows) => json!({"last": rows.first()}),
        Err(fault) => json!({"trouble": fault.message}),
    };
    Ok(all.into_iter().zip(results).map(|(service, result)| kit::with(service, state(result))).collect())
}

struct Dokploy {
    command: String,
}

impl Dokploy {
    /// Loads something from every instance. One that fails is named and does not hide the others.
    async fn gather<F>(&self, ctx: &ExtensionContext, screen: &mut Value, work: impl Fn(Instance) -> F) -> Result<Vec<Value>, Fault>
    where
        F: std::future::Future<Output = Result<Vec<Value>, Fault>> + Send + 'static,
    {
        let all = api::instances(ctx).await?;
        screen["none"] = json!(all.is_empty());
        let results = api::spread(all.iter().cloned().map(work).collect()).await;
        let (mut found, mut failed) = (vec![], vec![]);
        for (instance, result) in all.iter().zip(results) {
            match result {
                Ok(rows) => found.extend(rows),
                Err(fault) => failed.push(json!({"name": instance.name, "error": fault.message})),
            }
        }
        screen["failed"] = failed.into();
        Ok(found)
    }

    fn instances_page(&self, screen: &Value, view: &mut View) -> Page {
        let add = |view: &mut View| {
            let id = view.action("Add Instance", "push", json!({"kind": "instance"}));
            kit::key(view, &["cmd"], "n");
            id
        };
        if screen["damaged"].is_string() {
            let ids = [kit::refresh(view), kit::danger(view, "Remove All Instances", "forget", Value::Null)];
            let root = kit::searchable(screen, "Search instances", false, vec![ui::empty("List.EmptyView", "Saved Instances Cannot Be Read", ui::text(screen, "damaged"), &ids)]);
            return Page::new("Instances", root);
        }
        let (rows, hidden) = kit::window(screen, kit::array(&screen["all"]).iter(), |one| format!("{} {}", ui::text(one, "name"), ui::text(one, "url")));
        let mut children = vec![];
        for one in rows {
            let id = ui::text(one, "id");
            let mut actions = vec![];
            for (title, kind) in [("Projects", "projects"), ("Docker", "docker"), ("S3 Destinations", "destinations"), ("Users", "users")] {
                actions.push(view.action(title, "go", json!({"active": id, "screen": kit::listing(kind, json!({"on": id}))})));
            }
            actions.push(add(view));
            actions.push(view.action("Edit Instance", "push", json!({"kind": "instance", "id": id, "name": one["name"], "url": one["url"]})));
            kit::key(view, &["cmd"], "e");
            actions.push(kit::danger(view, "Delete Instance", "delete-instance", one.clone()));
            let accessories = if screen["active"] == *id { vec![kit::tag("Active", "green")] } else { vec![] };
            children.push(Row { id, title: ui::text(one, "name"), subtitle: ui::text(one, "url"), icon: json!("🔑"), accessories, actions }.build());
        }
        if children.is_empty() {
            let ids = [add(view)];
            children.push(kit::nothing(screen, "No Instances Yet", "Add your Dokploy server to get started.", &ids));
        }
        Page::new("Instances", kit::searchable(screen, "Search instances", hidden, children))
    }

    fn instance_form(&self, screen: &Value, view: &mut View) -> Page {
        let old = screen["id"].is_string();
        let hint = if old { "Leave empty to keep the saved key" } else { "Made in Dokploy under Settings > Profile > API Keys" };
        let fields = vec![
            kit::field("TextField", "name", "Name", screen, json!(ui::text(screen, "name")), json!({"placeholder": "Dokploy Instance", "info": "Tells your instances apart."})),
            kit::field("TextField", "url", "Instance URL", screen, json!(ui::text(screen, "url")), json!({"placeholder": "https://dokploy.example.com", "info": "The full address, with the port if there is one."})),
            kit::field("PasswordField", "key", "API Key", screen, json!(""), json!({"placeholder": hint})),
        ];
        let submit = view.submit(if old { "Save Instance" } else { "Verify & Add" }, "keep-instance", Value::Null);
        Page::new(if old { "Edit Instance" } else { "Add Instance" }, kit::form(fields, vec![submit]))
    }

    async fn keep_instance(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let safe = without(payload, &["key"]);
        let mut all = api::instances(ctx).await?;
        let id = screen["id"].as_str().map(str::to_owned);
        let old = id.as_ref().and_then(|id| all.iter().find(|one| one.id == *id).cloned());
        let name = ui::clean_line(kit::given(payload, "name"), 200);
        let mut key = kit::given(payload, "key").to_owned();
        let url = kit::server(kit::given(payload, "url"));
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        let origin = |raw: &str| url::Url::parse(raw).map(|url| url.origin().ascii_serialization()).unwrap_or_default();
        match (&url, &old) {
            (Err(error), _) => errors.push(("url", error.clone())),
            (Ok(url), Some(old)) if key.is_empty() && origin(url) == origin(&old.url) => key = old.key.clone(),
            // A saved key goes only to the server it was entered for.
            (Ok(_), Some(_)) if key.is_empty() => errors.push(("key", "Enter the API key again for the new address".into())),
            _ => {}
        }
        if key.is_empty() && !errors.iter().any(|(field, _)| *field != "name") {
            errors.push(("key", "Enter the API key".into()));
        }
        if !key.is_empty() && key.chars().any(|c| !c.is_ascii_graphic()) {
            errors.push(("key", "This does not look like an API key".into()));
        }
        let changed = old.as_ref().is_none_or(|old| old.key != key);
        if changed && !key.is_empty() && all.iter().any(|one| one.key == key && Some(&one.id) != id.as_ref()) {
            errors.push(("key", "Another instance already uses this API key".into()));
        }
        let url = match url {
            Ok(url) if errors.is_empty() => url,
            _ => return Err(kit::invalid(screen, &safe, &errors)),
        };
        kit::typed(screen, &safe);
        let record = Instance { id: id.map_or_else(kit::fresh_id, Ok)?, name: name.clone(), url, key };
        api::verify(&record).await.map_err(|fault| Fault { title: if old.is_some() { "Could Not Save".into() } else { "Could Not Add".into() }, ..fault })?;
        match all.iter_mut().find(|one| one.id == record.id) {
            Some(place) => *place = record,
            None => all.push(record),
        }
        api::keep(ctx, &all).await?;
        tray::wake();
        kit::done(if old.is_some() { "Saved" } else { "Added" }, name)
    }

    async fn delete_instance(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let (id, name) = (ui::text(data, "id"), ui::text(data, "name"));
        let message = format!("“{name}” is removed from Tezbar only. Its API key stays valid and nothing changes on the server. To connect again you need the address and the key.");
        if !kit::confirm(ctx, "Delete This Instance?", &message, "Delete").await? {
            return Ok(After::Stay);
        }
        let mut all = api::instances(ctx).await?;
        all.retain(|one| one.id != id);
        api::keep(ctx, &all).await?;
        let (gone, next) = (id.to_owned(), all.first().map(|one| one.id.clone()));
        kit::change(ctx, STORE, move |state| {
            if state["active"] == *gone {
                state["active"] = json!(next);
            }
            Ok(())
        })
        .await?;
        tray::wake();
        kit::changed("Deleted", name)
    }

    /// Deploy Service and Deployments: the rows of all instances.
    fn overview(&self, screen: &Value, view: &mut View) -> Page {
        let feed = screen["kind"] == "feed";
        let title = if feed { "Deployments" } else { "Deploy Service" };
        let mut children = vec![];
        if screen["none"] == true {
            let ids = [view.action("Add Instance", "push", json!({"kind": "instance"}))];
            let message = if feed { "Add an instance to see its deployments." } else { "Add an instance to search its services." };
            children.push(ui::empty("List.EmptyView", "No Instances Yet", message, &ids));
            return Page::new(title, kit::searchable(screen, "", false, children));
        }
        let mut failed = vec![];
        for one in kit::array(&screen["failed"]) {
            let actions = vec![view.action("Retry", "refresh", Value::Null)];
            let name = ui::text(one, "name");
            failed.push(Row { id: &format!("failed-{name}-{}", failed.len()), title: name, subtitle: ui::text(one, "error"), icon: kit::icon("⚠", "red"), actions, ..Row::default() }.build());
        }
        if !failed.is_empty() {
            children.push(ui::section("Could Not Load", failed));
        }
        let place = |service: &Value| {
            let (project, env) = (ui::text(service, "projectName"), ui::text(service, "envName"));
            let tail = if env == project || env.is_empty() { String::new() } else { format!(" / {env}") };
            format!("{} / {project}{tail}", ui::text(service, "onName"))
        };
        let words = |service: &&Value| format!("{} {} {}", ui::text(service, "name"), ui::text(service, "appName"), place(service));
        let (rows, hidden) = kit::window(screen, kit::array(&screen["services"]).iter(), words);
        for service in rows {
            let mut actions = vec![];
            let mut accessories = vec![];
            if feed {
                actions.push(view.action("View Deployments", "push", kit::listing("history", json!({"service": service}))));
                let last = &service["last"];
                if last.is_object() {
                    accessories.extend([status_icon(ui::text(last, "status")), kit::note(kit::moment(ui::text(last, "createdAt"), kit::MINUTE))]);
                } else {
                    accessories.push(kit::note(if service["trouble"].is_string() { "Could not load" } else { "Never deployed" }));
                }
            } else {
                accessories.push(status_icon(ui::text(service, "status")));
            }
            actions.extend(life_actions(view, service));
            actions.push(view.action("View Logs", "go", go(logs_screen(service), service)));
            actions.push(kit::refresh(view));
            let page = service_page(service).map(|page| if feed { format!("{page}?tab=deployments") } else { page });
            actions.extend(website_actions(view, service, page));
            children.push(Row { id: &service_key(service), title: ui::text(service, "name"), subtitle: &place(service), icon: glyph(service), accessories, actions }.build());
        }
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            let (head, body) = if feed { ("No Deployments", "Nothing has been deployed yet on your instances.") } else { ("No Services", "Your instances have no services yet.") };
            children.push(kit::nothing(screen, head, body, &ids));
        }
        Page::new(title, kit::searchable(screen, if feed { "Search deployments" } else { "Search services" }, hidden, children))
    }
}

impl App for Dokploy {
    fn home(&self, _: &Value) -> Value {
        kit::listing(
            match self.command.as_str() {
                "deploy-service" => "find",
                "deployments" => "feed",
                _ => "instances",
            },
            json!({}),
        )
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = ui::text(screen, "kind").to_owned();
        match kind.as_str() {
            "instances" => {
                let state = kit::saved(ctx, STORE).await?;
                let (all, damaged) = match api::instances(ctx).await {
                    Ok(all) => (all, Value::Null),
                    Err(fault) => (vec![], json!(fault.message)),
                };
                (screen["active"], screen["damaged"]) = (state["active"].clone(), damaged);
                screen["all"] = all.iter().map(|one| json!({"id": one.id, "name": one.name, "url": one.url})).collect();
            }
            "find" => {
                let state = kit::saved(ctx, STORE).await?;
                let found = self.gather(ctx, screen, everything).await?;
                screen["services"] = ranked(found, &state, service_key);
            }
            "feed" => {
                let mut found = self.gather(ctx, screen, latest).await?;
                found.sort_by_key(|row| std::cmp::Reverse(milliseconds(&row["last"]["createdAt"])));
                screen["services"] = found.into();
            }
            "instance" => {}
            _ => {
                if !projects::load(ctx, &kind, screen).await? && !service::load(ctx, &kind, screen).await? {
                    server::load(ctx, &kind, screen).await?;
                }
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match ui::text(screen, "kind") {
            "instances" => self.instances_page(screen, view),
            "instance" => self.instance_form(screen, view),
            "find" | "feed" => self.overview(screen, view),
            kind => projects::draw(kind, screen, view)
                .or_else(|| service::draw(kind, screen, view))
                .or_else(|| server::draw(kind, screen, view))
                .unwrap_or_else(|| Page::new("Dokploy", kit::detail("This screen is gone. Go back.", vec![], vec![]))),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        if screen["kind"] == "events" { Some(server::range_menu(screen, view)) } else { instance_menu(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "keep-instance" => self.keep_instance(ctx, payload, screen).await,
            "delete-instance" => self.delete_instance(ctx, &data).await,
            "forget" => {
                if !kit::confirm(ctx, "Remove All Instances?", "The saved addresses and API keys cannot be read any more and are deleted from Tezbar. Nothing changes on your servers.", "Remove").await? {
                    return Ok(After::Stay);
                }
                api::forget(ctx).await?;
                kit::changed("Instances Removed", "")
            }
            "go" => {
                if let Some(id) = data["active"].as_str() {
                    opened(ctx, id).await?;
                }
                if let Some(key) = data["visit"].as_str() {
                    visit(ctx, key).await?;
                }
                Ok(After::Push(data["screen"].clone()))
            }
            "web" => {
                visit(ctx, ui::text(&data, "visit")).await?;
                Ok(After::Reply(ui::open_url(ctx, ui::text(&data, "url")).await?))
            }
            "instance" => {
                let id = kit::given(payload, "value").to_owned();
                if !kit::array(&screen["instances"]).iter().any(|one| one["id"] == *id) || screen["on"] == *id {
                    return Ok(After::Redraw);
                }
                opened(ctx, &id).await?;
                *screen = kit::listing(ui::text(screen, "kind"), json!({"on": id, "query": screen["query"]}));
                Ok(After::Reload)
            }
            "life" => life(ctx, &data).await,
            _ => {
                if let Some(after) = projects::act(ctx, verb, &data, payload, screen).await {
                    return after;
                }
                if let Some(after) = service::act(ctx, verb, &data, payload, screen).await {
                    return after;
                }
                server::act(ctx, verb, &data, payload, screen).await
            }
        }
    }
}

pub struct Bar;

impl Source for Bar {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "Server Health";
    const EVERY: Duration = Duration::from_secs(15 * 60);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let limit = text::threshold(preferences["diskThreshold"].as_str().unwrap_or("90"));
        let all = api::instances(ctx).await.map_err(|fault| fault.message)?;
        let jobs = all.iter().cloned().map(|instance| async move { health(&instance).await });
        let results = api::spread(jobs.collect()).await;
        let mut menu = Menu::new("Dokploy Server Health");
        let mut trouble = vec![];
        for (instance, result) in all.iter().zip(&results) {
            match result {
                Ok(health) if text::percent(health) >= limit => trouble.push(format!("{}: disk at {:.0}%", instance.name, text::percent(health))),
                Ok(_) => {}
                Err(fault) => trouble.push(format!("{}: {}", instance.name, fault.message)),
            }
        }
        if all.is_empty() {
            menu.label("No Instances Yet");
        }
        if !trouble.is_empty() {
            menu.title = "⚠".into();
            menu.tooltip = format!("Dokploy: {}", trouble.join("; "));
            menu.label("Needs Attention");
            for entry in &trouble {
                menu.label(entry);
            }
            menu.separator();
        }
        for (instance, result) in all.iter().zip(&results) {
            menu.label(&instance.name);
            match result {
                Ok(health) => {
                    menu.label(&format!("Disk: {} / {}", text::gigabytes(&health["disk"]["usedBytes"]), text::gigabytes(&health["disk"]["totalBytes"])));
                    menu.label(&format!("Memory: {} / {}", text::gigabytes(&health["resources"]["memUsedBytes"]), text::gigabytes(&health["resources"]["memTotalBytes"])));
                    menu.label(&format!("Containers: {}", health["containers"]["containerCount"].as_u64().unwrap_or(0)));
                }
                Err(_) => menu.label("Could not load health"),
            }
            menu.separator();
        }
        menu.command("Open Deployments", "deployments");
        menu.command("Open Deploy Service", "deploy-service");
        menu.command("Open Instances", "instances");
        Ok(menu)
    }

    async fn clicked(_: &ExtensionContext, _: &Value) -> Result<(), String> {
        Ok(())
    }
}

async fn health(instance: &Instance) -> Result<Value, Fault> {
    let health = Api::new(instance)?.get("docker.getServerHealth", &[]).await?;
    // When its own check failed, Dokploy says so here and sends zeros for everything else.
    let error = line(&health, "error");
    if !error.is_empty() {
        return Err(Fault::titled("Health Unknown", error));
    }
    if !health["disk"].is_object() {
        return Err(api::unexpected());
    }
    Ok(health)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "menu-bar" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        let preferences = &payload["preferences"];
        if preferences["showIcon"] == false {
            return tray::disable::<Bar>(ctx).await;
        }
        return tray::enable::<Bar>(ctx, json!({"diskThreshold": preferences["diskThreshold"]})).await;
    }
    kit::serve(&Dokploy { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_of_both_kinds_of_projects() {
        let place = json!({"on": "i", "onName": "Дом", "panel": "http://a.example", "project": "p", "projectName": "Сайт"});
        let old = json!({"applications": [{"applicationId": "1", "name": "", "appName": "web-x"}], "redis": [{"redisId": "2", "applicationStatus": "done"}], "compose": [{"name": "lost"}]});
        let found = all_services(&old, &place);
        assert_eq!((found.len(), &found[0]["name"], &found[1]["name"], &found[1]["status"]), (2, &json!("web-x"), &json!("2"), &json!("done")));
        assert_eq!(service_page(&found[0]).unwrap(), "http://a.example/dashboard/project/p/services/application/1");
        let new = json!({"environments": [{"environmentId": "e", "name": "prod", "compose": [{"composeId": "3", "composeStatus": "error"}]}, null]});
        let found = all_services(&new, &place);
        assert_eq!((found.len(), &found[0]["status"], &found[0]["envName"]), (1, &json!("error"), &json!("prod")));
        assert_eq!(service_page(&found[0]).unwrap(), "http://a.example/dashboard/project/p/environment/e/services/compose/3");
        assert_eq!((count(&old), count(&json!(null))), (3, 0));
    }

    #[test]
    fn rows_used_lately_come_first() {
        let rows = vec![json!("a"), json!("b"), json!("c")];
        let state = json!({"recent": {"c": {"n": 1., "t": now()}}});
        assert_eq!(ranked(rows, &state, |row| row.as_str().unwrap().to_owned()), json!(["c", "a", "b"]));
        let sorted = newest(json!([{"createdAt": "2026-01-01T00:00:00Z"}, {"createdAt": null}, {"createdAt": "2026-02-01T00:00:00Z"}]));
        assert_eq!((&sorted[0]["createdAt"], &sorted[2]["createdAt"]), (&json!("2026-02-01T00:00:00Z"), &Value::Null));
    }

    #[test]
    fn secrets_do_not_return_to_a_form() {
        assert_eq!(without(&json!({"formValues": {"a": 1, "key": "x"}}), &["key"]), json!({"formValues": {"a": 1}}));
    }
}
