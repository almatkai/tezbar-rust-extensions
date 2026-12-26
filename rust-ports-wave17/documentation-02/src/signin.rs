//! Signing in to a service with an application that the user has registered there.
//!
//! The browser shows the page of the service and ends at the redirect address of the application.
//! The user pastes that address here, so no web server and no address of ours is needed. An
//! unfinished sign-in is remembered, because the window may close while the browser is in front.
use crate::{
    kit::{self, text, Fault, View},
    secrets,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};
use tokio::sync::Mutex;

const VAULT: &str = "sign-in";
/// Seconds after which an unfinished sign-in has to be started again.
const PATIENCE: i64 = 15 * 60;

pub type Pairs = &'static [(&'static str, &'static str)];

pub struct Provider {
    pub service: &'static str,
    pub authorize: &'static str,
    pub token: &'static str,
    /// What the page needs besides the client id, the redirect address and the state.
    pub asks: Pairs,
    /// What marks a request that brings the code, and one that renews the sign-in.
    pub first: Pairs,
    pub renewal: Pairs,
    /// Names of the settings with the client id and its secret.
    pub id: &'static str,
    pub secret: &'static str,
    /// The setting that names the program behind the sign-in, which the token is made for. Such
    /// a token comes only with a renewal and is called `id_token`.
    pub audience: Option<&'static str>,
    pub redirect: Redirect,
    /// The service checks a proof that both requests came from the same program (PKCE).
    pub proof: bool,
    /// The service documents that it sends `state` back.
    pub returns_state: bool,
    /// Where the user registers an application.
    pub register: (&'static str, &'static str),
}

