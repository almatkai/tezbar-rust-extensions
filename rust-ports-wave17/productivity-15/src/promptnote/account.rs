//! The user's PromptNote account: login with email and password, and the tables behind it.
//!
//! PromptNote keeps its notes in a Supabase project. `KEY` is the public key of that project, which
//! PromptNote hands to every browser that opens its web app. It only names the project: what may be
//! read or changed depends on the login of the user.
use super::pin;
use crate::kit::{self, text, Fault};
use crate::net::{self, Service};
use crate::secrets;
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::{Body, Reply, Request};
use tokio::sync::Mutex;

const HOST: &str = "https://tafnybfhwybgijozwfyq.supabase.co";
const KEY: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJzdXBhYmFzZSIsInJlZiI6InRhZm55YmZod3liZ2lqb3p3ZnlxIiwicm9sZSI6ImFub24iLCJpYXQiOjE3NjcxNjU4MTMsImV4cCI6MjA4Mjc0MTgxM30.Y7ai6tC3dU7M4-lYxlB0ccpIxxskFQRLLN-epmUuEcA";
const SESSION: &str = "session";
/// The title of the problem that a new login or a renewed one solves.
pub const ENDED: &str = "Not Logged In";
const LOOK: &str = "Refresh and look before you try again.";
const PAGE: usize = 1000;
const PAGES: usize = 20;
const LIMIT: usize = 16 * 1024 * 1024;

/// A session is renewed by one call at a time, because each renewal ends the one before.
static RENEWAL: Mutex<()> = Mutex::const_new(());

pub struct Account {
    pub token: String,
    pub user: String,
}

pub fn ended() -> Fault {
    Fault::titled(ENDED, "Your login has ended. Refresh to log in again.")
}

fn reason(answer: &Value) -> Option<String> {
    ["msg", "message", "error_description"].iter().find_map(|key| answer[key].as_str()).map(str::to_owned)
}

fn service(secret: &str) -> Service {
    Service { name: "PromptNote", reason, secret: secret.to_owned() }
}

fn request(method: Method, path: &str, token: &str) -> Request {
    Request::new(method, format!("{HOST}{path}")).header("apikey", KEY).bearer(token).timeout(20).limit(LIMIT)
}

fn refused(reply: &Reply, secret: &str) -> Fault {
    if reply.status == 401 { ended() } else { service(secret).refused(reply) }
}

/// What is kept of an answer to a login or a renewal.
fn session(answer: &Value, user: &str, now: i64) -> Option<Value> {
    let token = |key: &str| Some(text(answer, key)).filter(|t| !t.is_empty() && t.len() < 16_384 && t.bytes().all(|b| b.is_ascii_graphic()));
    let user = answer["user"]["id"].as_str().unwrap_or(user);
    let good = !user.is_empty() && user.len() < 100 && user.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let lasts = answer["expires_in"].as_i64().unwrap_or(3600).clamp(0, 31_536_000);
    good.then_some(json!({"access": token("access_token")?, "refresh": token("refresh_token")?, "user": user, "until": now.saturating_add(lasts)}))
}

async fn grant(kind: &str, body: Value) -> Result<Reply, Fault> {
    let request = request(Method::POST, &format!("/auth/v1/token?grant_type={kind}"), KEY).body(Body::Json(body));
    request.send().await.map_err(|error| Fault::titled("No Connection", format!("PromptNote did not answer. {error}")))
}

pub async fn log_in(ctx: &ExtensionContext, email: &str, password: &str) -> Result<(), Fault> {
    let reply = grant("password", json!({"email": email, "password": password})).await?;
    if !reply.ok() {
        let fault = service(password).refused(&reply);
        let known = matches!(reply.status, 400 | 401 | 403 | 422);
        return Err(if known { Fault { title: "Login Failed".into(), settings: false, message: if reply.status == 401 { "PromptNote did not accept this login.".into() } else { fault.message }, ..fault } } else { fault });
    }
    let answer = service(password).judge(&reply)?;
    let session = session(&answer, "", Utc::now().timestamp()).ok_or_else(|| Fault::titled("Unexpected Answer", "PromptNote accepted the login but sent no session."))?;
    let _one = RENEWAL.lock().await;
    Ok(secrets::save(ctx, SESSION, session).await?)
}

/// Forgets the login here first, then tells PromptNote if it can be reached.
pub async fn log_out(ctx: &ExtensionContext) -> Result<(), Fault> {
    let _one = RENEWAL.lock().await;
    let kept = secrets::load(ctx, SESSION).await.unwrap_or_default();
    let gone = tokio::join!(pin::lock(ctx), secrets::remove(ctx, SESSION));
    gone.0.and(gone.1)?;
    let token = text(&kept, "access");
    if !token.is_empty() {
        let _ = request(Method::POST, "/auth/v1/logout?scope=local", token).timeout(5).send().await;
    }
    Ok(())
}

impl Account {
    fn kept(session: &Value) -> Option<Self> {
        let (token, user) = (text(session, "access"), text(session, "user"));
        (!token.is_empty() && !user.is_empty()).then(|| Self { token: token.into(), user: user.into() })
    }

