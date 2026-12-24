//! A random, not very serious commit message from whatthecommit.com.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "https://whatthecommit.com/index.txt";
/// For when the site cannot be reached.
const SPARE: [&str; 12] = [
    "It worked in my head",
    "Remove the fix for the fix",
    "Tests pass if you do not look at them",
    "Rename everything, change nothing",
    "Future me will understand this",
    "Move the bug to another file",
    "Small change, large consequences",
    "Undo yesterday",
    "Explain nothing, commit everything",
    "Last commit before the last commit",
    "Now with fewer surprises",
    "Teach the code some manners",
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, _op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    let (message, offline) = match fetch().await {
        Ok(message) => (message, false),
        Err(_) => (spare()?.to_owned(), true),
    };
    ui::copy_text(ctx, &message, "").await?;
    Ok(sdk::no_view(&if offline {
        format!("whatthecommit.com is not reachable. Copied a built-in message: {message}")
    } else {
        format!("Copied: {message}")
    }))
}

async fn fetch() -> Result<String, String> {
    let reply = Request::get(SERVICE).limit(64 * 1024).timeout(8).send().await?.success()?;
    message(&reply.text()).ok_or_else(|| "No message".into())
}

/// One line of text. A web page in its place, for example from a hotel network, is not a message.
fn message(body: &str) -> Option<String> {
    let line = ui::clean_line(body, 500);
    (!line.is_empty() && !line.starts_with('<')).then_some(line)
}

fn spare() -> Result<&'static str, String> {
    let mut byte = [0u8; 1];
    getrandom::fill(&mut byte).map_err(|_| "Could not choose a message")?;
    Ok(SPARE[usize::from(byte[0]) % SPARE.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_line_of_text_is_a_message() {
        assert_eq!(message(" Исправил 👋\n").as_deref(), Some("Исправил 👋"));
        assert_eq!(message("a\nb").as_deref(), Some("a b"));
        assert_eq!(message("<!doctype html>"), None);
        assert_eq!(message(" \n"), None);
        assert!(message(&"я".repeat(5000)).is_some_and(|m| m.len() <= 500));
    }
}