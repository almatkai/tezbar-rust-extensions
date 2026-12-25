//! The services of a project, their deployments, and what can be done with them.
use super::{api::{self, Place, Rail}, logs, look};
use crate::kit::{self, array, text, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;

const REDEPLOY: &str = "mutation deploymentRedeploy($id: String!) { deploymentRedeploy(id: $id) { id } }";
const RESTART: &str = "mutation deploymentRestart($id: String!) { deploymentRestart(id: $id) }";
const REMOVE: &str = "mutation deploymentRemove($id: String!) { deploymentRemove(id: $id) }";
/// Takes the latest commit or image, not the last build.
const DEPLOY: &str = "mutation serviceInstanceDeploy($environmentId: String!, $serviceId: String!) { serviceInstanceDeploy(environmentId: $environmentId, serviceId: $serviceId, latestCommit: true) }";

pub fn screen(project: &str, name: &str) -> Value {
    kit::listing("services", json!({"project": {"id": project, "name": name}}))
}

/// The list refreshes itself while something moves, and for a moment after an action: Railway
/// starts the new deployment a little later.
fn follow(screen: &mut Value, rows: &[Value], status: impl Fn(&Value) -> &str) {
    let watched = screen["watch"].as_i64().is_some_and(|until| chrono::Utc::now().timestamp() < until);
    screen["live"] = json!(watched || rows.iter().any(|row| look::in_progress(status(row))));
}

pub async fn load(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    let project = text(&screen["project"], "id").to_owned();
    if screen["environments"].is_null() {
        screen["environments"] = json!(rail.environments(&project).await?);
    }
    let all = array(&screen["environments"]);
    let chosen = all.iter().find(|one| one["id"] == screen["environment"]).or(all.first()).map(|one| text(one, "id").to_owned());
    let Some(environment) = chosen else {
        screen["rows"] = json!([]);
        return Ok(());
    };
    let rows = rail.services(&project, &environment).await?;
    follow(screen, &rows, |row| text(&row["latestDeployment"], "status"));
    (screen["environment"], screen["rows"]) = (json!(environment), json!(rows));
    Ok(())
}

pub async fn load_deployments(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    let rows = rail.deployments(&Place::of(screen)).await?;
    follow(screen, &rows, |row| text(row, "status"));
    screen["rows"] = json!(rows);
    Ok(())
}

/// The address people open, and where the code comes from.
fn origin(service: &Value) -> (&str, &str) {
    let first = |list: &'static str| array(&service["domains"][list]).first().map(|one| text(one, "domain"));
    let domain = first("customDomains").or_else(|| first("serviceDomains")).unwrap_or_default();
    let source = &service["source"];
    let source = [text(source, "repo"), text(source, "image")].into_iter().find(|one| !one.is_empty()).unwrap_or_default();
    (domain, source)
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (project, name) = (text(&screen["project"], "id"), text(&screen["project"], "name"));
    let environments = array(&screen["environments"]);
    let environment = environments.iter().find(|one| one["id"] == screen["environment"]);
    let environment_name = environment.map_or("", |one| text(one, "name"));
    let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |service| {
        let (domain, source) = origin(service);
        format!("{} {domain} {source}", text(service, "serviceName"))
    });
    let mut rows: Vec<Value> = vec![];
    for service in found {
        let place = Place {
            project: project.into(), environment: text(screen, "environment").into(), environment_name: environment_name.into(),
            service: text(service, "serviceId").into(), service_name: text(service, "serviceName").into(),
        };
        rows.push(draw_service(service, &place, view));
    }
    if rows.is_empty() {
        let ids = [view.action("Open Project in Railway", "open", api::project_url(project, "")), kit::refresh(view)];
        let about = if environment.is_some() { format!("No services in {environment_name}") } else { "This project has no environments".into() };
        rows.push(kit::nothing(screen, "No Services", &about, &ids));
    }
    if environment.is_some() {
        rows.push(view.dropdown("Select Environment", text(screen, "environment"), "environment", environments.iter().map(|one| (text(one, "id"), text(one, "name")))));
    }
    let title = if environment.is_some() { format!("{name} · {environment_name}") } else { name.to_owned() };
    Page::new(title, kit::searchable(screen, "Search services", hidden, rows))
}

