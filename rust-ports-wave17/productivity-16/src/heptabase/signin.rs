//! Signing in to Heptabase: the service itself registers this computer as a client, the browser
//! returns to an address on this computer, and the tokens are kept by `secrets`.
use crate::{kit::{text, Fault}, net::Service, secrets};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::{self, Body, Request}};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::{TcpListener, TcpStream}, sync::oneshot};
use url::Url;

const STORE: &str = "heptabase";
const DISCOVERY: &str = "https://api.heptabase.com/.well-known/openid-configuration";
const SCOPES: &str = "openid profile email space:read space:write offline_access";
const PATIENCE: Duration = Duration::from_secs(180);

/// Only one renewal at a time: a second one with the same token could end the sign-in.
static RENEWAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Running sign-ins: how to stop one, or how it ended.
static ATTEMPTS: Mutex<Option<HashMap<String, Attempt>>> = Mutex::new(None);

enum Attempt {
    Running(#[allow(dead_code)] oneshot::Sender<()>),
    Ended(Result<(), String>),
}

fn attempts<T>(change: impl FnOnce(&mut HashMap<String, Attempt>) -> T) -> T {
    let mut guard = ATTEMPTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    change(guard.get_or_insert_with(HashMap::new))
}

/// What to show when nobody is signed in.
pub fn needed(problem: &str) -> Fault {
    let about = "Tezbar uses the service that Heptabase offers for AI apps. The sign-in opens in your browser.";
    Fault::titled("Sign In to Heptabase", format!("{problem} {about}").trim()).with("Sign In with Heptabase", "sign-in", Value::Null)
}

async fn saved(ctx: &ExtensionContext) -> Result<Value, Fault> {
    let damaged = |problem| Fault::titled("The Saved Sign-In Cannot Be Read", format!("{problem}. Forget it to sign in again.")).with("Forget the Sign-In", "forget", Value::Null);
    secrets::load(ctx, STORE).await.map_err(damaged)
}

/// Whether somebody is signed in, without asking the service.
pub async fn ready(ctx: &ExtensionContext) -> Result<(), Fault> {
    if text(&saved(ctx).await?, "access").is_empty() { Err(needed("")) } else { Ok(()) }
}

/// An address of Heptabase itself.
fn own(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let good = url.scheme() == "https" && (host == "heptabase.com" || host.ends_with(".heptabase.com")) && url.port().is_none() && url.username().is_empty() && url.password().is_none();
    good.then(|| url.to_string())
}

fn service(secret: &str) -> Service {
    let reason = |answer: &Value| answer["error_description"].as_str().or(answer["message"].as_str()).or(answer["error"].as_str()).map(str::to_owned);
    Service { name: "Heptabase", reason, secret: secret.to_owned() }
}

/// Where Heptabase wants to be asked.
struct Places {
    issuer: String,
    authorize: String,
    token: String,
    register: String,
    revoke: Option<String>,
}

fn places(answer: &Value) -> Option<Places> {
    let place = |name: &str| own(text(answer, name));
    Some(Places { issuer: place("issuer")?, authorize: place("authorization_endpoint")?, token: place("token_endpoint")?, register: place("registration_endpoint")?, revoke: place("revocation_endpoint") })
}

fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "The sign-in could not be prepared")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Keeps the window open while the browser is in front.
async fn hold_window(ctx: &ExtensionContext, hold: bool) {
    let _ = ctx.host("host.window.suppressBlur", json!({"suppress": hold})).await;
}

/// Ends an attempt, for example because its window was closed.
pub async fn stop(ctx: &ExtensionContext, attempt: &str) {
    // Dropping the sender ends the waiting task.
    if let Some(Attempt::Running(_)) = attempts(|all| all.remove(attempt)) {
        hold_window(ctx, false).await;
    }
}

