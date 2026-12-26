//! The saved instances and the requests to them.
//!
//! An API key stays in the encrypted store and in a header of requests to its own server. Screens
//! know only the id of an instance. Most routes are plain REST; the ones about logs and
//! deployments exist only in Dokploy's internal (tRPC) form, which wraps input and output.
use super::text::{reason, storage_trouble};
use crate::{kit::{self, Fault}, secrets};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Arc;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};
use tokio::{sync::Semaphore, task::JoinSet};

const SECRET: &str = "instances";
const LIMIT: usize = 16 * 1024 * 1024;
/// A home server is not made for hundreds of requests at the same moment.
const AT_ONCE: usize = 5;
/// For work that Dokploy finishes before it answers, such as a backup.
pub const LONG: u64 = 170;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub url: String,
    pub key: String,
}

pub async fn instances(ctx: &ExtensionContext) -> Result<Vec<Instance>, Fault> {
    let raw = secrets::load(ctx, SECRET).await.map_err(|error| Fault::titled("Saved Instances Cannot Be Read", error))?;
    if raw.is_empty() {
        return Ok(vec![]);
    }
    serde_json::from_str(&raw).map_err(|_| Fault::titled("Saved Instances Cannot Be Read", "The saved instances are damaged."))
}

pub async fn keep(ctx: &ExtensionContext, all: &[Instance]) -> Result<(), Fault> {
    let raw = serde_json::to_string(all).map_err(|error| error.to_string())?;
    Ok(secrets::save(ctx, SECRET, &raw).await?)
}

pub async fn forget(ctx: &ExtensionContext) -> Result<(), Fault> {
    Ok(secrets::remove(ctx, SECRET).await?)
}

#[derive(Clone)]
pub struct Api {
    base: String,
    key: String,
}

impl Api {
    pub fn new(instance: &Instance) -> Result<Self, Fault> {
        let server = kit::server(&instance.url).map_err(|error| Fault::titled("Check the Address", format!("{error}.")))?;
        Ok(Self { base: format!("{server}/api/"), key: instance.key.trim().to_owned() })
    }

    /// The instance that a screen belongs to.
    pub async fn of(ctx: &ExtensionContext, id: &str) -> Result<Self, Fault> {
        let all = instances(ctx).await?;
        let instance = all.iter().find(|one| one.id == id).ok_or_else(|| Fault::titled("Instance Removed", "This instance is no longer saved in Tezbar."))?;
        Self::new(instance)
    }

    fn request(&self, method: reqwest::Method, address: String, seconds: u64) -> web::Request {
        web::Request::new(method, address).header("x-api-key", self.key.as_str()).header("Accept", "application/json").allow_http().limit(LIMIT).timeout(seconds)
    }

    /// `since` is the first version of Dokploy that knows the route.
    fn judge(&self, reply: web::Reply, since: Option<&str>) -> Result<Value, Fault> {
        let status = reply.status;
        kit::judge_with(reply, "Dokploy", &[&self.key], reason).map_err(|fault| match (status, since) {
            (401, _) => Fault { settings: false, message: "Dokploy did not accept the API key of this instance. Edit the instance and enter a new one.".into(), ..fault },
            (409, _) => Fault { title: "Conflict".into(), ..fault },
            (404, Some(version)) => Fault { message: format!("{} (needs Dokploy {version} or later)", fault.message), ..fault },
            _ => fault,
        })
    }

    async fn read(&self, address: String, since: Option<&str>) -> Result<Value, Fault> {
        let reply = kit::read(|| self.request(reqwest::Method::GET, address.clone(), 25)).await?;
        self.judge(reply, since)
    }

    pub async fn get(&self, route: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
        let mut address = format!("{}{route}", self.base);
        if !query.is_empty() {
            let pairs = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(query).finish();
            address.push('?');
            address.push_str(&pairs);
        }
        self.read(address, None).await
    }

    /// A change. It is sent once.
    pub async fn post(&self, route: &str, body: Value) -> Result<Value, Fault> {
        self.send(route, body, 60, None).await
    }

    pub async fn send(&self, route: &str, body: Value, seconds: u64, since: Option<&str>) -> Result<Value, Fault> {
        let request = self.request(reqwest::Method::POST, format!("{}{route}", self.base), seconds).body(web::Body::Json(body));
        self.judge(kit::write(request).await?, since)
    }

    /// Tests something with a secret in it. A failed test is an answer; its reason comes without
    /// the secret.
    pub async fn trial(&self, route: &str, body: Value, secret: &str) -> Result<Result<(), String>, Fault> {
        let request = self.request(reqwest::Method::POST, format!("{}{route}", self.base), 60).body(web::Body::Json(body));
        let reply = request.send().await?;
        if reply.ok() {
            return Ok(Ok(()));
        }
        if reply.status == 401 {
            return self.judge(reply, None).map(|_| Ok(()));
        }
        let message = reply.json().map(|body| reason(&body)).unwrap_or_default();
        Ok(Err(storage_trouble(&message, secret)))
    }

