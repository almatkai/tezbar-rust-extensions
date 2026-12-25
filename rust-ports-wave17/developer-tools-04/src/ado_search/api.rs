//! Requests to Azure DevOps and the shape its answers get inside the extension.
use crate::kit::{self, array, id, number, text, Fault};
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::{collections::{HashMap, HashSet}, sync::Mutex};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};
use url::Url;

const SERVICE: &str = "Azure DevOps";
const VERSION: &str = "7.1";

const CORE: [&str; 9] = [
    "System.Id", "System.Title", "System.State", "System.WorkItemType", "System.TeamProject", "System.AssignedTo",
    "System.IterationPath", "System.ChangedDate", "System.Parent",
];
/// Fields that not every organization has.
const OPTIONAL: [&str; 7] = [
    "Microsoft.VSTS.Common.Priority", "Microsoft.VSTS.Scheduling.StoryPoints", "Microsoft.VSTS.Scheduling.Effort",
    "Microsoft.VSTS.Scheduling.Size", ESTIMATE, DONE, LEFT,
];
pub const ESTIMATE: &str = "Microsoft.VSTS.Scheduling.OriginalEstimate";
pub const DONE: &str = "Microsoft.VSTS.Scheduling.CompletedWork";
pub const LEFT: &str = "Microsoft.VSTS.Scheduling.RemainingWork";
pub const CRITERIA: &str = "Microsoft.VSTS.Common.AcceptanceCriteria";
pub const STEPS: &str = "Microsoft.VSTS.TCM.ReproSteps";

/// The fields an organization knows, by its address.
static FIELDS: Mutex<Option<(String, HashSet<String>)>> = Mutex::new(None);

#[derive(Clone)]
pub struct Azure {
    pub root: String,
    pub project: String,
    pub team: String,
    pub estimate: String,
    pub email: String,
    auth: String,
}

/// The organization from its name or from any of its addresses.
fn organization(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_matches('/');
    let name = if raw.contains('/') || raw.contains(".visualstudio.com") {
        let page = Url::parse(&if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") }).ok()?;
        let host = page.host_str()?;
        match host.strip_suffix(".visualstudio.com") {
            Some(name) => name.to_owned(),
            None if host == "dev.azure.com" => page.path_segments()?.next()?.to_owned(),
            None => return None,
        }
    } else {
        raw.to_owned()
    };
    let good = !name.is_empty() && name.len() <= 100 && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
    good.then_some(name)
}

/// One part of a path. Names of projects and teams may contain spaces and other characters.
pub fn segment(raw: &str) -> String {
    if matches!(raw.trim(), "." | "..") {
        return "_".into();
    }
    sdk::encode_component(raw.trim())
}

/// A value inside a WIQL text.
pub fn quoted(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "''"))
}

pub fn quoted_all(values: &[String]) -> String {
    values.iter().map(|value| quoted(value)).collect::<Vec<_>>().join(", ")
}

fn hours(value: &Value) -> Value {
    number(value).map_or(Value::Null, |n| json!((n * 100.0).round() / 100.0))
}