/// How the attempt ended; `None` while the browser is still busy.
pub fn outcome(attempt: &str) -> Option<Result<(), String>> {
    attempts(|all| match all.remove(attempt) {
        Some(Attempt::Ended(result)) => Some(result),
        Some(running) => {
            all.insert(attempt.to_owned(), running);
            None
        }
        None => Some(Err("The sign-in was interrupted.".into())),
    })
}

/// Opens the browser. Returns the name of the attempt and the address that was opened.
pub async fn begin(ctx: &ExtensionContext) -> Result<(String, String), Fault> {
    let service = service("");
    let places = places(&service.read(|| Request::get(DISCOVERY)).await?).ok_or_else(|| service.strange())?;
    let busy = |_| "Tezbar could not wait for the browser on this computer";
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(busy)?;
    let port = listener.local_addr().map_err(busy)?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    // The address of the way back is part of the registration, so every sign-in has its own.
    let about = json!({
        "client_name": "Tezbar", "application_type": "native", "redirect_uris": [redirect], "response_types": ["code"],
        "grant_types": ["authorization_code", "refresh_token"], "token_endpoint_auth_method": "none", "scope": SCOPES,
    });
    let registered = service.judge(&Request::post(&places.register, about).send().await.map_err(|error| Fault::titled("No Connection", error))?)?;
    let client = Some(text(&registered, "client_id")).filter(|id| !id.is_empty() && id.len() < 500).ok_or_else(|| service.strange())?.to_owned();
    let (verifier, secret_state, attempt) = (random()?, random()?, random()?);
    let mut address = Url::parse(&places.authorize).map_err(|_| service.strange())?;
    address.query_pairs_mut().extend_pairs([
        ("client_id", client.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("response_type", "code"),
        ("scope", SCOPES),
        // Without this question the service gives no lasting access.
        ("prompt", "consent"),
        ("state", secret_state.as_str()),
        ("code_challenge", URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())).as_str()),
        ("code_challenge_method", "S256"),
    ]);
    let (sender, stopped) = oneshot::channel();
    attempts(|all| all.insert(attempt.clone(), Attempt::Running(sender)));
    hold_window(ctx, true).await;
    if let Err(reason) = ui::open_url(ctx, address.as_str()).await {
        stop(ctx, &attempt).await;
        return Err(reason.into());
    }
    let (task, name) = (ctx.clone(), attempt.clone());
    let started = ctx.spawn(async move {
        let work = async {
            let code = tokio::time::timeout(PATIENCE, receive(listener, port, &secret_state, &places.issuer)).await.map_err(|_| "Nothing came back from the browser within three minutes.")??;
            exchange(&task, &places, &client, &[("grant_type", "authorization_code"), ("code", &code), ("code_verifier", &verifier), ("redirect_uri", &redirect)]).await
        };
        let result: Result<(), String> = tokio::select! {
            // `stop` releases the window itself.
            _ = stopped => return,
            result = work => result,
        };
        attempts(|all| all.insert(name, Attempt::Ended(result)));
        hold_window(&task, false).await;
        let _ = task.invalidate();
    });
    if let Err(reason) = started {
        stop(ctx, &attempt).await;
        return Err(reason.into());
    }
    Ok((attempt, address.into()))
}

async fn exchange(ctx: &ExtensionContext, places: &Places, client: &str, fields: &[(&str, &str)]) -> Result<(), String> {
    let reply = ask(&places.token, client, fields).await?;
    let answer = service("").judge(&reply).map_err(|fault| fault.message)?;
    let mut record = json!({"client": client, "token": places.token, "revoke": places.revoke});
    renewed(&mut record, &answer).ok_or("Heptabase gave no access.")?;
    secrets::save(ctx, STORE, record).await
}

async fn ask(place: &str, client: &str, fields: &[(&str, &str)]) -> Result<web::Reply, String> {
    let place = own(place).ok_or("The saved sign-in is damaged.")?;
    let mut form = vec![("client_id".to_owned(), client.to_owned())];
    form.extend(fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())));
    Request::new(reqwest::Method::POST, place).body(Body::Form(form)).send().await
}

