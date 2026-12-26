//! SiteSpeakAI: asks the user's own chatbot one question and shows the answer with its sources.
use crate::kit::{self, text, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "SiteSpeakAI";

fn question(payload: &Value) -> String {
    ui::bounded(text(&payload["argumentValues"], "question"), 8000).trim().to_owned()
}

/// The three settings, or the name of the first one that is missing.
fn account(payload: &Value) -> Result<[&str; 3], Fault> {
    let missing = |title: &str| Fault::setup("Finish the Setup", format!("Fill in “{title}” in the settings of this extension."));
    Ok([
        kit::key(payload, "apiToken").ok_or_else(|| missing("API token"))?,
        kit::setting(payload, "chabotId").ok_or_else(|| missing("Chatbot ID"))?,
        kit::setting(payload, "visitorId").ok_or_else(|| missing("Visitor ID"))?,
    ])
}

fn sources(answer: &Value) -> Vec<String> {
    kit::array(&answer["urls"]).iter().filter_map(|url| web::safe_link(url.as_str()?)).take(50).collect()
}

struct Chatbot;

impl App for Chatbot {
    fn home(&self, _: &str, payload: &Value) -> Value {
        json!({"question": question(payload), "retry": "Ask Again"})
    }

    /// Runs once when the command starts. Only "Ask Again" sends the question another time.
    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let asked = text(screen, "question").to_owned();
        if asked.is_empty() {
            return Err(Fault::titled("No Question", "Start the command again and type a question."));
        }
        let [token, chatbot, visitor] = account(payload)?;
        let url = format!("https://api.sitespeak.ai/v1/{}/query", sdk::encode_component(chatbot));
        let request = web::Request::post(url, json!({"prompt": asked, "conversation_id": visitor})).bearer(token);
        let reply = request.limit(2 << 20).timeout(60).send().await;
        let reply = reply.map_err(|error| Fault::titled("No Answer", format!("{error}. The question may have reached the chatbot all the same.")))?;
        let answer = kit::judge(&reply, SERVICE).map_err(|fault| match fault.status {
            401 | 403 => Fault::setup("Token Refused", format!("{SERVICE} did not accept the API token.")),
            404 => Fault::setup("Chatbot Not Found", format!("{SERVICE} does not know a chatbot with this ID.")),
            _ => fault,
        })?;
        let words = kit::tame(text(&answer, "text"));
        let urls = sources(&answer);
        if words.trim().is_empty() && urls.is_empty() {
            return Err(Fault::titled("Empty Answer", "The chatbot answered without any text."));
        }
        screen["answer"] = json!({"text": words, "urls": urls});
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let answer = &screen["answer"];
        let (words, urls) = (text(answer, "text"), sources(answer));
        let mut markdown = words.to_owned();
        let mut ids = vec![kit::copy(view, "Copy Answer", words, "Answer Copied")];
        if !urls.is_empty() {
            markdown.push_str("\n\n**Sources:**\n");
        }
        for url in &urls {
            markdown.push_str(&format!("\n- {}", kit::md_link(url, url)));
            ids.push(kit::grouped_action(view, "Sources", &format!("Open {}", ui::clean_line(url, 120)), "open", url.as_str()));
        }
        (text(screen, "question").into(), kit::detail(&markdown, vec![], ids))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Chatbot, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_setting_is_named() {
        let mut payload = json!({"preferences": {"apiToken": "t", "chabotId": "c", "visitorId": "Имя"}});
        assert_eq!(account(&payload).unwrap(), ["t", "c", "Имя"]);
        payload["preferences"]["chabotId"] = json!(" ");
        assert!(account(&payload).unwrap_err().message.contains("Chatbot ID"));
        payload["preferences"]["apiToken"] = json!("a b");
        assert!(account(&payload).unwrap_err().message.contains("API token"));
    }

    #[test]
    fn only_web_links_are_sources() {
        assert_eq!(sources(&json!({"urls": ["https://e.org/a", "javascript:1", 5, null]})), ["https://e.org/a"]);
        assert!(sources(&json!({"urls": "https://e.org"})).is_empty());
    }
}
