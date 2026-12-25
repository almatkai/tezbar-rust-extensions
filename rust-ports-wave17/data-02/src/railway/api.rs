//! Railway's GraphQL API. The queries are those of its command line program.
use crate::kit::{self, array, id, text, Fault};
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web::{Reply, Request}};

const API: &str = "https://backboard.railway.com/graphql/v2";
/// Answers questions about public templates without a token.
const PUBLIC: &str = "https://backboard.railway.com/graphql/internal";
pub const WEB: &str = "https://railway.com";
const REFUSED: &str = "Railway Refused";
const LINK: Option<(&str, &str)> = Some(("Create a Token on Railway", "https://railway.com/account/tokens"));

macro_rules! deployment {
    () => {
        "id status createdAt canRedeploy environmentId snapshotId meta"
    };
}
macro_rules! project {
    () => {
        "id name description updatedAt isPublic deletedAt"
    };
}
macro_rules! recent {
    () => {
        concat!("id name serviceInstances { edges { node { serviceId serviceName latestDeployment { ", deployment!(), " } } } }")
    };
}

const USER_PROJECTS: &str = concat!(
    "query userProjects { me { workspaces { id name projects(first: 500) { edges { node { ", project!(), " } } } } } externalWorkspaces { id name projects { ", project!(), " } } }"
);
const TOKEN_PROJECTS: &str = concat!("query tokenProjects { projects { edges { node { ", project!(), " workspace { id name } } } } }");
const PROJECT_TOKEN: &str = concat!("query projectToken { projectToken { project { ", project!(), " workspace { id name } } environment { id name } } }");
const WORKSPACES: &str = "query workspaces { me { workspaces { id name } } externalWorkspaces { id name } }";
const ENVIRONMENTS: &str = "query projectEnvironments($id: String!) { project(id: $id) { environments { edges { node { id name canAccess deletedAt } } } } }";
const SERVICES: &str = concat!(
    "query environmentInstances($environmentId: String!, $projectId: String!, $first: Int, $after: String) { environment(id: $environmentId, projectId: $projectId) { \
     serviceInstances(first: $first, after: $after) { edges { node { id serviceId serviceName numReplicas cronSchedule source { repo image } \
     domains { serviceDomains { domain } customDomains { domain } } service { icon } latestDeployment { ", deployment!(), " } } } pageInfo { hasNextPage endCursor } } } }"
);
const DEPLOYMENTS: &str = concat!("query deployments($input: DeploymentListInput!, $first: Int) { deployments(input: $input, first: $first) { edges { node { ", deployment!(), " } } } }");
const RECENT_OF_TOKEN: &str = concat!("query recentDeployments { projectToken { project { id name } environment { ", recent!(), " } } }");
pub const TEMPLATES: &str = "query templateSearch($query: String!, $first: Int, $after: String) { templateSearch(query: $query, first: $first, after: $after) { \
     edges { node { id code name description image deploymentCount healthScore creatorName isVerified } } pageInfo { hasNextPage endCursor } } }";
pub const TEMPLATE: &str = "query templateDetail($code: String!) { template(code: $code) { id code name description readme } }";
pub const WORKSPACE_TEMPLATES: &str = "query workspaceTemplates($workspaceId: String!, $first: Int, $after: String) { workspaceTemplates(workspaceId: $workspaceId, first: $first, after: $after) { \
     edges { node { id code name description image category readme status } } pageInfo { hasNextPage endCursor } } }";

#[derive(Clone)]
pub struct Rail {
    pub token: String,
    /// A token of one project environment. It is sent in a header of its own.
    pub of_project: bool,
}

/// Railway answers with HTTP 200 also when it refuses.
fn judge(reply: Reply) -> Result<Value, Fault> {
    let answer = reply.json().unwrap_or(Value::Null);
    let said = ui::clean_line(text(&answer["errors"][0], "message"), 300);
    if said.eq_ignore_ascii_case("not authorized") || (reply.status == 401 && answer["data"].is_null()) {
        return Err(Fault::setup("Not Authorized", "Railway does not allow this with your token. Check the token and its type in the extension settings.", LINK));
    }
    if !said.is_empty() && reply.status < 429 {
        return Err(Fault::titled(REFUSED, format!("Railway said: {said}")));
    }
    let answer = kit::judge(reply, "Railway")?;
    match answer.get("data").filter(|data| data.is_object()) {
        Some(data) => Ok(data.clone()),
        None => Err(Fault::titled("Unreadable Answer", "Railway sent something other than expected. Try again later.")),
    }
}

/// Railway knows the token but does not answer this question for it.
fn refused(fault: &Fault) -> bool {
    fault.settings || fault.title == REFUSED
}

