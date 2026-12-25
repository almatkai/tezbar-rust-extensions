//! Signing in to Dropbox: with an access token from the settings, or with the user's own Dropbox
//! app. The second way needs no redirect: Dropbox shows a code and the user pastes it here.
use crate::{random, secrets};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

const TOKENS: &str = "https://api.dropboxapi.com/oauth2/token";
const STORE: &str = "dropbox";

/// Why the account cannot be used.
pub enum Trouble {
    /// There is no sign-in, or Dropbox no longer accepts it.
    SignIn(String),
    Other(String),
}

impl From<String> for Trouble {
    fn from(text: String) -> Self {
        Trouble::Other(text)
    }
}

/// The sign-in of the running process. Only `refresh` is ever saved, and only encrypted.
#[derive(Default)]
struct Session {
    app: String,
    refresh: String,
    access: Option<(String, Instant)>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session() -> MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Account {
    pub token: String,
    /// Tells accounts apart without naming them.
    pub mark: u64,
    /// Whether a new access token can be fetched when this one is refused.
    pub renewable: bool,
}

fn mark(secret: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    secret.hash(&mut hasher);
    hasher.finish()
}

fn setting(payload: &Value, name: &str) -> String {
    let text = ui::text(&payload["preferences"], name).trim();
    // Anything else cannot be sent in a header.
    if text.bytes().all(|b| b.is_ascii_graphic()) { text.to_owned() } else { String::new() }
}

pub fn app_key(payload: &Value) -> String {
    setting(payload, "dropbox_app_key")
}

/// Whether the settings hold an access token, which then goes before a sign-in.
pub fn has_token(payload: &Value) -> bool {
    !setting(payload, "dropbox_access_token").is_empty()
}

pub async fn current(ctx: &ExtensionContext, payload: &Value) -> Result<Account, Trouble> {
    let token = setting(payload, "dropbox_access_token");
    if !token.is_empty() {
        return Ok(Account { mark: mark(&token), token, renewable: false });
    }
    let missing = || Trouble::SignIn("Connect your Dropbox account to see your files.".into());
    let app = app_key(payload);
    if app.is_empty() {
        return Err(missing());
    }
    if session().as_ref().is_none_or(|session| session.app != app) {
        let saved = secrets::load(ctx, STORE).await?;
        if ui::text(&saved, "app") != app || ui::text(&saved, "refresh").is_empty() {
            return Err(missing());
        }
        *session() = Some(Session { app: app.clone(), refresh: ui::text(&saved, "refresh").into(), access: None });
    }
    let (refresh, access) = match session().as_ref() {
        Some(session) => (session.refresh.clone(), session.access.clone()),
        None => return Err(missing()),
    };
    let mark = mark(&refresh);
    if let Some((token, _)) = access.filter(|(_, until)| Instant::now() < *until) {
        return Ok(Account { token, mark, renewable: true });
    }
    let form = [("grant_type", "refresh_token"), ("refresh_token", refresh.as_str()), ("client_id", app.as_str())];
    let reply = ask(&form).await?;
    let token = keep_access(&reply)?;
    Ok(Account { token, mark, renewable: true })
}

/// Forgets the access token, so that the next request fetches a new one.
pub fn renew() {
    if let Some(session) = session().as_mut() {
        session.access = None;
    }
}

fn keep_access(reply: &Value) -> Result<String, String> {
    let token = ui::text(reply, "access_token").to_owned();
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Dropbox gave an unreadable answer to the sign-in".into());
    }
    // A minute less than Dropbox allows, so that a token does not end on the way.
    let seconds = reply["expires_in"].as_u64().unwrap_or(3600).clamp(60, 86_400) - 59;
    if let Some(session) = session().as_mut() {
        session.access = Some((token.clone(), Instant::now() + Duration::from_secs(seconds)));
    }
    Ok(token)
}

async fn ask(form: &[(&str, &str)]) -> Result<Value, Trouble> {
    let fields = form.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
    let request = web::Request::new(reqwest::Method::POST, TOKENS).body(web::Body::Form(fields));
    let reply = request.send().await?;
    if matches!(reply.status, 400 | 401) {
        return Err(Trouble::SignIn(match ui::text(&reply.json().unwrap_or_default(), "error") {
            "invalid_grant" => "Dropbox did not accept the code or the saved sign-in. Sign in again.".into(),
            "invalid_client" | "invalid_client_id" => "Dropbox does not know the app key from the settings.".into(),
            _ => "Dropbox refused the sign-in. Check the app key in the settings and sign in again.".into(),
        }));
    }
    Ok(reply.success()?.json()?)
}

/// A secret for one sign-in, and the address where Dropbox asks for consent.
pub fn begin(app: &str) -> Result<(String, String), String> {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut verifier = String::new();
    for _ in 0..64 {
        verifier.push(char::from(LETTERS.get(random::below(LETTERS.len())?).copied().unwrap_or(b'A')));
    }
    let address = consent(app, &verifier);
    Ok((verifier, address))
}

fn consent(app: &str, verifier: &str) -> String {
    let proof = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let query = [
        ("client_id", app),
        ("response_type", "code"),
        ("code_challenge", proof.as_str()),
        ("code_challenge_method", "S256"),
        ("token_access_type", "offline"),
        ("scope", "files.metadata.read files.content.read"),
    ];
    crate::shared::address("https://www.dropbox.com/oauth2/authorize", &query)
}

/// Trades the pasted code for a sign-in. The text is a warning if it could not be saved.
pub async fn complete(ctx: &ExtensionContext, app: &str, verifier: &str, code: &str) -> Result<Option<&'static str>, Trouble> {
    let form = [("grant_type", "authorization_code"), ("code", code), ("client_id", app), ("code_verifier", verifier)];
    let reply = ask(&form).await?;
    let refresh = ui::text(&reply, "refresh_token").to_owned();
    if refresh.is_empty() {
        return Err(Trouble::Other("Dropbox gave an unreadable answer to the sign-in".into()));
    }
    *session() = Some(Session { app: app.to_owned(), refresh: refresh.clone(), access: None });
    keep_access(&reply)?;
    let app = app.to_owned();
    // What was saved before may be unreadable; the new sign-in replaces it either way.
    let _ = secrets::remove(ctx, STORE).await;
    let saved = secrets::update(ctx, STORE, move |store| {
        *store = json!({"app": app, "refresh": refresh});
        Ok(())
    })
    .await;
    Ok(saved.is_err().then_some("The sign-in could not be saved, so it lasts until Tezbar closes this extension"))
}

pub async fn sign_out(ctx: &ExtensionContext) -> Result<(), String> {
    *session() = None;
    secrets::remove(ctx, STORE).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_consent_page_gets_a_proof_and_not_the_secret() {
        // The example of RFC 7636, appendix B.
        let address = consent("key&1", "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert!(address.contains("code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&"), "{address}");
        assert!(address.contains("client_id=key%261&") && !address.contains("dBjft"), "{address}");
        let (one, two) = (begin("k").unwrap().0, begin("k").unwrap().0);
        assert!(one.len() == 64 && one != two);
    }

    #[test]
    fn settings_that_cannot_be_sent_are_ignored() {
        assert_eq!(app_key(&json!({"preferences": {"dropbox_app_key": " abc "}})), "abc");
        assert!(!has_token(&json!({"preferences": {"dropbox_access_token": "ключ\n"}})) && !has_token(&Value::Null));
    }
}