/// Puts the tokens of `answer` into the saved record. The old refresh token stays if there is no new one.
fn renewed(record: &mut Value, answer: &Value) -> Option<String> {
    let good = |token: &&str| !token.is_empty() && token.len() < 16_384 && token.bytes().all(|b| b.is_ascii_graphic());
    let access = answer["access_token"].as_str().filter(good)?.to_owned();
    record["access"] = json!(access);
    if let Some(refresh) = answer["refresh_token"].as_str().filter(good) {
        record["refresh"] = json!(refresh);
    }
    let life = answer["expires_in"].as_i64().unwrap_or(3600).clamp(0, 31_536_000);
    record["expires"] = json!(Utc::now().timestamp().saturating_add(life));
    Some(access)
}

/// A usable access token. `refused` is one that the service no longer takes.
pub async fn access(ctx: &ExtensionContext, refused: Option<&str>) -> Result<String, Fault> {
    const EXPIRED: &str = "Heptabase no longer accepts the saved sign-in.";
    let _one = RENEWAL.lock().await;
    let mut record = saved(ctx).await?;
    let access = text(&record, "access").to_owned();
    if access.is_empty() {
        return Err(needed(""));
    }
    let fresh = record["expires"].as_i64().unwrap_or_default() > Utc::now().timestamp().saturating_add(60);
    if fresh && refused != Some(access.as_str()) {
        return Ok(access);
    }
    let refresh = text(&record, "refresh").to_owned();
    if refresh.is_empty() {
        secrets::remove(ctx, STORE).await?;
        return Err(needed(EXPIRED));
    }
    let reply = ask(text(&record, "token"), text(&record, "client"), &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await;
    let reply = reply.map_err(|error| Fault::titled("No Connection", format!("Heptabase did not answer. {error}")))?;
    if matches!(reply.status, 400 | 401) && reply.json().is_ok_and(|answer| matches!(text(&answer, "error"), "invalid_grant" | "invalid_client" | "unauthorized_client")) {
        secrets::remove(ctx, STORE).await?;
        return Err(needed(EXPIRED));
    }
    let service = service(&refresh);
    let answer = service.judge(&reply)?;
    let access = renewed(&mut record, &answer).ok_or_else(|| service.strange())?;
    secrets::save(ctx, STORE, record).await?;
    Ok(access)
}

/// Forgets the tokens here and, if the service can be reached, there. Says whether both worked.
pub async fn sign_out(ctx: &ExtensionContext) -> Result<bool, String> {
    let record = secrets::load(ctx, STORE).await.unwrap_or_default();
    secrets::remove(ctx, STORE).await?;
    let token = [text(&record, "refresh"), text(&record, "access")].into_iter().find(|token| !token.is_empty()).unwrap_or_default();
    Ok(ask(text(&record, "revoke"), text(&record, "client"), &[("token", token)]).await.is_ok_and(|reply| reply.ok()))
}

/// Waits for the browser to come back with a code. Requests that do not belong to this
/// sign-in are turned away and do not end it.
async fn receive(listener: TcpListener, port: u16, state: &str, issuer: &str) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|_| "The connection to the browser broke.")?;
        let head = tokio::time::timeout(Duration::from_secs(5), read_head(&mut stream)).await.unwrap_or_default();
        let answer = callback(&head, port, state, issuer);
        let (status, text) = match &answer {
            Some(Ok(_)) => ("200 OK", "Heptabase let you in. You can close this page and go back to Tezbar."),
            Some(Err(_)) => ("200 OK", "The sign-in did not work. Go back to Tezbar and try again."),
            None => ("404 Not Found", "This page does not exist."),
        };
        let page = format!("<!doctype html><meta charset=\"utf-8\"><title>Tezbar</title><p style=\"font:16px sans-serif;margin:3em\">{text}</p>");
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let send = async {
            stream.write_all(reply.as_bytes()).await?;
            stream.shutdown().await
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), send).await;
        if let Some(answer) = answer {
            return answer;
        }
    }
}

