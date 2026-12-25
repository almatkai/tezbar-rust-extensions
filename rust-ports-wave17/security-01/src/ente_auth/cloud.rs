//! Signing in to an Ente server and loading the entries of an account. Only encrypted entries
//! come from the server, and only encrypted entries are kept in the cache file.
use super::crypto::{self, Answer, Attributes, EntryKey, Key, Proof, Recipe, Record};
use crate::{otp::Entry, shared};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};
use tezbar_port_kit::{ui, web::Request};

pub const ORIGIN: &str = "https://api.ente.com";
pub const UNREADABLE: &str = "Ente sent data that Tezbar cannot read";
const PAGE: usize = 5000;
const MOST: usize = 200_000;

#[derive(Debug, PartialEq)]
pub enum Fail {
    /// Nobody answered; the saved entries stay usable.
    Offline(String),
    /// The session has ended.
    SignedOut,
    Other(String),
}

impl From<String> for Fail {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

impl From<Fail> for String {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Offline(reason) | Fail::Other(reason) => reason,
            Fail::SignedOut => "Your Ente session has ended. Sign in again.".into(),
        }
    }
}

fn unreadable() -> Fail {
    Fail::Other(UNREADABLE.into())
}

/// The address of a server: https, or http on this computer, and nothing after the host.
pub fn origin(input: &str) -> Result<String, String> {
    const HINT: &str = "Enter only the address of your server, like https://api.example.com";
    let input = input.trim();
    if input.is_empty() {
        return Ok(ORIGIN.into());
    }
    let url = url::Url::parse(input).map_err(|_| HINT)?;
    let host = url.host_str().ok_or(HINT)?;
    let bare = url.path() == "/" && url.query().is_none() && url.fragment().is_none() && url.username().is_empty() && url.password().is_none();
    match url.scheme() {
        _ if !bare || input.contains(['@', '\\', '?', '#']) => Err(HINT.into()),
        "https" => Ok(url.origin().ascii_serialization()),
        "http" if matches!(host, "localhost" | "127.0.0.1" | "[::1]") => Ok(url.origin().ascii_serialization()),
        "http" => Err("Servers on other computers need an https:// address".into()),
        _ => Err(HINT.into()),
    }
}

/// `None` for "not found" and for an answer without content.
async fn call(origin: &str, path: &str, body: Option<Value>, token: Option<&str>) -> Result<Option<Value>, Fail> {
    let address = format!("{origin}{path}");
    let mut request = match body {
        Some(body) => Request::post(address, body),
        None => Request::get(address),
    };
    request = request.header("X-Client-Package", "io.ente.auth").timeout(20).limit(64 * 1024 * 1024);
    if let Some(token) = token {
        request = request.header("X-Auth-Token", token);
    }
    if origin.starts_with("http://") {
        request = request.allow_http();
    }
    let reply = request.send().await.map_err(Fail::Offline)?;
    let refused = |reason: &str| Err(Fail::Other(reason.into()));
    match reply.status {
        200..=299 if reply.body.is_empty() => Ok(None),
        200..=299 => reply.json().map(Some).map_err(|_| unreadable()),
        401 if token.is_some() => Err(Fail::SignedOut),
        401 => refused("Ente did not accept this. Check what you entered and try again."),
        404 => Ok(None),
        410 => refused("This code is no longer valid. Start again to get a new one."),
        429 => refused("Ente wants a pause. Try again in a few minutes."),
        500..=599 => Err(Fail::Offline("Ente has problems at the moment. Try again later.".into())),
        _ => refused("Ente refused the request. Check what you entered and try again."),
    }
}

// ---- Signing in ----

/// What is needed to use the account. It is kept encrypted.
#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Session {
    pub origin: String,
    pub user: i64,
    pub token: String,
    pub master: String,
}

/// A sign-in that is not complete yet. It is only in memory.
#[derive(Clone, Default)]
pub struct Attempt {
    pub origin: String,
    pub email: String,
    password: String,
    /// Made from the password by a recipe; making it takes seconds.
    from: Option<(Recipe, Key)>,
    permit: Value,
}

