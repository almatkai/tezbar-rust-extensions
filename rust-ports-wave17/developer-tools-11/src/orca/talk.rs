//! What was said between a person and an agent, as `orca agent read` tells it.
use super::cli::{call, Problem};
use crate::kit::{self, array, text, Page, View};
use serde_json::{json, Value};

/// `[role, text]` of every message, with the pieces of one answer joined.
fn entries(answer: &Value) -> Vec<Value> {
    let mut found: Vec<(String, String)> = vec![];
    for raw in array(&answer["entries"]) {
        let (role, said) = match text(raw, "kind") {
            "error" => ("error", [text(raw, "text"), text(raw, "message"), "Error without details."].into_iter().find(|said| !said.is_empty()).unwrap_or_default()),
            // A tool call is a message without text.
            "message" if !text(raw, "text").is_empty() => (text(raw, "role"), text(raw, "text")),
            _ => continue,
        };
        match found.last_mut().filter(|(last, _)| last == role && role != "error") {
            Some((_, before)) => {
                before.push_str("\n\n");
                before.push_str(said);
            }
            None => found.push((role.to_owned(), said.to_owned())),
        }
    }
    found.into_iter().map(|(role, said)| json!([role, kit::plain(&said, 200_000)])).collect()
}

/// `state` is empty when Orca names none, which never means that the agent is done.
pub async fn read(payload: &Value, session: &str) -> Result<Value, Problem> {
    let answer = call(payload, &["agent", "read", session, "--limit", "50"]).await?;
    Ok(json!({"state": answer["state"], "entries": entries(&answer), "limited": answer["limited"] == true}))
}

/// The answer to the last question.
pub fn reply(talk: &Value) -> Option<&str> {
    let last = array(&talk["entries"]).iter().rev().find(|entry| entry[0] == "assistant" || entry[0] == "user")?;
    last[1].as_str().filter(|_| last[0] == "assistant")
}

/// The error at the end of the conversation.
pub fn error(talk: &Value) -> Option<&str> {
    let last = array(&talk["entries"]).last()?;
    last[1].as_str().filter(|_| last[0] == "error")
}

/// Untrusted text as a quotation.
pub fn quote(raw: &str) -> String {
    let lines: Vec<String> = kit::plain(raw, 20_000).lines().map(|line| format!("> {}", tezbar_port_kit::ui::escape_markdown(line))).collect();
    lines.join("  \n")
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let talk = &screen["talk"];
    let author = kit::line(text(screen, "author"));
    let mut blocks: Vec<String> = array(&talk["entries"])
        .iter()
        .map(|entry| {
            let said = entry[1].as_str().unwrap_or_default();
            match entry[0].as_str() {
                Some("error") => format!("**Error**\n\n{}", quote(said)),
                Some("user") => format!("**You**\n\n{}", super::spoken(said)),
                _ => format!("**{}**\n\n{}", tezbar_port_kit::ui::escape_markdown(&author), super::spoken(said)),
            }
        })
        .collect();
    if talk["state"] == "working" {
        blocks.push("*Working…*".into());
    }
    if blocks.is_empty() {
        blocks.push("*No messages.*".into());
    }
    let mut markdown = blocks.join("\n\n---\n\n");
    if talk["limited"] == true {
        markdown = format!("*Orca left out or shortened older messages.*\n\n{markdown}");
    }
    let mut actions = vec![];
    if let Some(last) = array(&talk["entries"]).iter().rfind(|entry| entry[0] == "assistant").and_then(|entry| entry[1].as_str()) {
        actions.push(kit::copy(view, "Copy Last Message", last, "Message copied"));
    }
    actions.push(kit::refresh(view));
    Page::new(text(screen, "title"), kit::detail(&markdown, &[], actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn talk(raw: Value) -> Value {
        json!({"entries": entries(&json!({"entries": raw}))})
    }

    #[test]
    fn pieces_of_one_answer_are_joined() {
        let all = talk(json!([
            {"kind": "message", "role": "user", "text": "Привет"},
            {"kind": "message", "role": "assistant", "text": "a"},
            {"kind": "message", "role": "assistant"},
            {"kind": "tool", "text": "x"},
            {"kind": "message", "role": "assistant", "text": "b"},
        ]));
        assert_eq!(all["entries"], json!([["user", "Привет"], ["assistant", "a\n\nb"]]));
        assert_eq!((reply(&all), error(&all)), (Some("a\n\nb"), None));
    }

    #[test]
    fn an_answer_belongs_to_the_last_question() {
        let open = talk(json!([{"kind": "message", "role": "assistant", "text": "old"}, {"kind": "message", "role": "user", "text": "new"}, {"kind": "error"}]));
        assert_eq!((reply(&open), error(&open)), (None, Some("Error without details.")));
        assert_eq!((reply(&json!({})), error(&json!(5))), (None, None));
        assert!(entries(&json!({"entries": {"a": 1}})).is_empty());
    }

    #[test]
    fn quotations_are_not_markdown() {
        assert_eq!(quote("a *b*\nc"), "> a \\*b\\*  \n> c");
    }
}
