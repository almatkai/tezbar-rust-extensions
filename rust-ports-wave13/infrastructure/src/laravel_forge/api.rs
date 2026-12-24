//! The Laravel Forge API (v2): JSON:API resources with cursor paging, for one or two accounts.
use crate::kit::{self, array, text, Fault};
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::encode_component as enc;
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;
use url::Url;

const API: &str = "https://forge.laravel.com/api";
pub const SITE: &str = "https://forge.laravel.com";
const MAX_PAGES: usize = 20;

#[derive(Clone)]
pub struct Account {
    /// 1 or 2. Screens name the account by it, never by its token.
    pub number: u64,
    pub user: String,
    token: String,
}

/// Organizations seldom change and are needed before everything else. Kept by account.
type Orgs = HashMap<String, (Instant, Vec<String>)>;
static ORGS: Mutex<Option<Orgs>> = Mutex::const_new(None);

pub async fn forget() {
    *ORGS.lock().await = None;
}

pub fn accounts(preferences: &Value) -> Result<Vec<Account>, Fault> {
    let one = |number, token: &str, user: &str| {
        let raw = text(preferences, token).trim();
        let token = raw.strip_prefix("Bearer ").unwrap_or(raw).trim().to_owned();
        let user = text(preferences, user).trim();
        (!token.is_empty()).then(|| Account { number, token, user: if user.is_empty() { "forge".into() } else { user.into() } })
    };
    let found: Vec<Account> = [
        one(1, "laravel_forge_api_token", "laravel_forge_ssh_user"),
        one(2, "laravel_forge_api_token_two", "laravel_forge_ssh_user_two"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if found.is_empty() {
        return Err(Fault::setup(
            "Connect Laravel Forge",
            "Create an API token in your Forge profile, then enter it in the extension settings.",
            Some(("Create API Token", "https://forge.laravel.com/profile/api")),
        ));
    }
    Ok(found)
}

/// A resource with its attributes on the same level as its id.
fn flat(resource: &Value) -> Value {
    let mut item = resource["attributes"].clone();
    if !item.is_object() {
        item = json!({});
    }
    item["id"] = resource["id"].clone();
    item
}

fn related(resource: &Value, name: &str) -> Value {
    resource["relationships"][name]["data"]["id"].clone()
}

fn checked(reply: web::Reply) -> Result<web::Reply, Fault> {
    if matches!(reply.status, 401 | 403) {
        return Err(Fault::setup(
            "Forge Refused the Token",
            "The API token is wrong, expired or lacks a scope for this. Forge needs a v2 token.",
            Some(("Manage API Tokens", "https://forge.laravel.com/profile/api")),
        ));
    }
    let said = if reply.ok() { String::new() } else { reply.json().map(|b| ui::clean_line(text(&b, "message"), 300)).unwrap_or_default() };
    if !said.is_empty() && reply.status != 429 {
        return Err(Fault::titled("Forge Reported a Problem", said));
    }
    Ok(reply.success()?)
}

impl Account {
    fn request(&self, method: Method, path: &str, query: &[(&str, String)]) -> Result<web::Request, Fault> {
        let mut url = Url::parse(&format!("{API}/{path}")).map_err(|_| "Invalid Forge address")?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(web::Request::new(method, url).bearer(&self.token).header("Accept", "application/json").timeout(20))
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, Fault> {
        self.request(Method::GET, path, query)?;
        let request = || self.request(Method::GET, path, query).unwrap_or_else(|_| web::Request::get(API));
        Ok(checked(kit::read(request).await?)?.json()?)
    }

    /// Up to `pages` pages of a list, and the resources sent along with them.
    pub async fn list(&self, path: &str, query: &[(&str, String)], pages: usize) -> Result<(Vec<Value>, Vec<Value>), Fault> {
        let (mut items, mut included, mut cursor) = (vec![], vec![], String::new());
        for _ in 0..pages.min(MAX_PAGES) {
            let mut params = query.to_vec();
            if !cursor.is_empty() {
                params.push(("page[cursor]", cursor.clone()));
            }
            let reply = self.get(path, &params).await?;
            items.extend(array(&reply["data"]).iter().cloned());
            included.extend(array(&reply["included"]).iter().cloned());
            let next = text(&reply["meta"], "next_cursor").to_owned();
            if next.is_empty() || next == cursor {
                break;
            }
            cursor = next;
        }
        Ok((items, included))
    }

    /// One text attribute of a single resource, such as a log.
    pub async fn attribute(&self, path: &str, name: &str) -> Result<String, Fault> {
        Ok(text(&self.get(path, &[]).await?["data"]["attributes"], name).trim().to_owned())
    }

    /// Sent once, never repeated.
    pub async fn post(&self, path: &str, body: Value) -> Result<(), Fault> {
        let body = if body.is_null() { web::Body::Empty } else { web::Body::Json(body) };
        checked(kit::write(self.request(Method::POST, path, &[])?.body(body)).await?).map(|_| ())
    }

    pub async fn orgs(&self) -> Result<Vec<String>, Fault> {
        const KEEP: Duration = Duration::from_secs(600);
        let mut known = ORGS.lock().await;
        let known = known.get_or_insert_with(HashMap::new);
        if let Some((_, orgs)) = known.get(&self.token).filter(|(at, _)| at.elapsed() < KEEP) {
            return Ok(orgs.clone());
        }
        let (items, _) = self.list("orgs", &[], MAX_PAGES).await?;
        let orgs: Vec<String> = items.iter().map(|o| text(&o["attributes"], "slug").to_owned()).filter(|s| !s.is_empty()).collect();
        known.insert(self.token.clone(), (Instant::now(), orgs.clone()));
        Ok(orgs)
    }

    pub async fn servers(&self) -> Result<Vec<Value>, Fault> {
        let mut servers = vec![];
        for org in self.orgs().await? {
            let (items, _) = self.list(&format!("orgs/{}/servers", enc(&org)), &[], MAX_PAGES).await?;
            for s in items.iter().map(flat).filter(|s| s["revoked"] != true) {
                servers.push(json!({
                    "id": kit::id(&s["id"]), "account": self.number, "org": org, "user": self.user, "name": s["name"],
                    "ip": s["ip_address"], "port": s["ssh_port"], "provider": s["provider"], "region": s["region"],
                    "php": s["php_version"], "database": s["database_type"], "ready": s["is_ready"],
                }));
            }
        }
        Ok(servers)
    }

    /// Host names by server id, only used to make servers findable by their sites.
    pub async fn keywords(&self) -> HashMap<String, Vec<String>> {
        let mut names: HashMap<String, Vec<String>> = HashMap::new();
        let Ok((items, _)) = self.list("sites", &[("include", "server".into())], MAX_PAGES).await else { return names };
        for site in &items {
            let entry = names.entry(kit::id(&related(site, "server"))).or_default();
            entry.push(text(&site["attributes"], "name").into());
            entry.extend(array(&site["attributes"]["aliases"]).iter().filter_map(Value::as_str).map(str::to_owned));
        }
        names
    }

    pub async fn sites(&self, server: &Value) -> Result<Vec<Value>, Fault> {
        let query = [("include", "server,latestDeployment".into())];
        let (items, included) = self.list(&format!("{}/sites", server_path(server)), &query, MAX_PAGES).await?;
        let mut sites: Vec<Value> = items
            .iter()
            .map(|item| {
                let mut site = slim_site(item);
                let latest = related(item, "latestDeployment");
                site["latest"] = included.iter().find(|i| !latest.is_null() && i["id"] == latest && text(i, "type").contains("eployment")).map(flat).unwrap_or_default();
                site
            })
            .collect();
        sites.sort_by_key(|s| text(s, "name").to_lowercase());
        Ok(sites)
    }

    /// Sites of the whole account with their deployment status.
    pub async fn all_sites(&self) -> Result<Vec<Value>, Fault> {
        let mut sites = vec![];
        for org in self.orgs().await? {
            let query = [("include", "server".into()), ("page[size]", "30".into())];
            let (items, _) = self.list(&format!("orgs/{}/sites", enc(&org)), &query, MAX_PAGES).await?;
            sites.extend(items.iter().map(|item| {
                let mut site = slim_site(item);
                site["server"] = json!(kit::id(&related(item, "server")));
                site
            }));
        }
        Ok(sites)
    }

    pub async fn rows(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let (items, _) = self.list(path, &[("sort", "-created_at".into())], 1).await?;
        Ok(items.iter().map(flat).collect())
    }
}

fn slim_site(item: &Value) -> Value {
    let site = flat(item);
    let repository = &site["repository"];
    let repo = if repository.is_object() { text(repository, "url") } else { repository.as_str().unwrap_or_default() };
    json!({
        "id": kit::id(&site["id"]), "name": site["name"], "user": site["user"], "aliases": site["aliases"], "https": site["https"],
        "php": site["php_version"], "directory": site["web_directory"], "quick": site["quick_deploy"],
        "webhook": site["deployment_url"], "repo": repo, "branch": repository["branch"],
        // Forge sends "Deploying" although it documents lower case.
        "status": text(&site, "deployment_status").to_lowercase(),
    })
}

pub fn server_path(server: &Value) -> String {
    format!("orgs/{}/servers/{}", enc(text(server, "org")), enc(text(server, "id")))
}

pub fn site_path(server: &Value, site: &Value) -> String {
    format!("{}/sites/{}", server_path(server), enc(text(site, "id")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_are_read_from_json_api() {
        let site = slim_site(&json!({"id": 5, "attributes": {"name": "a.com", "deployment_status": "Deploying", "repository": {"url": "https://github.com/a/b", "branch": "main"}}}));
        assert_eq!((text(&site, "id"), text(&site, "status"), text(&site, "repo")), ("5", "deploying", "https://github.com/a/b"));
        assert_eq!(slim_site(&json!({}))["repo"], "");
    }

    #[test]
    fn accounts_need_a_token() {
        assert!(accounts(&json!({"laravel_forge_api_token": " "})).is_err());
        let two = accounts(&json!({"laravel_forge_api_token": "Bearer a", "laravel_forge_api_token_two": "b", "laravel_forge_ssh_user_two": "root"})).unwrap();
        assert_eq!((two[0].token.as_str(), two[0].user.as_str(), two[1].user.as_str(), two[1].number), ("a", "forge", "root", 2));
    }
}
