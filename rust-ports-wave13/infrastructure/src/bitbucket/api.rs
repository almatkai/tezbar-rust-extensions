//! Requests to Bitbucket Cloud. Reads may be repeated; changes are sent once.
use crate::kit::{self, array, text, Fault};
use chrono::{Duration, Utc};
use serde_json::{json, Value};
use std::{collections::HashSet, time::Instant};
use tezbar_extension_sdk::encode_component as enc;
use tezbar_port_kit::web;
use tokio::sync::Mutex;
use url::Url;

const API: &str = "https://api.bitbucket.org/2.0";
pub const SITE: &str = "https://bitbucket.org";
const TOKENS: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";
pub const PR_FIELDS: &str = "next,values.id,values.title,values.state,values.draft,values.comment_count,values.created_on,values.updated_on,values.author.display_name,values.author.uuid,values.source.branch.name,values.destination.repository.full_name,values.participants";

#[derive(Clone)]
pub struct Api {
    pub workspace: String,
    pub email: String,
    pub token: String,
}

impl Api {
    pub fn new(preferences: &Value) -> Result<Self, Fault> {
        let get = |key| text(preferences, key).trim().to_owned();
        let api = Self { workspace: get("workspace"), email: get("email"), token: get("apiToken") };
        if api.workspace.is_empty() || api.email.is_empty() || api.token.is_empty() {
            return Err(Fault::setup(
                "Connect Bitbucket",
                "Enter your workspace, account email and an API token in the extension settings.",
                Some(("Create API Token", TOKENS)),
            ));
        }
        Ok(api)
    }

    fn request(&self, method: reqwest::Method, path: &str, query: &[(&str, String)]) -> Result<web::Request, Fault> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut url = Url::parse(&format!("{API}{path}")).map_err(|_| "Invalid Bitbucket address")?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let login = STANDARD.encode(format!("{}:{}", self.email, self.token));
        Ok(web::Request::new(method, url).header("Authorization", format!("Basic {login}")).header("Accept", "application/json"))
    }

    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, Fault> {
        self.request(reqwest::Method::GET, path, query)?;
        let reply = kit::read(|| {
            self.request(reqwest::Method::GET, path, query).unwrap_or_else(|_| web::Request::get(API))
        })
        .await?;
        Ok(checked(reply)?.json()?)
    }

    /// Sent once, never repeated.
    pub async fn send(&self, method: reqwest::Method, path: &str, body: web::Body) -> Result<(), Fault> {
        checked(kit::write(self.request(method, path, &[])?.body(body)).await?).map(|_| ())
    }

    /// The signed-in user's id. It cannot change for one email address, so it is asked for once.
    pub async fn me(&self) -> Result<String, Fault> {
        static ME: Mutex<Option<(String, String)>> = Mutex::const_new(None);
        let mut known = ME.lock().await;
        if let Some((email, uuid)) = known.as_ref() {
            if *email == self.email {
                return Ok(uuid.clone());
            }
        }
        let uuid = text(&self.get("/user", &[("fields", "uuid".into())]).await?, "uuid").to_owned();
        if uuid.is_empty() {
            return Err("Bitbucket did not say who you are".into());
        }
        *known = Some((self.email.clone(), uuid.clone()));
        Ok(uuid)
    }

    /// Every repository updated within `days` (0 means all), newest first. Kept for ten minutes.
    pub async fn repositories(&self, days: i64) -> Result<Vec<String>, Fault> {
        type Known = Option<(String, Instant, Vec<String>)>;
        static KNOWN: Mutex<Known> = Mutex::const_new(None);
        const KEEP: std::time::Duration = std::time::Duration::from_secs(600);
        let key = format!("{}\n{}\n{days}", self.workspace, self.email);
        let mut known = KNOWN.lock().await;
        if let Some((_, _, names)) = known.as_ref().filter(|(k, at, _)| *k == key && at.elapsed() < KEEP) {
            return Ok(names.clone());
        }
        let oldest = (days > 0).then(|| Utc::now() - Duration::days(days));
        let mut names = vec![];
        for page in 1..=100 {
            let reply = self
                .get(&format!("/repositories/{}", enc(&self.workspace)), &[
                    ("pagelen", "100".into()),
                    ("sort", "-updated_on".into()),
                    ("page", page.to_string()),
                    ("fields", "next,values.full_name,values.updated_on".into()),
                ])
                .await?;
            let rows = array(&reply["values"]);
            let fresh = |r: &&Value| match (oldest, kit::when(text(r, "updated_on"))) {
                (Some(oldest), Some(updated)) => updated >= oldest,
                _ => true,
            };
            let kept: Vec<_> = rows.iter().take_while(fresh).map(|r| text(r, "full_name").to_owned()).collect();
            let more = kept.len() == rows.len() && reply["next"].is_string();
            names.extend(kept.into_iter().filter(|n| n.contains('/')));
            if !more {
                break;
            }
        }
        *known = Some((key, Instant::now(), names.clone()));
        Ok(names)
    }

    /// All pull requests of one repository that match `filter`.
    pub async fn pulls(&self, repo: &str, filter: &str) -> Result<Vec<Value>, Fault> {
        let mut found = vec![];
        for page in 1..=40 {
            let reply = self
                .get(&format!("/repositories/{}/pullrequests", path(repo)), &[
                    ("q", filter.into()),
                    ("pagelen", "50".into()),
                    ("sort", "-created_on".into()),
                    ("page", page.to_string()),
                    ("fields", PR_FIELDS.into()),
                ])
                .await?;
            found.extend(array(&reply["values"]).iter().map(|pr| slim(pr, repo)));
            if !reply["next"].is_string() {
                break;
            }
        }
        Ok(found)
    }

    /// Matching pull requests of the whole workspace, and how many repositories failed.
    pub async fn scan(&self, days: i64, filter: &str) -> Result<(Vec<Value>, usize), Fault> {
        let repositories = self.repositories(days).await?;
        let total = repositories.len();
        let results = kit::fan_out(repositories, 10, |repo| {
            let (api, filter) = (self.clone(), filter.to_owned());
            async move { api.pulls(&repo, &filter).await }
        })
        .await;
        let (mut found, mut failed, mut first) = (vec![], total - results.len(), None);
        for result in results {
            match result {
                Ok(rows) => found.extend(rows),
                Err(fault) => {
                    failed += 1;
                    first.get_or_insert(fault);
                }
            }
        }
        if let Some(fault) = first.filter(|_| failed == total) {
            return Err(fault);
        }
        let mut seen = HashSet::new();
        found.retain(|pr| seen.insert(format!("{}#{}", text(pr, "repo"), pr["id"])));
        found.sort_by(|a, b| text(b, "created").cmp(text(a, "created")));
        Ok((found, failed))
    }
}

