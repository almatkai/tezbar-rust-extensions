//! Signing in to Google with the user's own "Desktop app" client: the browser returns to an
//! address on this computer, and the tokens are kept by `secrets`.
use crate::kit::{self, Panel};
use crate::secrets;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::{Body, Request};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use url::Url;

const STORE: &str = "google";
const CONSOLE: &str = "https://console.cloud.google.com/apis/credentials";
const TOKENS: &str = "https://oauth2.googleapis.com/token";
const PATIENCE: Duration = Duration::from_secs(180);
const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const DISPOSE: &str = "extension:dispose-session";

pub struct App {
    pub title: &'static str,
    /// The preference with the client ID.
    pub preference: &'static str,
    pub scope: &'static str,
    /// The API that has to be enabled, and what the app does with it.
    pub api: &'static str,
    pub purpose: &'static str,
}

/// What a command has to do after the sign-in was looked at.
pub enum Gate {
    Reply(CoreResult),
    /// Signed in, and the command starts from the beginning.
    Open,
    /// Signed in; the call is the command's own business.
    Pass,
}

/// A request that did not work. `status` is 0 when no answer came.
#[derive(Debug)]
pub struct Failure {
    pub text: String,
    pub status: u16,
    body: Value,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self { text, status: 0, body: Value::Null }
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// What a sign-in screen shows: text on the left and the actions of `view`.
fn screen(view: View, state: &mut Value, title: &str, markdown: String) -> Value {
    let ids: Vec<Value> = view.actions.iter().map(|action| action["id"].clone()).collect();
    kit::show(view, state, title, node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]))
}

#[derive(Debug)]
pub enum Fail {
    /// Google no longer accepts the saved sign-in.
    SignIn,
    Other(Failure),
}

impl From<Failure> for Fail {
    fn from(failure: Failure) -> Self {
        Self::Other(failure)
    }
}

impl From<String> for Fail {
    fn from(text: String) -> Self {
        Self::Other(text.into())
    }
}

/// Running sign-ins: how to stop one, or why it failed.
static ATTEMPTS: Mutex<Option<HashMap<String, Attempt>>> = Mutex::new(None);

