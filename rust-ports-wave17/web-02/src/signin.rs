//! Signing in to a service with an application that the user has registered there.
//!
//! The browser shows the page of the service and ends at the redirect address of the application.
//! The user pastes that address here, so no web server and no address of ours is needed. An
//! unfinished sign-in is remembered, because the window may close while the browser is in front.
use crate::{
    kit::{self, text, Fault, View},
    secrets,
};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};
use tokio::sync::Mutex;

const VAULT: &str = "sign-in";
/// Seconds after which an unfinished sign-in has to be started again.
const PATIENCE: i64 = 15 * 60;

pub struct Provider {
    pub service: &'static str,
    pub authorize: &'static str,
    pub token: &'static str,
    pub scope: Option<&'static str>,
    /// The service checks a proof that both requests came from the same program. MyAnimeList
    /// knows only the plain kind, where the proof is the secret itself.
    pub proof: bool,
    pub secret_needed: bool,
    /// Where the user registers an application.
    pub register: (&'static str, &'static str),
}

/// The registered application, from the settings.
struct Client<'a> {
    id: &'a str,
    secret: &'a str,
    redirect: &'a str,
}

/// The settings `clientId`, `clientSecret` and `redirectUrl`.
impl Provider {
    /// The client id alone, for requests that need no sign-in.
    pub fn id<'a>(&self, preferences: &'a Value) -> Result<&'a str, Fault> {
        let (label, url) = self.register;
        match kit::setting(preferences, "clientId") {
            Some(id) if kit::printable(id) => Ok(id),
            Some(_) => Err(Fault::setup("Client ID Not Valid", "The client ID in the extension settings contains characters that cannot be part of it. Paste it again.")),
            None => Err(Fault::setup(
                "Client ID Needed",
                format!("{} answers only registered applications. Register one with the redirect address from the extension settings, then put its client ID into the settings.", self.service),
            )
            .link(label, url)),
        }
    }

    fn client<'a>(&self, preferences: &'a Value) -> Result<Client<'a>, Fault> {
        let id = self.id(preferences)?;
        let secret = kit::setting(preferences, "clientSecret").unwrap_or_default();
        if !secret.is_empty() && !kit::printable(secret) || secret.is_empty() && self.secret_needed {
            let (label, url) = self.register;
            return Err(Fault::setup("Client Secret Needed", "Copy the client secret of your application into the extension settings.").link(label, url));
        }
        let redirect = kit::setting(preferences, "redirectUrl").unwrap_or_default();
        let fits = kit::printable(redirect) && url::Url::parse(redirect).is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some());
        if !fits {
            return Err(Fault::setup("Redirect Address Needed", "Put the redirect address of your application into the extension settings. It starts with https:// or http://."));
        }
        Ok(Client { id, secret, redirect })
    }

    fn ask(&self, fields: &[(&str, &str)], client: &Client) -> Request {
        let mut form = vec![("client_id", client.id)];
        if !client.secret.is_empty() {
            form.push(("client_secret", client.secret));
        }
        form.extend(fields);
        let form = form.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        Request::new(Method::POST, self.token).body(Body::Form(form)).limit(256 * 1024)
    }

    /// Saves the answer of a token request. A service may replace the refresh token on each use,
    /// so this happens before the new access token is used for anything.
    async fn keep(&self, ctx: &ExtensionContext, client: &Client<'_>, answer: &Value, refresh: &str) -> Result<String, Fault> {
        let access = text(answer, "access_token").to_owned();
        if !kit::printable(&access) {
            return Err(Fault::titled("Sign-In Failed", format!("{} sent no usable sign-in. Try again.", self.service)));
        }
        let refresh = if text(answer, "refresh_token").is_empty() { refresh } else { text(answer, "refresh_token") };
        // Some sign-ins have no end; those are used until the service refuses them.
        let until = answer["expires_in"].as_i64().map(|seconds| Utc::now().timestamp() + seconds.clamp(90, 1_000_000_000) - 60);
        secrets::save(ctx, VAULT, json!({"client": client.id, "access": access, "refresh": refresh, "until": until})).await?;
        Ok(access)
    }

    /// A usable token, or `None` when the user has to sign in. `rejected` is one the service refused.
    async fn access(&self, ctx: &ExtensionContext, preferences: &Value, rejected: &str) -> Result<Option<String>, Fault> {
        // A refresh token may work only once, so only one renewal may run.
        static BUSY: Mutex<()> = Mutex::const_new(());
        let _one = BUSY.lock().await;
        // Data that cannot be read any more is replaced by the next sign-in.
        let saved = secrets::load(ctx, VAULT).await.unwrap_or_default();
        let token = text(&saved, "access");
        // A sign-in belongs to the application it was made with.
        if token.is_empty() || kit::setting(preferences, "clientId") != saved["client"].as_str() {
            return Ok(None);
        }
        if token != rejected && saved["until"].as_i64().is_none_or(|until| until > Utc::now().timestamp()) {
            return Ok(Some(token.to_owned()));
        }
        let refresh = text(&saved, "refresh");
        if refresh.is_empty() {
            secrets::remove(ctx, VAULT).await?;
            return Ok(None);
        }
        let client = self.client(preferences)?;
        let reply = self.ask(&[("grant_type", "refresh_token"), ("refresh_token", refresh)], &client).send().await?;
        if matches!(reply.status, 400 | 401) {
            secrets::remove(ctx, VAULT).await?;
            return Ok(None);
        }
        let token = self.keep(ctx, &client, &kit::judge(&reply, self.service)?, refresh).await?;
        Ok(Some(token))
    }

    /// Makes `screen` ask for the sign-in: as a first step, or for the address of the last page.
    pub async fn ask_user(&self, ctx: &ExtensionContext, preferences: &Value, screen: &mut Value) -> Result<(), Fault> {
        self.client(preferences)?;
        let saved = secrets::load(ctx, VAULT).await.unwrap_or_default();
        let begun = saved["begun"].as_i64().is_some_and(|at| (0..PATIENCE).contains(&(Utc::now().timestamp() - at)));
        screen["signin"] = json!(if begun { "code" } else { "start" });
        Ok(())
    }

    pub fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = format!("Sign In to {}", self.service);
        if screen["signin"] != "code" {
            let help = format!(
                "The page of {} opens in your browser and asks whether your application may use your account.\n\nAfterwards the browser goes to the redirect address of the application. Nothing has to answer there: copy the whole address from the address bar, come back to this command and paste it.",
                self.service
            );
            let start = view.action("Open Sign-In Page", "signin-open", Value::Null);
            return (title, kit::detail(&format!("# {}\n\n{help}", ui::escape_markdown(&format!("Sign in to {}", self.service))), vec![], vec![start]));
        }
        let finish = view.submit("Finish Sign-In", "signin-finish", Value::Null);
        let again = view.action("Open Sign-In Page Again", "signin-open", Value::Null);
        let help = format!("Allow access on the page of {}. The browser then goes to your redirect address. Copy that whole address and paste it here, even if the page itself does not load.", self.service);
        let fields = vec![
            kit::describe("Finish the sign-in", &help),
            kit::field("TextField", "codeSecret", "Address", screen, json!(""), json!({"required": true})),
        ];
        (title, kit::form(fields, vec![finish, again]))
    }

    /// Saves a new secret and opens the page of the service.
    pub async fn begin(&self, ctx: &ExtensionContext, preferences: &Value, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client(preferences)?;
        let (state, verifier) = (kit::random_hex(16)?, kit::random_hex(32)?);
        let mut query = vec![("response_type", "code"), ("client_id", client.id), ("redirect_uri", client.redirect), ("state", state.as_str())];
        if let Some(scope) = self.scope {
            query.push(("scope", scope));
        }
        if self.proof {
            query.extend([("code_challenge", verifier.as_str()), ("code_challenge_method", "plain")]);
        }
        let url = kit::address(self.authorize, &query);
        secrets::save(ctx, VAULT, json!({"begun": Utc::now().timestamp(), "state": state, "verifier": verifier})).await?;
        ui::open_url(ctx, &url).await?;
        screen["signin"] = json!("code");
        screen["values"] = Value::Null;
        screen["errors"] = Value::Null;
        Ok(())
    }

    pub async fn finish(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let preferences = &payload["preferences"];
        let client = self.client(preferences)?;
        let begun = secrets::load(ctx, VAULT).await?;
        let code = pasted_code(text(&payload["formValues"], "codeSecret"), text(&begun, "state")).map_err(|error| {
            // The address contains a code, so the form does not show it again.
            kit::invalid(screen, &Value::Null, &[("codeSecret", error)])
        })?;
        let mut fields = vec![("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", client.redirect)];
        if self.proof {
            fields.push(("code_verifier", text(&begun, "verifier")));
        }
        let reply = self.ask(&fields, &client).send().await?;
        if (400..=403).contains(&reply.status) {
            let message = "The address may be too old, or the client ID, the secret or the redirect address in the settings is not the one of your application. Open the sign-in page again.";
            return Err(Fault::titled(&format!("{} Refused the Sign-In", self.service), message));
        }
        self.keep(ctx, &client, &kit::judge(&reply, self.service)?, "").await?;
        screen["signin"] = Value::Null;
        screen["values"] = Value::Null;
        screen["errors"] = Value::Null;
        Ok(())
    }

    pub async fn sign_out(&self, ctx: &ExtensionContext) -> Result<(), String> {
        secrets::remove(ctx, VAULT).await
    }
}