    pub async fn ask(&self,procedure: &str, input: Value) -> Result<Value, Fault> {
        self.ask_since(procedure, input, None).await
    }

    pub async fn ask_since(&self, procedure: &str, input: Value, since: Option<&str>) -> Result<Value, Fault> {
        let input: String = url::form_urlencoded::byte_serialize(json!({"json": input}).to_string().as_bytes()).collect();
        let answer = self.read(format!("{}trpc/{procedure}?input={input}", self.base), since).await?;
        Ok(unwrap(answer))
    }

    pub async fn tell(&self, procedure: &str, input: Value) -> Result<Value, Fault> {
        Ok(unwrap(self.post(&format!("trpc/{procedure}"), json!({"json": input})).await?))
    }

    pub async fn list(&self, route: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
        only_list(self.get(route, query).await?)
    }
}

/// An empty or missing list is fine, anything else is not what was asked for.
pub fn only_list(answer: Value) -> Result<Value, Fault> {
    match answer {
        Value::Null => Ok(json!([])),
        Value::Array(rows) => Ok(rows.into_iter().filter(Value::is_object).collect()),
        _ => Err(unexpected()),
    }
}

pub fn unexpected() -> Fault {
    Fault::titled("Unexpected Answer", "This address answered, but not like Dokploy. Check the address of the instance.")
}

fn unwrap(mut answer: Value) -> Value {
    answer.pointer_mut("/result/data/json").map(Value::take).unwrap_or_default()
}

/// Runs the jobs a few at a time. The results are in the order of the jobs; dropping the future
/// stops them all.
pub async fn spread<T, F>(jobs: Vec<F>) -> Vec<Result<T, Fault>>
where
    T: Send + 'static,
    F: Future<Output = Result<T, Fault>> + Send + 'static,
{
    let gate = Arc::new(Semaphore::new(AT_ONCE));
    let mut results: Vec<Result<T, Fault>> = jobs.iter().map(|_| Err("The request was interrupted".into())).collect();
    let mut running = JoinSet::new();
    for (at, job) in jobs.into_iter().enumerate() {
        let gate = gate.clone();
        running.spawn(async move {
            let _turn = gate.acquire_owned().await;
            (at, job.await)
        });
    }
    while let Some(done) = running.join_next().await {
        if let Ok((at, result)) = done {
            if let Some(place) = results.get_mut(at) {
                *place = result;
            }
        }
    }
    results
}

/// Verifies an address and a key: every key may list the users.
pub async fn verify(instance: &Instance) -> Result<(), Fault> {
    let users = Api::new(instance)?.get("user.all", &[]).await.map_err(|fault| match fault.title.as_str() {
        "Not Signed In" => Fault { message: "Dokploy did not accept this API key.".into(), ..fault },
        _ => fault,
    })?;
    if users.is_array() { Ok(()) } else { Err(unexpected()) }
}

/// The page of the web panel. Only ids that look like ids become part of an address.
pub fn panel(server: &str, path: &[&str]) -> Option<String> {
    let mut address = kit::server(server).ok()?;
    for part in path {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
            return None;
        }
        address.push('/');
        address.push_str(part);
    }
    web::safe_link(&address)
}

/// A line of text that came from Dokploy.
pub fn line(value: &Value, name: &str) -> String {
    ui::clean_line(ui::text(value, name), 500)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_addresses_take_only_plain_ids() {
        assert_eq!(panel("http://192.168.0.2:3000/", &["dashboard", "project", "a_B-1"]).as_deref(), Some("http://192.168.0.2:3000/dashboard/project/a_B-1"));
        assert_eq!(panel("https://a.example/sub", &["x"]).as_deref(), Some("https://a.example/sub/x"));
        for bad in ["", "..", "a/b", "a?b", "é"] {
            assert_eq!(panel("https://a.example", &[bad]), None, "{bad}");
        }
    }

    #[test]
    fn wrapped_answers_are_opened() {
        assert_eq!(unwrap(json!({"result": {"data": {"json": [1]}}})), json!([1]));
        assert_eq!((unwrap(json!([])), unwrap(json!("x"))), (Value::Null, Value::Null));
        assert_eq!(only_list(json!([{"a": 1}, 2])).unwrap(), json!([{"a": 1}]));
        assert!(only_list(json!({"a": 1})).is_err());
    }

    #[tokio::test]
    async fn results_keep_the_order_of_their_jobs() {
        let jobs = (0..12u64).map(|n| async move {
            tokio::time::sleep(std::time::Duration::from_millis(12 - n)).await;
            if n == 3 { Err(Fault::from("no")) } else { Ok(n) }
        });
        let results = spread(jobs.collect()).await;
        assert_eq!(results.len(), 12);
        assert!(results.iter().enumerate().all(|(at, r)| if at == 3 { r.is_err() } else { r.as_ref().is_ok_and(|n| usize::try_from(*n) == Ok(at)) }));
    }
}
