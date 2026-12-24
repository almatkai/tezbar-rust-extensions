//! An OAuth sign-in kept in the protected store: `access`, `refresh` and `until`, next to whatever
//! else an extension needs to renew it.
use crate::{
    kit::{self, text, Fault},
    secrets,
};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::Request;
use tokio::sync::Mutex;

/// Where a sign-in is kept and how it is renewed.
#[derive(Clone, Copy)]
pub struct Account {
    pub vault: &'static str,
    pub service: &'static str,
    /// The request that turns the saved sign-in into a new one.
    pub renew: fn(&Value) -> Request,
}

pub struct Session<'a> {
    ctx: &'a ExtensionContext,
    account: Account,
    pub token: String,
    pub saved: Value,
}

/// Saves the answer of a token request. Services replace the refresh token on each use, so this
/// happens before the new access token is used for anything.
pub async fn keep(ctx: &ExtensionContext, account: Account, answer: &Value) -> Result<String, Fault> {
    let access = text(answer, "access_token").to_owned();
    if access.is_empty() {
        return Err(Fault::titled("Sign-In Failed", format!("{} sent no access token. Try again.", account.service)));
    }
    let refresh = text(answer, "refresh_token").to_owned();
    let lifetime = kit::number(&answer["expires_in"]).unwrap_or(3600.0).clamp(90.0, 1e9) as i64;
    let kept = access.clone();
    secrets::update(ctx, account.vault, move |saved| {
        saved["access"] = json!(kept);
        saved["until"] = json!(Utc::now().timestamp() + lifetime - 60);
        if !refresh.is_empty() {
            saved["refresh"] = json!(refresh);
        }
        Ok(())
    })
    .await?;
    Ok(access)
}

/// Forgets the tokens and keeps the rest.
pub async fn forget(ctx: &ExtensionContext, account: Account) -> Result<(), String> {
    secrets::update(ctx, account.vault, |saved| {
        for name in ["access", "refresh", "until"] {
            saved[name] = Value::Null;
        }
        Ok(())
    })
    .await
}

/// A usable token, or `None` when the user has to sign in. `rejected` is one the service refused.
async fn access(ctx: &ExtensionContext, account: Account, rejected: &str) -> Result<Option<(String, Value)>, Fault> {
    // A refresh token works once, so only one renewal may run.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let saved = secrets::load(ctx, account.vault).await?;
    let token = text(&saved, "access").to_owned();
    if !token.is_empty() && token != rejected && saved["until"].as_i64().is_some_and(|until| until > Utc::now().timestamp()) {
        return Ok(Some((token, saved)));
    }
    if text(&saved, "refresh").is_empty() {
        return Ok(None);
    }
    let reply = (account.renew)(&saved).send().await?;
    if matches!(reply.status, 400 | 401) {
        let error = reply.json().map(|body| text(&body, "error").to_lowercase()).unwrap_or_default();
        if ["", "invalid_grant", "invalid_token", "login_required", "unauthorized", "unauthorized_client"].contains(&error.as_str()) {
            forget(ctx, account).await?;
            return Ok(None);
        }
        return Err(Fault::titled("Sign-In Not Renewed", format!("{} refused to renew the sign-in. Try again later.", account.service)));
    }
    let token = keep(ctx, account, &kit::judge(reply, account.service)?).await?;
    Ok(Some((token, saved)))
}

impl<'a> Session<'a> {
    /// `None` when there is no sign-in, or it is no longer accepted.
    pub async fn open(ctx: &'a ExtensionContext, account: Account) -> Result<Option<Self>, Fault> {
        Ok(access(ctx, account, "").await?.map(|(token, saved)| Self { ctx, account, token, saved }))
    }

    /// A read. When the token is refused, the sign-in is renewed and the read repeated once.
    pub async fn read(&mut self, request: impl Fn(&str) -> Request) -> Result<Value, Fault> {
        let reply = kit::read(|| request(&self.token)).await?;
        if reply.status != 401 {
            return kit::judge(reply, self.account.service);
        }
        let Some((token, saved)) = access(self.ctx, self.account, &self.token).await? else {
            return Err(Fault::titled("Signed Out", format!("{} no longer accepts the saved sign-in. Refresh to sign in again.", self.account.service)));
        };
        (self.token, self.saved) = (token, saved);
        kit::judge(kit::read(|| request(&self.token)).await?, self.account.service)
    }
}
