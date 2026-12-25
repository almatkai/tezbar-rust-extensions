//! Random Email: an address that no one has used before, from the present time.
use crate::shared;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

fn address(prefix: &str, domain: &str, millis: i64) -> Result<String, String> {
    let domain = domain.trim().trim_start_matches('@');
    let fits = |part: &str, more: &str| part.chars().all(|c| c.is_alphanumeric() || more.contains(c));
    if domain.is_empty() || domain.len() > 253 || !fits(domain, ".-") {
        return Err("The email domain in the extension settings is not valid. Enter one such as example.com.".into());
    }
    let prefix = prefix.trim();
    if prefix.len() > 48 || !fits(prefix, "!#$%&'*+-/=?^_`{|}~.") {
        return Err("The email prefix in the extension settings is too long or has characters an address cannot have.".into());
    }
    Ok(format!("{prefix}{millis}@{domain}"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let now = chrono::Utc::now().timestamp_millis();
    let address = address(&shared::preference(payload, "prefix"), &shared::preference(payload, "domain"), now)?;
    if command == "generate-paste" {
        shared::paste(ctx, &address).await?;
        return Ok(sdk::no_view(&format!("Pasted {address}")));
    }
    ui::checked(sdk::copy(ctx, &address).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(&format!("Copied {address}")))
}

#[cfg(test)]
mod tests {
    use super::address;

    #[test]
    fn addresses_are_built_from_the_settings() {
        assert_eq!(address("me+", " @example.com ", 17).unwrap(), "me+17@example.com");
        assert_eq!(address("", "почта.рф", 17).unwrap(), "17@почта.рф");
        for (prefix, domain) in [("", ""), ("", "a b.com"), ("", "a@b.com"), ("a b", "a.com"), ("a@", "a.com")] {
            assert!(address(prefix, domain, 1).unwrap_err().contains("settings"), "{prefix:?} {domain:?}");
        }
        assert!(address(&"a".repeat(49), "a.com", 1).is_err());
    }
}