/// The nodes of a GraphQL connection.
pub fn nodes(connection: &Value) -> Vec<Value> {
    array(&connection["edges"]).iter().map(|edge| edge["node"].clone()).filter(Value::is_object).collect()
}

/// The place of the next page, if there is one.
pub fn cursor(connection: &Value) -> Option<String> {
    let page = &connection["pageInfo"];
    (page["hasNextPage"] == true).then(|| text(page, "endCursor").to_owned()).filter(|cursor| !cursor.is_empty())
}

pub async fn public(name: &str, query: &str, variables: Value) -> Result<Value, Fault> {
    let body = json!({"operationName": name, "query": query, "variables": variables});
    judge(kit::read(|| Request::post(PUBLIC, body.clone()).timeout(20)).await?)
}

impl Rail {
    pub fn ready(&self) -> Result<(), Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("Add Your Railway API Token", "Create a token on Railway, then enter it in the extension settings.", LINK));
        }
        Ok(())
    }

    fn request(&self, body: &Value) -> Request {
        let request = Request::post(API, body.clone()).timeout(25).limit(16 * 1024 * 1024);
        if self.of_project { request.header("Project-Access-Token", self.token.clone()) } else { request.bearer(&self.token) }
    }

    pub async fn ask(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        let body = json!({"query": query, "variables": variables});
        judge(kit::read(|| self.request(&body)).await?)
    }

    /// Changes something. It is sent once.
    pub async fn change(&self, mutation: &str, variables: Value) -> Result<Value, Fault> {
        judge(kit::write(self.request(&json!({"query": mutation, "variables": variables}))).await?)
    }

    /// The projects that are not deleted, the last changed first.
    pub async fn projects(&self) -> Result<Vec<Value>, Fault> {
        let mut found = if self.of_project {
            vec![self.ask(PROJECT_TOKEN, json!({})).await?["projectToken"]["project"].clone()]
        } else {
            match self.ask(USER_PROJECTS, json!({})).await {
                Ok(data) => member_projects(&data),
                // There is no user behind the token of a workspace.
                Err(fault) if refused(&fault) => nodes(&self.ask(TOKEN_PROJECTS, json!({})).await?["projects"]),
                Err(fault) => return Err(fault),
            }
        };
        found.retain(|project| project["id"].is_string() && project["deletedAt"].is_null());
        // A project of a workspace can also be shared with the user.
        let mut seen = std::collections::HashSet::new();
        found.retain(|project| seen.insert(id(&project["id"])));
        found.sort_by_cached_key(|project| std::cmp::Reverse(time(&project["updatedAt"])));
        Ok(found)
    }

    pub async fn workspaces(&self) -> Result<Vec<Value>, Fault> {
        if self.of_project {
            return Ok(vec![]);
        }
        let found = match self.ask(WORKSPACES, json!({})).await {
            Ok(data) => [array(&data["me"]["workspaces"]), array(&data["externalWorkspaces"])].concat(),
            Err(fault) if refused(&fault) => nodes(&self.ask(TOKEN_PROJECTS, json!({})).await?["projects"]).iter().map(|project| project["workspace"].clone()).collect(),
            Err(fault) => return Err(fault),
        };
        let mut seen = std::collections::HashSet::new();
        Ok(found.into_iter().filter(|one| one["id"].is_string() && seen.insert(id(&one["id"]))).collect())
    }

    /// The environments the token may see, production first.
    pub async fn environments(&self, project: &str) -> Result<Vec<Value>, Fault> {
        if self.of_project {
            return Ok(vec![self.ask(PROJECT_TOKEN, json!({})).await?["projectToken"]["environment"].clone()]);
        }
        let data = self.ask(ENVIRONMENTS, json!({"id": project})).await?;
        let mut found = nodes(&data["project"]["environments"]);
        found.retain(|one| one["canAccess"] == true && one["deletedAt"].is_null());
        found.sort_by_key(|one| one["name"] != "production");
        Ok(found)
    }

    pub async fn services(&self, project: &str, environment: &str) -> Result<Vec<Value>, Fault> {
        let (mut found, mut after) = (vec![], Value::Null);
        for _ in 0..50 {
            let data = self.ask(SERVICES, json!({"environmentId": environment, "projectId": project, "first": 100, "after": after})).await?;
            let page = &data["environment"]["serviceInstances"];
            found.extend(nodes(page));
            match cursor(page) {
                Some(next) => after = json!(next),
                None => break,
            }
        }
        for service in &mut found {
            service["latestDeployment"] = deployment(&service["latestDeployment"]);
        }
        found.sort_by_cached_key(|service| text(service, "serviceName").to_lowercase());
        Ok(found)
    }

    pub async fn deployments(&self, place: &Place) -> Result<Vec<Value>, Fault> {
        let data = self.ask(DEPLOYMENTS, json!({"input": place.scope(), "first": 50})).await?;
        let mut found: Vec<Value> = nodes(&data["deployments"]).iter().map(deployment).collect();
        found.sort_by_cached_key(|one| std::cmp::Reverse(time(&one["createdAt"])));
        Ok(found)
    }

    /// The latest deployment of every service of these projects, the newest first.
    pub async fn recent(&self, projects: Vec<String>) -> Result<Vec<Value>, Fault> {
        let mut found = if self.of_project {
            let data = self.ask(RECENT_OF_TOKEN, json!({})).await?;
            latest(&data["projectToken"]["project"], &data["projectToken"]["environment"])
        } else if projects.is_empty() {
            vec![]
        } else {
            match self.recent_of(&projects).await {
                Ok(found) => found,
                // One project that cannot be read fails the whole question, so ask one by one.
                Err(fault) if refused(&fault) && projects.len() > 1 => {
                    let results = kit::fan_out(projects, 5, |project| {
                        let rail = self.clone();
                        async move { rail.recent_of(&[project]).await }
                    })
                    .await;
                    if results.iter().all(Result::is_err) {
                        return Err(fault);
                    }
                    results.into_iter().flatten().flatten().collect()
                }
                Err(fault) => return Err(fault),
            }
        };
        found.sort_by_cached_key(|one| std::cmp::Reverse(time(&one["deployment"]["createdAt"])));
        Ok(found)
    }

    /// One question for all projects.
    async fn recent_of(&self, projects: &[String]) -> Result<Vec<Value>, Fault> {
        let names: Vec<String> = (0..projects.len()).map(|index| format!("$p{index}: String!")).collect();
        let parts: Vec<String> = (0..projects.len())
            .map(|index| format!(concat!("p{0}: project(id: $p{0}) {{ id name environments {{ edges {{ node {{ canAccess {1} }} }} }} }}"), index, recent!()))
            .collect();
        let variables: serde_json::Map<String, Value> = projects.iter().enumerate().map(|(index, id)| (format!("p{index}"), json!(id))).collect();
        let data = self.ask(&format!("query recentDeployments({}) {{ {} }}", names.join(", "), parts.join(" ")), Value::Object(variables)).await?;
        let projects = data.as_object().into_iter().flatten().map(|(_, project)| project);
        Ok(projects.flat_map(|project| nodes(&project["environments"]).into_iter().filter(|one| one["canAccess"] == true).flat_map(|environment| latest(project, &environment)).collect::<Vec<_>>()).collect())
    }
}