fn draw_service(service: &Value, place: &Place, view: &mut View) -> Value {
    let deployment = &service["latestDeployment"];
    let (domain, source) = origin(service);
    let mut accessories = vec![];
    if !text(service, "cronSchedule").is_empty() {
        accessories.push(kit::note(format!("Cron {}", text(service, "cronSchedule"))));
    }
    if let Some(count) = service["numReplicas"].as_u64().filter(|count| *count > 1) {
        accessories.push(kit::note(format!("{count} replicas")));
    }
    if deployment.is_object() {
        let (label, color, ..) = look::status(text(deployment, "status"));
        accessories.extend([kit::tag(label, color), kit::note(kit::ago(text(deployment, "createdAt")))]);
    } else {
        accessories.push(kit::tag("Not Deployed", "secondary-text"));
    }
    let on = json!({"place": place.json()});
    let url = place.url();
    let mut ids = vec![];
    if deployment.is_object() {
        ids.push(view.action("View Logs", "push", logs::screen(place, deployment)));
    }
    for (title, kind, modifiers, key) in [
        ("View Deployments", "deployments", &["cmd"][..], "d"), ("View Variables", "variables", &["cmd", "shift"], "v"),
        ("View Domains", "domains", &["cmd", "shift"], "u"), ("View Metrics", "metrics", &["cmd", "shift"], "m"),
    ] {
        ids.push(view.action(title, "push", kit::listing(kind, on.clone())));
        kit::key(view, modifiers, key);
    }
    ids.push(view.action("Open in Railway", "open", url.clone()));
    kit::key(view, &["cmd"], "o");
    if !domain.is_empty() {
        kit::link(view, &mut ids, "Open Service URL", &format!("https://{domain}"));
    }
    changes(view, &mut ids, place, deployment, (source, text(&service["source"], "repo") == source));
    ids.extend([kit::copy(view, "Copy Service URL", &url, "Copied Service URL"), kit::copy(view, "Copy Service ID", &place.service, "Copied Service ID")]);
    commands(view, &mut ids, place, "");
    ids.push(kit::refresh(view));
    let icon = super::picture(text(&service["service"], "icon"));
    Row { id: text(service, "id"), title: &place.service_name, subtitle: if domain.is_empty() { source } else { domain }, icon, accessories, actions: ids }.build()
}

/// Everything here asks first. `source` is what a fresh deployment would use and whether it is a repository.
fn changes(view: &mut View, ids: &mut Vec<String>, place: &Place, deployment: &Value, source: (&str, bool)) {
    let on = |what: &str| json!({"what": what, "place": place.json(), "id": deployment["id"], "title": deployment["title"], "source": source.0, "repo": source.1});
    let running = look::is_running(text(deployment, "status"));
    if deployment["canRedeploy"] == true {
        ids.push(view.action("Redeploy", "run", on("redeploy")));
        kit::key(view, &["cmd", "shift"], "r");
    }
    if running {
        ids.push(view.action("Restart", "run", on("restart")));
        kit::key(view, &["cmd", "shift"], "t");
    }
    if !source.0.is_empty() {
        ids.push(view.action(if source.1 { "Deploy Latest Commit" } else { "Deploy Latest Image" }, "run", on("deploy")));
        kit::key(view, &["cmd", "shift"], "d");
    }
    if running {
        ids.push(kit::danger(view, "Remove Deployment", "run", on("remove")));
    }
}

/// Commands for a terminal. With a deployment, the logs are those of that deployment.
fn commands(view: &mut View, ids: &mut Vec<String>, place: &Place, deployment: &str) {
    for (verb, rest) in [("logs", api::plain(deployment)), ("link", String::new()), ("ssh", String::new()), ("redeploy", "--yes".into()), ("variables", "--kv".into())] {
        ids.push(kit::copy(view, &format!("Copy “railway {verb}” Command"), &place.command(verb, &rest), "Copied CLI Command"));
    }
}