enum Attempt {
    Running(#[allow(dead_code)] oneshot::Sender<()>),
    Failed(String),
}

fn attempts<T>(change: impl FnOnce(&mut HashMap<String, Attempt>) -> T) -> T {
    let mut guard = ATTEMPTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    change(guard.get_or_insert_with(HashMap::new))
}

// ---------------------------------------------------------------- the gate

pub async fn gate(ctx: &ExtensionContext, app: &App, op: &str, payload: &Value, state: &mut Value) -> Gate {
    if op == DISPOSE {
        stop(ctx, state).await;
        return Gate::Reply(Ok(sdk::unchanged()));
    }
    let (verb, data) = if op == ACTION { ui::route(state, payload).unwrap_or_default() } else { Default::default() };
    // The links of the sign-in screens. The command has its own.
    if !state["google"].is_null() {
        let target = data.as_str().unwrap_or_default();
        match verb.as_str() {
            "open" => return Gate::Reply(ui::open_url(ctx, target).await),
            "copy" => return Gate::Reply(ui::copy_text(ctx, target, "Copied").await),
            "settings" => return Gate::Reply(kit::settings(ctx).await),
            _ => {}
        }
    }
    let client = match client_id(payload, app) {
        Ok(client) => client,
        Err(problem) => {
            stop(ctx, state).await;
            *state = json!({"google": "setup"});
            let steps = format!(
                "{problem}\n\n1. Open Google Cloud and create or choose a project.\n2. Enable the **{}** in it.\n3. Set up the consent screen and add yourself as a test user.\n4. Create an OAuth client of the type **Desktop app**.\n5. Paste its client ID into the extension settings.",
                app.api
            );
            let mut view = View::default();
            view.act("Open Settings", "settings", Value::Null);
            view.act("Open Google Cloud", "open", CONSOLE);
            view.act("Check Again", "refresh", Value::Null);
            return Gate::Reply(Ok(screen(view, state, app.title, format!("# {}\n\n{steps}", app.title))));
        }
    };
    let saved = match record(ctx, &client).await {
        Ok(saved) => saved,
        Err(problem) => return Gate::Reply(Ok(damaged(ctx, app, &verb, &problem, state).await)),
    };
    let signed_in = !ui::text(&saved, "refresh").is_empty();
    if signed_in && verb == "google-out" {
        return Gate::Reply(sign_out(ctx, app, &saved, state).await);
    }
    if signed_in {
        let returning = !state["google"].is_null();
        if returning {
            *state = json!({});
        }
        return if returning || op == RUN { Gate::Open } else { Gate::Pass };
    }
    let has_secret = saved["secret"].is_string();
    Gate::Reply(match (op, verb.as_str()) {
        (ACTION, "google-save") => match save_secret(ctx, &client, payload).await {
            Ok(()) => begin(ctx, app, &client, state).await,
            Err(problem) => Err(problem),
        },
        (ACTION, "google-start") if has_secret => begin(ctx, app, &client, state).await,
        (ACTION, "google-secret") => Ok(secret_form(app, state)),
        (ACTION, "google-cancel") => {
            stop(ctx, state).await;
            Ok(welcome(app, state, has_secret, None))
        }
        (REFRESH, _) if state["google"] == "waiting" => {
            let attempt = ui::text(state, "attempt").to_owned();
            let failure = attempts(|all| match all.remove(&attempt) {
                Some(Attempt::Failed(reason)) => Some(reason),
                Some(running) => {
                    all.insert(attempt, running);
                    None
                }
                None => Some("Sign-in was interrupted. Start it again.".into()),
            });
            match failure {
                Some(reason) => Ok(welcome(app, state, has_secret, Some(&reason))),
                None => Ok(sdk::unchanged()),
            }
        }
        // A form that is being filled in stays.
        (REFRESH, _) if state["google"] == "secret" => Ok(sdk::unchanged()),
        (ACTION, "") => Ok(sdk::unchanged()),
        _ => {
            stop(ctx, state).await;
            Ok(welcome(app, state, has_secret, None))
        }
    })
}

/// The screen to show when a request failed with `Fail::SignIn`.
pub fn expired(app: &App, state: &mut Value) -> Value {
    welcome(app, state, true, Some("Google no longer accepts the saved sign-in. Sign in again."))
}

fn client_id(payload: &Value, app: &App) -> Result<String, String> {
    let given = kit::preference(payload, app.preference);
    if given.is_empty() {
        return Err("Add your Google OAuth client ID in the extension settings.".into());
    }
    let name = given.strip_suffix(".apps.googleusercontent.com").unwrap_or_default();
    if name.is_empty() || name.len() > 200 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
        return Err("The client ID in the extension settings has to end with .apps.googleusercontent.com.".into());
    }
    Ok(given)
}

/// What is saved for this client. Data of another client is not used.
async fn record(ctx: &ExtensionContext, client: &str) -> Result<Value, String> {
    let saved = secrets::load(ctx, STORE).await?;
    Ok(if saved["client"] == client { saved } else { json!({}) })
}

async fn damaged(ctx: &ExtensionContext, app: &App, verb: &str, problem: &str, state: &mut Value) -> Value {
    if verb == "google-reset" && secrets::remove(ctx, STORE).await.is_ok() {
        return welcome(app, state, false, None);
    }
    *state = json!({"google": "damaged"});
    let mut view = View::default();
    view.act("Forget the Sign-In", "google-reset", Value::Null);
    view.act("Try Again", "refresh", Value::Null);
    let text = format!("# The saved sign-in cannot be read\n\n{}. Forget it to sign in again.", ui::escape_markdown(problem));
    screen(view, state, app.title, text)
}

fn welcome(app: &App, state: &mut Value, has_secret: bool, problem: Option<&str>) -> Value {
    if !has_secret {
        return secret_form(app, state);
    }
    *state = json!({"google": "welcome"});
    let mut view = View::default();
    view.act("Sign In with Google", "google-start", Value::Null);
    view.act("Change Client Secret", "google-secret", Value::Null);
    view.act("Open Settings", "settings", Value::Null);
    let problem = problem.map(|text| format!("**{}**\n\n", ui::escape_markdown(text))).unwrap_or_default();
    let text = format!("# Sign in with Google\n\n{problem}{} The sign-in opens in your browser.", app.purpose);
    screen(view, state, app.title, text)
}

