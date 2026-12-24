//! Save to Cubox: sends an address or a note to the personal API address of a Cubox account.
use crate::kit::{self, text, typed, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://cubox.pro";
const NO_API: &str = "Add your personal Cubox API address in the extension settings. It starts with https:// and Cubox shows it under Preferences, Extensions, API Extension.";
const MEMO_LIMIT: usize = 3000;

struct Cubox {
    api: Result<(String, String), Fault>,
}

/// What is sent to Cubox for a filled in form.
fn card(payload: &Value) -> Result<Value, Fault> {
    let content = typed(payload, "content");
    let memo = typed(payload, "type") == "memo";
    let content = match memo {
        true if content.is_empty() => return Err("Write a note first".into()),
        true if content.chars().count() > MEMO_LIMIT => return Err(format!("Cubox accepts notes of up to {MEMO_LIMIT} characters. This one has {}.", content.chars().count()).into()),
        true => content.to_owned(),
        false => kit::web_url(content).ok_or("Enter a full web address that starts with http:// or https://")?,
    };
    let tags: Vec<&str> = typed(payload, "tags").split_whitespace().collect();
    let kind = if memo { "memo" } else { "url" };
    Ok(json!({"type": kind, "content": content, "title": typed(payload, "title"), "description": typed(payload, "description"), "tags": tags, "folder": typed(payload, "folder")}))
}

impl App for Cubox {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        self.api.clone().map(|_| ())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Save to Cubox";
        if screen["kind"] == "done" {
            let actions = vec![view.action("Save Another", "another", Value::Null), view.action("Open Cubox", "open", SITE)];
            let what = if screen["memo"] == true { "note" } else { "address" };
            return (title.into(), kit::page(&format!("# Saved\n\nCubox has your {what}."), actions));
        }
        let actions = vec![view.submit("Save", "save", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        let fields = vec![
            kit::field("Dropdown", "type", "Type", json!({"options": [["url", "Web address"], ["memo", "Note"]], "defaultValue": "url"})),
            kit::field("TextArea", "content", "Content", json!({"placeholder": "https://example.com/page, or up to 3000 characters of text for a note", "required": true})),
            kit::field("TextField", "title", "Card Title", json!({"placeholder": "Optional"})),
            kit::field("TextArea", "description", "Card Description", json!({"placeholder": "Optional"})),
            kit::field("TextField", "tags", "Tags", json!({"placeholder": "Optional, separated by spaces"})),
            kit::field("TextField", "folder", "Folder", json!({"placeholder": "Optional"})),
        ];
        (title.into(), kit::form(title, fields, actions))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let (api, secret) = self.api.clone()?;
                let card = card(payload)?;
                let memo = card["type"] == "memo";
                let answer = kit::write(web::Request::post(api, card).timeout(20), &secret).await?;
                if answer["code"].as_i64() != Some(200) {
                    let reason = ui::clean_line(text(&answer, "message"), 1000).replace(&secret, "***");
                    let reason = if reason.is_empty() { "Check the API address in the extension settings." } else { &reason };
                    return Err(format!("Cubox did not save this. {reason}").into());
                }
                Ok(After::Swap(json!({"kind": "done", "memo": memo}), "Saved to Cubox".into()))
            }
            "another" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let cubox = Cubox { api: kit::webhook(payload, "api", NO_API) };
    kit::serve(&cubox, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_checked_before_it_is_sent() {
        let form = |kind: &str, content: &str| card(&json!({"formValues": {"type": kind, "content": content, "tags": " a  б "}}));
        let sent = form("url", " https://example.com/a ").unwrap();
        assert_eq!((&sent["content"], &sent["tags"], &sent["title"]), (&json!("https://example.com/a"), &json!(["a", "б"]), &json!("")));
        assert!(form("memo", &"я".repeat(MEMO_LIMIT)).is_ok());
        assert!(form("memo", &"я".repeat(MEMO_LIMIT + 1)).unwrap_err().message.contains("3001"));
        for (kind, content) in [("url", ""), ("url", "example"), ("url", "https://a.b c"), ("memo", " "), ("", "text")] {
            assert!(form(kind, content).is_err(), "{kind} {content}");
        }
    }
}
