//! Hexlify: copied text to hexadecimal digits of its UTF-8 bytes, and back.
use crate::shared::{self, RUN};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

fn to_hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// Takes the spellings people copy: spaces, line breaks, `:` or `,` between bytes, `0x` and `\x`.
fn from_hex(text: &str) -> Result<String, String> {
    let bare = text.replace("0x", "").replace("0X", "").replace("\\x", "");
    let digits: Vec<char> = bare.chars().filter(|c| !c.is_whitespace() && !matches!(c, ':' | ',' | '-')).collect();
    if let Some(odd) = digits.iter().find(|c| !c.is_ascii_hexdigit()) {
        return Err(format!("The clipboard holds {odd:?}, which is not a hex digit"));
    }
    if digits.len() % 2 == 1 {
        return Err("The clipboard holds an odd number of hex digits".into());
    }
    let value = |c: char| c.to_digit(16).and_then(|n| u8::try_from(n).ok()).unwrap_or_default();
    let bytes: Vec<u8> = digits.as_chunks::<2>().0.iter().map(|[high, low]| value(*high) * 16 + value(*low)).collect();
    String::from_utf8(bytes).map_err(|_| "These bytes are not UTF-8 text, so they cannot be copied as text".into())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != RUN {
        return Ok(sdk::unchanged());
    }
    let text = shared::clipboard_text(ctx).await?;
    if text.trim().is_empty() {
        return Err("There is no text on the clipboard".into());
    }
    let result = match command {
        "hexlify" => to_hex(&text),
        "unhexlify" => from_hex(&text)?,
        _ => return Err("Unknown command".into()),
    };
    shared::copy(ctx, &result).await?;
    Ok(sdk::no_view("Copied to clipboard"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_goes_to_hex_and_back() {
        assert_eq!(to_hex("Hi\n"), "48690a");
        for text in ["hello", "Привет 👋", "\0\u{7f}"] {
            assert_eq!(from_hex(&to_hex(text)).unwrap(), text);
        }
        for spelled in ["48 65\r\n6C", "0x480x650x6c", "48:65:6c", "\\x48\\x65\\x6c", "0x48, 0x65, 0x6C"] {
            assert_eq!(from_hex(spelled).unwrap(), "Hel", "{spelled}");
        }
    }

    #[test]
    fn text_that_is_not_hex_is_refused() {
        for (bad, reason) in [("4g", "'g'"), ("привет", "'п'"), ("486", "odd"), ("ff", "UTF-8")] {
            let error = from_hex(bad).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