impl Azure {
    pub fn new(prefs: &Value) -> Result<Self, Fault> {
        let project = text(prefs, "projectName").trim().to_owned();
        let token = text(prefs, "personalAccessToken").trim();
        let help = ("About Access Tokens", "https://learn.microsoft.com/azure/devops/organizations/accounts/use-personal-access-tokens-to-authenticate");
        let Some(name) = organization(text(prefs, "organizationName")) else {
            return Err(Fault::setup("Connect Azure DevOps", "Enter the name of your organization in the extension settings: the part after dev.azure.com/ in its address.", help));
        };
        if project.is_empty() || token.is_empty() {
            return Err(Fault::setup("Connect Azure DevOps", "Enter your project and a personal access token in the extension settings.", help));
        }
        Ok(Self {
            root: format!("https://dev.azure.com/{}", segment(&name)),
            project,
            team: text(prefs, "team").trim().to_owned(),
            estimate: text(prefs, "customEstimateField").trim().to_owned(),
            email: text(prefs, "email").trim().to_owned(),
            auth: format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!(":{token}"))),
        })
    }

    pub fn page(&self, path: &str) -> String {
        format!("{}{path}", self.root)
    }

    pub fn item_page(&self, project: &str, item: &str) -> String {
        self.page(&format!("/{}/_workitems/edit/{item}", segment(project)))
    }

    /// `/project` or `/project/team` for the sprints of the configured team.
    pub fn team_path(&self) -> String {
        let project = format!("/{}", segment(&self.project));
        if self.team.is_empty() { project } else { format!("{project}/{}", segment(&self.team)) }
    }

    fn request(&self, method: Method, path: &str, query: &[(&str, &str)]) -> Request {
        let mut pairs = query.to_vec();
        if !pairs.iter().any(|(name, _)| *name == "api-version") {
            pairs.push(("api-version", VERSION));
        }
        // An empty version: the address knows none.
        pairs.retain(|pair| *pair != ("api-version", ""));
        Request::new(method, kit::address(&self.page(path), &pairs))
            .header("Authorization", self.auth.clone())
            .header("Accept", "application/json")
            .limit(16 * 1024 * 1024)
            .timeout(30)
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
        self.judge(kit::read(|| self.request(Method::GET, path, query)).await?)
    }

    /// A question that is sent as POST but changes nothing.
    pub async fn ask(&self, path: &str, query: &[(&str, &str)], body: &Value) -> Result<Value, Fault> {
        self.judge(kit::read(|| self.request(Method::POST, path, query).body(Body::Json(body.clone()))).await?)
    }

    pub async fn post(&self, path: &str, query: &[(&str, &str)], body: Body) -> Result<Value, Fault> {
        self.judge(kit::write(self.request(Method::POST, path, query).body(body).timeout(120)).await?)
    }

    /// Changes a work item. `Err` with HTTP 409 or 412 means somebody else was faster.
    pub async fn patch(&self, item: &str, changes: &Value) -> Result<Result<Value, u16>, Fault> {
        let request = self.request(Method::PATCH, &format!("/_apis/wit/workitems/{}", segment(item)), &[]).body(patch_body(changes));
        let reply = kit::write(request).await?;
        if matches!(reply.status, 409 | 412) {
            return Ok(Err(reply.status));
        }
        self.judge(reply).map(Ok)
    }

    pub async fn change(&self, item: &str, changes: &Value) -> Result<Value, Fault> {
        self.patch(item, changes).await?.map_err(|_| Fault::titled("Changed Elsewhere", "Somebody else changed this work item at the same time. Refresh and try again."))
    }

    fn refused(&self) -> Fault {
        Fault::setup(
            "Token Not Accepted",
            "Azure DevOps did not accept the personal access token for this organization. It may have expired. Create a new one and enter it in the extension settings.",
            ("Open Access Tokens", &self.page("/_usersSettings/tokens")),
        )
    }

    fn judge(&self, reply: Reply) -> Result<Value, Fault> {
        // Without a valid token Azure DevOps answers with its sign-in page.
        let page = reply.header("content-type").is_some_and(|kind| kind.starts_with("text/html"));
        if matches!(reply.status, 203 | 302 | 401) || (reply.ok() && page) {
            return Err(self.refused());
        }
        let status = reply.status;
        let said = if reply.ok() { String::new() } else { reply.json().ok().map(|body| ui::clean_line(text(&body, "message"), 500)).unwrap_or_default() };
        kit::judge(reply, SERVICE).map_err(|mut fault| {
            if status == 403 {
                fault.message = format!("The token may not do this. Give it the needed scope (Code, Build, Work Items, Project and Team). {said}").trim().to_owned();
                fault.link = Some(("Open Access Tokens".into(), self.page("/_usersSettings/tokens")));
            } else if !said.is_empty() && status != 429 {
                fault.message = said;
            }
            fault
        })
    }

    /// A picture that belongs to this organization, as an address the app can draw. The token is
    /// never sent anywhere else.
    pub async fn picture(&self, source: &str, limit: usize) -> Option<(String, usize)> {
        let source = Url::parse(source).ok()?;
        if !source.as_str().starts_with(&format!("{}/", self.root)) {
            return None;
        }
        let request = Request::get(source.as_str()).header("Authorization", self.auth.clone()).limit(limit).timeout(15);
        let reply = request.send().await.ok().filter(|reply| reply.status == 200)?;
        let kind = picture_kind(&reply.body)?;
        Some((format!("data:image/{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(&reply.body)), reply.body.len()))
    }

    pub async fn projects(&self) -> Result<Vec<String>, Fault> {
        let answer = self.get("/_apis/projects", &[("$top", "1000")]).await?;
        let mut names: Vec<String> = array(&answer["value"]).iter().map(|p| text(p, "name").to_owned()).filter(|n| !n.is_empty()).collect();
        names.sort_by_key(|name| name.to_lowercase());
        Ok(names)
    }

    /// The repositories of the organization that are in use.
    pub async fn repos(&self) -> Result<Vec<Value>, Fault> {
        let answer = self.get("/_apis/git/repositories", &[]).await?;
        let mut rows: Vec<Value> = array(&answer["value"])
            .iter()
            .filter(|repo| repo["isDisabled"] != true)
            .map(|repo| {
                json!({
                    "id": id(&repo["id"]), "name": text(repo, "name"), "project": text(&repo["project"], "name"), "project_id": id(&repo["project"]["id"]),
                    "web": text(repo, "webUrl"), "ssh": text(repo, "sshUrl"), "https": text(repo, "remoteUrl"),
                    "branch": short_branch(text(repo, "defaultBranch")),
                })
            })
            .collect();
        rows.sort_by_key(|repo| (text(repo, "project").to_lowercase(), text(repo, "name").to_lowercase()));
        Ok(rows)
    }

    async fn known_fields(&self) -> Result<HashSet<String>, Fault> {
        if let Some((_, fields)) = FIELDS.lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|(root, _)| *root == self.root) {
            return Ok(fields.clone());
        }
        let answer = self.get("/_apis/wit/fields", &[]).await?;
        let fields: HashSet<String> = array(&answer["value"]).iter().map(|f| text(f, "referenceName").to_owned()).collect();
        *FIELDS.lock().unwrap_or_else(|p| p.into_inner()) = Some((self.root.clone(), fields.clone()));
        Ok(fields)
    }

    /// Work items by number, in the order given. Deleted ones are left out.
    pub async fn items(&self, ids: &[u64]) -> Result<Vec<Value>, Fault> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let known = self.known_fields().await?;
        let mut fields: Vec<&str> = CORE.to_vec();
        fields.extend(OPTIONAL.iter().copied().chain([self.estimate.as_str()]).filter(|name| known.contains(*name)));
        let (azure, fields) = (self.clone(), json!(fields));
        let parts: Vec<Vec<u64>> = ids.chunks(200).map(<[u64]>::to_vec).collect();
        let answers = kit::fan_out(parts, 4, |part| {
            let (azure, body) = (azure.clone(), json!({"ids": part, "fields": fields, "errorPolicy": "Omit"}));
            async move { azure.ask("/_apis/wit/workitemsbatch", &[], &body).await }
        })
        .await;
        let mut found = HashMap::new();
        for answer in answers {
            for item in array(&answer?["value"]).iter().filter(|item| item.is_object()) {
                let item = self.brief(item);
                found.insert(id(&item["id"]), item);
            }
        }
        Ok(ids.iter().filter_map(|n| found.remove(&n.to_string())).collect())
    }

    /// The part of a work item that lists and forms need.
    pub fn brief(&self, item: &Value) -> Value {
        let fields = &item["fields"];
        let custom = if self.estimate.is_empty() { &Value::Null } else { &fields[self.estimate.as_str()] };
        let points = ["StoryPoints", "Effort", "Size"].iter().find_map(|name| number(&fields[format!("Microsoft.VSTS.Scheduling.{name}")]));
        let project = text(fields, "System.TeamProject");
        json!({
            "id": id(&item["id"]),
            "url": self.item_page(project, &id(&item["id"])),
            // Sprints are known for the configured project only.
            "here": project.to_lowercase() == self.project.to_lowercase(),
            "title": ui::clean_line(text(fields, "System.Title"), 300),
            "state": text(fields, "System.State"),
            "type": text(fields, "System.WorkItemType"),
            "project": project,
            "person": person(&fields["System.AssignedTo"]),
            "sprint": text(fields, "System.IterationPath"),
            "changed": text(fields, "System.ChangedDate"),
            "parent": id(&fields["System.Parent"]),
            "priority": id(&fields["Microsoft.VSTS.Common.Priority"]),
            "points": points,
            "estimate": if custom.is_null() { hours(&fields[ESTIMATE]) } else { hours(custom) },
            "done": hours(&fields[DONE]),
            "left": hours(&fields[LEFT]),
        })
    }

    /// The numbers of the work items a question finds, and whether there may be more.
    pub async fn query(&self, project: &str, wiql: &str, top: usize) -> Result<(Vec<u64>, bool), Fault> {
        let scope = if project.is_empty() { String::new() } else { format!("/{}", segment(project)) };
        let answer = self.ask(&format!("{scope}/_apis/wit/wiql"), &[("$top", &top.to_string())], &json!({"query": wiql})).await?;
        let ids: Vec<u64> = array(&answer["workItems"]).iter().filter_map(|item| item["id"].as_u64()).collect();
        let more = ids.len() >= top;
        Ok((ids, more))
    }

    /// The work item types of a project that are in use.
    pub async fn types(&self, project: &str) -> Result<Vec<String>, Fault> {
        let answer = self.get(&format!("/{}/_apis/wit/workitemtypes", segment(project)), &[]).await?;
        Ok(array(&answer["value"]).iter().filter(|kind| kind["isDisabled"] != true).map(|kind| text(kind, "name").to_owned()).filter(|n| !n.is_empty()).collect())
    }

    /// The states a type can have: name, category and colour.
    pub async fn states(&self, project: &str, kind: &str) -> Result<Vec<Value>, Fault> {
        let answer = self.get(&format!("/{}/_apis/wit/workitemtypes/{}/states", segment(project), segment(kind)), &[]).await?;
        Ok(array(&answer["value"]).iter().map(|state| json!({"name": text(state, "name"), "category": text(state, "category"), "color": text(state, "color")})).collect())
    }

    /// The fields a type has.
    pub async fn type_fields(&self, project: &str, kind: &str) -> Result<HashSet<String>, Fault> {
        let answer = self.get(&format!("/{}/_apis/wit/workitemtypes/{}/fields", segment(project), segment(kind)), &[]).await?;
        Ok(array(&answer["value"]).iter().map(|field| text(field, "referenceName").to_owned()).collect())
    }

    /// The sprints of the team, oldest first.
    pub async fn sprints(&self) -> Result<Vec<Value>, Fault> {
        let answer = self.get(&format!("{}/_apis/work/teamsettings/iterations", self.team_path()), &[]).await?;
        Ok(array(&answer["value"])
            .iter()
            .map(|sprint| {
                let about = &sprint["attributes"];
                json!({
                    "id": id(&sprint["id"]), "name": text(sprint, "name"), "path": text(sprint, "path"),
                    "start": text(about, "startDate"), "finish": text(about, "finishDate"), "when": text(about, "timeFrame"),
                })
            })
            .collect())
    }
}