    /// The login, renewed shortly before it runs out or when `stale` was refused. None when there
    /// is no login any more.
    pub async fn open(ctx: &ExtensionContext, stale: Option<&str>) -> Result<Option<Self>, Fault> {
        let _one = RENEWAL.lock().await;
        // Something unreadable is replaced by the next login.
        let kept = secrets::load(ctx, SESSION).await.unwrap_or_default();
        let Some(account) = Self::kept(&kept) else { return Ok(None) };
        let now = Utc::now().timestamp();
        if stale != Some(account.token.as_str()) && kept["until"].as_i64().unwrap_or(0) > now.saturating_add(300) {
            return Ok(Some(account));
        }
        let refresh = text(&kept, "refresh");
        let reply = grant("refresh_token", json!({"refresh_token": refresh})).await?;
        if matches!(reply.status, 400 | 401 | 403 | 404 | 422) {
            let gone = tokio::join!(pin::lock(ctx), secrets::remove(ctx, SESSION));
            gone.0.and(gone.1)?;
            return Ok(None);
        }
        let answer = service(refresh).judge(&reply)?;
        let fresh = session(&answer, &account.user, now).ok_or_else(|| Fault::titled("Unexpected Answer", "PromptNote did not renew the login. Refresh to try again."))?;
        let account = Self::kept(&fresh);
        secrets::save(ctx, SESSION, fresh).await?;
        Ok(account)
    }

    /// The rows of one table that fit `query`, which is written in the way of the service.
    pub async fn read(&self, table: &str, query: &str) -> Result<Vec<Value>, Fault> {
        let mut rows = vec![];
        for page in 0..PAGES {
            let path = format!("/rest/v1/{table}?{query}&limit={PAGE}&offset={}", page * PAGE);
            let service = service(&self.token);
            let reply = service.ask(|| request(Method::GET, &path, &self.token)).await?;
            if !reply.ok() {
                return Err(refused(&reply, &self.token));
            }
            let answer = service.judge(&reply)?;
            let some = answer.as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "PromptNote sent something other than a list."))?;
            rows.extend(some.iter().filter(|row| row.is_object()).cloned());
            if some.len() < PAGE {
                break;
            }
        }
        Ok(rows)
    }

    /// Changes the row with this id. Nothing changed means that it is not there any more.
    pub async fn change(&self, table: &str, id: &str, row: Value) -> Result<(), Fault> {
        let path = format!("/rest/v1/{table}?id=eq.{}&select=id", net::part(id));
        let request = request(Method::PATCH, &path, &self.token).header("Prefer", "return=representation").body(Body::Json(row));
        let reply = request.send().await.map_err(|error| net::unsure(&error, LOOK))?;
        if (400..500).contains(&reply.status) {
            return Err(refused(&reply, &self.token));
        }
        if reply.status >= 500 {
            return Err(net::unsure(&refused(&reply, &self.token).message, LOOK));
        }
        let answer = reply.json().map_err(|_| net::unsure("PromptNote sent an answer that could not be read.", LOOK))?;
        if kit::array(&answer).is_empty() {
            return Err(Fault::titled("Not Found", "This is not in your account any more. Refresh to see what is."));
        }
        Ok(())
    }

    /// Adds a row whose id was made here. If an earlier attempt already arrived, that row is
    /// changed, so trying again never makes a second one.
    pub async fn add(&self, table: &str, id: &str, row: Value) -> Result<(), Fault> {
        let mut new = row.clone();
        if let Some(fields) = new.as_object_mut() {
            fields.insert("id".into(), id.into());
            fields.insert("user_id".into(), self.user.clone().into());
        }
        let request = request(Method::POST, &format!("/rest/v1/{table}"), &self.token).header("Prefer", "return=minimal").body(Body::Json(new));
        let again = "Save once more: that cannot make a second one.";
        let reply = request.send().await.map_err(|error| net::unsure(&error, again))?;
        match reply.status {
            200..=299 => Ok(()),
            409 => self.change(table, id, row).await,
            500.. => Err(net::unsure(&refused(&reply, &self.token).message, again)),
            _ => Err(refused(&reply, &self.token)),
        }
    }
}

/// A random id in the form that the tables use.
pub fn new_id() -> Result<String, Fault> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random number.")?;
    let number = (u128::from_be_bytes(bytes) & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let hex = format!("{number:032x}");
    let part = |range: std::ops::Range<usize>| hex.get(range).unwrap_or_default().to_owned();
    Ok([part(0..8), part(8..12), part(12..16), part(16..20), part(20..32)].join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_the_usual_form() {
        let (a, b) = (new_id().unwrap(), new_id().unwrap());
        assert_ne!(a, b);
        for id in [a, b] {
            assert_eq!((id.len(), id.matches('-').count(), id.chars().nth(14)), (36, 4, Some('4')), "{id}");
            assert!(id.chars().nth(19).is_some_and(|c| "89ab".contains(c)), "{id}");
        }
    }

    #[test]
    fn a_session_needs_both_tokens_and_a_user() {
        let answer = json!({"access_token": "a", "refresh_token": "r", "expires_in": 60, "user": {"id": "u-1"}});
        assert_eq!(session(&answer, "", 100), Some(json!({"access": "a", "refresh": "r", "user": "u-1", "until": 160})));
        assert_eq!(session(&json!({"access_token": "a", "refresh_token": "r"}), "u-2", 0).unwrap()["user"], "u-2");
        for bad in [Value::Null, json!([]), json!({"access_token": "a", "user": {"id": "u"}}), json!({"access_token": "a\n", "refresh_token": "r", "user": {"id": "u"}}), json!({"access_token": "a", "refresh_token": "r", "user": {"id": "u&x=1"}})] {
            assert_eq!(session(&bad, "", 0), None, "{bad}");
        }
    }
}