fn member_projects(data: &Value) -> Vec<Value> {
    let mut found = vec![];
    let mut add = |workspace: &Value, projects: Vec<Value>| {
        for mut project in projects.into_iter().filter(Value::is_object) {
            project["workspace"] = json!({"id": workspace["id"], "name": workspace["name"]});
            found.push(project);
        }
    };
    for workspace in array(&data["me"]["workspaces"]) {
        add(workspace, nodes(&workspace["projects"]));
    }
    for workspace in array(&data["externalWorkspaces"]) {
        add(workspace, array(&workspace["projects"]).to_vec());
    }
    found
}

fn latest(project: &Value, environment: &Value) -> Vec<Value> {
    nodes(&environment["serviceInstances"])
        .iter()
        .filter(|service| service["latestDeployment"].is_object())
        .map(|service| {
            json!({
                "project": {"id": project["id"], "name": project["name"]}, "environment": {"id": environment["id"], "name": environment["name"]},
                "service": {"id": service["serviceId"], "name": service["serviceName"]}, "deployment": deployment(&service["latestDeployment"]),
            })
        })
        .collect()
}

/// What the screens need of a deployment. Its `meta` has a different shape for each source.
fn deployment(raw: &Value) -> Value {
    if !raw.is_object() {
        return Value::Null;
    }
    let meta = &raw["meta"];
    let first_line = text(meta, "commitMessage").lines().next().unwrap_or_default().trim();
    let title = [first_line, text(meta, "image")].into_iter().find(|title| !title.is_empty()).map(str::to_owned);
    let title = title.unwrap_or_else(|| {
        let mut reason = text(meta, "reason").chars();
        reason.next().map_or_else(|| "Deployment".into(), |first| first.to_uppercase().chain(reason).collect())
    });
    json!({
        "id": raw["id"], "status": raw["status"], "createdAt": raw["createdAt"], "canRedeploy": raw["canRedeploy"], "environmentId": raw["environmentId"], "snapshotId": raw["snapshotId"],
        "title": ui::clean_line(&title, 300), "branch": text(meta, "branch"), "commit": text(meta, "commitHash"), "author": text(meta, "commitAuthor"),
    })
}

