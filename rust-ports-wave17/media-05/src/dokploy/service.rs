//! One application, stack or database: logs, deployments, environment, domains, backups,
//! schedules, connection strings and its removal.
use super::{api::{self, line, Api}, copied, deployable, deployment, kind_of, newest, service_key, status_icon, text, visit, without};
use crate::kit::{self, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const TAIL: u64 = 200;
const SHOWN: usize = 300_000;
const BACKUPS: [(&str, &str, &str); 5] = [
    ("postgres", "PostgreSQL", "backup.manualBackupPostgres"),
    ("mariadb", "MariaDB", "backup.manualBackupMariadb"),
    ("mysql", "MySQL", "backup.manualBackupMySql"),
    ("mongo", "MongoDB", "backup.manualBackupMongo"),
    ("compose", "", "backup.manualBackupCompose"),
];
const CERTIFICATES: [(&str, &str); 3] = [("letsencrypt", "Let's Encrypt"), ("none", "None"), ("custom", "Custom")];

/// The servers that Dokploy manages besides its own one, for `server_field`.
pub async fn load_servers(api: &Api, screen: &mut Value) {
    let (servers, error) = match api.list("server.all", &[]).await {
        Ok(all) => (all, Value::Null),
        Err(fault) => (json!([]), json!(fault.message)),
    };
    let mut options = vec![json!(["", "Dokploy's own server"])];
    options.extend(kit::array(&servers).iter().filter_map(|server| {
        let id = [kit::id(&server["serverId"]), kit::id(&server["id"])].into_iter().find(|id| !id.is_empty())?;
        Some(json!([id, line(server, "name")]))
    }));
    (screen["servers"], screen["serversError"]) = (options.into(), error);
}

pub fn server_field(screen: &Value) -> Value {
    if let Some(error) = screen["serversError"].as_str() {
        return kit::describe("Server", &format!("The other servers could not be loaded: {error}"));
    }
    let info = "Without a choice it runs on the server that Dokploy itself runs on.";
    kit::field("Dropdown", "serverId", "Server (Optional)", screen, json!(""), json!({"options": screen["servers"], "info": info}))
}

/// The names of the services in a compose file.
async fn containers(api: &Api, compose: &str) -> Result<Vec<String>, Fault> {
    let answer = api.get("compose.loadServices", &[("composeId", compose), ("type", "fetch")]).await?;
    let name = |one: &Value| one.as_str().or(one["name"].as_str()).or(one["serviceName"].as_str()).map(|name| ui::clean_line(name, 200));
    Ok(kit::array(&answer).iter().filter_map(name).filter(|name| !name.is_empty()).collect())
}

/// Loads the choices of `container_field` when the service is a stack.
async fn load_containers(api: &Api, screen: &mut Value) {
    if screen["service"]["type"] != "compose" {
        return;
    }
    let id = ui::text(&screen["service"], "id").to_owned();
    (screen["containers"], screen["containersError"]) = match containers(api, &id).await {
        Ok(names) => (json!(names), Value::Null),
        Err(fault) => (json!([]), json!(fault.message)),
    };
}

fn container_field(screen: &Value, info: &str, chosen: &str, fields: &mut Vec<Value>) {
    if screen["service"]["type"] != "compose" {
        return;
    }
    if let Some(error) = screen["containersError"].as_str() {
        fields.push(kit::describe("Container", &format!("The containers could not be loaded: {error}")));
        return;
    }
    let mut names = kit::strings(&screen["containers"]);
    // An entry may name a container that has left the compose file.
    if !chosen.is_empty() && !names.iter().any(|name| name == chosen) {
        names.push(chosen.to_owned());
    }
    let first = names.first().cloned().unwrap_or_default();
    let options: Vec<Value> = names.iter().map(|name| json!([name, name])).collect();
    fields.push(kit::field("Dropdown", "container", "Container", screen, json!(if chosen.is_empty() { &first } else { chosen }), json!({"options": options, "info": info})));
}

fn retry_containers(screen: &Value, view: &mut View, actions: &mut Vec<String>) {
    if screen["containersError"].is_string() {
        actions.push(view.action("Retry Loading Containers", "refresh", Value::Null));
    }
}

/// The deployments of an application or a stack, newest first.
pub async fn history(api: &Api, service: &Value) -> Result<Vec<Value>, Fault> {
    let kind = kind_of(service)?;
    let procedure = if kind.name == "compose" { "deployment.allByCompose" } else { "deployment.all" };
    let rows = api::only_list(api.ask(procedure, json!({kind.id: service["id"]})).await?)?;
    Ok(newest(rows).iter().map(deployment).collect())
}

fn trimmed(rows: &Value, names: &[&str]) -> Value {
    kit::array(rows).iter().map(|row| names.iter().map(|name| ((*name).to_owned(), row[*name].clone())).collect::<serde_json::Map<_, _>>()).map(Value::Object).collect()
}

fn tail(log: &str) -> &str {
    let mut from = log.len().saturating_sub(SHOWN);
    while !log.is_char_boundary(from) {
        from += 1;
    }
    &log[from..]
}

/// The actions that open a screen of this file.
pub fn view_actions(view: &mut View, service: &Value) -> Vec<String> {
    let kind = ui::text(service, "type");
    let with = |name: &str| kit::listing(name, json!({"service": service}));
    let mut ids = vec![];
    if deployable(service) {
        ids.push(view.action("View Deployments", "push", with("history")));
    }
    ids.push(view.action("View Environment", "push", json!({"kind": "env", "service": service})));
    if deployable(service) {
        ids.push(view.action("View Domains", "push", with("domains")));
    }
    if BACKUPS.iter().any(|(name, ..)| *name == kind) {
        ids.push(view.action("View Backups", "push", with("backups")));
    }
    if deployable(service) {
        ids.push(view.action("View Schedules", "push", with("schedules")));
    }
    if matches!(kind, "postgres" | "mariadb" | "mysql" | "mongo" | "redis") {
        for (title, what, letter) in [("Copy Internal Connection String", "internal", "i"), ("Copy External Connection String", "external", "e"), ("Copy Password", "password", "")] {
            ids.push(view.action(title, "database", json!({"what": what, "service": service})));
            if !letter.is_empty() {
                kit::key(view, &["cmd", "shift"], letter);
            }
        }
    }
    ids
}

pub async fn load(ctx: &ExtensionContext, kind: &str, screen: &mut Value) -> Result<bool, Fault> {
    if !matches!(kind, "logs" | "containers" | "history" | "build-logs" | "env" | "env-form" | "domains" | "domain-form" | "sites" | "backups" | "backup-form" | "schedules" | "schedule-form" | "runs") {
        return Ok(false);
    }
    if matches!(kind, "sites" | "env-form") {
        return Ok(true);
    }
    let service = screen["service"].clone();
    let api = Api::of(ctx, ui::text(&service, "on")).await?;
    let id = ui::text(&service, "id");
    let of = kind_of(&service)?;
    match kind {
        "logs" => {
            let mut input = json!({of.id: id, "tail": TAIL, "since": "all"});
            if screen["container"].is_string() {
                input["containerId"] = screen["container"].clone();
            }
            let log = api.ask(&format!("{}.readLogs", of.name), input).await?;
            screen["log"] = json!(tail(&text::plain(log.as_str().unwrap_or_default())));
        }
        "containers" => {
            // The list of projects leaves out the app name of a stack.
            let stack = api.get("compose.one", &[("composeId", id)]).await?;
            let (app, server) = (ui::text(&stack, "appName"), ui::text(&stack, "serverId"));
            let query: &[(&str, &str)] = if server.is_empty() { &[] } else { &[("serverId", server)] };
            let (all, names) = tokio::join!(api.list("docker.getContainers", query), containers(&api, id));
            let names = names?;
            // The app name alone would also match a stack whose name begins the same way.
            let ours = |one: &Value| !app.is_empty() && names.iter().any(|name| ui::text(one, "name").starts_with(&format!("{app}-{name}-")));
            let rows: Vec<Value> = kit::array(&all?).iter().filter(|one| ours(one)).cloned().collect();
            screen["found"] = trimmed(&json!(rows), &["containerId", "name", "state", "status"]);
            screen["expected"] = json!(names.join(", "));
        }
        "history" => {
            let queue = async { api::only_list(api.ask("deployment.queueList", json!({})).await?) };
            let (rows, queue) = tokio::join!(history(&api, &service), queue);
            screen["rows"] = rows?.into();
            // The queue is that of the whole organization. Older versions do not show it.
            screen["waiting"] = match queue {
                Ok(jobs) => json!(kit::array(&jobs).iter().filter(|job| job["state"] == "waiting" && job["data"][of.id] == *id).count()),
                Err(_) => Value::Null,
            };
        }
        "build-logs" => {
            let log = api.ask("deployment.readLogs", json!({"deploymentId": screen["deployment"], "tail": TAIL})).await?;
            screen["log"] = json!(tail(&text::plain(log.as_str().unwrap_or_default())));
        }
        "env" => {
            let one = api.get(&format!("{}.one", of.name), &[(of.id, id)]).await?;
            if !one.is_object() {
                return Err(api::unexpected());
            }
            let app = of.name == "application";
            // A build with a Dockerfile is the only one that reads the other two, but a save always
            // writes all of them, so they are kept.
            screen["env"] = json!({
                "env": one["env"], "buildArgs": one["buildArgs"], "buildSecrets": one["buildSecrets"],
                "createEnvFile": one["createEnvFile"] == true, "docker": app && one["buildType"] == "dockerfile",
            });
        }
        "domains" => {
            let route = if of.name == "compose" { "domain.byComposeId" } else { "domain.byApplicationId" };
            let rows = api.list(route, &[(of.id, id)]).await?;
            screen["rows"] = trimmed(&rows, &["domainId", "host", "path", "port", "https", "serviceName", "enabled"]);
        }
        "domain-form" => {
            let route = format!("{}.one", of.name);
            let query = [(of.id, id)];
            let (one, ()) = tokio::join!(api.get(&route, &query), load_containers(&api, screen));
            // Without it only the suggestion of a domain is missing.
            let one = one.unwrap_or_default();
            (screen["serverId"], screen["appName"]) = (one["serverId"].clone(), one["appName"].clone());
        }
        "backups" => {
            let one = api.get(&format!("{}.one", of.name), &[(of.id, id)]).await?;
            screen["rows"] = kit::array(&one["backups"])
                .iter()
                .map(|row| {
                    let slim = trimmed(&json!([row]), &["backupId", "schedule", "enabled", "prefix", "destinationId", "keepLatestCount", "database", "databaseType", "serviceName"]);
                    kit::with(slim[0].clone(), json!({"destination": line(&row["destination"], "name")}))
                })
                .collect();
        }
        "backup-form" => {
            let (places, ()) = tokio::join!(api.list("destination.all", &[]), load_containers(&api, screen));
            (screen["destinations"], screen["destinationsError"]) = match places {
                Ok(all) => (kit::array(&all).iter().map(|one| json!([kit::id(&one["destinationId"]), line(one, "name")])).collect(), Value::Null),
                Err(fault) => (json!([]), json!(fault.message)),
            };
        }
        "schedules" => {
            let rows = api.list("schedule.list", &[("id", id), ("scheduleType", of.name)]).await?;
            screen["rows"] = trimmed(&rows, &["scheduleId", "name", "description", "cronExpression", "command", "shellType", "enabled", "timezone", "serviceName"]);
        }
        "schedule-form" => load_containers(&api, screen).await,
        _ => {
            let rows = api::only_list(api.ask("deployment.allByType", json!({"id": screen["schedule"], "type": "schedule"})).await?)?;
            screen["rows"] = newest(rows).iter().map(deployment).collect();
        }
    }
    Ok(true)
}

pub fn draw(kind: &str, screen: &Value, view: &mut View) -> Option<Page> {
    let service = &screen["service"];
    let name = ui::text(service, "name");
    Some(match kind {
        "logs" | "build-logs" => logs_page(kind, screen, view),
        "containers" => {
            let (rows, hidden) = kit::window(screen, kit::array(&screen["found"]).iter(), |one| ui::text(one, "name").into());
            let mut children = vec![];
            for one in rows {
                let below = json!({"kind": "logs", "service": service, "container": one["containerId"], "containerName": one["name"]});
                let actions = vec![view.action("View Logs", "push", below), kit::refresh(view)];
                let accessories = vec![kit::tag(line(one, "state"), "secondary-text"), kit::note(line(one, "status"))];
                children.push(Row { id: ui::text(one, "containerId"), title: ui::text(one, "name"), icon: json!("📦"), accessories, actions, ..Row::default() }.build());
            }
            if children.is_empty() {
                let ids = [kit::refresh(view)];
                let expected = ui::text(screen, "expected");
                let message = if expected.is_empty() { "This stack has no services yet.".to_owned() } else { format!("No container of this stack is running. Its services: {expected}.") };
                children.push(kit::nothing(screen, "No Containers", &message, &ids));
            }
            Page::new("Choose a Container", kit::searchable(screen, "Search containers", hidden, children))
        }
        "history" => history_page(screen, view),
        "env" => env_page(screen, view),
        "env-form" => {
            let env = &screen["env"];
            let area = |id: &str, title: &str, example: &str, info: &str| kit::field("TextArea", id, title, screen, json!(ui::text(env, id)), json!({"placeholder": example, "info": info}));
            let mut fields = vec![area("env", "Environment", "PORT=3000", "One KEY=value per line. Lines that start with # are kept. Saving does not restart the service.")];
            if env["docker"] == true {
                fields.push(area("buildArgs", "Build Arguments", "NODE_VERSION=20", "For the Docker build only. They stay readable in the history of the image, so a secret does not belong here."));
                fields.push(area("buildSecrets", "Build Secrets", "NPM_TOKEN=…", "For the Docker build only, and never part of the image."));
                fields.push(kit::field("Checkbox", "createEnvFile", "", screen, env["createEnvFile"].clone(), json!({"label": "Write the environment to a .env file"})));
            }
            Page::new(format!("{name} - Edit Environment"), kit::form(fields, vec![view.submit("Save", "save-env", Value::Null)]))
        }
        "domains" => domains_page(screen, view),
        "domain-form" => domain_form(screen, view),
        "sites" => {
            let (rows, hidden) = kit::window(screen, kit::array(&screen["sites"]).iter(), |one| ui::text(one, "url").into());
            let row = |one: &Value| {
                let url = ui::text(one, "url");
                let mut actions = vec![];
                kit::link(view, &mut actions, "Open in Browser", url);
                actions.push(kit::copy(view, "Copy URL", url, "URL Copied"));
                Row { id: ui::text(one, "id"), title: url, icon: json!("🌐"), accessories: vec![kit::tag(ui::text(one, "container"), "secondary-text")], actions, ..Row::default() }.build()
            };
            let children = rows.into_iter().map(row).collect();
            Page::new(format!("{name} - Open Website"), kit::searchable(screen, "Search addresses", hidden, children))
        }
        "backups" => backups_page(screen, view),
        "backup-form" => backup_form(screen, view),
        "schedules" => schedules_page(screen, view),
        "schedule-form" => schedule_form(screen, view),
        "runs" => {
            let title = ui::text(screen, "title");
            let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |one| ui::text(one, "title").into());
            let mut children: Vec<Value> = rows.into_iter().map(|one| deployment_row(view, one, service, "View Logs")).collect();
            if children.is_empty() {
                let ids = [kit::refresh(view)];
                children.push(kit::nothing(screen, "No Runs Yet", &format!("{title} has not run yet."), &ids));
            }
            Page::new(format!("{title} - Runs"), kit::searchable(screen, "Search runs", hidden, children))
        }
        _ => return None,
    })
}