fn secret_form(app: &App, state: &mut Value) -> Value {
    *state = json!({"google": "secret"});
    let mut view = View::default();
    view.send("Sign In with Google", "google-save");
    view.act("Open Google Cloud", "open", CONSOLE);
    view.act("Open Settings", "settings", Value::Null);
    let about = format!(
        "{} Your client has to be of the type Desktop app, and its project needs the {}. Google shows the client secret next to the client ID.",
        app.purpose, app.api
    );
    let secret = json!({
        "id": "clientSecret", "title": "Client Secret", "required": true, "placeholder": "GOCSPX-…",
        "info": "It is encrypted for your user account and sent to Google only.",
    });
    let ids: Vec<Value> = view.actions.iter().map(|action| action["id"].clone()).collect();
    let fields = vec![node("Form.Description", json!({"text": about}), vec![]), node("Form.PasswordField", secret, vec![])];
    kit::show(view, state, app.title, node("Form", json!({"actionIds": ids}), fields))
}

async fn save_secret(ctx: &ExtensionContext, client: &str, payload: &Value) -> Result<(), String> {
    let secret = kit::field(payload, "clientSecret").trim().to_owned();
    if secret.is_empty() || secret.len() > 200 || !secret.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Paste the client secret as Google Cloud shows it".into());
    }
    let client = client.to_owned();
    secrets::update(ctx, STORE, move |saved| {
        *saved = json!({"client": client, "secret": secret});
        Ok(())
    })
    .await
}

async fn sign_out(ctx: &ExtensionContext, app: &App, saved: &Value, state: &mut Value) -> CoreResult {
    let message = "Tezbar forgets the sign-in on this computer and withdraws its access at Google.";
    if !kit::confirm(ctx, "Sign out of Google?", message, "Sign Out").await? {
        return Ok(sdk::unchanged());
    }
    forget_tokens(ctx).await?;
    let fields = vec![("token".to_owned(), ui::text(saved, "refresh").to_owned())];
    let request = Request::new(reqwest::Method::POST, "https://oauth2.googleapis.com/revoke").body(Body::Form(fields));
    let revoked = request.timeout(8).send().await.is_ok_and(|reply| reply.ok());
    let view = welcome(app, state, true, None);
    let text = if revoked { "Signed out" } else { "Signed out here. Remove the access in your Google account too." };
    Ok(kit::with_notice(view, text, true))
}

async fn forget_tokens(ctx: &ExtensionContext) -> Result<(), String> {
    secrets::update(ctx, STORE, |saved| {
        for name in ["access", "refresh", "expires"] {
            if let Some(saved) = saved.as_object_mut() {
                saved.remove(name);
            }
        }
        Ok(())
    })
    .await
}

// ---------------------------------------------------------------- the browser

fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Could not prepare the sign-in")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Keeps the window open while the browser is in front.
async fn hold_window(ctx: &ExtensionContext, hold: bool) {
    let _ = ctx.host("host.window.suppressBlur", json!({"suppress": hold})).await;
}

async fn stop(ctx: &ExtensionContext, state: &mut Value) {
    let attempt = ui::text(state, "attempt").to_owned();
    if attempt.is_empty() {
        return;
    }
    state["attempt"] = Value::Null;
    // Dropping the sender ends the waiting task.
    if let Some(Attempt::Running(_)) = attempts(|all| all.remove(&attempt)) {
        hold_window(ctx, false).await;
    }
}

