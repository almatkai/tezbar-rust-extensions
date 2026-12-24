//! Signing in to Inoreader in the browser, keeping the sign-in valid, and calling the API.
use super::Prefs;
use crate::{secrets, shared};
use reqwest::Method;
use serde_json::{json, Value};
use std::{sync::{Mutex, MutexGuard}, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{sleep, timeout},
};
use url::Url;

/// The address the user registers for their Inoreader app, so it can never change.
pub const CALLBACK: &str = "http://127.0.0.1:43917/callback";
const LISTEN: &str = "127.0.0.1:43917";
const AUTH: &str = "https://www.inoreader.com/oauth2/auth";
const TOKEN: &str = "https://www.inoreader.com/oauth2/token";
const API: &str = "https://www.inoreader.com/reader/api/0";
const SIGN_IN_TIME: Duration = Duration::from_secs(300);
/// The name the sign-in is saved under.
const SAVED: &str = "inoreader";

#[derive(Debug, PartialEq)]
pub enum Fault {
    /// Only signing in (again) helps. The text says why, and is empty on the first use.
    SignIn(String),
    Other(String),
}

impl From<String> for Fault {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

impl From<&str> for Fault {
    fn from(reason: &str) -> Self {
        Self::Other(reason.into())
    }
}

struct Login {
    id: u64,
    result: Option<Result<(), String>>,
    /// Dropping it ends the waiting task and frees the port.
    _stop: oneshot::Sender<()>,
}

/// The one sign-in that can be under way; there is only one callback address.
static LOGIN: Mutex<Option<Login>> = Mutex::new(None);
/// Inoreader replaces the refresh token on use, so two renewals must not run side by side.
static RENEWAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn login() -> MutexGuard<'static, Option<Login>> {
    LOGIN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Starts waiting for the browser. Returns the number of this attempt and the page to open.
pub async fn begin(ctx: &ExtensionContext, prefs: &Prefs) -> Result<(u64, String), String> {
    login().take();
    let listener = listen().await?;
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|_| "The system could not provide random numbers")?;
    let secret: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let id = random.iter().take(6).fold(0, |all, byte| all << 8 | u64::from(*byte));
    let mut page = Url::parse(AUTH).map_err(|_| "Invalid sign-in address")?;
    page.query_pairs_mut().extend_pairs([
        ("client_id", prefs.client.as_str()),
        ("redirect_uri", CALLBACK),
        ("response_type", "code"),
        ("scope", &prefs.scope),
        ("state", &secret),
    ]);
    let (stop, stopped) = oneshot::channel();
    *login() = Some(Login { id, result: None, _stop: stop });
    let (session, prefs) = (ctx.clone(), prefs.clone());
    ctx.spawn(async move {
        let work = async {
            let code = timeout(SIGN_IN_TIME, wait_for_code(listener, &secret))
                .await
                .map_err(|_| "Nobody finished the sign-in in the browser. Connect again when you are ready.")??;
            exchange(&session, &prefs, &code).await
        };
        let result = tokio::select! {
            _ = stopped => return,
            result = work => result,
        };
        if let Some(login) = login().as_mut().filter(|login| login.id == id) {
            login.result = Some(result);
        }
        let _ = session.invalidate();
    })?;
    Ok((id, page.into()))
}

/// How the sign-in ended, or `None` while the browser is still open. An attempt that was replaced
/// by a newer one counts as ended.
pub fn outcome(id: u64) -> Option<Result<(), String>> {
    let mut current = login();
    match current.as_ref() {
        Some(login) if login.id == id => {
            let result = login.result.clone()?;
            current.take();
            Some(result)
        }
        _ => Some(Err("This sign-in was replaced by another one.".into())),
    }
}

pub fn cancel(id: u64) {
    let mut current = login();
    if current.as_ref().is_some_and(|login| login.id == id) {
        current.take();
    }
}

/// The listener of a cancelled attempt closes a moment after it was told to.
async fn listen() -> Result<TcpListener, String> {
    for _ in 0..8 {
        if let Ok(listener) = TcpListener::bind(LISTEN).await {
            return Ok(listener);
        }
        sleep(Duration::from_millis(60)).await;
    }
    Err("Port 43917 is not available, so the browser could not report back. Close the program that uses it and try again.".into())
}

async fn wait_for_code(listener: TcpListener, state: &str) -> Result<String, String> {
    loop {
        let (mut stream, peer) = listener.accept().await.map_err(|_| "The answer of the browser could not be read")?;
        if !peer.ip().is_loopback() {
            continue;
        }
        let Ok(Some(target)) = timeout(Duration::from_secs(2), target(&mut stream)).await else { continue };
        let (status, text, result) = judge(&target, state);
        respond(&mut stream, status, text).await;
        if let Some(result) = result {
            return result;
        }
    }
}

type Verdict = (&'static str, &'static str, Option<Result<String, String>>);

