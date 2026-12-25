//! Baidu OCR: reads the text of the picture on the clipboard and puts it back as text.
use crate::shared;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};

const HOST: &str = "https://aip.baidubce.com";
/// Baidu's limit for the encoded picture.
const LARGEST: usize = 10 * 1024 * 1024;

/// What Baidu's error numbers mean for the user. The service answers them with HTTP 200.
fn problem(reply: &Value) -> Option<String> {
    let code = shared::int(&reply["error_code"])?;
    Some(match code {
        6 => "Baidu says this app may not use text recognition. Enable it for the app in the Baidu AI console.".into(),
        4 | 17 | 19 => "Your Baidu quota for text recognition is used up".into(),
        18 => "Baidu got too many requests. Try again in a moment.".into(),
        100 | 110 | 111 => "Baidu did not accept the access. Check both keys in the extension settings.".into(),
        216_201 | 216_202 => "Baidu cannot read a picture of this size or format".into(),
        _ => format!("Baidu could not read the picture (error {code})"),
    })
}

fn words(reply: &Value) -> String {
    let lines: Vec<&str> = shared::list(&reply["words_result"]).iter().map(|line| ui::text(line, "words")).collect();
    lines.join("\n").trim().to_owned()
}

async fn token(key: &str, secret: &str) -> Result<String, String> {
    let fields = [("grant_type", "client_credentials"), ("client_id", key), ("client_secret", secret)];
    let form = Body::Form(fields.map(|(name, value)| (name.into(), value.into())).into());
    let reply = Request::post(format!("{HOST}/oauth/2.0/token"), Value::Null).body(form).timeout(20).send().await?;
    if matches!(reply.status, 400 | 401) {
        return Err("Baidu did not accept the keys. Check both in the extension settings.".into());
    }
    let reply = reply.success()?.json()?;
    let token = ui::text(&reply, "access_token");
    if token.is_empty() { Err("Baidu did not accept the keys. Check both in the extension settings.".into()) } else { Ok(token.to_owned()) }
}

async fn recognize(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let (key, secret) = (shared::preference(payload, "baiduOCRAPIKey"), shared::preference(payload, "baiduOCRSecretKey"));
    if key.is_empty() || secret.is_empty() {
        return Err("Enter your Baidu API key and secret key in the extension settings".into());
    }
    const NOTHING: &str = "There is no picture on the clipboard. Copy one and try again.";
    let found = ctx.host("host.clipboard.read", json!({"format": "image"})).await.map_err(|_| NOTHING)?;
    let image = ui::text(&found, "data");
    if image.is_empty() || STANDARD.decode(image).is_err() {
        return Err(NOTHING.into());
    }
    if image.len() > LARGEST {
        return Err("The picture is too large. Baidu accepts up to 10 MB.".into());
    }
    let token = token(&key, &secret).await?;
    let mut address = url::Url::parse(&format!("{HOST}/rest/2.0/ocr/v1/general_basic")).map_err(|_| "Invalid address")?;
    address.query_pairs_mut().append_pair("access_token", &token);
    let form = Body::Form(vec![("image".into(), image.into())]);
    let reply = Request::post(address, Value::Null).body(form).timeout(40).json().await?;
    if let Some(problem) = problem(&reply) {
        return Err(problem);
    }
    let text = words(&reply);
    if text.is_empty() { Err("Baidu found no text in the picture".into()) } else { Ok(text) }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let text = recognize(ctx, payload).await?;
    ui::copy_text(ctx, &text, "").await?;
    Ok(sdk::no_view(&format!("Copied {}", shared::count(text.lines().count(), "line"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_joined() {
        assert_eq!(words(&json!({"words_result": [{"words": "你好"}, {"words": "Привет 🙂"}]})), "你好\nПривет 🙂");
        assert_eq!(words(&json!({"words_result": "x"})), "");
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(problem(&json!({"error_code": 17})).unwrap().contains("quota"));
        assert!(problem(&json!({"error_code": "110", "error_msg": "token abc"})).unwrap().contains("settings"));
        assert!(problem(&json!({"error_code": 999})).unwrap().contains("999"));
        assert_eq!(problem(&json!({"words_result": []})), None);
    }
}
