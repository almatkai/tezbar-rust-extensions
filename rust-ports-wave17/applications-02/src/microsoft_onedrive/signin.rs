//! Signing in to Microsoft with a code that the user enters on Microsoft's own page. The tokens
//! are kept in the encrypted store and never leave this file except inside a request header.
use crate::{
    kit::{self, text, Fault},
    secrets,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// The application ID used when the user entered none. Empty: Tezbar has no registration of its own
/// yet, so every user needs one. An ID is public, not a secret.
const CLIENT: &str = "";
const SERVICE: &str = "https://login.microsoftonline.com/common/oauth2/v2.0";
pub const SCOPE: &str = "User.Read Files.ReadWrite.All Sites.Read.All offline_access";
const STORE: &str = "signin";
/// The settings that are not secret: chosen drive, sorting, application ID.
pub const SETTINGS: &str = "onedrive";

/// One at a time: two commands must not renew the same sign-in at once.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub enum Access {
    /// No application to sign in with.
    Setup,
    Ready(String),
    /// Not signed in, and why if there is a reason.
    Nobody(String),
    /// The code to enter and where.
    Waiting(Value),
}

fn is_guid(raw: &str) -> bool {
    let parts: Vec<&str> = raw.split('-').collect();
    parts.len() == 5 && parts.iter().zip([8, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub async fn client(ctx: &ExtensionContext) -> Option<String> {
    let saved = sdk::read_store(ctx, SETTINGS).await.unwrap_or_default();
    let own = Some(text(&saved, "client")).filter(|id| is_guid(id));
    own.or(Some(CLIENT).filter(|id| is_guid(id))).map(str::to_owned)
}

/// Uses another application from now on. An empty text goes back to the default one, if there is one.
pub async fn use_client(ctx: &ExtensionContext, raw: &str) -> Result<(), Fault> {
    let id = raw.trim().to_lowercase();
    if !is_guid(&id) && !(id.is_empty() && is_guid(CLIENT)) {
        return Err(Fault::titled("Check the Form", "An application ID looks like 00000000-0000-0000-0000-000000000000."));
    }
    sdk::update_store(ctx, SETTINGS, move |store| {
        store["client"] = json!(id);
        Ok(())
    })
    .await?;
    forget(ctx).await
}

pub async fn forget(ctx: &ExtensionContext) -> Result<(), Fault> {
    let _turn = TURN.lock().await;
    Ok(secrets::remove(ctx, STORE).await?)
}

async fn save(ctx: &ExtensionContext, value: Value) -> Result<(), String> {
    secrets::update(ctx, STORE, move |saved| {
        *saved = value;
        Ok(())
    })
    .await
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn ask(path: &str, fields: &[(&str, &str)]) -> web::Request {
    let form = fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
    web::Request::new(reqwest::Method::POST, format!("{SERVICE}/{path}")).body(web::Body::Form(form))
}

/// The tokens of a good answer, ready to be saved.
fn tokens(client: &str, answer: &Value, now: i64, old_refresh: &str) -> Option<Value> {
    let access = answer["access_token"].as_str().filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic()))?;
    let lasts = answer["expires_in"].as_i64().unwrap_or(3600).clamp(0, 86_400);
    let refresh = answer["refresh_token"].as_str().unwrap_or(old_refresh);
    Some(json!({"client": client, "access": access, "expires": now.saturating_add(lasts), "refresh": refresh}))
}

/// Why Microsoft did not let the user in.
fn refusal(answer: &Value) -> String {
    let why = text(answer, "error_description");
    match text(answer, "error") {
        "expired_token" => "The code has expired.".into(),
        "authorization_declined" | "access_denied" => "The sign-in was declined.".into(),
        _ if why.contains("AADSTS7000218") => "The app registration asks for a secret. In the Azure Portal open Authentication and allow public client flows.".into(),
        // The first one is what the address for all accounts says about an ID that does not exist.
        _ if why.contains("AADSTS50059") || why.contains("AADSTS700016") => "Microsoft does not know this application ID. Check it, and that the app registration still exists.".into(),
        _ if why.contains("AADSTS50194") => "The app registration is only for accounts of one organization. In the Azure Portal open Authentication and choose any organization and personal Microsoft accounts.".into(),
        _ if why.contains("AADSTS65001") || why.contains("AADSTS90094") => "Your organization has to approve this application first. Ask its administrator.".into(),
        "" => "Microsoft gave an answer that makes no sense.".into(),
        code if why.is_empty() => format!("Microsoft refused the sign-in: {}", ui::clean_line(code, 100)),
        _ => ui::clean_line(why.lines().next().unwrap_or_default(), 300),
    }
}

/// The state of the sign-in. `poll`: ask Microsoft whether the code was entered by now.
/// `renew`: the present token was refused, so get another one.
pub async fn access(ctx: &ExtensionContext, poll: bool, renew: bool) -> Result<Access, Fault> {
    let _turn = TURN.lock().await;
    let Some(client) = client(ctx).await else { return Ok(Access::Setup) };
    let mut saved = secrets::load(ctx, STORE).await?;
    if saved["client"] != client.as_str() {
        return Ok(Access::Nobody(String::new()));
    }
    let left = |value: &Value| value["expires"].as_i64().unwrap_or(0).saturating_sub(now());
    if !renew && saved["access"].is_string() && left(&saved) > 60 {
        return Ok(Access::Ready(text(&saved, "access").into()));
    }
    let refresh = text(&saved, "refresh").to_owned();
    if !refresh.is_empty() {
        let fields = [("client_id", client.as_str()), ("grant_type", "refresh_token"), ("refresh_token", &refresh), ("scope", SCOPE)];
        let reply = ask("token", &fields).send().await?;
        if reply.status == 429 || reply.status >= 500 {
            return Err(kit::refused(reply.status, "Microsoft"));
        }
        if let Some(fresh) = tokens(&client, &reply.json()?, now(), &refresh) {
            let access = text(&fresh, "access").to_owned();
            save(ctx, fresh).await?;
            return Ok(Access::Ready(access));
        }
        secrets::remove(ctx, STORE).await?;
        return Ok(Access::Nobody("The last sign-in has ended.".into()));
    }
    let pending = saved["pending"].clone();
    if !pending.is_object() {
        return Ok(Access::Nobody(String::new()));
    }
    if left(&pending) <= 0 {
        secrets::remove(ctx, STORE).await?;
        return Ok(Access::Nobody("The code has expired.".into()));
    }
    let waiting = Access::Waiting(json!({"code": pending["code"], "url": pending["url"]}));
    if !poll {
        return Ok(waiting);
    }
    // Asked to slow down, this skips every other turn.
    if pending["skip"] == true {
        saved["pending"]["skip"] = json!(false);
        save(ctx, saved).await?;
        return Ok(waiting);
    }
    let fields = [("client_id", client.as_str()), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"), ("device_code", text(&pending, "secret"))];
    let Ok(reply) = ask("token", &fields).send().await else { return Ok(waiting) };
    let Ok(answer) = reply.json() else { return Ok(waiting) };
    if let Some(fresh) = tokens(&client, &answer, now(), "") {
        let access = text(&fresh, "access").to_owned();
        save(ctx, fresh).await?;
        return Ok(Access::Ready(access));
    }
    match text(&answer, "error") {
        "authorization_pending" => {}
        "slow_down" => {
            saved["pending"]["skip"] = json!(true);
            save(ctx, saved).await?;
        }
        _ => {
            secrets::remove(ctx, STORE).await?;
            return Ok(Access::Nobody(refusal(&answer)));
        }
    }
    Ok(waiting)
}

pub async fn start(ctx: &ExtensionContext) -> Result<(), Fault> {
    let _turn = TURN.lock().await;
    let client = client(ctx).await.ok_or_else(|| Fault::titled("Sign-In Did Not Start", "Enter the ID of your app registration first."))?;
    let reply = ask("devicecode", &[("client_id", &client), ("scope", SCOPE)]).send().await?;
    if reply.status == 429 || reply.status >= 500 {
        return Err(kit::refused(reply.status, "Microsoft"));
    }
    let answer = reply.json()?;
    let (secret, code) = (text(&answer, "device_code"), ui::clean_line(text(&answer, "user_code"), 40));
    let url = web::safe_link(text(&answer, "verification_uri")).filter(|url| url.starts_with("https://"));
    let Some(url) = url.filter(|_| !secret.is_empty() && !code.is_empty()) else {
        return Err(Fault::titled("Sign-In Did Not Start", refusal(&answer)));
    };
    let expires = now().saturating_add(answer["expires_in"].as_i64().unwrap_or(900).clamp(60, 3600));
    save(ctx, json!({"client": client, "pending": {"secret": secret, "code": code, "url": url, "expires": expires}})).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_tokens_or_reasons() {
        let good = tokens("c", &json!({"access_token": "abc", "expires_in": 10}), 100, "old").unwrap();
        assert_eq!(good, json!({"client": "c", "access": "abc", "expires": 110, "refresh": "old"}));
        for bad in [json!({}), json!({"access_token": ""}), json!({"access_token": "a\nb"}), json!({"access_token": "ключ"}), json!(null)] {
            assert_eq!(tokens("c", &bad, 0, ""), None);
        }
        assert!(refusal(&json!({"error": "expired_token"})).contains("expired"));
        assert!(refusal(&json!({"error": "invalid_client", "error_description": "AADSTS7000218: x"})).contains("public client"));
        for (code, said) in [("50059", "does not know"), ("700016", "does not know"), ("50194", "one organization")] {
            assert!(refusal(&json!({"error": "x", "error_description": format!("AADSTS{code}: x")})).contains(said), "{code}");
        }
        assert_eq!(refusal(&json!({"error": "x", "error_description": "First\r\nTrace ID: 1"})), "First");
        assert!(refusal(&json!([])).contains("no sense"));
    }

    #[test]
    fn application_ids_are_checked() {
        assert!(is_guid("11111111-2222-3333-4444-555555555555"));
        for bad in ["", "11111111-2222-3333-4444", "яяяяяяяя-2222-3333-4444-555555555555", "11111111-2222-3333-4444-55555555555g"] {
            assert!(!is_guid(bad), "{bad}");
        }
        assert!(is_guid(CLIENT) || CLIENT == "", "a default is complete or absent");
    }
}
