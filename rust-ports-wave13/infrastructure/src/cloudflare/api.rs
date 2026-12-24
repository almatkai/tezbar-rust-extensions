//! The Cloudflare API: one place for its response envelope, its paging and its errors.
use crate::kit::{self, array, text, Fault};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;
use url::Url;

const API: &str = "https://api.cloudflare.com/client/v4/";
pub const DASH: &str = "https://dash.cloudflare.com";
const TOKENS: &str = "https://dash.cloudflare.com/profile/api-tokens";
const MAX_PAGES: u64 = 200;

#[derive(Clone)]
pub struct Api(String);

fn refused(message: &str) -> Fault {
    let said = ui::clean_line(message, 300);
    Fault::setup(
        "Cloudflare Refused the Request",
        format!(
            "The API token is wrong, expired or lacks a permission for this.{}{said}",
            if said.is_empty() { "" } else { " Cloudflare said: " }
        ),
        Some(("Manage API Tokens", TOKENS)),
    )
}

/// The body of a successful answer. Cloudflare reports problems in the same shape everywhere,
/// sometimes with status 200.
pub fn envelope(reply: web::Reply) -> Result<Value, Fault> {
    let status = reply.status;
    let body = reply.json();
    let errors: Vec<String> = body
        .as_ref()
        .map(|b| array(&b["errors"]).iter().map(|e| ui::clean_line(text(e, "message"), 300)).collect())
        .unwrap_or_default();
    let said = errors.iter().filter(|e| !e.is_empty()).take(3).cloned().collect::<Vec<_>>().join(" ");
    if matches!(status, 401 | 403) {
        return Err(refused(&said));
    }
    let failed = !reply.ok() || body.as_ref().is_ok_and(|b| b["success"] == false);
    if failed && !said.is_empty() {
        let title = if status == 429 { "Too Many Requests" } else { "Cloudflare Reported a Problem" };
        return Err(Fault::titled(title, said));
    }
    if failed {
        reply.success()?;
        return Err(Fault::titled("Cloudflare Reported a Problem", "It gave no reason."));
    }
    Ok(body?)
}

impl Api {
    pub fn new(preferences: &Value) -> Result<Self, Fault> {
        let raw = text(preferences, "token").trim();
        let token = raw.strip_prefix("Bearer ").unwrap_or(raw).trim();
        if token.is_empty() {
            return Err(Fault::setup(
                "Connect Cloudflare",
                "Create an API token for the zones and accounts you want to manage, then enter it in the extension settings.",
                Some(("Create API Token", TOKENS)),
            ));
        }
        Ok(Self(token.to_owned()))
    }

    fn request(&self, method: Method, path: &str, query: &[(&str, String)]) -> Result<web::Request, Fault> {
        let mut url = Url::parse(&format!("{API}{path}")).map_err(|_| "Invalid Cloudflare address")?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(web::Request::new(method, url).bearer(&self.0).timeout(20))
    }

    async fn page(&self, path: &str, query: &[(&str, String)]) -> Result<Value, Fault> {
        self.request(Method::GET, path, query)?;
        let request = || self.request(Method::GET, path, query).unwrap_or_else(|_| web::Request::get(API));
        envelope(kit::read(request).await?)
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        Ok(self.page(path, &[]).await?["result"].take())
    }

    /// Like `get`, but a missing item is `None`.
    pub async fn find(&self, path: &str) -> Result<Option<Value>, Fault> {
        let request = || self.request(Method::GET, path, &[]).unwrap_or_else(|_| web::Request::get(API));
        let reply = kit::read(request).await?;
        if reply.status == 404 {
            return Ok(None);
        }
        Ok(Some(envelope(reply)?["result"].take()))
    }

    /// A single page, for lists where only the newest entries matter.
    pub async fn some(&self, path: &str, query: &[(&str, String)]) -> Result<Vec<Value>, Fault> {
        Ok(rows(&self.page(path, query).await?))
    }

    /// Every page. Lists live in `result`, or one level deeper in `result.items`.
    pub async fn all(&self, path: &str, query: &[(&str, String)], size: u64) -> Result<Vec<Value>, Fault> {
        let mut found = vec![];
        for page in 1..=MAX_PAGES {
            let mut params = query.to_vec();
            params.push(("per_page", size.to_string()));
            params.push(("page", page.to_string()));
            let reply = self.page(path, &params).await?;
            let new = rows(&reply);
            let last = new.is_empty() || page >= reply["result_info"]["total_pages"].as_u64().unwrap_or(1);
            found.extend(new);
            if last {
                break;
            }
        }
        Ok(found)
    }