#[derive(Debug, PartialEq)]
pub enum Next {
    EmailCode,
    AppCode,
    Passkey,
    Done,
}

impl Attempt {
    /// What Ente wants after an answer that names the account.
    fn accept(&mut self, permit: Value) -> Result<Next, String> {
        let has = |name| !ui::text(&permit, name).is_empty();
        let next = if has("twoFactorSessionID") || has("twoFactorSessionIDV2") {
            Next::AppCode
        } else if has("passkeySessionID") {
            Next::Passkey
        } else if has("encryptedToken") && permit["keyAttributes"].is_object() {
            Next::Done
        } else {
            return Err(UNREADABLE.into());
        };
        permit["id"].as_i64().filter(|id| *id > 0).ok_or(UNREADABLE)?;
        self.permit = permit;
        Ok(next)
    }

    /// Tries another password on an account that Ente already let in.
    pub fn with_password(self, password: &str) -> Self {
        Self { password: password.into(), from: None, ..self }
    }

    async fn ask(&self, path: &str, body: Value) -> Result<Value, String> {
        Ok(call(&self.origin, path, Some(body), None).await?.ok_or(UNREADABLE)?)
    }

    async fn derive(&mut self, recipe: Recipe) -> Result<Key, String> {
        if let Some((known, key)) = &self.from {
            if *known == recipe {
                return Ok(*key);
            }
        }
        let (password, wanted) = (self.password.clone(), recipe.clone());
        let key = shared::blocking(move || crypto::from_password(&password, &wanted)).await?;
        self.from = Some((recipe, key));
        Ok(key)
    }
}

pub async fn begin(origin: &str, email: &str, password: &str) -> Result<(Attempt, Next), String> {
    let mut attempt = Attempt { origin: origin.into(), email: email.into(), password: password.into(), ..Attempt::default() };
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("email", email).finish();
    let known = call(origin, &format!("/users/srp/attributes?{query}"), None, None).await?;
    let known = known.map(|value| value["attributes"].clone()).filter(|value| value["isEmailMFAEnabled"] != true);
    let Some(known) = known else {
        call(origin, "/users/ott", Some(json!({"email": email, "purpose": "login"})), None).await?;
        return Ok((attempt, Next::EmailCode));
    };
    let user = ui::text(&known, "srpUserID").to_owned();
    if user.is_empty() || user.len() > 100 {
        return Err(UNREADABLE.into());
    }
    let salt = crypto::bytes(ui::text(&known, "srpSalt"))?;
    let key = attempt.derive(crypto::attributes(&known)?.recipe).await?;
    let mut chance = [0; 64];
    getrandom::fill(&mut chance).map_err(|_| "The system's random source is not available")?;
    let name = user.clone();
    let proof = shared::blocking(move || Proof::new(&name, &salt, &key, &chance).ok_or_else(|| UNREADABLE.into())).await?;
    let session = attempt.ask("/users/srp/create-session", json!({"srpUserID": user, "srpA": crypto::text(&proof.public)})).await?;
    let theirs = crypto::bytes(ui::text(&session, "srpB"))?;
    let answer: Answer = shared::blocking(move || proof.answer(&theirs).ok_or_else(|| UNREADABLE.into())).await?;
    let check = json!({"sessionID": session["sessionID"], "srpUserID": user, "srpM1": crypto::text(&answer.ours)});
    let permit = match call(origin, "/users/srp/verify-session", Some(check), None).await {
        Err(Fail::Other(_)) => return Err("Ente did not accept this email address and password".into()),
        other => other?.ok_or(UNREADABLE)?,
    };
    if crypto::bytes(ui::text(&permit, "srpM2"))? != answer.theirs {
        return Err("The server could not prove that it knows this account. Nothing was saved.".into());
    }
    let next = attempt.accept(permit)?;
    Ok((attempt, next))
}

