//! Requests to Basecamp in the name of the signed-in user, and what is kept of the answers.
use crate::{
    kit::{self, Fault},
    signin::{Provider, Redirect},
};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web::{Body, Reply, Request};

const SERVICE: &str = "Basecamp";
const API: &str = "https://3.basecampapi.com";
/// Seconds for which names of accounts, projects and people are kept.
const FRESH: i64 = 60 * 60;

/// Basecamp has no sign-in for programs without a secret, so the user registers an application.
pub const SIGN_IN: Provider = Provider {
    service: SERVICE,
    authorize: "https://launchpad.37signals.com/authorization/new",
    token: "https://launchpad.37signals.com/authorization/token",
    asks: &[("type", "web_server")],
    first: &[("type", "web_server")],
    renewal: &[("type", "refresh")],
    id: "clientId",
    secret: "clientSecret",
    audience: None,
    redirect: Redirect::Setting("redirectUrl"),
    proof: false,
    returns_state: false,
    register: ("Register an Application", "https://launchpad.37signals.com/integrations"),
};

/// An id of Basecamp, which may become part of an address.
pub fn id(value: &Value) -> Option<String> {
    let id = kit::show(value);
    (!id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// `path` in the account. Only checked ids are put into it.
pub fn address(account: &str, path: &str) -> String {
    format!("{API}/{account}/{path}")
}

/// Answers contain addresses to continue with. The token may only go to Basecamp itself.
fn ours(url: &str) -> bool {
    url == "https://launchpad.37signals.com/authorization.json" || url::Url::parse(url).is_ok_and(|url| url.scheme() == "https" && url.host_str() == Some("3.basecampapi.com") && url.port().is_none())
}

/// Drops the names kept from earlier answers.
pub async fn forget(ctx: &ExtensionContext) -> Result<(), Fault> {
    sdk::update_store(ctx, "cache", |store: &mut Value| {
        *store = json!({});
        Ok(())
    })
    .await?;
    Ok(())
}

pub struct Basecamp<'a> {
    ctx: &'a ExtensionContext,
    preferences: &'a Value,
    token: String,
}

impl<'a> Basecamp<'a> {
    /// `None` when the user has to sign in first.
    pub async fn open(ctx: &'a ExtensionContext, preferences: &'a Value) -> Result<Option<Self>, Fault> {
        Ok(SIGN_IN.token(ctx, preferences, "").await?.map(|token| Self { ctx, preferences, token }))
    }

    async fn renew(&mut self) -> Result<(), Fault> {
        match SIGN_IN.token(self.ctx, self.preferences, &self.token).await? {
            Some(token) => self.token = token,
            None => return Err(Fault { status: 401, ..Fault::titled("Signed Out", "Basecamp no longer accepts the saved sign-in. Refresh to sign in again.") }),
        }
        Ok(())
    }

    async fn get(&mut self, url: &str) -> Result<Reply, Fault> {
        if !ours(url) {
            return Err(kit::unreadable(SERVICE));
        }
        let mut reply = kit::read(|| Request::get(url).bearer(&self.token)).await?;
        if reply.status == 401 {
            self.renew().await?;
            reply = kit::read(|| Request::get(url).bearer(&self.token)).await?;
        }
        Ok(reply)
    }

    pub async fn read(&mut self, url: &str) -> Result<Value, Fault> {
        kit::judge(&self.get(url).await?, SERVICE)
    }

    /// One page of a list, and whether another follows.
    pub async fn page(&mut self, url: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
        let reply = self.get(&if page > 1 { format!("{url}?page={page}") } else { url.to_owned() }).await?;
        let more = reply.header("link").is_some_and(|links| links.split(',').any(|link| link.contains("rel=\"next\"")));
        Ok((kit::rows(&kit::judge(&reply, SERVICE)?, SERVICE)?, more))
    }

    /// The first pages of a list, for a menu.
    pub async fn pages(&mut self, url: &str) -> Result<Vec<Value>, Fault> {
        let mut out = vec![];
        for page in 1..=8 {
            let (rows, more) = self.page(url, page).await?;
            out.extend(rows);
            if !more {
                break;
            }
        }
        Ok(out)
    }

    /// A change. It is sent again only when Basecamp turned the first one away because of the token.
    pub async fn change(&mut self, method: Method, url: &str, body: Option<Value>) -> Result<Value, Fault> {
        if !ours(url) {
            return Err(kit::unreadable(SERVICE));
        }
        let mut renewed = false;
        let reply = loop {
            let mut request = Request::new(method.clone(), url).bearer(&self.token).timeout(20);
            if let Some(body) = &body {
                request = request.body(Body::Json(body.clone()));
            }
            let unsure = |error| Fault::titled("No Answer", format!("{error}. Look in Basecamp whether the change was made before you try again."));
            let reply = request.send().await.map_err(unsure)?;
            if reply.status != 401 || renewed {
                break reply;
            }
            renewed = true;
            self.renew().await?;
        };
        match reply.status {
            200..=299 => Ok(reply.json().unwrap_or_default()),
            422 => Err(Fault { status: 422, ..Fault::titled("Not Accepted", "Basecamp did not accept the input.") }),
            status => Err(kit::refused(status, SERVICE)),
        }
    }

    /// A list from the last hour, or `None`.
    async fn kept(&self, key: &str) -> Option<Value> {
        let store = sdk::read_store(self.ctx, "cache").await.ok()?;
        let entry = &store[key];
        let age = Utc::now().timestamp().checked_sub(entry["at"].as_i64()?)?;
        (0..FRESH).contains(&age).then(|| entry["data"].clone())
    }

    async fn keep(&self, key: String, data: &Value) {
        let (now, data) = (Utc::now().timestamp(), data.clone());
        // Without the saved copy the list is only fetched again.
        let _ = sdk::update_store(self.ctx, "cache", move |store: &mut Value| {
            let store = store.as_object_mut().ok_or("The saved file is damaged")?;
            store.retain(|_, entry| entry["at"].as_i64().is_some_and(|at| (0..FRESH).contains(&now.saturating_sub(at))));
            store.insert(key, json!({"at": now, "data": data}));
            Ok(())
        })
        .await;
    }

    pub async fn accounts(&mut self) -> Result<Value, Fault> {
        if let Some(kept) = self.kept("accounts").await {
            return Ok(kept);
        }
        let answer = self.read("https://launchpad.37signals.com/authorization.json").await?;
        // Accounts of the older products are not served by this API.
        let wanted = |account: &&Value| account["product"].as_str().is_none_or(|product| product == "bc3");
        let rows = kit::rows(&answer["accounts"], SERVICE)?;
        let rows: Value = rows.iter().filter(wanted).filter_map(|one| Some(json!({"id": id(&one["id"])?, "name": kit::show(&one["name"])}))).collect();
        self.keep("accounts".into(), &rows).await;
        Ok(rows)
    }

    /// One page of projects and whether another follows. Only the first page is kept.
    pub async fn projects(&mut self, account: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
        let key = format!("projects {account}");
        if page == 1 {
            if let Some(kept) = self.kept(&key).await {
                return Ok((kit::array(&kept["rows"]).to_vec(), kept["more"] == true));
            }
        }
        let (rows, more) = self.page(&address(account, "projects.json"), page).await?;
        let rows: Vec<Value> = rows.iter().filter_map(project).collect();
        if page == 1 {
            self.keep(key, &json!({"rows": rows, "more": more})).await;
        }
        Ok((rows, more))
    }

    /// The projects for a menu, bookmarked ones first.
    pub async fn all_projects(&mut self, account: &str) -> Result<Vec<Value>, Fault> {
        let (mut out, mut more) = self.projects(account, 1).await?;
        for page in 2..=8 {
            if !more {
                break;
            }
            let (rows, next) = self.projects(account, page).await?;
            out.extend(rows);
            more = next;
        }
        out.sort_by_key(|project| project["bookmarked"] != true);
        Ok(out)
    }

    /// The people of a project as (id, name). The app shows chosen people by the value of the
    /// menu entry, so the name is the value, and people with the same name get their id with it.
    pub async fn people(&mut self, account: &str, project: &str) -> Result<Value, Fault> {
        let key = format!("people {account} {project}");
        if let Some(kept) = self.kept(&key).await {
            return Ok(kept);
        }
        let found = self.pages(&address(account, &format!("projects/{project}/people.json"))).await?;
        let mut people: Vec<(String, String)> = vec![];
        for person in &found {
            let Some(number) = id(&person["id"]) else { continue };
            let name = kit::show(&person["name"]);
            let taken = name.is_empty() || people.iter().any(|(_, known)| *known == name);
            people.push((number.clone(), if taken { format!("{name} ({number})") } else { name }));
        }
        let people = json!(people);
        self.keep(key, &people).await;
        Ok(people)
    }
}

/// What the screens need of a project: its name and its tools for to-dos and dates.
fn project(raw: &Value) -> Option<Value> {
    let tool = |item: &Value| {
        let kind = item["name"].as_str().filter(|kind| matches!(*kind, "todoset" | "schedule"))?;
        let id = (item["enabled"] == true).then(|| id(&item["id"]))??;
        Some(json!({"id": id, "kind": kind, "title": kit::show(&item["title"]), "url": kit::show(&item["app_url"])}))
    };
    let tools: Vec<Value> = kit::array(&raw["dock"]).iter().filter_map(tool).collect();
    Some(json!({"id": id(&raw["id"])?, "name": kit::show(&raw["name"]), "bookmarked": raw["bookmarked"] == true, "tools": tools}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_goes_only_to_basecamp() {
        assert!(ours("https://3.basecampapi.com/1/buckets/2/recordings/3/comments.json"));
        for bad in ["http://3.basecampapi.com/1", "https://3.basecampapi.com.evil.example/", "https://3.basecampapi.com:8443/", "https://e.org/https://3.basecampapi.com/", "", "x"] {
            assert!(!ours(bad), "{bad}");
        }
    }

    #[test]
    fn ids_are_numbers() {
        assert_eq!([json!(12), json!("34")].map(|value| id(&value)), [Some("12".into()), Some("34".into())]);
        for bad in [json!("1/2"), json!(""), json!(-1), json!(1.5), Value::Null, json!("９")] {
            assert_eq!(id(&bad), None, "{bad}");
        }
    }

    #[test]
    fn projects_are_reduced_to_what_is_shown() {
        let raw = json!({"id": 5, "name": "Мост", "bookmarked": true, "dock": [{"id": 1, "name": "todoset", "enabled": true, "title": "To-dos", "app_url": "https://3.basecamp.com/1"},
            {"id": 2, "name": "schedule", "enabled": false}, {"id": 3, "name": "vault", "enabled": true}, 7]});
        assert_eq!(project(&raw), Some(json!({"id": "5", "name": "Мост", "bookmarked": true, "tools": [{"id": "1", "kind": "todoset", "title": "To-dos", "url": "https://3.basecamp.com/1"}]})));
        assert_eq!(project(&json!({"name": "x"})), None);
    }
}