/// A list of changes in the format of Azure DevOps.
pub fn patch_body(changes: &Value) -> Body {
    Body::Bytes(changes.to_string().into_bytes(), "application/json-patch+json".into())
}

pub fn set(field: &str, value: impl Into<Value>) -> Value {
    json!({"op": "add", "path": format!("/fields/{field}"), "value": value.into()})
}

pub fn relation(kind: &str, url: &str, about: Value) -> Value {
    json!({"op": "add", "path": "/relations/-", "value": {"rel": kind, "url": url, "attributes": about}})
}

/// The kind of a picture by its first bytes. The type a server states is not trusted.
fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpeg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => return None,
    })
}

pub fn person(value: &Value) -> String {
    let name = value["displayName"].as_str().or(value.as_str()).unwrap_or_default();
    ui::clean_line(name, 200)
}

pub fn short_branch(name: &str) -> &str {
    name.strip_prefix("refs/heads/").unwrap_or(name)
}

pub fn numbers(ids: &[&str]) -> Vec<u64> {
    ids.iter().filter_map(|id| id.parse().ok()).collect()
}

/// What an artifact link of a work item points to.
#[derive(Debug, PartialEq)]
pub enum Artifact {
    Pull { project: String, repo: String, id: String },
    Commit { project: String, repo: String, id: String },
    Branch { project: String, repo: String, name: String },
}

