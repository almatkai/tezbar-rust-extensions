use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

fn hex_digit(byte: u8) -> Result<u8, &'static str> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err("Clipboard text contains an invalid percent escape"),
    }
}

fn decode_component(input: &str) -> Result<String, String> {
    let mut output = Vec::with_capacity(input.len());
    let mut bytes = input.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            output.push(byte);
            continue;
        }
        let first = bytes
            .next()
            .ok_or("Clipboard text contains an incomplete percent escape")?;
        let second = bytes
            .next()
            .ok_or("Clipboard text contains an incomplete percent escape")?;
        output.push((hex_digit(first)? << 4) | hex_digit(second)?);
    }
    String::from_utf8(output).map_err(|_| "Percent escapes do not form valid UTF-8".into())
}

async fn transform(ctx: &ExtensionContext, command: &str) -> CoreResult {
    let clipboard = ctx
        .host("host.clipboard.read", json!({"format":"text"}))
        .await?;
    let input = clipboard
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or("Clipboard has no text")?;
    if input.len() > MAX_CLIPBOARD_BYTES {
        return Err("Clipboard text exceeds 1 MiB".into());
    }
    let (output, message) = match command {
        "encode" => (sdk::encode_component(input), "URL-encoded the clipboard"),
        "decode" => (decode_component(input)?, "URL-decoded the clipboard"),
        _ => return Err("Unknown URL Tools command".into()),
    };
    let result = sdk::copy(ctx, &output).await?;
    if result == false || result["ok"] == false || result["success"] == false {
        return Err("Tezbar could not write the clipboard".into());
    }
    Ok(sdk::no_view(message))
}

struct UrlTools;

impl Extension for UrlTools {
    fn id(&self) -> &'static str {
        "com.tezbar.native.url-tools"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["encode", "decode"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        _payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" => transform(ctx, command).await,
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unsupported URL Tools operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(UrlTools).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_uses_javascript_component_rules() {
        let source = "🦀 café & +:/?!~*'";
        let encoded = sdk::encode_component(source);
        assert_eq!(encoded, "%F0%9F%A6%80%20caf%C3%A9%20%26%20%2B%3A%2F%3F!~*'");
        assert_eq!(decode_component(&encoded).unwrap(), source);
        assert_eq!(decode_component("%2b+").unwrap(), "++");
    }

    #[test]
    fn rejects_incomplete_escapes_and_invalid_utf8() {
        assert!(decode_component("100%").unwrap_err().contains("incomplete"));
        assert!(decode_component("bad%G1")
            .unwrap_err()
            .contains("invalid percent"));
        for input in ["%E9", "%C0%80", "%ED%A0%80", "%F0%9F%92"] {
            assert!(decode_component(input).unwrap_err().contains("UTF-8"));
        }
    }
}
