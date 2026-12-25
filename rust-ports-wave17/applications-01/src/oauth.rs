//! Signing in with the user's own application at a service, as a public client with a proof (PKCE).
//!
//! The browser opens the service's page and ends at the redirect address of that application. The
//! user pastes that address here, so no web server and no address of ours is needed.
use crate::{
    kit::{self, text, After, Fault, Page, View},
    secrets,
    tokens::{self, Account},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};

pub struct Provider {
    pub account: Account,
    pub authorize: String,
    pub token: String,
    pub scope: &'static str,
    pub redirect: &'static str,
    /// What the renewal needs, such as the client id.
    pub kept: Value,
    pub client: String,
    /// Explains a refused sign-in from the description the service gave.
    pub explain: fn(&str) -> String,
}

/// A form post to a token address.
pub fn token_request(url: &str, fields: &[(&str, &str)]) -> Request {
    let form = fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
    Request::new(Method::POST, url).body(Body::Form(form))
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Saves the proof and opens the page of the service.
pub async fn begin(ctx: &ExtensionContext, provider: &Provider) -> Result<After, Fault> {
    let (state, verifier) = (kit::random_hex(16)?, kit::random_hex(32)?);
    let proof = challenge(&verifier);
    let query = [
        ("client_id", provider.client.as_str()),
        ("response_type", "code"),
        ("response_mode", "query"),
        ("redirect_uri", provider.redirect),
        ("scope", provider.scope),
        ("state", state.as_str()),
        ("code_challenge", proof.as_str()),
        ("code_challenge_method", "S256"),
    ];
    let url = kit::address(&provider.authorize, &query);
    let mut saved = provider.kept.clone();
    saved["verifier"] = json!(verifier);
    secrets::update(ctx, provider.account.vault, move |vault| {
        *vault = saved;
        Ok(())
    })
    .await?;
    ui::open_url(ctx, &url).await?;
    Ok(After::Push(json!({"kind": "code", "state": state, "url": url})))
}

/// The screen on which the address of the last page is pasted.
pub fn code_form(service: &str, screen: &Value, view: &mut View) -> Page {
    let connect = view.submit("Connect", "connect", Value::Null);
    let again = view.action("Open Sign-In Page Again", "open", text(screen, "url"));
    let help = format!("Allow access on the {service} page. The browser then goes to the redirect address. Copy that whole address and paste it here, even if the page itself does not load or asks to open another app.");
    let fields = vec![
        kit::describe("Finish the Sign-In", &help),
        kit::field("TextField", "codeSecret", "Address or Code", screen, json!(""), json!({"required": true})),
    ];
    Page::new("Finish the Sign-In", kit::form(fields, vec![connect, again]))
}

pub async fn finish(ctx: &ExtensionContext, provider: &Provider, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let code = kit::pasted_code(text(&payload["formValues"], "codeSecret"), text(screen, "state"))
        .map_err(|error| kit::invalid(screen, payload, &[("codeSecret", error)]))?;
    let service = provider.account.service;
    let app = secrets::load(ctx, provider.account.vault).await?;
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("client_id", provider.client.as_str()),
        ("redirect_uri", provider.redirect),
        ("scope", provider.scope),
        ("code_verifier", text(&app, "verifier")),
    ];
    let reply = token_request(&provider.token, &fields).send().await?;
    if (400..=403).contains(&reply.status) {
        let answer = reply.json().unwrap_or_default();
        return Err(Fault::titled(&format!("{service} Refused the Sign-In"), (provider.explain)(text(&answer, "error_description"))));
    }
    tokens::keep(ctx, provider.account, &kit::judge(reply, service)?).await?;
    Ok(After::Done(format!("{service} Connected"), String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proof_follows_the_standard() {
        // The example of RFC 7636.
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }
}
