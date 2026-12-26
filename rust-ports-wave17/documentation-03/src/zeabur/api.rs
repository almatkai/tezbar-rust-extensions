//! Requests to the GraphQL interface of Zeabur.
use crate::kit::{self, text, Fault};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{
    ui,
    web::{Reply, Request},
};

pub const SERVICE: &str = "Zeabur";
pub const SITE: &str = "https://zeabur.com";
const API: &str = "https://api.zeabur.com/graphql";
const TOKENS: (&str, &str) = ("Open Zeabur Settings", "https://zeabur.com/account/api-keys");

const PROJECTS: &str = "query { projects { edges { node { _id name iconURL region { id country city providerInfo { code } } environments { _id } } } } }";
const SERVICES: &str = "query ($project: ObjectID!, $env: ObjectID!) { project(_id: $project) { groups { name serviceIDs } services { _id name status(environmentID: $env) domains(environmentID: $env) { domain } } } }";
const NAMES: &str = "query ($project: ObjectID!) { project(_id: $project) { services { _id name } } }";
const RECENT: &str = "query ($service: ObjectID!, $env: ObjectID!) { recent: deployments(serviceID: $service, environmentID: $env, perPage: 5) { edges { node { _id status commitMessage createdAt } } } }";

/// The token from the settings.
pub fn token(preferences: &Value) -> Result<String, Fault> {
    let needed = "Create an API key in the settings of your Zeabur account and put it into the extension settings.";
    let token = kit::setting(preferences, "zeaburToken").filter(|token| kit::printable(token));
    token.map(str::to_owned).ok_or_else(|| Fault::setup("Zeabur Token Needed", needed).link(TOKENS.0, TOKENS.1))
}

fn request(token: &str, query: &str, variables: &Value) -> Request {
    let request = Request::post(API, json!({"query": query, "variables": variables}));
    if token.is_empty() { request } else { request.bearer(token) }
}

/// The data of an answer. The service reports most problems with status 200.
fn data(reply: &Reply) -> Result<Value, Fault> {
    if matches!(reply.status, 401 | 403) {
        return Err(rejected());
    }
    let answer = reply.json().ok().filter(Value::is_object);
    let problems = answer.as_ref().map(|answer| kit::array(&answer["errors"]).to_vec()).unwrap_or_default();
    let Some(answer) = answer.filter(|_| reply.ok() || !problems.is_empty()) else {
        return Err(if reply.ok() { kit::unreadable(SERVICE) } else { kit::refused(reply.status, SERVICE) });
    };
    let data = answer["data"].as_object();
    // One field that failed further down does not spoil the rest.
    let whole = data.is_some_and(|data| !data.is_empty() && data.values().all(|value| !value.is_null()));
    let Some(problem) = problems.first().filter(|_| !whole) else {
        return if whole { Ok(answer["data"].clone()) } else { Err(kit::unreadable(SERVICE)) };
    };
    if problems.iter().any(|problem| problem["extensions"]["code"] == "UNAUTHORIZED") {
        return Err(rejected());
    }
    let said = ui::clean_line(text(problem, "message"), 300);
    Err(Fault::titled("Zeabur Refused This", if said.is_empty() { "Zeabur gave no reason.".into() } else { said }))
}

fn rejected() -> Fault {
    Fault::setup("Zeabur Token Not Accepted", "Zeabur does not accept this token. It may have been deleted. Check it in the extension settings.").link(TOKENS.0, TOKENS.1)
}

/// A question, which may be repeated.
pub async fn ask(token: &str, query: &str, variables: Value) -> Result<Value, Fault> {
    data(&kit::read(|| request(token, query, &variables)).await?)
}

/// A change, which is sent once. The field with the name of the change answers `true`.
pub async fn change(token: &str, name: &str, ids: &[(&str, &str)]) -> Result<(), Fault> {
    let declared: Vec<String> = ids.iter().map(|(name, _)| format!("${}: ObjectID!", name.trim_start_matches('_'))).collect();
    let given: Vec<String> = ids.iter().map(|(name, _)| format!("{name}: ${}", name.trim_start_matches('_'))).collect();
    let query = format!("mutation ({}) {{ {name}({}) }}", declared.join(", "), given.join(", "));
    let variables: Map<String, Value> = ids.iter().map(|(name, id)| (name.trim_start_matches('_').to_owned(), json!(id))).collect();
    let answer = data(&request(token, &query, &Value::Object(variables)).send().await?)?;
    if answer[name] != true {
        return Err(Fault::titled("Not Done", "Zeabur did not carry this out."));
    }
    Ok(())
}

/// The nodes of a list in the form that GraphQL calls a connection.
pub fn nodes(list: &Value) -> Result<Vec<Value>, Fault> {
    Ok(kit::rows(&list["edges"], SERVICE)?.iter().map(|edge| edge["node"].clone()).filter(Value::is_object).collect())
}

