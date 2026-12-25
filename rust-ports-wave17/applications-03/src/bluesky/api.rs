//! Signing in to an AT Protocol server and asking it things.
use crate::{kit::{self, text, Fault}, secrets};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web::{Reply, Request};
use tokio::sync::Mutex;

const STORE: &str = "session";
const PASSWORDS: (&str, &str) = ("Create App Password", "https://bsky.app/settings/app-passwords");

/// One sign-in at a time, so two screens never replace each other's tokens.
static SIGN_IN: Mutex<()> = Mutex::const_new(());

pub struct Api<'a> {
    ctx: &'a ExtensionContext,
    login: Option<Login>,
}

struct Login {
    service: String,
    account: String,
    password: String,
}

/// Whether this is an app password: four groups of four letters or digits.
fn app_password(raw: &str) -> bool {
    let groups: Vec<&str> = raw.split('-').collect();
    groups.len() == 4 && groups.iter().all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `https://host` without a trailing slash.
fn server(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_end_matches('/');
    let url = url::Url::parse(raw).ok()?;
    let plain = url.scheme() == "https" && url.host_str().is_some() && url.username().is_empty() && url.query().is_none();
    plain.then(|| raw.to_owned())
}

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message, Some(PASSWORDS))
}

impl Login {
    fn read(preferences: &Value) -> Result<Self, Fault> {
        let account = text(preferences, "accountId").trim().trim_start_matches('@').to_owned();
        let password = text(preferences, "password").trim().to_owned();
        if account.is_empty() || password.is_empty() {
            return Err(setup("Account Needed", "Enter your Bluesky handle or email and an app password in the extension settings."));
        }
        if !app_password(&password) {
            return Err(setup(
                "App Password Needed",
                "Use an app password, not your account password. It looks like abcd-efgh-ijkl-mnop.",
            ));
        }
        let service = Some(text(preferences, "service")).filter(|s| !s.trim().is_empty()).unwrap_or("https://bsky.social");
        let service = server(service)
            .ok_or_else(|| Fault::setup("Check the Service URL", "The service URL in the settings must start with https://.", None))?;
        Ok(Self { service, account, password })
    }