fn logs_page(kind: &str, screen: &Value, view: &mut View) -> Page {
    let log = ui::text(screen, "log");
    let markdown = if log.trim().is_empty() { "No logs yet.".to_owned() } else { kit::fenced("", log.trim_end()) };
    let mut actions = vec![kit::refresh(view)];
    let title = if kind == "build-logs" {
        format!("{} Logs", ui::text(screen, "title"))
    } else {
        let following = screen["live"] == true;
        actions.push(view.action(if following { "Stop Following" } else { "Start Following" }, "follow", Value::Null));
        let container = ui::text(screen, "containerName");
        if !container.is_empty() {
            actions.push(view.action("Change Container", "back", Value::Null));
        }
        let place = if container.is_empty() { String::new() } else { format!(" ({container})") };
        format!("{}{place} Logs{}", ui::text(&screen["service"], "name"), if following { " (Following)" } else { "" })
    };
    if !log.trim().is_empty() {
        actions.push(view.action("Copy Logs", "copy-logs", Value::Null));
    }
    Page::new(title, kit::detail(&markdown, vec![], actions))
}

fn deployment_row(view: &mut View, one: &Value, service: &Value, open: &str) -> Value {
    let (id, title, status) = (ui::text(one, "deploymentId"), ui::text(one, "title"), ui::text(one, "status"));
    let mut actions = vec![view.action(open, "push", json!({"kind": "build-logs", "service": service, "deployment": id, "title": title}))];
    if open != "View Logs" {
        if one["rollbackId"].is_string() {
            actions.push(view.action("Roll Back", "deployment", json!({"do": "rollback", "one": one})));
        }
        // Only a deployment with a process of its own can be stopped by itself.
        if status == "running" && !kit::id(&one["pid"]).is_empty() {
            actions.push(kit::danger(view, "Cancel Deployment", "deployment", json!({"do": "cancel", "one": one})));
        }
        actions.push(kit::danger(view, "Delete Record", "deployment", json!({"do": "delete", "one": one})));
    }
    actions.push(kit::refresh(view));
    let subtitle = [ui::text(one, "errorMessage"), ui::text(one, "description")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let accessories = vec![kit::note(kit::moment(ui::text(one, "createdAt"), kit::MINUTE)), status_icon(status)];
    Row { id, title, subtitle, icon: json!("🚀"), accessories, actions }.build()
}

fn history_page(screen: &Value, view: &mut View) -> Page {
    let service = &screen["service"];
    let words = |one: &&Value| format!("{} {} {}", ui::text(one, "title"), ui::text(one, "description"), ui::text(one, "status"));
    let all = kit::array(&screen["rows"]);
    let (rows, hidden) = kit::window(screen, all.iter(), words);
    let mut children: Vec<Value> = rows.into_iter().map(|one| deployment_row(view, one, service, "View Build Logs")).collect();
    let mut queue = vec![];
    if ui::text(screen, "query").is_empty() {
        if all.iter().any(|one| one["status"] == "running" && kit::id(&one["pid"]).is_empty()) {
            let actions = vec![kit::danger(view, "Stop Running Builds", "builds", "kill"), kit::refresh(view)];
            queue.push(Row { id: "kill", title: "Stop Running Builds", subtitle: "Every build on this service's server, not only this one", icon: kit::icon("■", "red"), actions, ..Row::default() }.build());
        }
        let waiting = screen["waiting"].as_u64();
        if waiting != Some(0) {
            let subtitle = waiting.map_or("The queue could not be checked".to_owned(), |count| format!("{count} waiting to start"));
            let actions = vec![kit::danger(view, "Cancel Queued Deployments", "builds", "clean"), kit::refresh(view)];
            queue.push(Row { id: "clean", title: "Cancel Queued Deployments", subtitle: &subtitle, icon: kit::icon("◷", "yellow"), actions, ..Row::default() }.build());
        }
    }
    if children.is_empty() && queue.is_empty() {
        let ids = [kit::refresh(view)];
        children.push(kit::nothing(screen, "No Deployments", "This service has not been deployed yet.", &ids));
    }
    if !queue.is_empty() {
        children.push(ui::section("Build Queue", queue));
    }
    Page::new(format!("{} - Deployments", ui::text(service, "name")), kit::searchable(screen, "Search deployments", hidden, children))
}

fn env_page(screen: &Value, view: &mut View) -> Page {
    let (env, name, open) = (&screen["env"], ui::text(&screen["service"], "name"), screen["reveal"] == true);
    let mut parts = vec![format!("## {}", ui::escape_markdown(name))];
    let mut any = false;
    for (id, title, always, empty) in [
        ("env", "Environment", true, "No environment variables."),
        ("buildArgs", "Build Arguments", false, "No build arguments."),
        ("buildSecrets", "Build Secrets", false, "No build secrets."),
    ] {
        if !always && env["docker"] != true {
            continue;
        }
        let value = ui::text(env, id);
        let (masked, count) = text::masked(value.trim_end());
        parts.push(if count > 0 { format!("### {title} ({count})") } else { format!("### {title}") });
        if value.trim().is_empty() {
            parts.push(empty.into());
        } else {
            any = true;
            parts.push(kit::fenced("", if open { value.trim_end() } else { &masked }));
        }
    }
    let mut actions = vec![view.action("Edit Variables", "edit-env", Value::Null)];
    kit::key(view, &["cmd"], "e");
    if any {
        actions.push(view.action(if open { "Hide Values" } else { "Reveal Values" }, "reveal", Value::Null));
        kit::key(view, &["cmd", "shift"], "v");
    }
    if !ui::text(env, "env").is_empty() {
        actions.push(view.action("Copy Environment File", "copy-env", Value::Null));
        kit::key(view, &["cmd", "shift"], "c");
    }
    actions.push(kit::refresh(view));
    Page::new(format!("{name} - Environment"), kit::detail(&parts.join("\n\n"), vec![], actions))
}

fn domains_page(screen: &Value, view: &mut View) -> Page {
    let service = &screen["service"];
    let name = ui::text(service, "name");
    let add = |view: &mut View| view.action("Add Domain", "push", json!({"kind": "domain-form", "service": service}));
    let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |one| format!("{} {}", ui::text(one, "host"), ui::text(one, "serviceName")));
    let mut children = vec![];
    for one in rows {
        let (on, https, url) = (one["enabled"] != false, one["https"] == true, text::website(one));
        let mut actions = vec![];
        kit::link(view, &mut actions, "Open Domain", &url);
        actions.push(kit::copy(view, "Copy URL", &url, "URL Copied"));
        actions.push(kit::refresh(view));
        actions.push(add(view));
        let target = json!({"id": one["domainId"], "host": one["host"], "on": on});
        actions.push(if on { kit::danger(view, "Disable Domain", "toggle-domain", target.clone()) } else { view.action("Enable Domain", "toggle-domain", target.clone()) });
        actions.push(kit::danger(view, "Delete Domain", "delete-domain", target));
        let state = match (on, https) {
            (false, _) => kit::tag("Disabled", "secondary-text"),
            (_, true) => kit::tag("HTTPS", "green"),
            _ => kit::tag("HTTP", "orange"),
        };
        let accessories = vec![kit::tag(line(one, "serviceName"), "secondary-text"), kit::note(kit::id(&one["port"])), state];
        let path = Some(ui::text(one, "path")).filter(|path| *path != "/").unwrap_or_default();
        children.push(Row { id: ui::text(one, "domainId"), title: ui::text(one, "host"), subtitle: path, icon: json!("🌐"), accessories, actions }.build());
    }
    if children.is_empty() {
        let ids = [add(view), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Domains", &format!("{name} has no domain yet."), &ids));
    }
    Page::new(format!("{name} - Domains"), kit::searchable(screen, "Search domains", hidden, children))
}

fn domain_form(screen: &Value, view: &mut View) -> Page {
    let mut host = kit::field("TextField", "host", "Host", screen, json!(""), json!({"placeholder": "app.example.com"}));
    // A `value` that is new replaces what stands in the field.
    if screen["host"].is_string() {
        host["props"]["value"] = screen["host"].clone();
    }
    let mut fields = vec![host];
    container_field(screen, "The container of the stack that answers on this domain.", "", &mut fields);
    let options: Vec<Value> = CERTIFICATES.iter().map(|one| json!(one)).collect();
    fields.extend([
        kit::field("TextField", "path", "Path", screen, json!("/"), json!({"placeholder": "/"})),
        kit::field("TextField", "port", "Port", screen, json!(""), json!({"placeholder": "3000", "info": "The port inside the container."})),
        kit::field("Checkbox", "https", "HTTPS", screen, json!(true), json!({"label": "Serve this domain over HTTPS"})),
        kit::field("Dropdown", "certificateType", "Certificate", screen, json!(CERTIFICATES[0].0), json!({"options": options, "info": "Used only with HTTPS."})),
        kit::field("TextField", "customCertResolver", "Certificate Resolver", screen, json!(""), json!({"placeholder": "my-resolver", "info": "Used only with a custom certificate: the name of the resolver in Traefik."})),
    ]);
    let mut actions = vec![view.submit("Add Domain", "add-domain", Value::Null)];
    if !ui::text(screen, "serverId").is_empty() {
        actions.push(view.submit("Generate Domain", "generate-domain", Value::Null));
    }
    actions.push(view.submit("Check DNS", "check-dns", Value::Null));
    retry_containers(screen, view, &mut actions);
    Page::new(format!("{} - Add Domain", ui::text(&screen["service"], "name")), kit::form(fields, actions))
}

fn backups_page(screen: &Value, view: &mut View) -> Page {
    let service = &screen["service"];
    let name = ui::text(service, "name");
    let add = |view: &mut View| view.action("Add Backup", "push", json!({"kind": "backup-form", "service": service}));
    let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |one| format!("{} {} {}", ui::text(one, "prefix"), ui::text(one, "destination"), ui::text(one, "serviceName")));
    let mut children = vec![];
    for one in rows {
        let on = one["enabled"] != false;
        let target = json!({"id": one["backupId"], "name": one["prefix"]});
        let actions = vec![
            view.action("Edit Backup", "push", json!({"kind": "backup-form", "service": service, "old": one})),
            view.action("Run Backup Now", "run-backup", target.clone()),
            kit::refresh(view),
            add(view),
            kit::danger(view, "Delete Backup", "delete-backup", target),
        ];
        let mut accessories = vec![kit::tag(line(one, "serviceName"), "secondary-text"), kit::tag(ui::text(one, "destination"), "secondary-text")];
        if !on {
            accessories.push(kit::tag("Disabled", "secondary-text"));
        }
        children.push(Row { id: ui::text(one, "backupId"), title: ui::text(one, "prefix"), subtitle: ui::text(one, "schedule"), icon: kit::icon("☁", if on { "green" } else { "secondaryText" }), accessories, actions }.build());
    }
    if children.is_empty() {
        let ids = [add(view), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Backups", &format!("{name} has no scheduled backups yet."), &ids));
    }
    Page::new(format!("{name} - Backups"), kit::searchable(screen, "Search backups", hidden, children))
}

fn backup_form(screen: &Value, view: &mut View) -> Page {
    let old = &screen["old"];
    let edit = old.is_object();
    let start = |name: &str, default: &str| json!(old[name].as_str().unwrap_or(default));
    let mut fields = vec![
        kit::field("TextField", "prefix", "Prefix", screen, start("prefix", ""), json!({"placeholder": "my-app-backup"})),
        kit::field("TextField", "schedule", "Schedule", screen, start("schedule", "0 0 * * *"), json!({"placeholder": "0 0 * * *", "info": "A cron expression."})),
    ];
    let places = kit::array(&screen["destinations"]);
    fields.push(match (screen["destinationsError"].as_str(), places.first()) {
        (Some(error), _) => kit::describe("Destination", &format!("The destinations could not be loaded: {error}")),
        (_, None) => kit::describe("Destination", "There are no S3 destinations yet. Use Add Destination to make one."),
        (_, Some(first)) => {
            let known = places.iter().any(|place| place[0] == old["destinationId"]);
            kit::field("Dropdown", "destinationId", "Destination", screen, if known { old["destinationId"].clone() } else { first[0].clone() }, json!({"options": places}))
        }
    });
    container_field(screen, "The container of the stack to back up.", ui::text(old, "serviceName"), &mut fields);
    if screen["service"]["type"] == "compose" {
        let options: Vec<Value> = BACKUPS.iter().take(4).map(|(id, title, _)| json!([id, title])).collect();
        fields.push(kit::field("Dropdown", "databaseEngine", "Database Engine", screen, start("databaseType", BACKUPS[0].0), json!({"options": options, "info": "What runs in the container, so that Dokploy knows how to read it."})));
    }
    let keep = old["keepLatestCount"].as_u64().filter(|count| *count > 0).map(|count| count.to_string()).unwrap_or_default();
    fields.extend([
        kit::field("TextField", "database", "Database Name", screen, start("database", ""), json!({"placeholder": "my_database"})),
        kit::field("TextField", "keepLatestCount", "Keep Latest", screen, json!(keep), json!({"placeholder": "Keep all", "info": "How many backups stay at the destination. Empty keeps all of them."})),
        kit::field("Checkbox", "enabled", "Enabled", screen, json!(old["enabled"] != false), json!({"label": "Run this backup on its schedule"})),
    ]);
    let mut actions = vec![view.submit(if edit { "Save" } else { "Add Backup" }, "keep-backup", Value::Null), view.submit("Add Destination", "new-destination", Value::Null)];
    if screen["destinationsError"].is_string() {
        actions.push(view.action("Retry Loading Destinations", "refresh", Value::Null));
    }
    retry_containers(screen, view, &mut actions);
    Page::new(format!("{} - {} Backup", ui::text(&screen["service"], "name"), if edit { "Edit" } else { "Add" }), kit::form(fields, actions))
}

fn schedules_page(screen: &Value, view: &mut View) -> Page {
    let service = &screen["service"];
    let name = ui::text(service, "name");
    let add = |view: &mut View| view.action("Add Schedule", "push", json!({"kind": "schedule-form", "service": service}));
    let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |one| format!("{} {} {}", ui::text(one, "name"), ui::text(one, "command"), ui::text(one, "serviceName")));
    let mut children = vec![];
    for one in rows {
        let on = one["enabled"] != false;
        let target = json!({"id": one["scheduleId"], "name": one["name"]});
        let actions = vec![
            view.action("Edit Schedule", "push", json!({"kind": "schedule-form", "service": service, "old": one})),
            view.action("View Runs", "push", kit::listing("runs", json!({"service": service, "schedule": one["scheduleId"], "title": one["name"]}))),
            view.action("Run Now", "run-schedule", target.clone()),
            kit::refresh(view),
            add(view),
            kit::danger(view, "Delete Schedule", "delete-schedule", target),
        ];
        let mut accessories = vec![kit::tag(line(one, "serviceName"), "secondary-text")];
        if !on {
            accessories.push(kit::tag("Disabled", "secondary-text"));
        }
        children.push(Row { id: ui::text(one, "scheduleId"), title: ui::text(one, "name"), subtitle: ui::text(one, "cronExpression"), icon: kit::icon("◷", if on { "green" } else { "secondaryText" }), accessories, actions }.build());
    }
    if children.is_empty() {
        let ids = [add(view), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Schedules", &format!("{name} has no scheduled commands yet."), &ids));
    }
    Page::new(format!("{name} - Schedules"), kit::searchable(screen, "Search schedules", hidden, children))
}

fn schedule_form(screen: &Value, view: &mut View) -> Page {
    let old = &screen["old"];
    let edit = old.is_object();
    let start = |name: &str, default: &str| json!(old[name].as_str().unwrap_or(default));
    let mut fields = vec![
        kit::field("TextField", "name", "Name", screen, start("name", ""), json!({"placeholder": "Nightly cleanup"})),
        kit::field("TextArea", "description", "Description", screen, start("description", ""), json!({"placeholder": "What this schedule does"})),
        kit::field("TextArea", "command", "Command", screen, start("command", ""), json!({"placeholder": "npm run cleanup"})),
        kit::field("Dropdown", "shellType", "Shell", screen, start("shellType", "bash"), json!({"options": [["bash", "Bash"], ["sh", "sh"]]})),
        kit::field("TextField", "cronExpression", "Cron Expression", screen, start("cronExpression", "0 0 * * *"), json!({"placeholder": "0 0 * * *"})),
        kit::field("TextField", "timezone", "Time Zone", screen, start("timezone", ""), json!({"placeholder": "UTC", "info": "A name such as Europe/Berlin. Empty uses the default of Dokploy."})),
    ];
    container_field(screen, "The container of the stack that runs the command.", ui::text(old, "serviceName"), &mut fields);
    fields.push(kit::field("Checkbox", "enabled", "Enabled", screen, json!(old["enabled"] != false), json!({"label": "Run the command on its schedule"})));
    let mut actions = vec![view.submit(if edit { "Save" } else { "Add Schedule" }, "keep-schedule", Value::Null)];
    retry_containers(screen, view, &mut actions);
    Page::new(format!("{} - {} Schedule", ui::text(&screen["service"], "name"), if edit { "Edit" } else { "Add" }), kit::form(fields, actions))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Option<Result<After, Fault>> {
    Some(match verb {
        "follow" => {
            screen["live"] = json!(screen["live"] != true);
            Ok(After::Reload)
        }
        "copy-logs" => copied(ctx, ui::text(screen, "log"), "Logs Copied").await,
        "reveal" => {
            screen["reveal"] = json!(screen["reveal"] != true);
            Ok(After::Redraw)
        }
        "copy-env" => copied(ctx, ui::text(&screen["env"], "env"), "Environment File Copied").await,
        "edit-env" => Ok(After::Push(json!({"kind": "env-form", "service": screen["service"], "env": screen["env"]}))),
        "save-env" => save_env(ctx, payload, screen).await,
        "deployment" => change_deployment(ctx, data, screen).await,
        "builds" => builds(ctx, data == "kill", screen).await,
        "site" => site(ctx, data).await,
        "database" => database(ctx, data).await,
        "delete-service" => delete(ctx, data).await,
        "add-domain" => add_domain(ctx, payload, screen).await,
        "generate-domain" => generate_domain(ctx, payload, screen).await,
        "check-dns" => check_dns(ctx, payload, screen).await,
        "toggle-domain" => toggle_domain(ctx, data, screen).await,
        "delete-domain" => {
            let compose = screen["service"]["type"] == "compose";
            let message = if compose { ROUTED } else { "The service stops answering on this domain. Nothing else changes." };
            let after = if compose { "Redeploy the stack to apply it" } else { "" };
            remove(ctx, screen, data, ("domain.delete", "domainId", "host"), message, ("Domain Deleted", after)).await
        }
        "new-destination" => {
            kit::typed(screen, payload);
            Ok(After::Push(json!({"kind": "destination-form", "on": screen["service"]["on"]})))
        }
        "keep-backup" => keep_backup(ctx, payload, screen).await,
        "run-backup" => run_backup(ctx, data, screen).await,
        "delete-backup" => remove(ctx, screen, data, ("backup.remove", "backupId", "name"), "Only the schedule is removed. Files that were already written stay at the destination.", ("Backup Deleted", "")).await,
        "keep-schedule" => keep_schedule(ctx, payload, screen).await,
        "run-schedule" => run_schedule(ctx, data, screen).await,
        "delete-schedule" => remove(ctx, screen, data, ("schedule.delete", "scheduleId", "name"), "Only the schedule is removed. What it did before stays done.", ("Schedule Deleted", "")).await,
        _ => return None,
    })
}

const ROUTED: &str = "The domains of a stack are Docker labels. It keeps answering on this domain until it is redeployed.";

async fn of(ctx: &ExtensionContext, screen: &Value) -> Result<Api, Fault> {
    Api::of(ctx, ui::text(&screen["service"], "on")).await
}

/// Asks, removes one entry and loads the list again.
async fn remove(ctx: &ExtensionContext, screen: &Value, data: &Value, (route, field, name): (&str, &str, &str), message: &str, (title, after): (&str, &str)) -> Result<After, Fault> {
    let name = ui::text(data, name);
    if !kit::confirm(ctx, &format!("Delete {name}?"), message, "Delete").await? {
        return Ok(After::Stay);
    }
    of(ctx, screen).await?.post(route, json!({field: data["id"]})).await?;
    kit::changed(title, if after.is_empty() { name } else { after })
}

/// Dokploy tells "never set" from "empty", and a text field cannot. What was not edited goes back
/// as it came.
fn unless_edited(typed: &str, before: &Value) -> Value {
    if typed == before.as_str().unwrap_or_default() { before.clone() } else { json!(typed) }
}

async fn save_env(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let (service, before) = (&screen["service"], &screen["env"]);
    let kind = kind_of(service)?;
    let value = |name: &str| match payload["formValues"][name].as_str() {
        Some(typed) => unless_edited(typed, &before[name]),
        None => before[name].clone(),
    };
    let mut body = json!({kind.id: service["id"], "env": value("env")});
    if kind.name == "application" {
        for name in ["buildArgs", "buildSecrets"] {
            body[name] = value(name);
        }
        let file = &payload["formValues"]["createEnvFile"];
        body["createEnvFile"] = if file.is_boolean() { file.clone() } else { before["createEnvFile"].clone() };
    }
    of(ctx, screen).await?.post(&format!("{}.saveEnvironment", kind.name), body).await?;
    kit::done("Environment Saved", "Redeploy the service to apply it")
}

async fn change_deployment(ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
    let one = &data["one"];
    let title = ui::text(one, "title");
    let (question, message, button, procedure, field, done) = match ui::text(data, "do") {
        "rollback" => (format!("Roll Back to “{title}”?"), "The version that this deployment built is deployed again.", "Roll Back", "rollback.rollback", "rollbackId", "Rolled Back"),
        "cancel" => (format!("Cancel “{title}”?"), "The running process of this deployment is ended by force.", "Cancel Deployment", "deployment.killProcess", "deploymentId", "Deployment Cancelled"),
        _ => ("Delete This Record?".into(), "The entry and its build logs are deleted. What it deployed stays.", "Delete", "deployment.removeDeployment", "deploymentId", "Record Deleted"),
    };
    if !kit::confirm(ctx, &question, message, button).await? {
        return Ok(After::Stay);
    }
    of(ctx, screen).await?.tell(procedure, json!({field: one[field]})).await?;
    kit::changed(done, title)
}

async fn builds(ctx: &ExtensionContext, kill: bool, screen: &Value) -> Result<After, Fault> {
    let service = &screen["service"];
    let (kind, name) = (kind_of(service)?, ui::text(service, "name"));
    let what = if kind.name == "compose" { "Docker Compose" } else { "Docker" };
    let (question, message, button, route, done, after) = if kill {
        let message = format!("Every {what} build on the server of {name} is stopped, those of other services included. These deployments end as failed.");
        ("Stop Running Builds?".to_owned(), message, "Stop Builds", "killBuild", "Builds Stopped", "The deployment shows as failed once Dokploy notices")
    } else {
        let message = "Deployments that wait to start leave the queue. A build that is already running goes on.".to_owned();
        (format!("Cancel Queued Deployments of {name}?"), message, "Cancel Queued Deployments", "cleanQueues", "Queued Deployments Cancelled", "")
    };
    if !kit::confirm(ctx, &question, &message, button).await? {
        return Ok(After::Stay);
    }
    of(ctx, screen).await?.post(&format!("{}.{route}", kind.name), json!({kind.id: service["id"]})).await?;
    kit::changed(done, after)
}

/// Opens the website of a service. With several domains the user picks one: Dokploy has no main one.
async fn site(ctx: &ExtensionContext, service: &Value) -> Result<After, Fault> {
    let kind = kind_of(service)?;
    let route = if kind.name == "compose" { "domain.byComposeId" } else { "domain.byApplicationId" };
    let all = Api::of(ctx, ui::text(service, "on")).await?.list(route, &[(kind.id, ui::text(service, "id"))]).await?;
    let name = ui::text(service, "name");
    let on: Vec<Value> = kit::array(&all)
        .iter()
        .filter(|domain| domain["enabled"] != false && !ui::text(domain, "host").is_empty())
        .map(|domain| json!({"id": domain["domainId"], "url": text::website(domain), "container": line(domain, "serviceName")}))
        .collect();
    match on.as_slice() {
        [] if kit::array(&all).is_empty() => Err(Fault::titled(&format!("{name} Has No Domain"), "Add one under View Domains.")),
        [] => Err(Fault::titled(&format!("Every Domain of {name} Is Disabled"), "Enable one under View Domains.")),
        [only] => {
            visit(ctx, &service_key(service)).await?;
            Ok(After::Reply(ui::open_url(ctx, ui::text(only, "url")).await?))
        }
        _ => {
            visit(ctx, &service_key(service)).await?;
            Ok(After::Push(kit::listing("sites", json!({"service": service, "sites": on}))))
        }
    }
}

/// The password is fetched only when it is asked for, and goes nowhere but to the clipboard.
async fn database(ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
    let service = &data["service"];
    let (kind, name) = (kind_of(service)?, ui::text(service, "name"));
    let api = Api::of(ctx, ui::text(service, "on")).await?;
    let one = api.get(&format!("{}.one", kind.name), &[(kind.id, ui::text(service, "id"))]).await?;
    let unready = || Fault::titled("No Connection String", format!("Dokploy has not finished setting up {name}."));
    match ui::text(data, "what") {
        "password" => {
            let password = ui::text(&one, "databasePassword");
            if password.is_empty() {
                return Err(Fault::titled("No Password", format!("{name} has no password.")));
            }
            copied(ctx, password, "Password Copied").await
        }
        "internal" => {
            let uri = text::connection(kind.name, &one, ui::text(&one, "appName"), text::inner_port(kind.name)).ok_or_else(unready)?;
            copied(ctx, &uri, "Internal Connection String Copied").await
        }
        _ => {
            let port = one["externalPort"].as_u64().filter(|port| *port > 0);
            let port = port.ok_or_else(|| Fault::titled("Not Published", format!("{name} has no external port. Set one in Dokploy to reach it from outside.")))?;
            let server = ui::text(&one, "serverId");
            let host = if server.is_empty() {
                api.get("settings.getIp", &[]).await.ok().and_then(|ip| ip.as_str().map(str::to_owned))
            } else {
                api.get("server.one", &[("serverId", server)]).await.ok().map(|server| ui::text(&server, "ipAddress").to_owned())
            };
            let host = host.map(|host| host.trim().to_owned()).filter(|host| !host.is_empty());
            let host = host.ok_or_else(|| Fault::titled("No Server Address", "Dokploy knows no IP address of this server."))?;
            let uri = text::connection(kind.name, &one, &host, port).ok_or_else(unready)?;
            copied(ctx, &uri, "External Connection String Copied").await
        }
    }
}

async fn delete(ctx: &ExtensionContext, service: &Value) -> Result<After, Fault> {
    let (kind, name) = (kind_of(service)?, ui::text(service, "name"));
    if !kit::confirm(ctx, &format!("Delete {name}?"), "The service is deleted from Dokploy for good. This cannot be undone.", "Delete").await? {
        return Ok(After::Stay);
    }
    let route = if deployable(service) { "delete" } else { "remove" };
    Api::of(ctx, ui::text(service, "on")).await?.post(&format!("{}.{route}", kind.name), json!({kind.id: service["id"]})).await?;
    kit::changed("Service Deleted", name)
}

fn container_error(screen: &Value, payload: &Value) -> Option<(&'static str, String)> {
    (screen["service"]["type"] == "compose" && kit::given(payload, "container").is_empty()).then(|| ("container", "Choose a container".to_owned()))
}

async fn add_domain(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let get = |name: &str| kit::given(payload, name);
    let (host, https) = (get("host"), kit::ticked(payload, "https"));
    let custom = https && get("certificateType") == "custom";
    let port = get("port").parse::<u16>().ok().filter(|port| *port > 0);
    let mut errors = vec![];
    if host.is_empty() {
        errors.push(("host", "Enter a host".to_owned()));
    }
    errors.extend(container_error(screen, payload));
    if !get("port").is_empty() && port.is_none() {
        errors.push(("port", "Enter a port between 1 and 65535".into()));
    }
    if custom && get("customCertResolver").is_empty() {
        errors.push(("customCertResolver", "Enter the name of the resolver".into()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let service = &screen["service"];
    let kind = kind_of(service)?;
    let compose = kind.name == "compose";
    let path = Some(get("path")).filter(|path| !path.is_empty() && *path != "/");
    let mut body = json!({"host": host, "path": path, "https": https, "domainType": kind.name, kind.id: service["id"]});
    // Dokploy fills in its own port only when the field is missing.
    if let Some(port) = port {
        body["port"] = json!(port);
    }
    if https {
        body["certificateType"] = json!(get("certificateType"));
    }
    if custom {
        body["customCertResolver"] = json!(get("customCertResolver"));
    }
    if compose {
        body["serviceName"] = json!(get("container"));
    }
    of(ctx, screen).await?.post("domain.create", body).await?;
    kit::done("Domain Added", if compose { "Redeploy the stack to apply it" } else { host })
}

async fn generate_domain(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let api = of(ctx, screen).await?;
    let server = ui::text(screen, "serverId").to_owned();
    if api.get("domain.canGenerateTraefikMeDomains", &[("serverId", &server)]).await? != true {
        return Err(Fault::titled("No Domain Possible", "This server has no public IP address."));
    }
    let app = [ui::text(screen, "appName"), ui::text(&screen["service"], "name")].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
    let made = api.post("domain.generateDomain", json!({"appName": app, "serverId": server})).await?;
    let host = made.as_str().or(made["domain"].as_str()).or(made["host"].as_str()).map(|host| ui::clean_line(host, 300)).unwrap_or_default();
    if host.is_empty() {
        return Err(Fault::titled("No Domain", "Dokploy did not return a domain."));
    }
    screen["host"] = json!(host);
    kit::said("Domain Generated", host)
}

async fn check_dns(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let host = kit::given(payload, "host");
    if host.is_empty() {
        return Err(kit::invalid(screen, payload, &[("host", "Enter a host first".into())]));
    }
    kit::typed(screen, payload);
    let mut body = json!({"domain": host});
    if !ui::text(screen, "serverId").is_empty() {
        body["serverId"] = screen["serverId"].clone();
    }
    let answer = of(ctx, screen).await?.post("domain.validateDomain", body).await?;
    let valid = answer == true || answer["valid"] == true || (answer["valid"].is_null() && answer["isValid"] == true);
    if valid {
        return kit::said("DNS Points to This Server", host);
    }
    Err(Fault::titled("DNS Does Not Point Here Yet", "The domain works only when its DNS record leads to this server. You can still add it now."))
}

/// Dokploy only flips the state, so it is read again first: the row may be out of date.
async fn toggle_domain(ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
    let (host, id) = (ui::text(data, "host"), ui::text(data, "id"));
    let (wanted, compose) = (data["on"] != true, screen["service"]["type"] == "compose");
    if !wanted {
        let message = if compose { ROUTED } else { "The service stops answering on this domain until you enable it again. Its settings are kept." };
        if !kit::confirm(ctx, &format!("Disable {host}?"), message, "Disable").await? {
            return Ok(After::Stay);
        }
    }
    let word = |on: bool| if on { "enabled" } else { "disabled" };
    let api = of(ctx, screen).await?;
    let current = api.get("domain.one", &[("domainId", id)]).await?;
    if !current.is_object() {
        return Err(api::unexpected());
    }
    if (current["enabled"] != false) == wanted {
        return kit::changed("Nothing to Change", format!("{host} is already {}", word(wanted)));
    }
    let result = api.send("domain.toggleEnable", json!({"domainId": id}), 60, Some("v0.30.0")).await?;
    if let Some(on) = result["enabled"].as_bool().filter(|on| *on != wanted) {
        return kit::changed("Changed Elsewhere", format!("Somebody changed {host} at the same time. It is now {}.", word(on)));
    }
    let redeploy = result["requiresRedeploy"].as_bool().unwrap_or(compose);
    kit::changed(if wanted { "Domain Enabled" } else { "Domain Disabled" }, if redeploy { "Redeploy the stack to apply it" } else { host })
}

async fn keep_backup(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let get = |name: &str| kit::given(payload, name);
    let compose = screen["service"]["type"] == "compose";
    let keep = if get("keepLatestCount").is_empty() { Some(0) } else { get("keepLatestCount").parse::<u32>().ok() };
    let mut errors = vec![];
    for (field, error) in [("prefix", "Enter a prefix"), ("schedule", "Enter a schedule"), ("destinationId", "Choose a destination"), ("database", "Enter the name of the database")] {
        if get(field).is_empty() {
            errors.push((field, error.to_owned()));
        }
    }
    errors.extend(container_error(screen, payload));
    if keep.is_none() {
        errors.push(("keepLatestCount", "Enter a whole number, 0 or more".into()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let (service, old) = (&screen["service"], &screen["old"]);
    let kind = kind_of(service)?;
    let mut body = json!({
        "schedule": get("schedule"), "enabled": kit::ticked(payload, "enabled"), "prefix": get("prefix"), "destinationId": get("destinationId"),
        // 0 keeps all; a save without a number is refused.
        "keepLatestCount": keep, "database": get("database"), "databaseType": if compose { get("databaseEngine") } else { kind.name }, kind.id: service["id"],
    });
    if compose {
        (body["backupType"], body["serviceName"]) = (json!("compose"), json!(get("container")));
    }
    let edit = old.is_object();
    if edit {
        body["backupId"] = old["backupId"].clone();
    }
    of(ctx, screen).await?.post(if edit { "backup.update" } else { "backup.create" }, body).await?;
    kit::done(if edit { "Backup Saved" } else { "Backup Added" }, get("prefix"))
}

async fn run_backup(ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
    let kind = kind_of(&screen["service"])?;
    let route = BACKUPS.iter().find(|(name, ..)| *name == kind.name).map(|(_, _, route)| *route).ok_or("This service has no backups")?;
    of(ctx, screen).await?.send(route, json!({"backupId": data["id"]}), api::LONG, None).await?;
    kit::said("Backup Complete", ui::text(data, "name"))
}

async fn keep_schedule(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let get = |name: &str| kit::given(payload, name);
    let mut errors = vec![];
    for (field, error) in [("name", "Enter a name"), ("command", "Enter a command"), ("cronExpression", "Enter a cron expression")] {
        if get(field).is_empty() {
            errors.push((field, error.to_owned()));
        }
    }
    errors.extend(container_error(screen, payload));
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let (service, old) = (&screen["service"], &screen["old"]);
    let kind = kind_of(service)?;
    // A missing field would leave the old value in place, so an empty one is sent as null.
    let or_null = |name: &str| Some(get(name)).filter(|value| !value.is_empty());
    let mut body = json!({
        "name": get("name"), "description": or_null("description"), "cronExpression": get("cronExpression"), "command": get("command"),
        "shellType": get("shellType"), "timezone": or_null("timezone"), "enabled": kit::ticked(payload, "enabled"), "scheduleType": kind.name, kind.id: service["id"],
    });
    if kind.name == "compose" {
        body["serviceName"] = json!(get("container"));
    }
    let edit = old.is_object();
    if edit {
        body["scheduleId"] = old["scheduleId"].clone();
    }
    of(ctx, screen).await?.post(if edit { "schedule.update" } else { "schedule.create" }, body).await?;
    kit::done(if edit { "Schedule Saved" } else { "Schedule Added" }, get("name"))
}

async fn run_schedule(ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
    let result = of(ctx, screen).await?.send("schedule.runManually", json!({"scheduleId": data["id"]}), api::LONG, None).await?;
    // Dokploy answers without an error when the command itself failed.
    if result["status"] == "done" {
        kit::said("Run Complete", ui::text(data, "name"))
    } else {
        Err(Fault::titled("Run Failed", "Look at the logs under View Runs."))
    }
}

/// The destination form belongs to the storages, but its secret is handled like the others here.
pub async fn create_destination(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let safe = without(payload, &["secretAccessKey"]);
    let mut body = json!({});
    let mut errors = vec![];
    for (field, error) in [
        ("name", "Enter a name"),
        ("provider", "Choose a provider"),
        ("accessKey", "Enter the access key"),
        ("secretAccessKey", "Enter the secret key"),
        ("bucket", "Enter the bucket"),
        ("region", "Enter the region"),
        ("endpoint", "Enter the endpoint"),
    ] {
        body[field] = json!(kit::given(payload, field));
        if kit::given(payload, field).is_empty() {
            errors.push((field, error.to_owned()));
        }
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, &safe, &errors));
    }
    kit::typed(screen, &safe);
    let secret = kit::given(payload, "secretAccessKey");
    let api = Api::of(ctx, ui::text(screen, "on")).await?;
    if let Err(reason) = api.trial("destination.testConnection", body.clone(), secret).await? {
        let message = format!("{reason}\n\nDo you still want to add this destination?");
        if !kit::confirm(ctx, "The Connection Failed", message.trim_start(), "Add Anyway").await? {
            return Ok(After::Redraw);
        }
    }
    let made = api.post("destination.create", body).await;
    made.map_err(|fault| Fault { message: kit::redact(&fault.message, &[secret]), ..fault })?;
    kit::done("Destination Created", kit::given(payload, "name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_not_edited_goes_back_as_it_came() {
        assert_eq!(unless_edited("", &Value::Null), Value::Null);
        assert_eq!(unless_edited("", &json!("")), json!(""));
        assert_eq!(unless_edited("A=1", &Value::Null), json!("A=1"));
        assert_eq!(unless_edited("", &json!("A=1")), json!(""));
    }

    #[test]
    fn a_long_log_keeps_its_end() {
        let log = "я".repeat(SHOWN);
        assert!(tail(&log).len() <= SHOWN && log.ends_with(tail(&log)));
        assert_eq!(tail("abc"), "abc");
        assert_eq!(trimmed(&json!([{"a": 1, "b": 2}]), &["a", "c"]), json!([{"a": 1, "c": null}]));
    }
}
