use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const COMMAND: &str = "quick-call";

fn normalize_number(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() > 2048
        || !raw.trim_start_matches('+').chars().all(|ch| {
            ch.is_ascii_digit() || ch.is_whitespace() || matches!(ch, '(' | ')' | '-' | '.')
        })
        || raw.starts_with("++")
    {
        return None;
    }
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() || digits.len() > 32 {
        return None;
    }
    if raw.starts_with('+') {
        return Some(format!("+{digits}"));
    }
    Some(digits)
}

fn text_reply(reply: &Value) -> String {
    reply
        .as_str()
        .or_else(|| reply["text"].as_str())
        .unwrap_or_default()
        .trim()
        .into()
}

fn acknowledged(reply: &Value) -> bool {
    reply == true || reply["ok"] == true
}

async fn input(ctx: &ExtensionContext, payload: &Value) -> String {
    let given = payload["launchContext"]["fallbackText"]
        .as_str()
        .or_else(|| payload["argumentValues"]["number"].as_str())
        .unwrap_or_default()
        .trim();
    if !given.is_empty() {
        return given.into();
    }

    // Restore the previous application before asking for its selection.
    let hidden = ctx
        .host("host.window.visibility", json!({"visible":false}))
        .await;
    if hidden.is_ok_and(|reply| reply.is_null() || acknowledged(&reply)) {
        if let Ok(reply) = ctx
            .host("host.selection.read", json!({"kind":"text"}))
            .await
        {
            let selected = text_reply(&reply);
            if !selected.is_empty() {
                return selected;
            }
        }
    }
    ctx.host("host.clipboard.read", json!({"format":"text"}))
        .await
        .map(|reply| text_reply(&reply))
        .unwrap_or_default()
}

struct QuickCall;

impl Extension for QuickCall {
    fn id(&self) -> &'static str {
        "com.tezbar.native.quick-call"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &[COMMAND]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if command != COMMAND {
                return Err("Unknown phone call command".into());
            }
            if operation != "extension:run-command" {
                return Ok(sdk::unchanged());
            }
            let Some(number) = normalize_number(&input(ctx, payload).await) else {
                return Ok(sdk::no_view("Enter, select, or copy a phone number"));
            };
            let reply = ctx
                .host(
                    "host.shell.open",
                    json!({"target":format!("tel://{number}")}),
                )
                .await?;
            if !acknowledged(&reply) {
                return Err("Tezbar could not open the phone app".into());
            }
            Ok(sdk::no_view(&format!("Opened the phone app for {number}")))
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(QuickCall).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_formatted_numbers_and_rejects_invalid_input() {
        assert_eq!(
            normalize_number(" +1 (202) 555-0100 ").as_deref(),
            Some("+12025550100")
        );
        assert_eq!(
            normalize_number("(202) 555-0199").as_deref(),
            Some("2025550199")
        );
        assert!(normalize_number("no phone number").is_none());
        assert!(normalize_number("https://example.invalid/2025550100").is_none());
        assert!(normalize_number(&"3".repeat(33)).is_none());
    }
}