async fn begin(ctx: &ExtensionContext, app: &App, client: &str, state: &mut Value) -> CoreResult {
    stop(ctx, state).await;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|_| "Could not wait for the browser on this computer")?;
    let port = listener.local_addr().map_err(|_| "Could not wait for the browser on this computer")?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let (verifier, secret_state, attempt) = (random()?, random()?, random()?);
    let mut address = Url::parse("https://accounts.google.com/o/oauth2/v2/auth").map_err(|_| "Invalid address")?;
    address.query_pairs_mut().extend_pairs([
        ("client_id", client),
        ("redirect_uri", redirect.as_str()),
        ("response_type", "code"),
        ("scope", app.scope),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("state", secret_state.as_str()),
        ("code_challenge", URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())).as_str()),
        ("code_challenge_method", "S256"),
    ]);
    let (sender, stopped) = oneshot::channel();
    attempts(|all| all.insert(attempt.clone(), Attempt::Running(sender)));
    hold_window(ctx, true).await;
    if let Err(reason) = ui::open_url(ctx, address.as_str()).await {
        attempts(|all| all.remove(&attempt));
        hold_window(ctx, false).await;
        return Err(reason);
    }
    let (task, id, client, scope) = (ctx.clone(), attempt.clone(), client.to_owned(), app.scope);
    let started = ctx.spawn(async move {
        let work = async {
            let code = tokio::time::timeout(PATIENCE, receive(listener, port, &secret_state))
                .await
                .map_err(|_| "Nothing came back from the browser within three minutes. Start the sign-in again.")??;
            exchange(&task, &client, scope, &code, &verifier, &redirect).await
        };
        let result: Result<(), String> = tokio::select! {
            // The view was closed or the user pressed Cancel; both release the window themselves.
            _ = stopped => return,
            result = work => result,
        };
        attempts(|all| match result {
            Ok(()) => all.remove(&id),
            Err(reason) => all.insert(id, Attempt::Failed(reason)),
        });
        hold_window(&task, false).await;
        let _ = task.invalidate();
    });
    if let Err(reason) = started {
        attempts(|all| all.remove(&attempt));
        hold_window(ctx, false).await;
        return Err(reason);
    }
    *state = json!({"google": "waiting", "attempt": attempt});
    let mut view = View::default();
    view.act("Cancel Sign-In", "google-cancel", Value::Null);
    view.act("Copy Sign-In Address", "copy", address.as_str());
    let text = "# Continue in your browser\n\nChoose your Google account there and allow the access. This window goes on by itself afterwards.";
    let ids: Vec<Value> = view.actions.iter().map(|action| action["id"].clone()).collect();
    let root = node("Detail", json!({"markdown": text, "isLoading": true, "actionIds": ids}), vec![]);
    Ok(kit::show(view, state, app.title, root))
}

/// Waits for the browser to come back with a code. Requests that do not belong to this
/// sign-in are turned away and do not end it.
async fn receive(listener: TcpListener, port: u16, state: &str) -> Result<String, String> {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return Err("The connection to the browser broke. Start the sign-in again.".into());
        };
        let head = tokio::time::timeout(Duration::from_secs(5), read_head(&mut stream)).await.unwrap_or_default();
        let answer = callback(&head, port, state);
        let (status, text) = match &answer {
            Some(Ok(_)) => ("200 OK", "You are signed in. You can close this page and go back to Tezbar."),
            Some(Err(_)) => ("200 OK", "The sign-in did not work. Go back to Tezbar and try again."),
            None => ("404 Not Found", "This page does not exist."),
        };
        let page = format!("<!doctype html><meta charset=\"utf-8\"><title>Tezbar</title><p style=\"font:16px sans-serif;margin:3em\">{text}</p>");
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            stream.write_all(reply.as_bytes()).await?;
            stream.shutdown().await
        })
        .await;
        if let Some(answer) = answer {
            return answer;
        }
    }
}

