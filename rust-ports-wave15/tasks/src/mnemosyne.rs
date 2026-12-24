//! Saves a link or a title to Mnemosyne.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const ADD: &str = "https://mnemos.xyz/api/mnemes/add";

fn body(url: &str, title: &str) -> Result<Value, String> {
    let (url, title) = (url.trim(), title.trim());
    if url.is_empty() && title.is_empty() {
        return Err("Enter a URL or a title".into());
    }
    let mut body = json!({"source": "raycast"});
    if !url.is_empty() {
        if Url::parse(url).is_err() {
            return Err(format!("Not a valid URL: {}", ui::clean_line(url, 60)));
        }
        body["url"] = json!(url);
    }
    if !title.is_empty() {
        body["title"] = json!(title);
    }
    Ok(body)
}

async fn save(preferences: &Value, body: Value) -> CoreResult {
    let (key, user) = (ui::text(preferences, "apiKey").trim(), ui::text(preferences, "username").trim());
    if key.is_empty() || user.is_empty() {
        return Err("Enter your Mnemosyne user name and API key in the extension settings".into());
    }
    let request = web::Request::post(ADD, body).header("X-API-Key", key).header("X-Username", user);
    let reply = kit::write(request).await?;
    kit::answer(reply, &[key]).map_err(|fault| fault.message)?;
    Ok(sdk::no_view("Saved to Mnemosyne"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let body = if command == "quick-mneme" {
        let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
        let text = reply.as_str().or(reply["text"].as_str()).unwrap_or_default();
        if text.trim().is_empty() {
            return Err("The clipboard has no text".into());
        }
        body(text, "")?
    } else {
        body(ui::text(&payload["argumentValues"], "url"), ui::text(&payload["argumentValues"], "title"))?
    };
    save(&payload["preferences"], body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_or_a_title_is_enough() {
        assert_eq!(body(" https://a.example ", ""), Ok(json!({"source": "raycast", "url": "https://a.example"})));
        assert_eq!(body("", "Книга 📚"), Ok(json!({"source": "raycast", "title": "Книга 📚"})));
        assert!(body(" ", "").is_err());
        assert!(body(&"я".repeat(5000), "t").unwrap_err().len() < 100);
    }
}
