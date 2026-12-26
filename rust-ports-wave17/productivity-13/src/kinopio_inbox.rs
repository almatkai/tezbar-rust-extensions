//! Kinopio Inbox: writes a card into the inbox of your Kinopio account, and opens the inbox.
use crate::kit::{self, Panel, Step, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SEND: &str = "https://api.kinopio.club/card/to-inbox";
const INBOX: &str = "https://kinopio.club/inbox";
const DRAFT: &str = "draft";
/// Kinopio's own limit for typing, unless the account allows more.
const USUAL: usize = 300;
/// The most that Kinopio takes in one card.
const MOST: usize = 4000;

fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn complaint(text: &str) -> Option<String> {
    match length(text) {
        n if n > MOST => Some(format!("Cards cannot be longer than {MOST} characters")),
        n if n > USUAL => Some(format!("This is longer than the usual {USUAL} characters of a card")),
        _ => None,
    }
}

/// What an answer means. Kinopio also sends errors with their status inside the body.
fn refusal(status: u16, body: &Value) -> Option<String> {
    let inside = body["status"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| matches!(n, 400 | 401 | 404 | 500));
    match inside.unwrap_or(status) {
        200..=299 => None,
        401 | 403 => Some("Kinopio did not accept the API key. Check it in the extension settings.".into()),
        404 => Some("Kinopio found no inbox in your account. Open Kinopio and create an Inbox space first.".into()),
        429 => Some("Kinopio limits how often it can be asked. Wait half a minute, then try again.".into()),
        n @ 500.. => Some(format!("Kinopio has a problem at the moment (error {n}). Look into your inbox before you try again.")),
        n => Some(format!("Kinopio refused the card (error {n}).")),
    }
}

async fn send(key: &str, text: &str) -> Result<(), String> {
    let request = Request::post(SEND, json!({"name": text, "status": 200}))
        .header("Cache-Control", "must-revalidate, no-store, no-cache, private")
        .header("Authorization", key)
        .timeout(30);
    // Sent once. Without an answer nobody knows whether the card was saved.
    let reply = request.send().await.map_err(|error| format!("{error} The card may have been saved; look into your inbox before you try again."))?;
    refusal(reply.status, &reply.json().unwrap_or_default()).map_or(Ok(()), Err)
}

async fn keep_draft(ctx: &ExtensionContext, text: &str) {
    let rows = if text.trim().is_empty() { vec![] } else { vec![json!(text)] };
    if kit::read_list(ctx, DRAFT).await.is_ok_and(|old| old == rows) {
        return;
    }
    let _ = kit::change_list(ctx, DRAFT, move |old| {
        *old = rows;
        Ok(())
    })
    .await;
}

fn screen(text: &str) -> Value {
    json!({"n": kit::now(), "first": text, "text": text})
}

fn draw(payload: &Value, state: &mut Value) -> Value {
    if let Err(reason) = kit::key(payload, "apiKey", "Kinopio API key") {
        return kit::needs_settings(state, &reason, "Open Kinopio and find your key under User, Settings, API Key.");
    }
    let (mut view, screen) = (View::default(), kit::top(state));
    let actions = [view.send("Save Card", "save", Value::Null), view.act("Open Inbox", "open", INBOX)];
    let mut field = kit::field("TextArea", &format!("name-{}", screen["n"]), "New Card", ui::text(&screen, "first"), "Type text here, or paste a URL");
    field["props"]["autoFocus"] = json!(true);
    field["props"]["info"] = json!("Markdown is supported");
    field["props"]["actionId"] = json!(view.hook("typed", Value::Null));
    if let Some(complaint) = complaint(ui::text(&screen, "text")) {
        field["props"]["error"] = json!(complaint);
    }
    kit::finish(state, view, "Add Card", kit::form(&actions, vec![field]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "open-inbox" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        ui::open_url(ctx, INBOX).await?;
        return Ok(sdk::no_view("Opened your Kinopio inbox"));
    }
    if op == "extension:dispose-session" {
        // What was not sent is there again next time.
        if let Some(text) = kit::top(state)["text"].as_str() {
            keep_draft(ctx, text).await;
        }
        return Ok(sdk::unchanged());
    }
    let first = if op == "extension:run-command" {
        let draft = kit::read_list(ctx, DRAFT).await.unwrap_or_default();
        screen(draft.first().and_then(Value::as_str).unwrap_or_default())
    } else {
        screen("")
    };
    match kit::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, _) if verb == "typed" => {
            let text = kit::chosen(payload).unwrap_or_default();
            let known = complaint(ui::text(&kit::top(state), "text"));
            let changed = known != complaint(&text);
            kit::change_top(state, &json!({"text": text}));
            if !changed {
                return Ok(sdk::unchanged());
            }
        }
        Step::Verb(verb, _) if verb == "save" => {
            let id = format!("name-{}", kit::top(state)["n"]);
            // The card is sent as it was typed, with its spaces and line breaks.
            let text = payload["formValues"][id].as_str().unwrap_or_default().to_owned();
            kit::change_top(state, &json!({"text": text}));
            if text.trim().is_empty() {
                return Err("Type something for the card first".into());
            }
            if length(&text) > MOST {
                return Err(format!("Cards cannot be longer than {MOST} characters"));
            }
            send(&kit::key(payload, "apiKey", "Kinopio API key")?, &text).await?;
            keep_draft(ctx, "").await;
            kit::change_top(state, &screen(""));
            return Ok(kit::say(draw(payload, state), "Saved card to your inbox"));
        }
        _ => {}
    }
    Ok(draw(payload, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_is_counted_as_kinopio_counts() {
        assert_eq!((length("Привет"), length("👋")), (6, 2));
        assert_eq!(complaint(&"я".repeat(300)), None);
        assert!(complaint(&"👋".repeat(151)).unwrap().contains("usual 300"));
        assert!(complaint(&"a".repeat(4001)).unwrap().contains("cannot be longer than 4000"));
    }

    #[test]
    fn refusals_are_explained() {
        assert_eq!(refusal(200, &json!({"id": "x", "status": 200})), None);
        assert_eq!(refusal(201, &Value::Null), None);
        for (status, body, part) in [
            (401, Value::Null, "API key"),
            (200, json!({"status": 401}), "API key"),
            (404, json!({"status": 404}), "Inbox space"),
            (429, Value::Null, "Wait"),
            (503, Value::Null, "error 503"),
            (302, Value::Null, "error 302"),
        ] {
            assert!(refusal(status, &body).unwrap().contains(part), "{status}");
        }
    }
}