    /// Says whether a saved session belongs to these settings, without revealing them.
    fn mark(&self) -> String {
        let digest = Sha256::digest(format!("{}\n{}\n{}", self.service, self.account.to_lowercase(), self.password));
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn address(service: &str, method: &str) -> String {
    format!("{service}/xrpc/{method}")
}

/// What the server says went wrong: its error name.
fn reason(reply: &Reply) -> String {
    reply.json().map(|body| text(&body, "error").to_owned()).unwrap_or_default()
}

fn outdated(reply: &Reply) -> bool {
    reply.status == 401 || (reply.status == 400 && matches!(reason(reply).as_str(), "ExpiredToken" | "InvalidToken"))
}

fn judge(reply: Reply) -> Result<Value, Fault> {
    let name = reason(&reply);
    match (reply.status, name.as_str()) {
        (200..=299, _) if reply.body.is_empty() => Ok(json!({})),
        (_, "AccountTakedown" | "AccountSuspended" | "AccountDeactivated") => {
            Err(Fault::titled("Account Not Active", "Bluesky says this account is suspended or deactivated."))
        }
        (_, "BlockedActor" | "BlockedByActor") => {
            Err(Fault::titled("Blocked", "You and this account cannot see each other's posts."))
        }
        (400, "NotFound") => Err(Fault::titled("Not Found", "This post was deleted or never existed.")),
        (400, _) => {
            let said = reply.json().map(|body| tezbar_port_kit::ui::clean_line(text(&body, "message"), 200)).unwrap_or_default();
            let said = if said.is_empty() { "Bluesky did not accept this request.".to_owned() } else { format!("Bluesky answered: {said}") };
            Err(Fault::titled("Request Refused", said))
        }
        _ => kit::judge(reply, "Bluesky"),
    }
}

impl<'a> Api<'a> {
    pub fn new(ctx: &'a ExtensionContext, preferences: &Value) -> Result<Self, Fault> {
        Ok(Self { ctx, login: Some(Login::read(preferences)?) })
    }

    /// For background work, which gets no preferences: uses the saved session only.
    pub fn saved(ctx: &'a ExtensionContext) -> Self {
        Self { ctx, login: None }
    }

    async fn keep(&self, service: &str, mark: &str, body: &Value) -> Result<Value, Fault> {
        let session = json!({
            "service": service, "mark": mark, "did": body["did"], "handle": body["handle"],
            "access": body["accessJwt"], "refresh": body["refreshJwt"],
        });
        if text(&session, "access").is_empty() || text(&session, "refresh").is_empty() || text(&session, "did").is_empty() {
            return Err(Fault::titled("Unreadable Answer", "Bluesky answered without a session. Try again later."));
        }
        let kept = session.clone();
        secrets::update(self.ctx, STORE, move |store| {
            *store = kept;
            Ok(())
        })
        .await?;
        Ok(session)
    }

    async fn sign_in(&self) -> Result<Value, Fault> {
        let Some(login) = &self.login else {
            return Err("Open a Bluesky command to sign in again.".into());
        };
        let body = json!({"identifier": login.account, "password": login.password});
        let reply = Request::post(address(&login.service, "com.atproto.server.createSession"), body).send().await?;
        if reply.status == 401 || reason(&reply) == "AuthFactorTokenRequired" {
            return Err(setup("Sign-In Failed", "Bluesky did not accept this handle and app password. Check both in the settings."));
        }
        let body = judge(reply)?;
        self.keep(&login.service, &login.mark(), &body).await
    }

    /// The saved session. A new one when there is none, or when `stale` is the one that was refused.
    pub async fn session(&self, stale: Option<&str>) -> Result<Value, Fault> {
        let _one = SIGN_IN.lock().await;
        // Unreadable private data is replaced by a new sign-in.
        let saved = secrets::load(self.ctx, STORE).await.unwrap_or_else(|_| json!({}));
        let known = !text(&saved, "access").is_empty();
        let same = self.login.as_ref().is_none_or(|login| saved["mark"] == login.mark());
        if !known || !same {
            return self.sign_in().await;
        }
        if stale.is_none_or(|old| old != text(&saved, "access")) {
            return Ok(saved);
        }
        let service = text(&saved, "service");
        let request = Request::new("POST".parse().map_err(|_| "Bad method")?, address(service, "com.atproto.server.refreshSession"));
        let reply = request.bearer(text(&saved, "refresh")).send().await?;
        if reply.ok() {
            let body = judge(reply)?;
            return self.keep(service, text(&saved, "mark"), &body).await;
        }
        if outdated(&reply) { self.sign_in().await } else { Err(judge(reply).err().unwrap_or_else(|| "Bluesky refused the session.".into())) }
    }

    async fn ask(&self, make: impl Fn(&Value) -> Request, reading: bool) -> Result<Value, Fault> {
        let mut stale: Option<String> = None;
        loop {
            let session = self.session(stale.as_deref()).await?;
            let request = || make(&session).bearer(text(&session, "access"));
            let reply = if reading { kit::read(request).await? } else { kit::write(request()).await? };
            // A refused token means that nothing was done, so the request may be repeated.
            if outdated(&reply) && stale.is_none() {
                stale = Some(text(&session, "access").to_owned());
                continue;
            }
            return judge(reply);
        }
    }

    pub async fn get(&self, method: &str, pairs: &[(&str, &str)]) -> Result<Value, Fault> {
        self.ask(|session| Request::get(kit::address(&address(text(session, "service"), method), pairs)), true).await
    }

    pub async fn post(&self, method: &str, body: Value) -> Result<Value, Fault> {
        self.ask(|session| Request::post(address(text(session, "service"), method), body.clone()), false).await
    }

    pub async fn did(&self) -> Result<String, Fault> {
        Ok(text(&self.session(None).await?, "did").to_owned())
    }

    /// Adds a record to the user's own repository and returns its address and version.
    pub async fn create(&self, collection: &str, record: Value) -> Result<Value, Fault> {
        let mut record = record;
        if let Some(fields) = record.as_object_mut() {
            fields.insert("$type".into(), json!(collection));
            fields.insert("createdAt".into(), json!(now()));
        }
        let repo = self.did().await?;
        self.post("com.atproto.repo.createRecord", json!({"repo": repo, "collection": collection, "record": record})).await
    }

    /// Removes one of the user's own records, such as a like.
    pub async fn delete(&self, uri: &str) -> Result<(), Fault> {
        let repo = self.did().await?;
        let (owner, collection, key) = parts(uri).ok_or("This record has no valid address")?;
        if owner != repo {
            return Err("This belongs to another account".into());
        }
        self.post("com.atproto.repo.deleteRecord", json!({"repo": repo, "collection": collection, "rkey": key})).await.map(|_| ())
    }
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The account, collection and key of an `at://` address.
pub fn parts(uri: &str) -> Option<(&str, &str, &str)> {
    let mut pieces = uri.strip_prefix("at://")?.split('/');
    let found = (pieces.next()?, pieces.next()?, pieces.next()?);
    (pieces.next().is_none() && !found.0.is_empty() && !found.1.is_empty() && !found.2.is_empty()).then_some(found)
}

pub fn profile_link(who: &str) -> String {
    format!("https://bsky.app/profile/{}", sdk::encode_component(who).replace("%3A", ":"))
}

pub fn post_link(uri: &str) -> Option<String> {
    let (did, collection, key) = parts(uri)?;
    (collection == "app.bsky.feed.post").then(|| format!("{}/post/{}", profile_link(did), sdk::encode_component(key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_checked_before_anything_is_sent() {
        assert!(app_password("abcd-1234-EFGH-zzzz"));
        for bad in ["", "hunter2", "abcd-efgh-ijkl", "abcd-efgh-ijkl-mno!", "абвг-abcd-abcd-abcd"] {
            assert!(!app_password(bad), "{bad}");
        }
        assert_eq!(server(" https://bsky.social/ ").as_deref(), Some("https://bsky.social"));
        for bad in ["http://bsky.social", "bsky.social", "https://u@bsky.social", ""] {
            assert_eq!(server(bad), None, "{bad}");
        }
        let settings = |password: &str| json!({"accountId": "@me.example", "password": password, "service": ""});
        let login = Login::read(&settings("abcd-efgh-ijkl-mnop")).ok().unwrap();
        assert_eq!((login.account.as_str(), login.service.as_str()), ("me.example", "https://bsky.social"));
        assert!(!login.mark().contains("abcd-"));
        assert_eq!(Login::read(&settings("secret")).err().unwrap().title, "App Password Needed");
    }

    #[test]
    fn addresses() {
        let uri = "at://did:plc:abc/app.bsky.feed.post/3k";
        assert_eq!(parts(uri), Some(("did:plc:abc", "app.bsky.feed.post", "3k")));
        assert_eq!(post_link(uri).as_deref(), Some("https://bsky.app/profile/did:plc:abc/post/3k"));
        assert_eq!(post_link("at://did:plc:abc/app.bsky.feed.like/3k"), None);
        for bad in ["", "at://", "at://a/b", "at://a/b/c/d", "https://a/b/c", "at://a//c"] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }
}