/// The code from the email, or from the app that guards the Ente account itself.
pub async fn verify(attempt: &mut Attempt, code: &str, email: bool) -> Result<Next, String> {
    if email {
        let permit = attempt.ask("/users/verify-email", json!({"email": attempt.email, "ott": code})).await?;
        return attempt.accept(permit);
    }
    let session = ["twoFactorSessionID", "twoFactorSessionIDV2"].map(|name| ui::text(&attempt.permit, name)).into_iter().find(|id| !id.is_empty()).unwrap_or_default();
    let permit = attempt.ask("/users/two-factor/verify", json!({"sessionID": session, "code": code})).await?;
    if permit["id"] != attempt.permit["id"] {
        return Err("Ente answered for another account. Start again.".into());
    }
    attempt.accept(permit)
}

pub async fn finish(attempt: &mut Attempt) -> Result<Session, String> {
    let attributes: Attributes = crypto::attributes(&attempt.permit["keyAttributes"])?;
    let key = attempt.derive(attributes.recipe.clone()).await?;
    let opened = crypto::open_account(&key, &attributes, ui::text(&attempt.permit, "encryptedToken"));
    let (master, token) = opened.ok_or("This password does not open the account. Start again with the right one.")?;
    Ok(Session { origin: attempt.origin.clone(), user: attempt.permit["id"].as_i64().ok_or(UNREADABLE)?, token, master })
}

/// Ends the session at the server. Offline it stays there, so failures do not matter.
pub async fn sign_out(session: &Session) {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), call(&session.origin, "/users/logout", Some(json!({})), Some(&session.token))).await;
}

// ---- Entries ----

/// The account as the server has it, still encrypted.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Snapshot {
    origin: String,
    user: i64,
    key: Option<EntryKey>,
    records: Vec<Record>,
    pub time: i64,
}

pub struct Opened {
    pub entries: Vec<(String, Entry)>,
    pub odd: usize,
    pub time: i64,
}

impl Snapshot {
    fn open(&self, session: &Session) -> Result<Opened, String> {
        if self.origin != session.origin || self.user != session.user || self.key.as_ref().is_some_and(|key| key.user != session.user) {
            return Err(UNREADABLE.into());
        }
        let (entries, odd) = crypto::open_entries(self.key.as_ref(), &self.records, &session.master)?;
        Ok(Opened { entries, odd, time: self.time })
    }
}

/// What was saved by the last sync; `None` before the first one.
pub fn saved(file: &Path, session: &Session) -> Result<Option<Opened>, String> {
    let Ok(bytes) = std::fs::read(file) else { return Ok(None) };
    let snapshot: Snapshot = serde_json::from_slice(&bytes).map_err(|_| "The saved entries are damaged")?;
    snapshot.open(session).map(Some)
}

/// Adds a page of changes, which are sorted by time, and returns where the next page starts.
/// A full page may end between two changes of the same moment, so that moment is asked for again.
fn add(records: &mut BTreeMap<String, Record>, page: Vec<Record>, since: i64) -> Option<i64> {
    let (full, mut last) = (page.len() == PAGE, since);
    for record in page {
        if record.id.is_empty() || record.updated_at <= since || record.updated_at < last {
            return None;
        }
        last = record.updated_at;
        records.insert(record.id.clone(), record);
    }
    Some(if full { last - 1 } else { last }).filter(|next| *next > since)
}