/// The code from the address of the page on which a sign-in ended.
fn pasted_code(raw: &str, state: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.len() > 8000 {
        return Err("This is too long to be the address".into());
    }
    let page = url::Url::parse(raw).map_err(|_| "Paste the whole address of the page you ended up on")?;
    let value = |name: &str| page.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    if state.is_empty() || value("state").as_deref() != Some(state) {
        return Err("This address does not belong to this sign-in. Open the sign-in page again.".into());
    }
    if let Some(error) = value("error") {
        let reason = value("error_description").unwrap_or(error);
        return Err(format!("The sign-in was refused: {}", ui::clean_line(&reason, 200)));
    }
    value("code").filter(|code| !code.is_empty()).ok_or_else(|| "This address contains no code".into())
}

/// Requests in the name of the signed-in user.
pub struct Session<'a> {
    ctx: &'a ExtensionContext,
    provider: &'static Provider,
    preferences: &'a Value,
    token: String,
}

impl<'a> Session<'a> {
    /// `None` when there is no sign-in, or it is no longer accepted.
    pub async fn open(ctx: &'a ExtensionContext, provider: &'static Provider, preferences: &'a Value) -> Result<Option<Self>, Fault> {
        Ok(provider.access(ctx, preferences, "").await?.map(|token| Self { ctx, provider, preferences, token }))
    }