pub fn draw_deployments(screen: &Value, view: &mut View) -> Page {
    let place = Place::of(screen);
    let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |one| ["title", "id", "commit", "branch", "author"].map(|name| text(one, name)).join(" "));
    let mut rows = vec![];
    for deployment in found {
        let (id, commit) = (text(deployment, "id"), text(deployment, "commit"));
        let (label, color, icon, _) = look::status(text(deployment, "status"));
        let short: String = commit.chars().take(7).collect();
        let subtitle: Vec<&str> = [text(deployment, "branch"), &short].into_iter().filter(|part| !part.is_empty()).collect();
        let mut ids = vec![view.action("View Logs", "push", logs::screen(&place, deployment)), view.action("Open in Railway", "open", place.deployment_url(id))];
        kit::key(view, &["cmd"], "o");
        changes(view, &mut ids, &place, deployment, ("", false));
        ids.push(kit::copy(view, "Copy Deployment ID", id, "Copied Deployment ID"));
        if !commit.is_empty() {
            ids.push(kit::copy(view, "Copy Commit Hash", commit, "Copied Commit Hash"));
        }
        commands(view, &mut ids, &place, id);
        ids.push(kit::refresh(view));
        let accessories = vec![kit::tag(label, color), kit::note(kit::ago(text(deployment, "createdAt")))];
        rows.push(Row { id, title: text(deployment, "title"), subtitle: &subtitle.join(" · "), icon: kit::icon(icon, color), accessories, actions: ids }.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Deployments", &format!("{} has not been deployed", place.service_name), &ids));
    }
    Page::new(format!("{} · {}", place.service_name, place.environment_name), kit::searchable(screen, "Search deployments by commit, branch, or ID", hidden, rows))
}

/// Changes what runs. The question names the service and the environment.
pub async fn run(rail: &Rail, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    let place = Place::of(data);
    let (name, target, title) = (&place.service_name, place.target(), text(data, "title"));
    let on = json!({"id": data["id"]});
    let (question, message, button, said, mutation, variables) = match text(data, "what") {
        "redeploy" => (format!("Redeploy {name}?"), format!("A new deployment of {target} will be created from “{title}”."), "Redeploy", "Redeployed", REDEPLOY, on),
        "restart" => (format!("Restart {name}?"), format!("The running deployment “{title}” of {target} will be restarted without rebuilding."), "Restart", "Restarted", RESTART, on),
        "remove" => (format!("Remove deployment of {name}?"), format!("The deployment “{title}” of {target} will be stopped and removed."), "Remove", "Removed deployment of", REMOVE, on),
        "deploy" => {
            let what = if data["repo"] == true { "commit" } else { "image" };
            let message = format!("The latest {what} from {} will be deployed to {target}.", text(data, "source"));
            (format!("Deploy {name}?"), message, "Deploy", "Started a deploy of", DEPLOY, json!({"environmentId": place.environment, "serviceId": place.service}))
        }
        _ => return Ok(After::Stay),
    };
    if !kit::confirm(ctx, &question, &message, button).await? {
        return Ok(After::Stay);
    }
    rail.change(mutation, variables).await?;
    screen["watch"] = json!(chrono::Utc::now().timestamp().saturating_add(20));
    kit::changed(&format!("{said} {name}"), &place.environment_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_domains_come_first() {
        let service = json!({"domains": {"customDomains": [{"domain": "пример.рф"}], "serviceDomains": [{"domain": "a.up.railway.app"}]}, "source": {"repo": null, "image": "redis"}});
        assert_eq!(origin(&service), ("пример.рф", "redis"));
        assert_eq!(origin(&json!({"domains": {"customDomains": []}, "source": null})), ("", ""));
    }

    #[test]
    fn lists_follow_what_moves() {
        let live = |mut screen: Value, status: &str| {
            follow(&mut screen, &[json!({"status": status})], |row| text(row, "status"));
            screen["live"] == true
        };
        assert!(live(json!({}), "BUILDING") && !live(json!({}), "SUCCESS") && !live(json!({"watch": 5}), "SUCCESS"));
        assert!(live(json!({"watch": i64::MAX}), "SUCCESS"));
    }
}
