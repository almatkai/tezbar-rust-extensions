//! Instapaper: saves the address on the clipboard through the "Simple API".
use crate::kit::{self, text};
use reqwest::Method;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::{self, Body, Request};

const ADD: &str = "https://www.instapaper.com/api/add";

/// The one web address on the clipboard.
fn address(clipboard: &str) -> Result<String, String> {
    if clipboard.is_empty() {
        return Err("The clipboard has no text. Copy a web address first.".into());
    }
    let single = !clipboard.chars().any(char::is_whitespace);
    single.then(|| web::safe_link(clipboard)).flatten().ok_or_else(|| "The clipboard does not hold a web address. Copy one that starts with https:// first.".into())
}

fn outcome(status: u16) -> Result<&'static str, String> {
    Err(match status {
        200 | 201 => return Ok("Saved to Instapaper"),
        400 => "Instapaper refused this address. It cannot be saved.".into(),
        401 | 403 => "Instapaper did not accept the email address or password. Check them in the extension settings.".into(),
        429 => "Instapaper limits how often it can be asked. Wait a minute, then try again.".into(),
        500..=599 => format!("Instapaper has problems at the moment (HTTP {status}). Try again later."),
        _ => format!("Instapaper answered with HTTP {status}. The address was not saved."),
    })
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (email, password) = (text(&payload["preferences"], "email").trim(), text(&payload["preferences"], "password"));
    if email.is_empty() {
        return Err("Enter the email address of your Instapaper account in the extension settings.".into());
    }
    let url = address(&kit::clipboard(ctx).await?)?;
    let form = [("url", url.as_str()), ("username", email), ("password", password)];
    let form = form.map(|(name, value)| (name.to_owned(), value.to_owned())).to_vec();
    let reply = kit::write(Request::new(Method::POST, ADD).body(Body::Form(form))).await?;
    Ok(sdk::no_view(outcome(reply.status)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_web_address_is_taken() {
        assert_eq!(address("https://example.com/a?b=1"), Ok("https://example.com/a?b=1".into()));
        assert!(address("http://пример.рф/статья").is_ok());
        for bad in ["", "заметка 🙂", "read https://example.com", "https://a.example https://b.example", "javascript:alert(1)", "file:///etc/hosts"] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_failure_says_what_to_do() {
        assert!(outcome(201).is_ok());
        assert!(outcome(403).unwrap_err().contains("settings"));
        assert!(outcome(500).unwrap_err().contains("later"));
        assert!(outcome(302).unwrap_err().contains("not saved"));
    }
}