pub fn artifact(url: &str) -> Option<Artifact> {
    let rest = url.strip_prefix("vstfs:///Git/")?;
    let (kind, rest) = rest.split_once('/')?;
    // `path` decoding: the parts are joined by an escaped slash.
    let decoded = Url::parse(&format!("https://a.example/?v={}", rest.replace('+', "%2B").replace(['&', '#'], ""))).ok()?;
    let (_, value) = decoded.query_pairs().next()?;
    let mut parts = value.splitn(3, '/').map(str::to_owned);
    let (project, repo, last) = (parts.next()?, parts.next()?, parts.next()?);
    if project.is_empty() || repo.is_empty() || last.is_empty() {
        return None;
    }
    Some(match kind {
        "PullRequestId" => Artifact::Pull { project, repo, id: last },
        "Commit" => Artifact::Commit { project, repo, id: last },
        "Ref" => Artifact::Branch { project, repo, name: last.strip_prefix("GB")?.to_owned() },
        _ => return None,
    })
}

/// Counts of rows by a text field, in the order they first appear.
pub fn distinct(rows: &[Value], field: &str) -> Vec<String> {
    let mut seen = Map::new();
    let mut names = vec![];
    for name in rows.iter().map(|row| text(row, field)).filter(|name| !name.is_empty()) {
        if seen.insert(name.to_owned(), Value::Null).is_none() {
            names.push(name.to_owned());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs() -> Value {
        json!({"organizationName": "shop", "projectName": "Мой проект", "personalAccessToken": "pat-1", "customEstimateField": "Custom.Hours"})
    }

    #[test]
    fn organizations_are_read_from_addresses() {
        for raw in ["shop", " shop/ ", "https://dev.azure.com/shop/", "dev.azure.com/shop/Project", "https://shop.visualstudio.com/x", "shop.visualstudio.com"] {
            assert_eq!(organization(raw).as_deref(), Some("shop"), "{raw}");
        }
        for raw in ["", "a b", "https://evil.example/shop", "https://dev.azure.com/", "..", "a?b"] {
            assert_eq!(organization(raw), None, "{raw}");
        }
        let azure = Azure::new(&prefs()).unwrap_or_else(|fault| panic!("{fault:?}"));
        assert_eq!(azure.item_page("A/B", "7"), "https://dev.azure.com/shop/A%2FB/_workitems/edit/7");
        assert!(Azure::new(&json!({"organizationName": "shop", "projectName": "p"})).err().is_some_and(|fault| fault.settings));
    }

    #[test]
    fn work_items_are_reduced_to_what_is_shown() {
        let azure = Azure::new(&prefs()).unwrap_or_else(|fault| panic!("{fault:?}"));
        let item = azure.brief(&json!({"id": 5, "fields": {"System.Title": "Ошибка\n😀", "System.AssignedTo": {"displayName": "Анна"}, "System.Parent": 4,
            "Custom.Hours": 7.555, ESTIMATE: 3, DONE: "2.5", "Microsoft.VSTS.Scheduling.Effort": 8}}));
        assert_eq!((&item["title"], &item["person"], &item["parent"]), (&json!("Ошибка 😀"), &json!("Анна"), &json!("4")));
        assert_eq!((&item["estimate"], &item["done"], &item["left"], &item["points"]), (&json!(7.56), &json!(2.5), &Value::Null, &json!(8.0)));
        assert_eq!(azure.brief(&json!([]))["title"], "");
    }

    #[test]
    fn links_to_code_are_understood() {
        assert_eq!(artifact("vstfs:///Git/PullRequestId/p%2Fr%2F12"), Some(Artifact::Pull { project: "p".into(), repo: "r".into(), id: "12".into() }));
        assert_eq!(artifact("vstfs:///Git/Ref/p%2Fr%2FGBfeature%2Fя+1"), Some(Artifact::Branch { project: "p".into(), repo: "r".into(), name: "feature/я+1".into() }));
        for bad in ["", "vstfs:///Git/Commit/p%2Fr", "vstfs:///Build/Build/1", "vstfs:///Git/Ref/p%2Fr%2FGTtag", "https://a.example"] {
            assert_eq!(artifact(bad), None, "{bad}");
        }
        assert_eq!(quoted_all(&["it's".into(), "b".into()]), "'it''s', 'b'");
        assert_eq!((picture_kind(b"\x89PNG\r\n"), picture_kind(b"<svg")), (Some("png"), None));
    }
}
