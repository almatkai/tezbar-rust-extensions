//! The Trakt sign-in: the user's own app registration and a code that is typed in the browser.
//! Everything secret stays in the protected store; the rest of the extension only asks for a grant.
use super::api::HOST;
use crate::{
    kit::{self, text, Fault},
    secrets,
};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::{self, Request};
use tokio::sync::Mutex;

const STORE: &str = "trakt";
const AUTH: &str = "https://auth.trakt.tv";
pub const REDIRECT: &str = "urn:ietf:wg:oauth:2.0:oob";
/// A token is renewed when it has less than this many seconds left.
const EARLY: i64 = 600;

/// A refresh token works only once, so two requests must never renew it at the same time.
static TURN: Mutex<()> = Mutex::const_new(());

pub enum Access {
    /// The user has not entered a client ID.
    Setup,
    /// There is a client ID but nobody is signed in.
    Nobody,
    /// Trakt waits for this code to be typed at this address.
    Waiting { code: String, url: String },
    Ready,
}

pub struct Grant {
    pub client: String,
    pub token: String,
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn has(saved: &Value, key: &str) -> bool {
    !text(saved, key).is_empty()
}

fn state(saved: &Value, now: i64) -> Access {
    if !has(saved, "client") {
        Access::Setup
    } else if has(saved, "refresh") {
        Access::Ready
    } else if has(saved, "device") && saved["ends"].as_i64().unwrap_or(0) > now {
        Access::Waiting { code: text(saved, "user").into(), url: text(saved, "url").into() }
    } else {
        Access::Nobody
    }
}

pub async fn access(ctx: &ExtensionContext) -> Result<Access, String> {
    Ok(state(&secrets::load(ctx, STORE).await?, now()))
}

/// Whether this can be a client ID at all; it becomes part of a request header.
pub fn is_client(raw: &str) -> bool {
    (16..=200).contains(&raw.len()) && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Asks Trakt for a new code, for this client ID or the one saved before.
pub async fn begin(ctx: &ExtensionContext, client: Option<String>) -> Result<(), Fault> {
    let _turn = TURN.lock().await;
    let client = match client {
        Some(client) => client,
        None => text(&secrets::load(ctx, STORE).await?, "client").to_owned(),
    };
    let reply = Request::post(format!("{AUTH}/oauth/device/code"), json!({"client_id": client})).send().await;
    let reply = reply.map_err(|error| Fault::titled("No Connection", error))?;
    if matches!(reply.status, 400 | 401 | 403 | 404) {
        return Err(Fault::titled("Client ID Not Accepted", "Trakt does not know this client ID. Copy it again from your app on Trakt."));
    }
    if !reply.ok() {
        return Err(kit::refused(reply.status, "Trakt"));
    }
    let answer = reply.json().unwrap_or_default();
    let (device, code) = (text(&answer, "device_code"), text(&answer, "user_code"));
    // The address is shown and opened, so it has to be one of Trakt.
    let url = Some(text(&answer, "verification_url")).filter(|url| is_trakt(url)).unwrap_or("https://trakt.tv/activate");
    if device.is_empty() || code.is_empty() || code.len() > 40 {
        return Err(Fault::titled("Unreadable Answer", "Trakt sent no sign-in code. Try again later."));
    }
    let every = answer["interval"].as_i64().unwrap_or(5).clamp(1, 60);
    let ends = now() + answer["expires_in"].as_i64().unwrap_or(600).clamp(30, 3600);
    let saved = json!({"client": client, "device": device, "user": code, "url": url, "every": every, "next": now() + every, "ends": ends});
    Ok(secrets::save(ctx, STORE, &saved).await?)
}

fn is_trakt(raw: &str) -> bool {
    let host = web::safe_link(raw).filter(|url| url.starts_with("https://")).and_then(|url| url::Url::parse(&url).ok()?.host_str().map(str::to_owned));
    host.is_some_and(|host| host == "trakt.tv" || host.ends_with(".trakt.tv"))
}

/// The answer of a token request as it is saved.
fn tokens(client: &str, answer: &Value, now: i64) -> Option<Value> {
    let (access, refresh) = (text(answer, "access_token"), text(answer, "refresh_token"));
    let usable = |token: &str| !token.is_empty() && token.chars().all(|c| c.is_ascii_graphic());
    let until = now + answer["expires_in"].as_i64().unwrap_or(3600).clamp(60, 366 * 86_400);
    (usable(access) && usable(refresh)).then(|| json!({"client": client, "access": access, "refresh": refresh, "until": until}))
}

/// Looks whether the code was typed, if it is time to ask again. Fails when this code is over.
pub async fn poll(ctx: &ExtensionContext) -> Result<bool, Fault> {
    let _turn = TURN.lock().await;
    let mut saved = secrets::load(ctx, STORE).await?;
    if has(&saved, "refresh") {
        return Ok(true);
    }
    if !has(&saved, "device") || saved["next"].as_i64().unwrap_or(0) > now() {
        return Ok(false);
    }
    let client = text(&saved, "client").to_owned();
    let body = json!({"code": saved["device"], "client_id": client});
    // Without a connection the next try may have more luck.
    let Ok(reply) = Request::post(format!("{AUTH}/oauth/device/token"), body).send().await else {
        return Ok(false);
    };
    let ended = match reply.status {
        200 => {
            let answer = reply.json().unwrap_or_default();
            let kept = tokens(&client, &answer, now()).ok_or_else(|| Fault::titled("Unreadable Answer", "Trakt sent no sign-in. Try again."));
            secrets::save(ctx, STORE, &kept?).await?;
            return Ok(true);
        }
        404 | 409 => "This code does not work any more. Ask for a new one.",
        410 => "The code was not entered in time. Ask for a new one.",
        418 => "The sign-in was refused on Trakt.",
        status => {
            let every = saved["every"].as_i64().unwrap_or(5) + if status == 429 { 5 } else { 0 };
            (saved["every"], saved["next"]) = (json!(every), json!(now() + every));
            secrets::save(ctx, STORE, &saved).await?;
            return Ok(false);
        }
    };
    secrets::save(ctx, STORE, &json!({"client": client})).await?;
    Err(Fault::titled("Not Signed In", ended))
}

/// What a request needs. `refused` is a token that Trakt has just turned down.
pub async fn grant(ctx: &ExtensionContext, refused: Option<&str>) -> Result<Grant, Fault> {
    let _turn = TURN.lock().await;
    let saved = secrets::load(ctx, STORE).await?;
    let (client, token) = (text(&saved, "client").to_owned(), text(&saved, "access").to_owned());
    if !has(&saved, "refresh") {
        return Err(Fault::titled("Not Signed In", "Sign in to Trakt first."));
    }
    let left = saved["until"].as_i64().unwrap_or(0) - now();
    let bad = refused == Some(token.as_str());
    if left > EARLY && !bad {
        return Ok(Grant { client, token });
    }
    let body = json!({"refresh_token": saved["refresh"], "client_id": client, "redirect_uri": REDIRECT, "grant_type": "refresh_token"});
    let reply = Request::post(format!("{AUTH}/oauth/token"), body).send().await;
    let failed = match reply {
        Ok(reply) if reply.ok() => {
            let kept = tokens(&client, &reply.json().unwrap_or_default(), now()).ok_or_else(|| Fault::titled("Unreadable Answer", "Trakt did not renew the sign-in. Try again."))?;
            secrets::save(ctx, STORE, &kept).await?;
            return Ok(Grant { client, token: text(&kept, "access").into() });
        }
        Ok(reply) if matches!(reply.status, 400 | 401 | 403) => {
            secrets::save(ctx, STORE, &json!({"client": client})).await?;
            return Err(Fault::titled("Sign In Again", "Trakt ended this sign-in."));
        }
        Ok(reply) => kit::refused(reply.status, "Trakt"),
        Err(error) => Fault::titled("No Connection", error),
    };
    // The old token still works for a few minutes.
    if left > 0 && !bad { Ok(Grant { client, token }) } else { Err(failed) }
}

/// Gives up waiting for the code.
pub async fn cancel(ctx: &ExtensionContext) -> Result<(), Fault> {
    let _turn = TURN.lock().await;
    let client = text(&secrets::load(ctx, STORE).await?, "client").to_owned();
    Ok(secrets::save(ctx, STORE, &json!({"client": client})).await?)
}

/// Forgets the sign-in and the client ID.
pub async fn leave(ctx: &ExtensionContext) -> Result<(), Fault> {
    let _turn = TURN.lock().await;
    Ok(secrets::remove(ctx, STORE).await?)
}

pub fn apps_page() -> String {
    format!("https://app.{HOST}/settings/apps")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_data_decides_what_comes_next() {
        let kind = |saved: Value| match state(&saved, 100) {
            Access::Setup => "setup",
            Access::Nobody => "nobody",
            Access::Waiting { .. } => "waiting",
            Access::Ready => "ready",
        };
        assert_eq!(kind(json!({})), "setup");
        assert_eq!(kind(json!({"client": "c"})), "nobody");
        assert_eq!(kind(json!({"client": "c", "device": "d", "user": "U", "ends": 101})), "waiting");
        assert_eq!(kind(json!({"client": "c", "device": "d", "user": "U", "ends": 100})), "nobody");
        assert_eq!(kind(json!({"client": "c", "refresh": "r"})), "ready");
    }

    #[test]
    fn answers_and_addresses_are_checked() {
        let good = tokens("c", &json!({"access_token": "a", "refresh_token": "b", "expires_in": 100}), 5).unwrap();
        assert_eq!(good, json!({"client": "c", "access": "a", "refresh": "b", "until": 105}));
        assert!(tokens("c", &json!({"access_token": "a"}), 5).is_none() && tokens("c", &json!({"access_token": "a\nb", "refresh_token": "b"}), 5).is_none());
        assert!(is_trakt("https://trakt.tv/activate") && is_trakt("https://app.trakt.tv/x"));
        for bad in ["http://trakt.tv/a", "https://nottrakt.tv", "https://trakt.tv.evil.example", "javascript:1", ""] {
            assert!(!is_trakt(bad), "{bad}");
        }
        assert!(is_client(&"a1".repeat(32)) && !is_client("short") && !is_client("with space with space") && !is_client("ключключключключ"));
    }
}
