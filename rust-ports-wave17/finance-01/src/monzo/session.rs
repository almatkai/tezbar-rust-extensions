//! Signing in to Monzo with the user's own client from Monzo's developer portal.
//!
//! The browser ends at an address on this computer where nothing listens. The user pastes that
//! address here, so the sign-in passes through no server but Monzo's.
use crate::{kit::{self, text, Fault}, secrets};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};
use tokio::sync::Mutex;

pub const API: &str = "https://api.monzo.com";
pub const REDIRECT: &str = "http://localhost/tezbar-monzo";
const AUTHORIZE: &str = "https://auth.monzo.com/";
const VAULT: &str = "sign-in";

/// The client from the settings.
pub struct Client {
    pub id: String,
    pub secret: String,
}

impl Client {
    pub fn new(preferences: &Value) -> Self {
        let read = |name: &str| text(preferences, name).trim().to_owned();
        Self { id: read("oauthClientId"), secret: read("oauthClientSecret") }
    }

    pub fn ready(&self) -> bool {
        !self.id.is_empty() && !self.secret.is_empty()
    }

    fn token(&self, fields: &[(&str, &str)]) -> Request {
        let own = [("client_id", self.id.as_str()), ("client_secret", self.secret.as_str())];
        let form = own.iter().chain(fields).map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        Request::new(Method::POST, format!("{API}/oauth2/token")).body(Body::Form(form))
    }

    /// Where the browser goes, and the mark that has to come back.
    pub fn page(&self) -> Result<(String, String), String> {
        let mark = kit::random_hex(16)?;
        let query = [("client_id", self.id.as_str()), ("redirect_uri", REDIRECT), ("response_type", "code"), ("state", mark.as_str())];
        Ok((kit::address(AUTHORIZE, &query), mark))
    }

    /// Exchanges what the user pasted for a sign-in.
    pub async fn finish(&self, ctx: &ExtensionContext, code: &str) -> Result<(), Fault> {
        let reply = self.token(&[("grant_type", "authorization_code"), ("redirect_uri", REDIRECT), ("code", code)]).send().await?;
        if (400..=403).contains(&reply.status) {
            return Err(Fault::titled("Monzo Refused the Sign-In", "The code may have expired, or the client ID, the secret or the redirect address of the client is wrong. Go back and open the sign-in page again."));
        }
        // A damaged file must not stand in the way of a new sign-in.
        secrets::remove(ctx, VAULT).await?;
        self.keep(ctx, &kit::judge(reply, "Monzo")?).await.map(|_| ())
    }

    /// Saves an answer of the token address. Monzo's refresh tokens work once, so this happens
    /// before the new access token is used.
    async fn keep(&self, ctx: &ExtensionContext, answer: &Value) -> Result<String, Fault> {
        let access = text(answer, "access_token").to_owned();
        if access.is_empty() {
            return Err(Fault::titled("Sign-In Failed", "Monzo sent no access token. Try again."));
        }
        let lifetime = answer["expires_in"].as_i64().unwrap_or(3600).clamp(90, 100_000_000);
        let saved = json!({"client": self.id, "access": access, "refresh": answer["refresh_token"], "until": Utc::now().timestamp().saturating_add(lifetime - 60)});
        secrets::update(ctx, VAULT, move |vault| {
            *vault = saved;
            Ok(())
        })
        .await?;
        Ok(access)
    }

    /// A usable token, or `None` when the user has to sign in. `rejected` is one Monzo refused.
    async fn access(&self, ctx: &ExtensionContext, rejected: &str) -> Result<Option<String>, Fault> {
        static BUSY: Mutex<()> = Mutex::const_new(());
        let _one = BUSY.lock().await;
        let saved = secrets::load(ctx, VAULT).await?;
        if text(&saved, "client") != self.id {
            return Ok(None);
        }
        let token = text(&saved, "access");
        if !token.is_empty() && token != rejected && saved["until"].as_i64().is_some_and(|until| until > Utc::now().timestamp()) {
            return Ok(Some(token.to_owned()));
        }
        let refresh = text(&saved, "refresh");
        if refresh.is_empty() {
            return Ok(None);
        }
        let reply = self.token(&[("grant_type", "refresh_token"), ("refresh_token", refresh)]).send().await?;
        if (400..=403).contains(&reply.status) {
            sign_out(ctx).await?;
            return Ok(None);
        }
        self.keep(ctx, &kit::judge(reply, "Monzo")?).await.map(Some)
    }
}

pub async fn sign_out(ctx: &ExtensionContext) -> Result<(), String> {
    secrets::remove(ctx, VAULT).await
}

