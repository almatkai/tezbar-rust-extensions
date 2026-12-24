//! You.com Search: a form that opens the question in a You.com chat mode.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MODES: [(&str, &str); 5] = [
    ("default", "Smart (free)"),
    ("agent", "Genius: works in several steps"),
    ("research", "Research: longer reports with sources"),
    ("custom", "Custom: choose the model yourself"),
    ("create", "Create: makes an image"),
];

/// A question of at most this many bytes still makes an address that opens.
const LONGEST: usize = 1200;

fn address(question: &str, mode: &str) -> String {
    kit::link("https://you.com/search", &[("q", question), ("tbm", "youchat"), ("chatMode", mode)])
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = vec![view.submit("Ask You.com", "ask", Value::Null)];
    let fields = vec![
        kit::text_field("TextArea", "query", "Question", "Ask anything...", ""),
        kit::choice("chatMode", "Chat Mode", "default", MODES.into_iter()),
        kit::describe("", "The answer opens in your browser. You.com may ask you to sign in; some modes need a paid plan."),
    ];
    kit::finish(view, state, "Ask You.com", kit::form("Ask You.com", fields, actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        kit::RUN => *state = json!({}),
        kit::ACT => {
            if let Some(("ask", _)) = ui::route(state, payload).as_ref().map(|(verb, data)| (verb.as_str(), data)) {
                let question = ui::text(&payload["formValues"], "query").trim();
                if question.is_empty() {
                    return Err("Type a question first".into());
                }
                if question.len() > LONGEST {
                    return Err("The question is too long for a web address. Shorten it.".into());
                }
                let mode = kit::chosen(payload, "chatMode", MODES.iter().map(|(value, _)| *value));
                return ui::open_url(ctx, &address(question, if mode.is_empty() { "default" } else { mode })).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tezbar_port_kit::web;

    #[test]
    fn the_longest_question_opens() {
        let question = "🙂".repeat(LONGEST / 4);
        assert!(web::safe_link(&address(&question, "research")).is_some());
        assert_eq!(address("a b\nж", "agent"), "https://you.com/search?q=a+b%0A%D0%B6&tbm=youchat&chatMode=agent");
    }
}
