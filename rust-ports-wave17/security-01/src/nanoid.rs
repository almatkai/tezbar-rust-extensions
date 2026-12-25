//! Nano ID: a random identifier for web addresses, copied to the clipboard.
use crate::shared;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const USUAL: usize = 21;
const LONGEST: usize = 10_000;

/// The 64 characters that need no escaping in an address.
fn letters() -> Vec<char> {
    ('a'..='z').chain('A'..='Z').chain('0'..='9').chain(['_', '-']).collect()
}

fn id(length: usize) -> Result<String, String> {
    let letters = letters();
    (0..length).map(|_| shared::below(letters.len()).map(|at| letters[at])).collect()
}

fn length(typed: &str) -> Result<usize, String> {
    match typed.trim() {
        "" => Ok(USUAL),
        typed => typed.parse().ok().filter(|n| (1..=LONGEST).contains(n)).ok_or_else(|| "The length must be a whole number from 1 to 10000".into()),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let id = id(length(ui::text(&payload["argumentValues"], "len"))?)?;
    ui::copy_text(ctx, &id, "").await?;
    Ok(sdk::no_view(&format!("Copied {}", shared::clip(&id, 40))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_the_length_and_only_the_safe_letters() {
        let letters = letters();
        assert_eq!(letters.len(), 64);
        let id = id(3000).unwrap();
        assert_eq!(id.len(), 3000);
        assert!(letters.iter().all(|c| id.contains(*c)), "every letter should occur in 3000");
    }

    #[test]
    fn the_length_is_checked() {
        assert_eq!((length(""), length(" 8 ")), (Ok(21), Ok(8)));
        for bad in ["0", "-1", "10001", "8.5", "восемь", "99999999999999999999999"] {
            assert!(length(bad).is_err(), "{bad}");
        }
    }
}
