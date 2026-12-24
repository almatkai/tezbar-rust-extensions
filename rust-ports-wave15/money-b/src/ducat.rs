//! Ducat: sends one sentence about an expense or income to the user's Ducat account.
use crate::kit::{self, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://web.ducat.money/api/transactions/smart";

fn outcome(status: u16, body: Option<&Value>) -> Result<(), String> {
    Err(match status {
        200..=299 => match body {
            Some(body) if body["success"] == false => {
                "Ducat could not understand this. Try it with an amount and a reason.".into()
            }
            Some(_) => return Ok(()),
            None => "Ducat gave an unexpected answer. Check your transactions before you try again.".to_owned(),
        },
        400 => "Ducat could not understand this. Say it differently, for example: spent 8.75 on coffee.".into(),
        401 | 403 => "Ducat rejected the integration key. Check it in the extension settings.".into(),
        429 => "Ducat is receiving too many requests. Try again in a moment.".into(),
        500..=599 => format!("Ducat is having problems (HTTP {status}). Try again later."),
        _ => format!("Ducat answered with HTTP {status}. The transaction was not added."),
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != RUN {
        return Ok(sdk::unchanged());
    }
    let query = ui::clean_line(kit::argument(payload, "query"), 2000);
    if query.is_empty() {
        return Err("Describe the transaction first, for example: spent 8.75 on coffee".into());
    }
    let key = kit::preference(payload, "integrationKey");
    if key.is_empty() {
        let _ = kit::open_settings(ctx).await;
        return Err("Add your Ducat integration key in the extension settings".into());
    }
    let reply = web::Request::post(API, json!({"query": query}))
        .header("Ducat-Integration-Key", key)
        .send()
        .await?;
    outcome(reply.status, reply.json().ok().filter(Value::is_object).as_ref())?;
    Ok(sdk::no_view("Transaction added"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_yes_is_a_success() {
        assert!(outcome(200, Some(&json!({"success": true}))).is_ok());
        assert!(outcome(201, Some(&json!({"id": 1}))).is_ok());
        for (status, body, expected) in [
            (200, Some(json!({"success": false})), "understand"),
            (200, None, "unexpected"),
            (302, None, "302"),
            (400, None, "differently"),
            (401, Some(json!({"error": "x"})), "integration key"),
            (429, None, "too many"),
            (503, None, "503"),
        ] {
            assert!(outcome(status, body.as_ref()).unwrap_err().contains(expected), "{status}");
        }
    }
}