async fn read_head(stream: &mut TcpStream) -> String {
    let (mut bytes, mut part) = (Vec::new(), [0u8; 2048]);
    while bytes.len() < 16 * 1024 && !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut part).await {
            Ok(count) if count > 0 => bytes.extend_from_slice(&part[..count]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The code or the refusal in a request, or `None` when it is not Google's answer to us.
fn callback(head: &str, port: u16, state: &str) -> Option<Result<String, String>> {
    let mut lines = head.lines();
    let target = lines.next()?.strip_prefix("GET ")?.split(' ').next()?;
    let host = lines.find_map(|line| line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("host")))?.1;
    if host.trim() != format!("127.0.0.1:{port}") || !target.starts_with("/callback?") {
        return None;
    }
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    let value = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    if value("state")? != state {
        return None;
    }
    if let Some(error) = value("error") {
        return Some(Err(if error == "access_denied" {
            "The access was not allowed in the browser.".into()
        } else {
            "Google ended the sign-in with an error. Check the consent screen and test users in Google Cloud.".into()
        }));
    }
    Some(value("code").filter(|code| !code.is_empty()).ok_or_else(|| "Google sent no code. Start the sign-in again.".into()))
}

// ---------------------------------------------------------------- tokens

async fn exchange(
    ctx: &ExtensionContext,
    client: &str,
    scope: &str,
    code: &str,
    verifier: &str,
    redirect: &str,
) -> Result<(), String> {
    let saved = record(ctx, client).await?;
    let fields = [("grant_type", "authorization_code"), ("code", code), ("code_verifier", verifier), ("redirect_uri", redirect)];
    let answer = token_request(&saved, &fields).await.map_err(|failure| match ui::text(&failure.body, "error") {
        "invalid_grant" => "Google did not accept the code. Start the sign-in again.".to_owned(),
        _ => failure.text,
    })?;
    let granted = answer["scope"].as_str();
    if granted.is_some_and(|granted| !granted.split(' ').any(|one| one == scope)) {
        return Err("The requested access was not ticked in the browser. Sign in again and allow it.".into());
    }
    if ui::text(&answer, "refresh_token").is_empty() {
        return Err("Google gave no lasting access. Remove the app from your Google account and sign in again.".into());
    }
    keep(ctx, client, &answer).await.map(|_| ())
}

async fn token_request(saved: &Value, fields: &[(&str, &str)]) -> Result<Value, Failure> {
    let (client, secret) = (ui::text(saved, "client"), ui::text(saved, "secret"));
    let mut form: Vec<(String, String)> = vec![("client_id".into(), client.into()), ("client_secret".into(), secret.into())];
    form.extend(fields.iter().map(|(name, value)| ((*name).into(), (*value).into())));
    let request = Request::new(reqwest::Method::POST, TOKENS).body(Body::Form(form));
    let answer = fetch(request, &[secret]).await.map_err(|mut failure| {
        if matches!(ui::text(&failure.body, "error"), "invalid_client" | "unauthorized_client" | "redirect_uri_mismatch") {
            failure.text =
                "Google did not accept the client. Check the client ID and secret, and that its type is Desktop app.".into();
        }
        failure
    })?;
    if ui::text(&answer, "access_token").is_empty() {
        return Err("Google sent no access. Try again later.".into());
    }
    Ok(answer)
}

/// Saves the new access token, and the refresh token when there is a new one.
async fn keep(ctx: &ExtensionContext, client: &str, answer: &Value) -> Result<String, String> {
    let access = ui::text(answer, "access_token").to_owned();
    let refresh = answer["refresh_token"].as_str().map(str::to_owned);
    let expires = Utc::now().timestamp() + answer["expires_in"].as_i64().unwrap_or(0).clamp(0, 86_400);
    let (client, token) = (client.to_owned(), access.clone());
    secrets::update(ctx, STORE, move |saved| {
        // The client ID can have been changed in the settings meanwhile.
        if saved["client"] != client.as_str() {
            return Err("The client ID was changed. Sign in again.".into());
        }
        saved["access"] = json!(token);
        saved["expires"] = json!(expires);
        if let Some(refresh) = refresh {
            saved["refresh"] = json!(refresh);
        }
        Ok(())
    })
    .await?;
    Ok(access)
}

/// A usable access token, renewed when it ran out or when `renew` asks for it.
async fn token(ctx: &ExtensionContext, app: &App, payload: &Value, renew: bool) -> Result<String, Fail> {
    let client = client_id(payload, app)?;
    let saved = record(ctx, &client).await?;
    let refresh = ui::text(&saved, "refresh");
    if refresh.is_empty() {
        return Err(Fail::SignIn);
    }
    if !renew && saved["expires"].as_i64().unwrap_or_default() > Utc::now().timestamp() + 60 {
        return Ok(ui::text(&saved, "access").to_owned());
    }
    match token_request(&saved, &[("grant_type", "refresh_token"), ("refresh_token", refresh)]).await {
        Ok(answer) => Ok(keep(ctx, &client, &answer).await?),
        Err(failure) if failure.body["error"] == "invalid_grant" => {
            forget_tokens(ctx).await?;
            Err(Fail::SignIn)
        }
        Err(failure) => Err(failure.into()),
    }
}

/// A request with one more try when Google says that the token is no longer good.
pub async fn send(ctx: &ExtensionContext, app: &App, payload: &Value, make: impl Fn() -> Request) -> Result<Value, Fail> {
    for renew in [false, true] {
        let token = token(ctx, app, payload, renew).await?;
        match fetch(make().bearer(&token), &[&token]).await {
            Ok(answer) => return Ok(answer),
            Err(failure) if failure.status == 401 => {}
            Err(failure) => return Err(explain(app, failure).into()),
        }
    }
    forget_tokens(ctx).await?;
    Err(Fail::SignIn)
}

/// Sends one request. A change is never sent twice.
async fn fetch(request: Request, secrets: &[&str]) -> Result<Value, Failure> {
    let reply = request.send().await?;
    if reply.ok() {
        return if reply.body.is_empty() { Ok(Value::Null) } else { Ok(reply.json()?) };
    }
    let body = reply.json().unwrap_or_default();
    let status = reply.status;
    let mut text = reply.success().err().unwrap_or_default();
    let said = body["error"]["message"].as_str().or(body["error_description"].as_str()).unwrap_or_default();
    let said = secrets.iter().fold(ui::clean_line(said, 300), |said, secret| said.replace(secret, "[hidden]"));
    if !said.is_empty() {
        text = format!("{text} Google said: {said}");
    }
    Err(Failure { text, status, body })
}

fn explain(app: &App, mut failure: Failure) -> Failure {
    let details = failure.body["error"].to_string();
    if failure.status == 403 && (details.contains("SERVICE_DISABLED") || details.contains("accessNotConfigured")) {
        failure.text = format!(
            "This needs the {}. Enable what is missing in your Google Cloud project, wait a minute and try again.",
            app.api
        );
    } else if failure.status == 403 && details.contains("SCOPE_INSUFFICIENT") {
        failure.text = "The sign-in does not include this access. Sign out, sign in again and allow it.".into();
    }
    failure
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: App = App { title: "T", preference: "id", scope: "s", api: "Test API", purpose: "P" };

    #[test]
    fn only_the_own_callback_counts() {
        let head = |target: &str, host: &str| format!("GET {target} HTTP/1.1\r\nAccept: */*\r\nHost: {host}\r\n\r\n");
        let read = |target: &str, host: &str| callback(&head(target, host), 5000, "abc");
        assert_eq!(read("/callback?state=abc&code=4%2Fx", "127.0.0.1:5000"), Some(Ok("4/x".into())));
        assert!(read("/callback?state=abc&error=access_denied", "127.0.0.1:5000").unwrap().unwrap_err().contains("not allowed"));
        assert!(read("/callback?state=abc", "127.0.0.1:5000").unwrap().is_err());
        assert_eq!(read("/callback?state=other&code=1", "127.0.0.1:5000"), None);
        assert_eq!(read("/callback?state=abc&code=1", "evil.example:5000"), None);
        assert_eq!(read("/favicon.ico", "127.0.0.1:5000"), None);
        for odd in ["", "POST /callback?state=abc&code=1 HTTP/1.1\r\nHost: 127.0.0.1:5000\r\n\r\n", "GET ", "🎉"] {
            assert_eq!(callback(odd, 5000, "abc"), None);
        }
    }

    #[test]
    fn client_ids_are_checked() {
        let given = |id: &str| client_id(&json!({"preferences": {"id": id}}), &APP);
        assert!(given(" 12-ab.apps.googleusercontent.com ").is_ok());
        for bad in ["", "12-ab", ".apps.googleusercontent.com", "a b.apps.googleusercontent.com", "x&y.apps.googleusercontent.com"] {
            assert!(given(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_disabled_api_is_named() {
        let failure = |status, body| Failure { text: "other".into(), status, body };
        let disabled = json!({"error": {"details": [{"reason": "SERVICE_DISABLED"}]}});
        assert!(explain(&APP, failure(403, disabled.clone())).text.contains("needs the Test API"));
        assert_eq!(explain(&APP, failure(500, disabled)).text, "other");
    }
}
