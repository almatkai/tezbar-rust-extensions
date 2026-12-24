//! Scira: asks the Scira service a question and shows the answer.
//!
//! Since the service closed this address to visitors without an account (HTTP 401), the answer
//! screen mostly explains that and offers the same question on scira.ai.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://scira.ai/api/raycast";
const SOURCES: [(&str, &str); 2] = [("web", "Web"), ("x", "X (Twitter)")];
/// A question of at most this many bytes still makes an address that opens.
const LONGEST: usize = 1200;

fn page_address(question: &str) -> String {
    kit::link("https://scira.ai/", &[("q", question)])
}

/// The answer is Markdown by design. Its pictures would load from anywhere, so they become links.
fn answer_text(raw: &str) -> String {
    ui::bounded(raw, 200_000).replace("![", "[")
}

async fn ask(question: &str, source: &str) -> Result<Value, kit::Fault> {
    let body = json!({
        "messages": [{"role": "user", "parts": [{"type": "text", "text": question}]}],
        "model": "scira-default", "group": source,
    });
    let reply = web::Request::post(API, body).timeout(90).send().await?;
    match reply.status {
        401 | 403 => Err("Scira no longer answers without an account, so the answer cannot be shown here. Open the question on scira.ai instead.".into()),
        404 => Err("Scira's address for this extension is gone. Open the question on scira.ai instead.".into()),
        _ => {
            let text = reply.success()?.text();
            if text.trim().is_empty() {
                return Err("Scira sent an empty answer".into());
            }
            Ok(json!(answer_text(&text)))
        }
    }
}

fn draw_form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = vec![view.submit("Search", "ask", Value::Null), view.submit("Open in Browser", "browse", Value::Null)];
    let fields = vec![
        kit::text_field("TextField", "query", "Question", "What would you like to know?", ui::text(state, "query")),
        kit::choice("group", "Source", ui::text(state, "group"), SOURCES.into_iter()),
    ];
    kit::finish(view, state, "Search Scira", kit::form("Search Scira", fields, actions))
}

fn draw_answer(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let question = ui::text(state, "query").to_owned();
    let fault = state["fault"].clone();
    let browse = view.action("Open in Browser", "open", page_address(&question));
    let mut root = if fault.is_object() {
        let ids = vec![browse, kit::refresh(&mut view), view.action("New Search", "back", Value::Null)];
        kit::fault_page("No answer from Scira", &fault, ids)
    } else {
        let answer = ui::text(state, "answer").to_owned();
        let ids = vec![
            view.action("Copy Answer", "copy", answer.as_str()),
            browse,
            kit::refresh(&mut view),
            view.action("New Search", "back", Value::Null),
        ];
        kit::page(&format!("## {}\n\n{answer}", ui::escape_markdown(&question)), ids)
    };
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    kit::finish(view, state, "Search Scira", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut asking = false;
    match op {
        kit::RUN => *state = json!({"screen": "form", "query": "", "group": "web"}),
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "ask" | "browse" => {
                    let question = ui::text(&payload["formValues"], "query").trim();
                    if question.is_empty() {
                        return Err("Type a question first".into());
                    }
                    if question.len() > LONGEST {
                        return Err("The question is too long. Shorten it.".into());
                    }
                    if verb == "browse" {
                        return ui::open_url(ctx, &page_address(question)).await;
                    }
                    let source = kit::chosen(payload, "group", SOURCES.iter().map(|(value, _)| *value));
                    state["query"] = json!(question);
                    state["group"] = json!(if source.is_empty() { "web" } else { source });
                    state["screen"] = json!("answer");
                    asking = true;
                }
                "refresh" => asking = true,
                "back" => state["screen"] = json!("form"),
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    if asking {
        let answer = ask(ui::text(state, "query"), ui::text(state, "group")).await;
        kit::keep(state, "answer", answer);
    }
    Ok(if state["screen"] == "answer" { draw_answer(state) } else { draw_form(state) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_do_not_load_pictures() {
        assert_eq!(answer_text("a ![x](https://t.co/p) **b**"), "a [x](https://t.co/p) **b**");
        assert!(answer_text(&"ж".repeat(300_000)).len() <= 200_000);
    }

    #[test]
    fn questions_go_to_the_website() {
        assert_eq!(page_address("что & как?"), "https://scira.ai/?q=%D1%87%D1%82%D0%BE+%26+%D0%BA%D0%B0%D0%BA%3F");
        assert!(web::safe_link(&page_address(&"🙂".repeat(LONGEST / 4))).is_some());
    }
}