    pub async fn text(&self, path: &str) -> Result<String, Fault> {
        let request = || self.request(Method::GET, path, &[]).unwrap_or_else(|_| web::Request::get(API));
        let reply = kit::read(request).await?;
        if reply.ok() {
            return Ok(reply.text());
        }
        envelope(reply).map(|_| String::new())
    }

    /// A change. Sent once, never repeated.
    pub async fn send(&self, method: Method, path: &str, body: web::Body) -> Result<Value, Fault> {
        Ok(envelope(kit::write(self.request(method, path, &[])?.body(body)).await?)?["result"].take())
    }

    /// GraphQL reports a missing permission with status 200 and an error code.
    pub async fn graphql(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        let body = json!({"query": query, "variables": variables});
        let request = || match self.request(Method::POST, "graphql", &[]) {
            Ok(request) => request.body(web::Body::Json(body.clone())),
            Err(_) => web::Request::get(API),
        };
        let reply = kit::read(request).await?;
        if matches!(reply.status, 401 | 403) {
            return Err(refused(""));
        }
        let mut reply = reply.success()?.json()?;
        if let Some(error) = array(&reply["errors"]).first() {
            let message = text(error, "message");
            return Err(if error["extensions"]["code"] == "authz" {
                refused(message)
            } else {
                Fault::titled("Cloudflare Reported a Problem", ui::clean_line(message, 300))
            });
        }
        Ok(reply["data"].take())
    }

    pub async fn accounts(&self) -> Result<Vec<Value>, Fault> {
        let found = self.all("accounts", &[], 50).await?;
        Ok(found.iter().map(|a| json!({"id": a["id"], "name": a["name"]})).collect())
    }

    /// Every zone with the account it belongs to, by name. Kept for a minute, because several
    /// screens in a row start from it.
    pub async fn zones(&self) -> Result<Vec<Value>, Fault> {
        static KNOWN: Mutex<Option<(String, Instant, Vec<Value>)>> = Mutex::const_new(None);
        const KEEP: Duration = Duration::from_secs(if cfg!(feature = "fixture-network") { 0 } else { 60 });
        let mut known = KNOWN.lock().await;
        if let Some((_, _, zones)) = known.as_ref().filter(|(token, at, _)| *token == self.0 && at.elapsed() < KEEP) {
            return Ok(zones.clone());
        }
        let mut zones: Vec<Value> = self
            .all("zones", &[], 50)
            .await?
            .iter()
            .map(|z| {
                json!({
                    "id": z["id"], "name": z["name"], "status": z["status"],
                    "account": z["account"]["id"], "owner": z["account"]["name"],
                })
            })
            .collect();
        zones.sort_by(|a, b| text(a, "name").cmp(text(b, "name")));
        *known = Some((self.0.clone(), Instant::now(), zones.clone()));
        Ok(zones)
    }
}

fn rows(reply: &Value) -> Vec<Value> {
    let result = &reply["result"];
    ["items", "deployments"]
        .iter()
        .map(|key| &result[key])
        .find(|v| v.is_array())
        .unwrap_or(result)
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: Value) -> web::Reply {
        web::Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }
    }

    #[test]
    fn problems_are_found_in_every_shape() {
        assert_eq!(envelope(reply(200, json!({"success": true, "result": 1}))).unwrap()["result"], 1);
        let fault = envelope(reply(200, json!({"success": false, "errors": [{"message": "Зона занята"}]}))).unwrap_err();
        assert_eq!(fault.message, "Зона занята");
        let fault = envelope(reply(403, json!({"success": false, "errors": [{"message": "Authentication error"}]}))).unwrap_err();
        assert!(fault.settings && fault.message.ends_with("Authentication error"));
        assert!(envelope(reply(502, json!("x"))).unwrap_err().message.contains("502"));
        assert!(envelope(reply(200, json!({"success": false}))).is_err());
    }

    #[test]
    fn lists_are_found_at_both_depths() {
        assert_eq!(rows(&json!({"result": [1]})), [json!(1)]);
        assert_eq!(rows(&json!({"result": {"items": [2]}})), [json!(2)]);
        assert_eq!(rows(&json!({"result": {"deployments": [3]}})), [json!(3)]);
        assert!(rows(&json!({"result": null})).is_empty());
    }
}