/// Loads the whole account. The cache is only replaced by data that could be decrypted.
pub async fn sync(file: &Path, session: &Session) -> Result<Opened, Fail> {
    let token = Some(session.token.as_str());
    let key = call(&session.origin, "/authenticator/key", None, token).await?;
    let key: Option<EntryKey> = key.map(serde_json::from_value).transpose().map_err(|_| unreadable())?;
    let (mut records, mut since) = (BTreeMap::new(), 0);
    loop {
        let found = call(&session.origin, &format!("/authenticator/entity/diff?sinceTime={since}&limit={PAGE}"), None, token).await?;
        let page: Vec<Record> = found.and_then(|mut found| serde_json::from_value(found["diff"].take()).ok()).ok_or_else(unreadable)?;
        if page.is_empty() {
            break;
        }
        since = add(&mut records, page, since).ok_or_else(unreadable)?;
        if records.len() > MOST {
            return Err(Fail::Other("This account has too many entries".into()));
        }
    }
    let records = records.into_values().filter(|record| !record.is_deleted).collect();
    let snapshot = Snapshot { origin: session.origin.clone(), user: session.user, key, records, time: shared::now() };
    let (file, session) = (file.to_owned(), session.clone());
    let opened = shared::blocking(move || {
        let opened = snapshot.open(&session)?;
        let bytes = serde_json::to_vec(&snapshot).map_err(|_| UNREADABLE)?;
        shared::write(&file, &bytes)?;
        Ok(opened)
    });
    Ok(opened.await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_need_a_plain_secure_address() {
        assert_eq!(origin("  ").as_deref(), Ok(ORIGIN));
        assert_eq!(origin(" https://Api.Example.com:8443/ ").as_deref(), Ok("https://api.example.com:8443"));
        assert_eq!(origin("http://localhost:8080").as_deref(), Ok("http://localhost:8080"));
        for bad in ["api.example.com", "http://example.com", "https://a.b/path", "https://a.b?x", "https://a.b/#x", "https://u@a.b", "https://@a.b", "ftp://a.b", "https://", "http://localhost.evil.com"] {
            assert!(origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn pages_are_joined_without_losing_changes() {
        let record = |id: usize, updated_at: i64| Record { id: id.to_string(), updated_at, ..Record::default() };
        let mut all = BTreeMap::new();
        assert_eq!(add(&mut all, vec![record(1, 5), record(2, 5), record(1, 9)], 0), Some(9));
        assert_eq!((all.len(), all["1"].updated_at), (2, 9));
        let full: Vec<Record> = (0..PAGE).map(|id| record(id, 10 + i64::try_from(id).unwrap())).collect();
        assert_eq!(add(&mut all, full, 9), Some(5008));
        for bad in [vec![record(1, 9)], vec![record(1, 12), record(2, 11)], vec![Record { updated_at: 20, ..Record::default() }]] {
            assert_eq!(add(&mut all, bad, 9), None);
        }
        // A full page of one moment would be asked for forever.
        assert_eq!(add(&mut all, (0..PAGE).map(|id| record(id, 10)).collect(), 9), None);
    }

    #[test]
    fn answers_decide_the_next_step() {
        let mut attempt = Attempt::default();
        let mut next = |mut value: Value| {
            value["id"] = json!(1);
            attempt.accept(value)
        };
        assert_eq!(next(json!({"twoFactorSessionIDV2": "x", "passkeySessionID": "y"})), Ok(Next::AppCode));
        assert_eq!(next(json!({"twoFactorSessionID": "", "passkeySessionID": "y"})), Ok(Next::Passkey));
        assert_eq!(next(json!({"encryptedToken": "x", "keyAttributes": {}})), Ok(Next::Done));
        assert!(next(json!({"encryptedToken": "x"})).is_err());
        assert!(attempt.accept(json!({"encryptedToken": "x", "keyAttributes": {}})).is_err());
    }

    #[test]
    fn a_cache_of_another_account_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("cache.json");
        let session = Session { origin: ORIGIN.into(), user: 1, ..Session::default() };
        assert!(saved(&file, &session).unwrap().is_none());
        std::fs::write(&file, json!({"origin": ORIGIN, "user": 2}).to_string()).unwrap();
        assert!(saved(&file, &session).is_err());
        std::fs::write(&file, json!({"origin": ORIGIN, "user": 1, "time": 7}).to_string()).unwrap();
        assert_eq!(saved(&file, &session).unwrap().unwrap().time, 7);
        std::fs::write(&file, "[").unwrap();
        assert!(saved(&file, &session).is_err());
    }
}
