//! Chatwith: asks the user's own chatbot of chatwith.tools one question.
use crate::kit::{self, Next, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

/// The answer is plain text. If the service wraps it into JSON, the text inside is taken.
fn answer(body: &str) -> Result<String, String> {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let inside = |value: &Value| {
        ["text", "answer", "message", "response", "content"].into_iter().map(|key| ui::text(value, key).to_owned()).find(|text| !text.trim().is_empty())
    };
    let text = match &parsed {
        Some(Value::String(text)) => text.clone(),
        Some(value) => inside(value).unwrap_or_else(|| body.to_owned()),
        None => body.to_owned(),
    };
    let text = ui::bounded(text.trim(), 512 * 1024);
    if text.is_empty() { Err("The chatbot sent an empty answer".into()) } else { Ok(text) }
}

async fn ask(key: &str, bot: &str, question: &str) -> Result<String, String> {
    let address = format!("https://api.chatwith.tools/v1/chatbot/{}/chat", kit::encoded(bot));
    let request = web::Request::post(address, json!({"message": question, "stream": false})).bearer(key).timeout(110);
    let reply = request.send().await?;
    match reply.status {
        401 | 403 => Err("Chatwith rejected the API key. Copy the key from your Chatwith account page into the extension settings.".into()),
        404 => Err("Chatwith has no chatbot with this ID. Check the chatbot ID in the extension settings.".into()),
        _ => answer(&reply.success()?.text()),
    }
}

fn message(mut view: View, state: &mut Value, title: &str, body: &str, mut actions: Vec<String>) -> Value {
    actions.push(view.act("Open Settings", "settings", Value::Null));
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(body));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    view.finish(state, "Ask", root)
}

fn form(state: &mut Value) -> Value {
    let mut view = View::default();
    let send = view.submit("Ask", "ask", Value::Null);
    let field = ui::node("Form.TextArea", json!({"id": "question", "title": "Question", "placeholder": "What do you want to know?"}), vec![]);
    view.finish(state, "Ask", ui::node("Form", json!({"actionIds": [send]}), vec![field]))
}

async fn show(payload: &Value, state: &mut Value) -> CoreResult {
    let setting = |name: &str| ui::text(&payload["preferences"], name).trim().to_owned();
    let (key, bot, question) = (setting("apiKey"), setting("chatbotId"), ui::text(state, "question").trim().to_owned());
    let mut view = View::default();
    if key.is_empty() || bot.is_empty() {
        let account = view.act("Open Chatwith Account", "open", "https://chatwith.tools/app/account");
        let body = "Enter the API key of your Chatwith account and the ID of your chatbot in the settings of this extension.";
        return Ok(message(view, state, "Set Up Chatwith", body, vec![account]));
    }
    if question.is_empty() {
        return Ok(form(state));
    }
    let again = view.act("Ask Again", "refresh", Value::Null);
    Ok(match ask(&key, &bot, &question).await {
        Ok(text) => {
            let copy = view.act("Copy Answer", "copy", text.clone());
            let root = ui::node("Detail", json!({"markdown": text, "actionIds": [copy, again]}), vec![]);
            view.finish(state, &kit::clip(&ui::clean_line(&question, 400), 80), root)
        }
        Err(reason) => message(view, state, "No Answer", &reason, vec![again]),
    })
}

/// A question can start automations of the chatbot, so it is sent only on opening and on a click.
pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => return result,
        Next::Draw(again) => {
            if op == "extension:run-command" {
                state["question"] = payload["argumentValues"]["question"].clone();
            } else if !again {
                return Ok(tezbar_extension_sdk::unchanged());
            }
        }
        Next::Act(..) => {
            let question = ui::text(&payload["formValues"], "question").trim().to_owned();
            if question.is_empty() {
                return Err("Type a question first".into());
            }
            state["question"] = json!(question);
        }
    }
    show(payload, state).await
}

#[cfg(test)]
mod tests {
    use super::answer;

    #[test]
    fn text_and_wrapped_text_are_read() {
        assert_eq!(answer(" **Да** 👋\n").as_deref(), Ok("**Да** 👋"));
        assert_eq!(answer("\"quoted\"").as_deref(), Ok("quoted"));
        assert_eq!(answer("{\"id\": 4, \"text\": \"inside\"}").as_deref(), Ok("inside"));
        assert_eq!(answer("42").as_deref(), Ok("42"));
        assert_eq!(answer("{\"odd\": 1}").as_deref(), Ok("{\"odd\": 1}"));
        assert!(answer("  ").is_err() && answer("\"\"").is_err());
    }
}