pub enum Redirect {
    /// The same for every application.
    Fixed(&'static str),
    /// Name of the setting that holds it.
    Setting(&'static str),
}

/// The registered application, from the settings.
struct Client<'a> {
    id: &'a str,
    secret: &'a str,
    redirect: &'a str,
    audience: &'a str,
}

fn proof(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Provider {
    fn client<'a>(&self, preferences: &'a Value) -> Result<Client<'a>, Fault> {
        let (label, url) = self.register;
        let part = |name: &str, what: &str| {
            kit::setting(preferences, name).filter(|value| kit::printable(value)).ok_or_else(|| {
                let message = format!("{} answers only registered applications. Register one of your own and copy its {what} into the extension settings.", self.service);
                Fault::setup(&format!("{what} Needed"), message).link(label, url)
            })
        };
        let redirect = match self.redirect {
            Redirect::Fixed(address) => address,
            Redirect::Setting(name) => kit::setting(preferences, name).unwrap_or_default(),
        };
        let client = Client {
            id: part(self.id, "Client ID")?,
            secret: part(self.secret, "Client Secret")?,
            redirect,
            audience: self.audience.map_or(Ok(""), |name| part(name, "Audience"))?,
        };
        let fits = kit::printable(redirect) && url::Url::parse(redirect).is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some());
        if !fits {
            return Err(Fault::setup("Redirect Address Needed", "Put the redirect address of your application into the extension settings. It starts with https:// or http://."));
        }
        Ok(client)
    }

    fn ask(&self, kind: Pairs, fields: &[(&str, &str)], client: &Client) -> Request {
        let mut form = vec![("client_id", client.id), ("client_secret", client.secret)];
        form.extend(kind);
        form.extend(fields);
        if !client.audience.is_empty() {
            form.push(("audience", client.audience));
        }
        let form = form.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        Request::new(Method::POST, self.token).body(Body::Form(form)).limit(256 * 1024)
    }

    /// Saves the answer of a token request. A service may replace the refresh token on each use,
    /// so this happens before the new token is used for anything.
    async fn keep(&self, ctx: &ExtensionContext, client: &Client<'_>, answer: &Value, refresh: &str) -> Result<String, Fault> {
        let refresh = if text(answer, "refresh_token").is_empty() { refresh } else { text(answer, "refresh_token") };
        let token = text(answer, if self.audience.is_some() { "id_token" } else { "access_token" }).to_owned();
        if !kit::printable(&token) || self.audience.is_some() && refresh.is_empty() {
            return Err(Fault::titled("Sign-In Failed", format!("{} sent no usable sign-in. Try again.", self.service)));
        }
        // Some sign-ins have no end; those are used until the service refuses them.
        let until = answer["expires_in"].as_i64().map(|seconds| Utc::now().timestamp() + seconds.clamp(90, 1_000_000_000) - 60);
        let saved = json!({"client": client.id, "audience": client.audience, "token": token, "refresh": refresh, "until": until});
        secrets::save(ctx, VAULT, saved).await?;
        Ok(token)
    }

    /// A usable token, or `None` when the user has to sign in. `rejected` is one the service refused.
    pub async fn token(&self, ctx: &ExtensionContext, preferences: &Value, rejected: &str) -> Result<Option<String>, Fault> {
        // A refresh token may work only once, so only one renewal may run.
        static BUSY: Mutex<()> = Mutex::const_new(());
        let _one = BUSY.lock().await;
        let client = self.client(preferences)?;
        // Data that cannot be read any more is replaced by the next sign-in.
        let saved = secrets::load(ctx, VAULT).await.unwrap_or_default();
        let token = text(&saved, "token");
        // A sign-in belongs to the application it was made with.
        if token.is_empty() || saved["client"] != client.id || saved["audience"] != client.audience {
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
        let reply = self.ask(self.renewal, &[("refresh_token", refresh)], &client).send().await?;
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

    /// The page for a screen on which `signin` is set.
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

    /// The two steps of the sign-in. `None` when the verb is not one of them, otherwise whether
    /// the user is signed in now.
    pub async fn act(&self, ctx: &ExtensionContext, verb: &str, payload: &Value, screen: &mut Value) -> Result<Option<bool>, Fault> {
        match verb {
            "signin-open" => self.begin(ctx, &payload["preferences"], screen).await.map(|()| Some(false)),
            "signin-finish" => self.finish(ctx, payload, screen).await.map(|()| Some(true)),
            _ => Ok(None),
        }
    }

    /// Saves a new secret and opens the page of the service.
    async fn begin(&self, ctx: &ExtensionContext, preferences: &Value, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client(preferences)?;
        let (state, verifier) = (kit::random_hex(16)?, kit::random_hex(32)?);
        let challenge = proof(&verifier);
        let mut query = vec![("client_id", client.id), ("redirect_uri", client.redirect), ("state", state.as_str())];
        query.extend(self.asks);
        if self.proof {
            query.extend([("code_challenge", challenge.as_str()), ("code_challenge_method", "S256")]);
        }
        let url = kit::address(self.authorize, &query);
        secrets::save(ctx, VAULT, json!({"begun": Utc::now().timestamp(), "state": state, "verifier": verifier})).await?;
        ui::open_url(ctx, &url).await?;
        screen["signin"] = json!("code");
        screen["values"] = Value::Null;
        screen["errors"] = Value::Null;
        Ok(())
    }

    async fn finish(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client(&payload["preferences"])?;
        let begun = secrets::load(ctx, VAULT).await?;
        let code = pasted_code(text(&payload["formValues"], "codeSecret"), text(&begun, "state"), self.returns_state).map_err(|error| {
            // The address contains a code, so the form does not show it again.
            kit::invalid(screen, &Value::Null, &[("codeSecret", error)])
        })?;
        let mut fields = vec![("code", code.as_str()), ("redirect_uri", client.redirect)];
        if self.proof {
            fields.push(("code_verifier", text(&begun, "verifier")));
        }
        let reply = self.ask(self.first, &fields, &client).send().await?;
        if (400..=403).contains(&reply.status) {
            let message = "The address may be too old, or the client ID, the secret or the redirect address in the settings is not the one of your application. Open the sign-in page again.";
            return Err(Fault::titled(&format!("{} Refused the Sign-In", self.service), message));
        }
        let mut answer = kit::judge(&reply, self.service)?;
        if self.audience.is_some() && answer.is_object() {
            // This one is for the application itself. The first use brings the right one.
            answer["expires_in"] = json!(0);
        }
        self.keep(ctx, &client, &answer, "").await?;
        if self.audience.is_some() {
            self.token(ctx, &payload["preferences"], text(&answer, "id_token")).await?;
        }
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
fn pasted_code(raw: &str, state: &str, returns_state: bool) -> Result<String, String> {
    let raw = raw.trim();
    if raw.len() > 8000 {
        return Err("This is too long to be the address".into());
    }
    let page = url::Url::parse(raw).map_err(|_| "Paste the whole address of the page you ended up on")?;
    let value = |name: &str| page.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    let known = match value("state") {
        Some(found) => found == state,
        None => !returns_state,
    };
    if state.is_empty() || !known {
        return Err("This address does not belong to this sign-in. Open the sign-in page again.".into());
    }
    if let Some(error) = value("error") {
        let reason = value("error_description").unwrap_or(error);
        return Err(format!("The sign-in was refused: {}", ui::clean_line(&reason, 200)));
    }
    value("code").filter(|code| !code.is_empty()).ok_or_else(|| "This address contains no code".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_address_of_this_sign_in_is_accepted() {
        let read = |raw: &str| pasted_code(raw, "s1", true);
        assert_eq!(read(" http://localhost/callback?code=a%2Fb&state=s1 "), Ok("a/b".into()));
        assert!(read("http://localhost/?code=a&state=other").unwrap_err().contains("does not belong"));
        assert!(read("http://localhost/?code=a").unwrap_err().contains("does not belong"));
        assert!(read("http://localhost/?error=access_denied&error_description=No%20%F0%9F%91%8B&state=s1").unwrap_err().ends_with("No 👋"));
        assert!(read("http://localhost/?state=s1").unwrap_err().contains("no code"));
        for bad in ["", "abc", "привет"] {
            assert!(read(bad).unwrap_err().contains("whole address"), "{bad}");
        }
        assert!(pasted_code("http://localhost/?code=a&state=", "", true).is_err());
        assert_eq!(pasted_code("http://localhost/?code=a", "s1", false), Ok("a".into()));
        assert!(pasted_code("http://localhost/?code=a&state=s2", "s1", false).is_err());
        assert!(pasted_code("http://localhost/?code=a", "", false).is_err());
    }

    #[test]
    fn the_proof_follows_the_standard() {
        // The example of RFC 7636.
        assert_eq!(proof("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }
}