pub fn path(full_name: &str) -> String {
    full_name.split('/').map(enc).collect::<Vec<_>>().join("/")
}

fn checked(reply: web::Reply) -> Result<web::Reply, Fault> {
    match reply.status {
        401 => Err(Fault::setup(
            "Bitbucket Refused the Login",
            "Check the account email and API token in the extension settings. The token may have expired.",
            Some(("Manage API Tokens", TOKENS)),
        )),
        403 => Err(Fault::setup(
            "The API Token Lacks a Permission",
            "It needs the read scopes for user, workspace, repository, pull request and pipeline, and write:pullrequest:bitbucket for reviews.",
            Some(("Manage API Tokens", TOKENS)),
        )),
        404 => Err(Fault::titled("Not Found", "Bitbucket has no such item, or you may not see it. Check the workspace name.")),
        _ => Ok(reply.success()?),
    }
}

/// `text` as a quoted value of Bitbucket's query language.
pub fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn days(preferences: &Value) -> Result<i64, Fault> {
    let raw = text(preferences, "maxRepoAgeDays").trim();
    if raw.is_empty() {
        return Ok(0);
    }
    raw.parse::<i64>().ok().filter(|d| (0..=36_500).contains(d)).ok_or_else(|| {
        Fault::setup("Check the Repository Age", "Max Repository Age must be a whole number of days, 0 or more.", None)
    })
}

pub fn slim(pr: &Value, repo: &str) -> Value {
    let full = text(&pr["destination"]["repository"], "full_name");
    json!({
        "id": pr["id"], "title": pr["title"], "state": pr["state"], "draft": pr["draft"],
        "comments": pr["comment_count"], "created": pr["created_on"], "updated": pr["updated_on"],
        "author": pr["author"]["display_name"], "authorId": pr["author"]["uuid"],
        "branch": pr["source"]["branch"]["name"], "participants": pr["participants"],
        "repo": if full.is_empty() { repo } else { full },
    })
}

pub fn pr_url(repo: &str, id: &Value) -> String {
    format!("{SITE}/{}/pull-requests/{}", path(repo), kit::id(id))
}

pub fn pipeline_state(state: &Value) -> &str {
    let result = text(&state["result"], "name");
    if !result.is_empty() {
        return result;
    }
    let stage = text(&state["stage"], "name");
    if stage.is_empty() { text(state, "name") } else { stage }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_text_cannot_leave_its_quotes() {
        assert_eq!(quoted(r#"a" OR name ~ "b\"#), r#""a\" OR name ~ \"b\\""#);
    }

    #[test]
    fn repository_age_must_be_a_whole_number() {
        assert_eq!(days(&json!({"maxRepoAgeDays": " 30 "})), Ok(30));
        assert_eq!(days(&json!({})), Ok(0));
        for bad in ["-1", "1.5", "зимой", "99999999999999999999"] {
            assert!(days(&json!({"maxRepoAgeDays": bad})).is_err(), "{bad}");
        }
    }
}
