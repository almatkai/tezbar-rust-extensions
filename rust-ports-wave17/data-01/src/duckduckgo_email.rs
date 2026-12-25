//! A new private address of DuckDuckGo Email Protection, copied to the clipboard.
use crate::kit::{self, text};
use reqwest::Method;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Reply, Request}};

const API: &str = "https://quack.duckduckgo.com/api/email/addresses";

/// The token alone, also when the whole header was pasted.
fn token(raw: &str) -> Result<&str, String> {
    let raw = raw.trim();
    let raw = raw.strip_prefix("Authorization:").unwrap_or(raw).trim();
    let raw = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")).unwrap_or(raw).trim();
    if raw.is_empty() {
        return Err("Enter your DuckDuckGo token in the extension settings first".into());
    }
    if raw.len() > 1000 || !raw.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("The DuckDuckGo token in the extension settings contains characters that do not belong there".into());
    }
    Ok(raw)
}

fn alias(reply: Reply) -> Result<String, String> {
    if reply.status == 401 || reply.status == 403 {
        return Err("DuckDuckGo did not accept the token. Copy a new one into the extension settings.".into());
    }
    let name = text(&kit::judge(reply, "DuckDuckGo")?, "address").trim().to_owned();
    let fits = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if fits { Ok(format!("{name}@duck.com")) } else { Err("DuckDuckGo sent no address. Try again later.".into()) }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let token = token(text(&payload["preferences"], "token"))?;
    // Every request makes one more address, so it is sent once.
    let made = alias(kit::write(Request::new(Method::POST, API).bearer(token)).await?)?;
    ui::checked(sdk::copy(ctx, &made).await?, "Tezbar could not write to the clipboard").map_err(|error| format!("{error}. The new address is {made}"))?;
    Ok(sdk::no_view(&format!("Copied {made}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_cleaned() {
        assert_eq!(token("  Authorization: Bearer abc1 "), Ok("abc1"));
        assert_eq!(token("bearer abc1"), Ok("abc1"));
        assert!(token(" ").is_err() && token("ключ").is_err() && token("a b").is_err());
    }

    #[test]
    fn only_real_addresses_are_copied() {
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(alias(reply(201, "{\"address\":\"abc-12\"}")).unwrap(), "abc-12@duck.com");
        for bad in ["{}", "{\"address\":\"\"}", "{\"address\":\"a b\"}", "{\"address\":7}", "<html>"] {
            assert!(alias(reply(200, bad)).is_err(), "{bad}");
        }
        assert!(alias(reply(401, "{\"error\":\"invalid_token\"}")).unwrap_err().contains("did not accept"));
    }
}