/// What to answer the browser, and the end of the sign-in when the request is a real answer.
fn judge(target: &str, state: &str) -> Verdict {
    let Some(query) = target.strip_prefix("/callback?") else {
        return ("404 Not Found", "There is nothing here.", None);
    };
    let fields: Vec<_> = url::form_urlencoded::parse(query.as_bytes()).collect();
    let one = |name: &str| {
        let mut found = fields.iter().filter(|(key, _)| key == name).map(|(_, value)| value.as_ref());
        found.next().filter(|_| found.next().is_none())
    };
    if one("state") != Some(state) {
        return ("400 Bad Request", "This answer does not belong to the sign-in that Tezbar started.", None);
    }
    if one("error").is_some() {
        let reason = "Inoreader did not give access. Allow it in the browser to use this extension.";
        return ("200 OK", "Access was not given. You can close this page.", Some(Err(reason.into())));
    }
    match one("code").filter(|code| (1..=4096).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_graphic())) {
        Some(code) => ("200 OK", "Signed in. You can close this page and return to Tezbar.", Some(Ok(code.into()))),
        None => ("400 Bad Request", "The answer has no sign-in code.", None),
    }
}

/// The path of a well-formed browser request to our own address.
async fn target(stream: &mut TcpStream) -> Option<String> {
    let mut buffer = vec![0; 16 * 1024];
    let mut length = 0;
    while length < buffer.len() {
        let read = stream.read(&mut buffer[length..]).await.ok().filter(|read| *read > 0)?;
        length += read;
        if let Some(end) = buffer[..length].windows(4).position(|part| part == b"\r\n\r\n") {
            return requested(std::str::from_utf8(&buffer[..end]).ok()?).map(str::to_owned);
        }
    }
    None
}

fn requested(head: &str) -> Option<&str> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target, version) = (first.next()?, first.next()?, first.next()?);
    let mut hosts = lines.filter_map(|line| line.split_once(':')).filter(|(name, _)| name.eq_ignore_ascii_case("host"));
    let host = hosts.next()?.1.trim();
    let valid = method == "GET" && version.starts_with("HTTP/1.") && host == LISTEN && hosts.next().is_none();
    valid.then_some(target)
}

async fn respond(stream: &mut TcpStream, status: &str, text: &str) {
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = timeout(Duration::from_secs(1), stream.write_all(answer.as_bytes())).await;
}

async fn exchange(ctx: &ExtensionContext, prefs: &Prefs, code: &str) -> Result<(), String> {
    let extra = [("grant_type", "authorization_code"), ("code", code), ("redirect_uri", CALLBACK)];
    let tokens = tokens(prefs, &extra).await.map_err(|fault| match fault {
        Fault::SignIn(_) => "Inoreader did not accept the sign-in code. Connect again.".into(),
        Fault::Other(reason) => reason,
    })?;
    secrets::update(ctx, SAVED, move |saved| {
        *saved = tokens;
        Ok(())
    })
    .await
}

/// Asks for tokens. `SignIn` means that the code or refresh token is no longer good.
async fn tokens(prefs: &Prefs, extra: &[(&str, &str)]) -> Result<Value, Fault> {
    let own = [("client_id", prefs.client.as_str()), ("client_secret", prefs.secret.as_str())];
    let fields = own.iter().chain(extra).map(|(name, value)| ((*name).into(), (*value).into())).collect();
    let reply = Request::new(Method::POST, TOKEN).body(Body::Form(fields)).timeout(20).send().await?;
    let data = reply.json().unwrap_or_default();
    match (reply.status, ui::text(&data, "error")) {
        (200, _) => {}
        (_, "invalid_grant") => return Err(Fault::SignIn("Your Inoreader sign-in has ended. Connect again.".into())),
        (_, "invalid_client" | "unauthorized_client") | (401, _) => {
            return Err("Inoreader does not know this client ID and secret. Check both in the extension settings.".into())
        }
        (400, _) => {
            return Err("Inoreader refused the sign-in. Check the client ID, the secret, the scope and the callback address of your app.".into())
        }
        _ => {
            reply.success()?;
            return Err("Inoreader gave an unexpected answer".into());
        }
    }
    let token = |name| Some(ui::text(&data, name)).filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic()));
    let access = token("access_token").ok_or("Inoreader gave no access token")?;
    let known = extra.iter().find(|(name, _)| *name == "refresh_token").map(|(_, value)| *value);
    let refresh = token("refresh_token").or(known).ok_or("Inoreader gave no refresh token")?;
    let seconds = data["expires_in"].as_i64().unwrap_or(3600).clamp(60, 30 * 86_400);
    Ok(json!({
        "client": prefs.client,
        "access": access,
        "refresh": refresh,
        "expires": shared::now() + seconds * 1000,
    }))
}