/// Projects with an id, a name, a region and the id of the first environment.
pub async fn projects(token: &str) -> Result<Vec<Value>, Fault> {
    let answer = ask(token, PROJECTS, json!({})).await?;
    let slim = |project: Value| {
        let region = &project["region"];
        json!({
            "id": kit::show(&project["_id"]), "name": kit::show(&project["name"]), "icon": project["iconURL"], "region": kit::show(&region["id"]),
            "provider": kit::show(&region["providerInfo"]["code"]), "country": kit::show(&region["country"]), "city": kit::show(&region["city"]),
            "env": kit::show(&project["environments"][0]["_id"]),
        })
    };
    Ok(nodes(&answer["projects"])?.into_iter().map(slim).filter(|project| !text(project, "id").is_empty()).collect())
}

/// The services of a project in the order of their groups.
pub async fn services(token: &str, project: &str, env: &str) -> Result<Vec<Value>, Fault> {
    let answer = ask(token, SERVICES, json!({"project": project, "env": env})).await?;
    let groups = kit::array(&answer["project"]["groups"]);
    let mut services = vec![];
    for service in kit::rows(&answer["project"]["services"], SERVICE)? {
        let id = kit::show(&service["_id"]);
        let place = groups.iter().position(|group| kit::array(&group["serviceIDs"]).iter().any(|known| *known == id.as_str()));
        let group = place.map(|place| kit::show(&groups[place]["name"])).unwrap_or_default();
        let service = json!({"id": id, "name": kit::show(&service["name"]), "status": kit::show(&service["status"]), "domain": kit::show(&service["domains"][0]["domain"]), "group": group});
        services.push((place.unwrap_or(usize::MAX), service));
    }
    services.sort_by_key(|(place, _)| *place);
    Ok(services.into_iter().map(|(_, service)| service).filter(|service| !text(service, "id").is_empty()).collect())
}

/// Only the ids and names of the services.
pub async fn service_names(token: &str, project: &str) -> Result<Vec<(String, String)>, Fault> {
    let answer = ask(token, NAMES, json!({"project": project})).await?;
    Ok(kit::rows(&answer["project"]["services"], SERVICE)?.iter().map(|service| (kit::show(&service["_id"]), kit::show(&service["name"]))).filter(|(id, _)| !id.is_empty()).collect())
}

pub fn deployment(node: &Value) -> Value {
    json!({"id": kit::show(&node["_id"]), "status": kit::show(&node["status"]), "message": kit::show(&node["commitMessage"]), "at": node["createdAt"]})
}

/// The last five deployments of a service.
pub async fn recent(token: &str, service: &str, env: &str) -> Result<Vec<Value>, Fault> {
    let answer = ask(token, RECENT, json!({"service": service, "env": env})).await?;
    Ok(nodes(&answer["recent"])?.iter().map(deployment).collect())
}

pub fn project_url(project: &str) -> String {
    format!("{SITE}/projects/{}", sdk::encode_component(project))
}

pub fn service_url(project: &str, service: &str, env: &str) -> String {
    format!("{}/services/{}?envID={}", project_url(project), sdk::encode_component(service), sdk::encode_component(env))
}

pub fn deployment_url(project: &str, service: &str, deployment: &str, env: &str) -> String {
    format!("{}/services/{}/deployments/{}?envID={}", project_url(project), sdk::encode_component(service), sdk::encode_component(deployment), sdk::encode_component(env))
}

/// How long ago something was, in one or two words.
pub fn ago(at: &Value) -> String {
    let Some(at) = kit::moment(at) else { return String::new() };
    let minutes = chrono::Local::now().signed_duration_since(at).num_minutes();
    match minutes {
        ..=0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        1440..=10_079 => format!("{} d ago", minutes / 1440),
        _ => at.format("%Y-%m-%d").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: Value) -> Reply {
        Reply { status, headers: Default::default(), body: body.to_string().into() }
    }

    #[test]
    fn problems_come_with_a_good_status() {
        let failed = |status, body: Value| data(&reply(status, body)).unwrap_err();
        assert!(failed(200, json!({"data": null, "errors": [{"message": "no", "extensions": {"code": "UNAUTHORIZED"}}]})).settings);
        assert_eq!(failed(200, json!({"data": {"project": null}, "errors": [{"message": "Project\nis gone"}]})).message, "Project is gone");
        assert_eq!(failed(422, json!({"errors": [{"message": "Bad query"}]})).message, "Bad query");
        assert!(failed(401, json!({})).settings && failed(503, json!({})).title == "Service Trouble");
        for odd in [json!([]), json!({}), json!({"data": {}}), json!({"data": 3}), json!({"data": {"a": null}})] {
            assert_eq!(failed(200, odd).title, "Unreadable Answer");
        }
        let partly = data(&reply(200, json!({"data": {"a": [1]}, "errors": [{"message": "one failed"}]}))).unwrap();
        assert_eq!(partly["a"][0], 1);
    }

    #[test]
    fn times_are_short() {
        let before = |minutes| json!((chrono::Utc::now() - chrono::TimeDelta::minutes(minutes)).to_rfc3339());
        assert_eq!([ago(&before(0)), ago(&before(5)), ago(&before(130)), ago(&before(3000))], ["just now", "5 min ago", "2 h ago", "2 d ago"]);
        assert!(ago(&before(20_000)).len() == 10 && ago(&json!("soon")).is_empty());
    }
}
