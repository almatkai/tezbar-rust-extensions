//! Signing in with the user's own application at a service.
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
    pub authorize: &'static str,
    pub token: &'static str,
    pub scope: &'static str,
    /// The service checks a proof that both requests came from the same program.
    pub proof: bool,
}

/// The registered application.
pub struct Client {
    pub id: String,
    pub secret: String,
    pub redirect: String,
}

/// A form post to a token address.
pub fn token_request(url: &str, fields: &[(&str, &str)]) -> Request {
    let form = fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
    Request::new(Method::POST, url).body(Body::Form(form))
}

pub fn renewal(url: &str, saved: &Value, extra: &[(&str, &str)]) -> Request {
    let mut fields = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", text(saved, "refresh")),
        ("client_id", text(saved, "client")),
        ("client_secret", text(saved, "secret")),
    ];
    fields.extend(extra);
    token_request(url, &fields)
}

/// Whether a value looks like a client id or secret.
pub fn printable(value: &str) -> bool {
    !value.is_empty() && value.len() <= 1000 && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

pub fn redirect_fits(raw: &str, schemes: &[&str]) -> bool {
    url::Url::parse(raw).is_ok_and(|url| schemes.contains(&url.scheme()) && url.host_str().is_some())
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Saves the application and opens the page of the service.
pub async fn begin(ctx: &ExtensionContext, provider: &Provider, client: Client) -> Result<After, Fault> {
    let (state, verifier) = (kit::random_hex(16)?, kit::random_hex(32)?);
    let proof = challenge(&verifier);
    let mut query = vec![
        ("response_type", "code"),
        ("client_id", client.id.as_str()),
        ("redirect_uri", client.redirect.as_str()),
        ("scope", provider.scope),
        ("state", state.as_str()),
    ];
    if provider.proof {
        query.extend([("code_challenge", proof.as_str()), ("code_challenge_method", "S256")]);
    }
    let url = kit::address(provider.authorize, &query);
    let saved = json!({"client": client.id, "secret": client.secret, "redirect": client.redirect, "verifier": verifier});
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
    let help = format!("Allow access on the {service} page. The browser then goes to your redirect address. Copy that whole address and paste it here, even if the page itself does not load.");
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
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("client_id", text(&app, "client")),
        ("client_secret", text(&app, "secret")),
        ("redirect_uri", text(&app, "redirect")),
    ];
    if provider.proof {
        fields.push(("code_verifier", text(&app, "verifier")));
    }
    let reply = token_request(provider.token, &fields).send().await?;
    if (400..=403).contains(&reply.status) {
        let message = "The code may have expired, or the client ID, the secret or the redirect address is wrong. Go back and open the sign-in again.";
        return Err(Fault::titled(&format!("{service} Refused the Sign-In"), message));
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

    #[test]
    fn applications_are_checked() {
        assert!(redirect_fits("whoop://tezbar/x", &["https", "whoop"]) && redirect_fits("http://localhost/callback", &["http"]));
        assert!(!redirect_fits("example.com", &["https"]) && !redirect_fits("http://a.example", &["https"]) && !redirect_fits("", &["https"]));
        assert!(printable("abc-1") && !printable("") && !printable("a b") && !printable("ключ") && !printable(&"a".repeat(1001)));
    }
}