/// An access token that is still good. `rejected` is one the service just refused.
async fn access(ctx: &ExtensionContext, prefs: &Prefs, rejected: Option<&str>) -> Result<String, Fault> {
    let _one_at_a_time = RENEWAL.lock().await;
    let saved = secrets::load(ctx, SAVED).await.map_err(Fault::SignIn)?;
    let (token, refresh) = (ui::text(&saved, "access"), ui::text(&saved, "refresh"));
    if refresh.is_empty() || ui::text(&saved, "client") != prefs.client {
        return Err(Fault::SignIn(String::new()));
    }
    let fresh = saved["expires"].as_i64().unwrap_or_default() > shared::now() + 60_000;
    if fresh && rejected != Some(token) {
        return Ok(token.into());
    }
    let result = tokens(prefs, &[("grant_type", "refresh_token"), ("refresh_token", refresh)]).await;
    let next = match &result {
        Ok(tokens) => tokens.clone(),
        Err(Fault::SignIn(_)) => json!({}),
        Err(_) => return result.map(|_| String::new()),
    };
    let used = refresh.to_owned();
    secrets::update(ctx, SAVED, move |saved| {
        // A sign-in that finished in the meantime is newer than this answer.
        if saved["refresh"] == used {
            *saved = next;
        }
        Ok(())
    })
    .await?;
    result.map(|tokens| ui::text(&tokens, "access").into())
}

pub async fn get(ctx: &ExtensionContext, prefs: &Prefs, path: &str) -> Result<Value, Fault> {
    Ok(call(ctx, prefs, path, None).await?.json()?)
}

/// Changes something. Inoreader answers `OK`.
pub async fn post(ctx: &ExtensionContext, prefs: &Prefs, path: &str, fields: &[(&str, &str)]) -> Result<(), Fault> {
    let reply = call(ctx, prefs, path, Some(fields)).await?;
    if reply.text().trim().to_ascii_uppercase().starts_with("OK") {
        return Ok(());
    }
    Err("Inoreader did not confirm the change. Refresh to see the current state.".into())
}

async fn call(ctx: &ExtensionContext, prefs: &Prefs, path: &str, fields: Option<&[(&str, &str)]>) -> Result<Reply, Fault> {
    let mut rejected = None;
    loop {
        let token = access(ctx, prefs, rejected.as_deref()).await?;
        let method = if fields.is_some() { Method::POST } else { Method::GET };
        let mut request = Request::new(method, format!("{API}/{path}")).bearer(&token).timeout(20).limit(16 * 1024 * 1024);
        if let Some(fields) = fields {
            let fields = fields.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect();
            request = request.body(Body::Form(fields));
        }
        let reply = request.send().await?;
        if reply.status != 401 {
            return check(reply);
        }
        if rejected.is_some() {
            return Err(Fault::SignIn("Inoreader no longer accepts this sign-in. Connect again.".into()));
        }
        rejected = Some(token);
    }
}

fn check(reply: Reply) -> Result<Reply, Fault> {
    match reply.status {
        403 => Err("Inoreader refused the request. Check that your app may read and write, and that your plan includes the API.".into()),
        429 => {
            let seconds = reply.header("X-Reader-Limits-Reset-After").and_then(|text| text.trim().parse::<f64>().ok());
            let when = match seconds {
                Some(seconds) if seconds > 0.0 => format!("It resets in about {} minutes.", (seconds / 60.0).ceil() as u64),
                _ => "It resets every day.".into(),
            };
            Err(Fault::Other(format!("The request limit of your Inoreader app is used up. {when}")))
        }
        _ => Ok(reply.success()?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_matching_answer_ends_the_sign_in() {
        let code = |target: &str| judge(target, "s1").2;
        assert_eq!(code("/callback?code=a%2Fb&state=s1"), Some(Ok("a/b".into())));
        assert!(code("/callback?error=access_denied&state=s1").is_some_and(|result| result.is_err()));
        for other in [
            "/", "/callback", "/favicon.ico", "/callback?", "/callback?code=a", "/callback?code=a&state=other",
            "/callback?code=a&state=s1&state=s1", "/callback?state=s1", "/callback?code=&state=s1",
            "/callback?code=%D0%B6&state=s1", "/callback?code=a%0Ab&state=s1",
        ] {
            assert_eq!(code(other), None, "{other}");
        }
    }

    #[test]
    fn only_requests_to_our_own_address_count() {
        let head = |line: &str, host: &str| format!("{line}\r\n{host}\r\nAccept: */*");
        let good = head("GET /callback?a HTTP/1.1", "host: 127.0.0.1:43917");
        assert_eq!(requested(&good), Some("/callback?a"));
        for (line, host) in [
            ("POST /callback HTTP/1.1", "Host: 127.0.0.1:43917"),
            ("GET /callback HTTP/1.1", "Host: evil.example"),
            ("GET /callback HTTP/1.1", "X: y"),
            ("GET", "Host: 127.0.0.1:43917"),
            ("", ""),
        ] {
            assert_eq!(requested(&head(line, host)), None, "{line} {host}");
        }
    }
}