pub struct Session<'a> {
    ctx: &'a ExtensionContext,
    client: &'a Client,
    token: String,
}

impl<'a> Session<'a> {
    pub async fn open(ctx: &'a ExtensionContext, client: &'a Client) -> Result<Option<Self>, Fault> {
        Ok(client.access(ctx, "").await?.map(|token| Self { ctx, client, token }))
    }

    /// A read. When the token is refused, the sign-in is renewed and the read repeated once.
    pub async fn read(&mut self, path: &str) -> Result<Value, Fault> {
        let request = |token: &str| Request::get(format!("{API}{path}")).bearer(token);
        let reply = kit::read(|| request(&self.token)).await?;
        if reply.status != 401 {
            return judge(reply);
        }
        self.token = self.client.access(self.ctx, &self.token).await?.ok_or_else(signed_out)?;
        judge(kit::read(|| request(&self.token)).await?)
    }

    /// Reads several things at once with the same token.
    pub async fn read_all(&self, paths: Vec<String>) -> Vec<Result<Value, Fault>> {
        let token = self.token.clone();
        kit::fan_out(paths, 4, move |path| {
            let token = token.clone();
            async move { judge(kit::read(|| Request::get(format!("{API}{path}")).bearer(&token)).await?) }
        })
        .await
    }

    /// A change, sent once.
    pub async fn put(&self, path: &str, fields: Vec<(String, String)>) -> Result<Value, Fault> {
        let request = Request::new(Method::PUT, format!("{API}{path}")).bearer(&self.token).body(Body::Form(fields));
        judge(kit::write(request).await?)
    }
}

fn signed_out() -> Fault {
    Fault::titled("Signed Out", "Monzo no longer accepts the saved sign-in. Refresh to sign in again.")
}

fn judge(reply: Reply) -> Result<Value, Fault> {
    match reply.status {
        401 => Err(signed_out()),
        403 => Err(Fault::titled("Allow Access in the Monzo App", "Open the Monzo app on your phone and approve the request for access to your account. Then refresh.")),
        400 | 409 | 422 => {
            let said = reply.json().map(|answer| ui::clean_line(text(&answer, "message"), 300)).unwrap_or_default();
            Err(Fault::titled("Monzo Refused This", if said.is_empty() { "Monzo gave no reason. Nothing was changed.".into() } else { said }))
        }
        _ => kit::judge(reply, "Monzo"),
    }
}

/// The code from the pasted address of the last page, or the code alone.
pub fn pasted_code(raw: &str, mark: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.len() > 8000 {
        return Err("This is too long to be a code".into());
    }
    let Ok(page) = url::Url::parse(raw) else {
        let valid = !raw.is_empty() && raw.chars().all(|c| !c.is_whitespace() && !c.is_control());
        return if valid { Ok(raw.to_owned()) } else { Err("Paste the address of the page you ended up on".into()) };
    };
    let value = |name: &str| page.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    if let Some(error) = value("error") {
        let reason = value("error_description").unwrap_or(error);
        return Err(format!("The sign-in was refused: {}", ui::clean_line(&reason, 200)));
    }
    if value("state").as_deref() != Some(mark) {
        return Err("This address belongs to another sign-in. Open the sign-in page again.".into());
    }
    value("code").filter(|code| !code.is_empty()).ok_or_else(|| "This address contains no code".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_found_in_what_was_pasted() {
        assert_eq!(pasted_code(" abc-1 ", "s"), Ok("abc-1".into()));
        assert_eq!(pasted_code("http://localhost/tezbar-monzo?code=x%2Fy&state=s", "s"), Ok("x/y".into()));
        for bad in ["", "two words", "https://a.example/?code=x&state=other", "https://a.example/?code=x", "https://a.example/?state=s", "https://a.example/?code=&state=s"] {
            assert!(pasted_code(bad, "s").is_err(), "{bad}");
        }
        assert!(pasted_code("https://a.example/?error=no&error_description=Не%20сегодня", "s").unwrap_err().ends_with("Не сегодня"));
    }

    #[test]
    fn the_sign_in_page_names_the_users_client() {
        let client = Client::new(&json!({"oauthClientId": " oauth2client_1 ", "oauthClientSecret": "s+cret="}));
        let (url, mark) = client.page().unwrap();
        assert!(url.starts_with("https://auth.monzo.com/?client_id=oauth2client_1&redirect_uri=http%3A%2F%2Flocalhost%2Ftezbar-monzo") && url.ends_with(&mark) && !url.contains("cret"));
        assert!(client.ready() && !Client::new(&json!(null)).ready());
    }
}
