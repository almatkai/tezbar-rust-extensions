//! Send to flomo: sends a memo to the personal API address of a flomo account.
use crate::kit::{self, text, typed, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://v.flomoapp.com/mine";
const NO_API: &str = "Add your personal flomo API address in the extension settings. It starts with https:// and flomo shows it in the settings of your account, under API.";

struct Flomo {
    api: Result<(String, String), Fault>,
    tags: String,
}

fn memo(payload: &Value) -> Result<String, Fault> {
    let (memo, tags) = (text(&payload["formValues"], "memo"), typed(payload, "tags"));
    if memo.trim().is_empty() {
        return Err("Write a memo first".into());
    }
    Ok(if tags.is_empty() { memo.to_owned() } else { format!("{memo}\n{tags}") })
}

impl App for Flomo {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        self.api.clone().map(|_| ())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Send Memo";
        if screen["kind"] == "done" {
            let actions = vec![view.action("Send Another Memo", "another", Value::Null), view.action("Open flomo", "open", SITE)];
            return (title.into(), kit::page("# Sent\n\nThe memo is in your flomo.", actions));
        }
        let actions = vec![view.submit(title, "send", Value::Null), view.action("Open flomo", "open", SITE)];
        let fields = vec![
            kit::field("TextArea", "memo", "Memo", json!({"placeholder": "What do you want to remember?", "required": true})),
            kit::field("TextField", "tags", "Tags", json!({"placeholder": "#tag #another, separated by spaces", "defaultValue": self.tags})),
        ];
        (title.into(), kit::form(title, fields, actions))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "send" => {
                let (api, secret) = self.api.clone()?;
                let request = web::Request::post(api, json!({"content": memo(payload)?})).timeout(20);
                let answer = kit::write(request, &secret).await?;
                if answer["code"].as_i64() != Some(0) {
                    let reason = ui::clean_line(text(&answer, "message"), 1000).replace(&secret, "***");
                    let reason = if reason.is_empty() { "Check the API address in the extension settings." } else { &reason };
                    return Err(format!("flomo did not take the memo. {reason}").into());
                }
                Ok(After::Swap(json!({"kind": "done"}), "Memo sent".into()))
            }
            "another" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let tags = ui::clean_line(text(&payload["preferences"], "defaultTags"), 1000);
    let flomo = Flomo { api: kit::webhook(payload, "api", NO_API), tags };
    kit::serve(&flomo, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_go_on_the_last_line() {
        let form = |text: &str, tags: &str| memo(&json!({"formValues": {"memo": text, "tags": tags}}));
        assert_eq!(form("Привет\n 🙂", " #a #b "), Ok("Привет\n 🙂\n#a #b".into()));
        assert_eq!(form("x", " "), Ok("x".into()));
        assert!(form(" \n", "#a").is_err() && memo(&json!({})).is_err());
    }
}