    /// Whether the service did not even look at the request, because of the token.
    fn turned_away(reply: &Reply) -> bool {
        reply.status == 401 || matches!(reply.status, 400 | 403) && reply.json().is_ok_and(|body| matches!(text(&body, "error"), "invalid_token" | "authorization_required"))
    }

    async fn renew(&mut self) -> Result<(), Fault> {
        match self.provider.access(self.ctx, self.preferences, &self.token).await? {
            Some(token) => self.token = token,
            None => {
                let message = format!("{} no longer accepts the saved sign-in. Refresh to sign in again.", self.provider.service);
                return Err(Fault { status: 401, ..Fault::titled("Signed Out", message) });
            }
        }
        Ok(())
    }

    pub async fn read(&mut self, request: impl Fn(&str) -> Request) -> Result<Value, Fault> {
        let mut reply = kit::read(|| request(&self.token)).await?;
        if Self::turned_away(&reply) {
            self.renew().await?;
            reply = kit::read(|| request(&self.token)).await?;
        }
        kit::judge(&reply, self.provider.service)
    }

    /// A change. It is sent again only when the service turned the first one away unread.
    pub async fn change(&mut self, request: impl Fn(&str) -> Request) -> Result<Reply, Fault> {
        let mut reply = request(&self.token).send().await?;
        if Self::turned_away(&reply) {
            self.renew().await?;
            reply = request(&self.token).send().await?;
        }
        if !reply.ok() {
            return Err(kit::refused(reply.status, self.provider.service));
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_address_of_this_sign_in_is_accepted() {
        let read = |raw: &str| pasted_code(raw, "s1");
        assert_eq!(read(" http://localhost/callback?code=a%2Fb&state=s1 "), Ok("a/b".into()));
        assert!(read("http://localhost/?code=a&state=other").unwrap_err().contains("does not belong"));
        assert!(read("http://localhost/?code=a").unwrap_err().contains("does not belong"));
        assert!(read("http://localhost/?error=access_denied&error_description=No%20%F0%9F%91%8B&state=s1").unwrap_err().ends_with("No 👋"));
        assert!(read("http://localhost/?state=s1").unwrap_err().contains("no code"));
        for bad in ["", "abc", "привет"] {
            assert!(read(bad).unwrap_err().contains("whole address"), "{bad}");
        }
        assert!(pasted_code("http://localhost/?code=a&state=", "").is_err());
    }

    #[test]
    fn a_refused_token_is_recognised() {
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        assert!(Session::turned_away(&reply(401, "")));
        assert!(Session::turned_away(&reply(400, "{\"error\":\"invalid_token\"}")));
        assert!(Session::turned_away(&reply(403, "{\"error\":\"authorization_required\"}")));
        assert!(!Session::turned_away(&reply(403, "{\"error\":\"unauthorized\"}")) && !Session::turned_away(&reply(400, "no")));
    }
}
