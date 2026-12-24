use crate::{app_installed, checked, RUN};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[cfg(target_os = "macos")]
const MAC_COMMANDS: &[&str] = &[
    "auto",
    "backslash",
    "base64encode",
    "base64image",
    "colortools",
    "cronparser",
    "cssformatter",
    "csv2json",
    "erbformatter",
    "hashing",
    "html2jsx",
    "htmlencode",
    "htmlformatter",
    "htmlpreview",
    "jsformatter",
    "json2csv",
    "json2php",
    "json2yaml",
    "jsonformatter",
    "jwt",
    "lessformatter",
    "loremipsum",
    "markdownpreview",
    "numberbase",
    "php2json",
    "phpserializer",
    "phpunserializer",
    "qrcode",
    "querystringparser",
    "randomstringgenerator",
    "regextester",
    "scssformatter",
    "sqlformatter",
    "stringcaseconverter",
    "stringinspect",
    "textdiff",
    "unixtime",
    "urlencode",
    "uuidtool",
    "xmlformatter",
    "yaml2json",
];

#[cfg(not(target_os = "macos"))]
const PORTABLE_COMMANDS: &[&str] = &[
    "base64encode",
    "hashing",
    "json2yaml",
    "jsonformatter",
    "querystringparser",
    "stringinspect",
    "urlencode",
    "yaml2json",
];

pub fn commands() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        MAC_COMMANDS
    }
    #[cfg(not(target_os = "macos"))]
    {
        PORTABLE_COMMANDS
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, operation: &str) -> CoreResult {
    if operation != RUN {
        return Ok(sdk::unchanged());
    }
    if cfg!(target_os = "macos") {
        if !app_installed(ctx, "tonyapp.devutils", Some("DevUtils")).await? {
            return Err("Install DevUtils from https://devutils.com to use this command".into());
        }
        checked(
            sdk::open(ctx, &format!("devutils://{command}?clipboard")).await?,
            "Could not open the DevUtils tool",
        )?;
        return Ok(sdk::no_view(""));
    }
    let reply = ctx
        .host("host.clipboard.read", json!({"format":"text"}))
        .await?;
    let input = reply
        .as_str()
        .or_else(|| reply["text"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or("The clipboard has no text")?;
    let result = transform(command, input)?;
    checked(
        sdk::copy(ctx, &result).await?,
        "Could not copy the DevUtils result",
    )?;
    Ok(sdk::no_view("Result copied to clipboard"))
}

fn transform(command: &str, input: &str) -> Result<String, String> {
    if input.len() > 128 * 1024 {
        return Err("Clipboard text exceeds 128 KiB".into());
    }
    let result = match command {
        "jsonformatter" => {
            let value: Value =
                serde_json::from_str(input).map_err(|error| format!("Invalid JSON: {error}"))?;
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        }
        "json2yaml" => {
            let value: Value =
                serde_json::from_str(input).map_err(|error| format!("Invalid JSON: {error}"))?;
            serde_yaml::to_string(&value)
                .map_err(|error| format!("Could not encode YAML: {error}"))?
        }
        "yaml2json" => {
            let value: Value = serde_yaml::from_str(input)
                .map_err(|error| format!("Invalid YAML or non-JSON value: {error}"))?;
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        }
        "base64encode" => {
            let compact: String = input.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            STANDARD
                .decode(compact)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .filter(|decoded| {
                    !decoded.is_empty()
                        && !decoded
                            .chars()
                            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
                })
                .unwrap_or_else(|| STANDARD.encode(input))
        }
        "hashing" => format!("{:x}", Sha256::digest(input.as_bytes())),
        "urlencode" => {
            let encoded = input
                .as_bytes()
                .windows(3)
                .any(|b| b[0] == b'%' && b[1..].iter().all(u8::is_ascii_hexdigit));
            if encoded {
                percent_encoding::percent_decode_str(input)
                    .decode_utf8()
                    .map_err(|_| "Percent-encoded text is not valid UTF-8")?
                    .into_owned()
            } else {
                sdk::encode_component(input)
            }
        }
        "querystringparser" => {
            let query = input.trim().strip_prefix('?').unwrap_or(input.trim());
            let pairs: Vec<_> = url::form_urlencoded::parse(query.as_bytes()).collect();
            serde_json::to_string_pretty(&pairs).map_err(|error| error.to_string())?
        }
        "stringinspect" => format!(
            "Unicode scalar values: {}\nUTF-8 bytes: {}\nLines: {}",
            input.chars().count(),
            input.len(),
            input.lines().count()
        ),
        _ => return Err("This command requires the macOS DevUtils app".into()),
    };
    if result.len() > 256 * 1024 {
        return Err("The result exceeds 256 KiB".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::transform;

    #[test]
    fn safe_fixture_transformations() {
        assert_eq!(
            transform("jsonformatter", r#"{"a":2}"#).unwrap(),
            "{\n  \"a\": 2\n}"
        );
        assert!(transform("jsonformatter", "{").is_err());
        assert_eq!(transform("json2yaml", r#"{"a":2}"#).unwrap(), "a: 2\n");
        assert_eq!(transform("yaml2json", "a: 2").unwrap(), "{\n  \"a\": 2\n}");
        assert_eq!(transform("base64encode", "hello").unwrap(), "aGVsbG8=");
        assert_eq!(transform("base64encode", "aGVsbG8=").unwrap(), "hello");
        assert_eq!(transform("urlencode", "a b+c").unwrap(), "a%20b%2Bc");
        assert_eq!(transform("urlencode", "a%20b%2Bc").unwrap(), "a b+c");
        assert_eq!(
            transform("querystringparser", "?a=one&a=two").unwrap(),
            "[\n  [\n    \"a\",\n    \"one\"\n  ],\n  [\n    \"a\",\n    \"two\"\n  ]\n]"
        );
        assert!(transform("stringinspect", "\u{1f40b}")
            .unwrap()
            .contains("UTF-8 bytes: 4"));
        assert_eq!(
            transform("hashing", "abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