pub fn time(value: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?).ok().map(|time| time.to_utc())
}

/// A service in an environment of a project, with the names the user sees.
#[derive(Clone, Default)]
pub struct Place {
    pub project: String,
    pub environment: String,
    pub environment_name: String,
    pub service: String,
    pub service_name: String,
}

impl Place {
    pub fn of(screen: &Value) -> Self {
        let place = &screen["place"];
        let get = |name| text(place, name).to_owned();
        Self { project: get("project"), environment: get("environment"), environment_name: get("environment_name"), service: get("service"), service_name: get("service_name") }
    }

    pub fn json(&self) -> Value {
        json!({"project": self.project, "environment": self.environment, "environment_name": self.environment_name, "service": self.service, "service_name": self.service_name})
    }

    pub fn scope(&self) -> Value {
        json!({"projectId": self.project, "environmentId": self.environment, "serviceId": self.service})
    }

    /// "api in production", for questions.
    pub fn target(&self) -> String {
        format!("{} in {}", self.service_name, self.environment_name)
    }

    pub fn url(&self) -> String {
        let part = |raw: &str| sdk::encode_component(raw);
        format!("{WEB}/project/{}/service/{}?environmentId={}", part(&self.project), part(&self.service), part(&self.environment))
    }

    pub fn deployment_url(&self, deployment: &str) -> String {
        format!("{}&id={}", self.url(), sdk::encode_component(deployment))
    }

    /// A command for Railway's command line program. IDs work in every folder.
    pub fn command(&self, verb: &str, rest: &str) -> String {
        let line = format!("railway {verb} --project {} --environment {} --service {} {rest}", plain(&self.project), plain(&self.environment), plain(&self.service));
        line.trim_end().to_owned()
    }
}

/// An ID for a command line, with nothing a shell would read.
pub fn plain(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect()
}

pub fn project_url(project: &str, page: &str) -> String {
    format!("{WEB}/project/{}/{page}", sdk::encode_component(project))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_come_with_a_good_status() {
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        let fault = |status, body| judge(reply(status, body)).unwrap_err();
        assert!(fault(200, r#"{"errors":[{"message":"Not Authorized"}],"data":null}"#).settings);
        assert_eq!(fault(200, r#"{"errors":[{"message":"Нет проекта"}]}"#).message, "Railway said: Нет проекта");
        assert_eq!(fault(429, r#"{"errors":[{"message":"slow down"}]}"#).title, "Too Many Requests");
        assert!(fault(503, "<h1>x</h1>").message.contains("HTTP 503") && fault(200, "[]").title == "Unreadable Answer" && fault(200, "x").title == "Unreadable Answer");
        assert_eq!(judge(reply(200, r#"{"data":{"a":1}}"#)).unwrap(), json!({"a": 1}));
    }

    #[test]
    fn deployments_have_titles() {
        let title = |meta: Value| text(&deployment(&json!({"id": "d", "meta": meta})), "title").to_owned();
        assert_eq!(title(json!({"commitMessage": "Исправить 😀\n\nещё", "image": "x"})), "Исправить 😀");
        assert_eq!((title(json!({"image": "redis:7"})), title(json!({"reason": "redeploy"})), title(Value::Null)), ("redis:7".into(), "Redeploy".into(), "Deployment".into()));
        assert_eq!(deployment(&Value::Null), Value::Null);
    }

    #[test]
    fn projects_keep_their_workspace() {
        let data = json!({"me": {"workspaces": [{"id": "w", "name": "W", "projects": {"edges": [{"node": {"id": "1"}}]}}]}, "externalWorkspaces": [{"id": "x", "name": "X", "projects": [{"id": "2"}, null]}]});
        let found = member_projects(&data);
        assert_eq!((found.len(), &found[1]["workspace"]["name"]), (2, &json!("X")));
        let query = concat!("{", recent!(), "}");
        assert_eq!(query.matches('{').count(), query.matches('}').count());
    }

    #[test]
    fn commands_hold_only_ids() {
        let place = Place { project: "p-1".into(), environment: "e; rm".into(), service: "s".into(), ..Place::default() };
        assert_eq!(place.command("ssh", ""), "railway ssh --project p-1 --environment erm --service s");
        assert_eq!(place.deployment_url("d 1"), "https://railway.com/project/p-1/service/s?environmentId=e%3B%20rm&id=d%201");
        assert_eq!((project_url("p", ""), project_url("p", "logs")), ("https://railway.com/project/p/".into(), "https://railway.com/project/p/logs".into()));
    }
}