async fn read_head(stream: &mut TcpStream) -> String {
    let (mut bytes, mut part) = (Vec::new(), [0u8; 2048]);
    while bytes.len() < 16 * 1024 && !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut part).await {
            Ok(count @ 1..) => bytes.extend(part.iter().take(count)),
            _ => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The code or the refusal in a request, or `None` when it is not Heptabase's answer to us.
fn callback(head: &str, port: u16, state: &str, issuer: &str) -> Option<Result<String, String>> {
    let mut lines = head.lines();
    let target = lines.next()?.strip_prefix("GET ")?.split(' ').next()?;
    let host = lines.find_map(|line| line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("host")))?.1;
    if host.trim() != format!("127.0.0.1:{port}") || !target.starts_with("/callback?") {
        return None;
    }
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    let value = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    let foreign = value("iss").is_some_and(|by| by.trim_end_matches('/') != issuer.trim_end_matches('/'));
    if value("state")? != state || foreign {
        return None;
    }
    if let Some(error) = value("error") {
        let refused = error == "access_denied";
        return Some(Err(if refused { "The access was not allowed in the browser." } else { "Heptabase ended the sign-in with an error." }.into()));
    }
    Some(value("code").filter(|code| !code.is_empty()).ok_or_else(|| "Heptabase sent no code.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_own_callback_counts() {
        let head = |target: &str, host: &str| format!("GET {target} HTTP/1.1\r\nAccept: */*\r\nHost: {host}\r\n\r\n");
        let read = |target: &str, host: &str| callback(&head(target, host), 5000, "abc", "https://api.heptabase.com/");
        assert_eq!(read("/callback?state=abc&code=4%2Fx&iss=https%3A%2F%2Fapi.heptabase.com", "127.0.0.1:5000"), Some(Ok("4/x".into())));
        assert!(read("/callback?state=abc&error=access_denied", "127.0.0.1:5000").unwrap().unwrap_err().contains("not allowed"));
        assert!(read("/callback?state=abc", "127.0.0.1:5000").unwrap().is_err());
        for (target, host) in [("/callback?state=other&code=1", "127.0.0.1:5000"), ("/callback?state=abc&code=1&iss=https://x.example", "127.0.0.1:5000"), ("/callback?state=abc&code=1", "evil.example:5000"), ("/favicon.ico", "127.0.0.1:5000")] {
            assert_eq!(read(target, host), None, "{target}");
        }
        for odd in ["", "POST /callback?state=abc&code=1 HTTP/1.1\r\nHost: 127.0.0.1:5000\r\n\r\n", "GET ", "🎉"] {
            assert_eq!(callback(odd, 5000, "abc", ""), None);
        }
    }

    #[test]
    fn tokens_only_go_to_heptabase() {
        assert_eq!(own("https://api.heptabase.com/token").as_deref(), Some("https://api.heptabase.com/token"));
        for bad in ["", "http://api.heptabase.com/token", "https://heptabase.com.example/", "https://notheptabase.com/", "https://a@api.heptabase.com/", "https://api.heptabase.com:99/"] {
            assert_eq!(own(bad), None, "{bad}");
        }
        assert!(places(&json!({"issuer": "https://api.heptabase.com", "token_endpoint": "https://x.example"})).is_none());
    }

    #[test]
    fn a_renewal_keeps_the_old_refresh_token() {
        let mut record = json!({"refresh": "old"});
        assert_eq!(renewed(&mut record, &json!({"access_token": "a", "expires_in": 10})).as_deref(), Some("a"));
        assert_eq!((text(&record, "refresh"), text(&record, "access")), ("old", "a"));
        for odd in [json!(null), json!([]), json!({"access_token": ""}), json!({"access_token": "a\nb"})] {
            assert_eq!(renewed(&mut record, &odd), None);
        }
    }
}
