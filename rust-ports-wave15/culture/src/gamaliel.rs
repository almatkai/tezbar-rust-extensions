//! Bible questions answered by the public Gamaliel service, with links to the passages.
use crate::shared::{common, list, search_list, term, Page, ACT, RUN, SEARCH};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.gamaliel.ai/v1/chat/completions";
const SITE: &str = "https://gamaliel.ai";
const MODEL: &str = "gpt-5.6-luna";
const MOST_QUESTIONS: usize = 20;
const BIBLES: [(&str, &str); 9] = [
    ("eng-us-niv", "NIV — New International Version"),
    ("eng-kjv", "KJV — King James Version"),
    ("eng-esv", "ESV — English Standard Version"),
    ("eng-web", "WEB — World English Bible"),
    ("spa-niv-2022", "NVI — Nueva Versión Internacional"),
    ("por-niv-23", "NVI — Nova Versão Internacional"),
    ("kor-niv-1985", "현대인 — 현대인의 성경"),
    ("arb-onav-2012", "الحياة — كتاب الحياة"),
    ("ukr-onpu-2022", "ВНПУ — Відкритий Новий Переклад"),
];
const LIMIT_REACHED: &str = "A conversation can have 20 questions. Start a new conversation to keep asking.";

/// The answer in a stream of server-sent events, or in one JSON reply.
fn read_answer(body: &str) -> Result<String, String> {
    let mut answer = String::new();
    let plain = Some(body.trim()).filter(|b| b.starts_with('{'));
    let events = body.lines().filter_map(|line| line.trim().strip_prefix("data:"));
    for data in events.chain(plain) {
        // Keep-alive lines and "[DONE]" are not JSON.
        let Ok(event) = serde_json::from_str::<Value>(data.trim()) else { continue };
        if let Some(reason) = event["error"]["message"].as_str() {
            return Err(format!("Gamaliel stopped answering: {}", ui::clean_line(reason, 300)));
        }
        let choice = &event["choices"][0];
        let part = choice["delta"]["content"].as_str().or(choice["message"]["content"].as_str());
        answer.push_str(part.unwrap_or_default());
    }
    let answer = ui::bounded(answer.trim(), 200_000);
    if answer.is_empty() {
        return Err("Gamaliel sent an empty answer. Try again in a moment.".into());
    }
    // Pictures would be loaded from the web without asking.
    Ok(answer.replace("![", "[").replace("](/read/", &format!("]({SITE}/read/")))
}

fn read_error(status: u16, body: &str) -> String {
    let error = serde_json::from_str::<Value>(body).unwrap_or_default();
    match (ui::text(&error["error"], "code"), status) {
        ("conversation_limit_exceeded", _) => LIMIT_REACHED.into(),
        ("rate_limit_exceeded", _) | (_, 429) => "Gamaliel answers three questions a minute. Wait a minute and try again.".into(),
        (_, 500..=599) => format!("Gamaliel is having problems (HTTP {status}). Try again later."),
        _ => {
            let reason = ui::clean_line(ui::text(&error["error"], "message"), 300);
            let reason = if reason.is_empty() { "no reason given".into() } else { reason };
            format!("Gamaliel refused the question (HTTP {status}): {reason}")
        }
    }
}

async fn ask(preferences: &Value, bible: &str, messages: &Value) -> Result<String, String> {
    let preference = |key: &str, other: &str| match ui::text(preferences, key) {
        "" => other.to_owned(),
        value => value.to_owned(),
    };
    let words: u32 = ui::text(preferences, "maxWords").parse().unwrap_or(300);
    let body = json!({
        "model": MODEL,
        "messages": messages,
        "stream": true,
        "theology": preference("theology", "default"),
        "profile": preference("profile", "universal_explorer"),
        "bible_id": bible,
        "max_words": words,
    });
    let reply = web::Request::post(API, body).header("Accept", "text/event-stream").timeout(100).send().await?;
    if !reply.ok() {
        return Err(read_error(reply.status, &reply.text()));
    }
    read_answer(&reply.text())
}

/// The first passage an answer links to: its name and address.
fn citation(answer: &str) -> Option<(String, String)> {
    static LINK: OnceLock<Option<Regex>> = OnceLock::new();
    let link = LINK.get_or_init(|| Regex::new(r"\[([^\]]+)\]\((https://gamaliel\.ai/read/[^)\s]+)\)").ok());
    let found = link.as_ref()?.captures(answer)?;
    Some((ui::clean_line(&found[1], 60), found[2].to_owned()))
}

fn questions(state: &Value) -> usize {
    list(&state["messages"]).iter().filter(|m| m["role"] == "user").count()
}

/// Adds a question. One that got no answer is replaced.
fn add_question(state: &mut Value, question: &str) -> Result<(), String> {
    let mut messages = list(&state["messages"]).to_vec();
    if messages.last().is_some_and(|m| m["role"] == "user") {
        messages.pop();
    }
    if messages.iter().filter(|m| m["role"] == "user").count() >= MOST_QUESTIONS {
        return Err(LIMIT_REACHED.into());
    }
    messages.push(json!({"role": "user", "content": question}));
    state["messages"] = Value::Array(messages);
    Ok(())
}

async fn answer(preferences: &Value, state: &mut Value) {
    let result = ask(preferences, ui::text(state, "bible"), &state["messages"]).await;
    state["problem"] = Value::Null;
    match result {
        Ok(text) => {
            if let Some(messages) = state["messages"].as_array_mut() {
                messages.push(json!({"role": "assistant", "content": text}));
            }
        }
        Err(reason) => state["problem"] = reason.into(),
    }
}

fn show_answer(state: &mut Value) -> Value {
    let messages = list(&state["messages"]);
    let last = |role: &str| {
        let message = messages.iter().rev().find(|m| m["role"] == role);
        message.map(|m| ui::text(m, "content").to_owned()).unwrap_or_default()
    };
    let question = last("user");
    let mut view = ui::View::default();
    let mut actions = vec![];
    let mut markdown = format!("> *{}*\n\n", ui::escape_markdown(&question));
    if let Some(reason) = state["problem"].as_str() {
        markdown.push_str(&format!("**No answer yet**\n\n{}", ui::escape_markdown(reason)));
        actions.push(view.action("Try Again", "again", Value::Null));
    } else {
        let answer = last("assistant");
        markdown.push_str(&answer);
        if let Some((name, link)) = citation(&answer) {
            actions.push(view.action(&format!("Open {name}"), "open", link));
        }
        actions.push(view.action("Copy Answer", "copy", answer));
    }
    actions.push(view.action("Ask Another Question", "back", Value::Null));
    actions.push(view.action("New Conversation", "new", Value::Null));
    actions.push(view.action("Copy Question", "copy", question.as_str()));
    actions.push(view.action("Open Gamaliel", "open", SITE));
    Page { title: "Bible Q&A", markdown, actions, facts: vec![], back: true }.show(view, state)
}

fn show_search(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let mut actions = vec![view.action("Ask", "ask", Value::Null)];
    let asked = questions(state);
    let mut hint = "Type a question and press Enter. It is sent to gamaliel.ai, which answers with links to the passages.".to_owned();
    if asked > 0 {
        actions.push(view.action("Show Last Answer", "show", Value::Null));
        actions.push(view.action("New Conversation", "new", Value::Null));
        hint.push_str(&format!(" The next question continues this conversation ({asked} of {MOST_QUESTIONS} asked)."));
    }
    actions.push(view.action("Open Gamaliel", "open", SITE));
    let title = if query.is_empty() { "Ask the Bible a question" } else { &query };
    let row = ui::empty("List.EmptyView", title, &hint, &actions);
    let mut root = search_list(&query, "Ask any question", vec![row]);
    let bible = ui::text(state, "bible");
    root["props"]["searchBarAccessory"] = view.dropdown("Bible Translation", bible, "bible", BIBLES.into_iter());
    view.finish(state, "Bible Q&A", root)
}

fn known_bible(id: &str) -> &'static str {
    BIBLES.iter().find(|(known, _)| *known == id).map_or(BIBLES[0].0, |(known, _)| known)
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        RUN => *state = json!({"bible": known_bible(ui::text(preferences, "bibleId")), "query": term(payload), "messages": []}),
        SEARCH => state["query"] = ui::clean_line(ui::text(payload, "searchText"), 4000).into(),
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "ask" => {
                        let question = ui::text(state, "query").to_owned();
                        if question.is_empty() {
                            return Err("Type a question first".into());
                        }
                        add_question(state, &question)?;
                        answer(preferences, state).await;
                        state["shown"] = json!(true);
                    }
                    "again" => answer(preferences, state).await,
                    "show" => state["shown"] = json!(true),
                    "back" => {
                        state["shown"] = json!(false);
                        state["query"] = "".into();
                    }
                    "new" => {
                        for (key, value) in [("messages", json!([])), ("shown", json!(false)), ("query", json!("")), ("problem", Value::Null)] {
                            state[key] = value;
                        }
                    }
                    "bible" => state["bible"] = known_bible(ui::text(&payload["formValues"], "value")).into(),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Ok(if state["shown"] == true { show_answer(state) } else { show_search(state) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_from_the_stream() {
        let stream = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n: ping\ndata: {\"choices\":[{\"delta\":{\"content\":\"See [Иоанна 3](/read/JHN/3?verse=16)\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\" ![x](y).\"}}]}\ndata: [DONE]\n";
        let answer = read_answer(stream).unwrap();
        assert_eq!(answer, "See [Иоанна 3](https://gamaliel.ai/read/JHN/3?verse=16) [x](y).");
        assert_eq!(citation(&answer), Some(("Иоанна 3".into(), "https://gamaliel.ai/read/JHN/3?verse=16".into())));
        assert_eq!(citation("[a](https://example.com/read/x)"), None);
        assert_eq!(read_answer("{\"choices\":[{\"message\":{\"content\":\"whole\"}}]}").as_deref(), Ok("whole"));
        for bad in ["", "data: [DONE]", "<html>", "data: {\"choices\":[]}"] {
            assert!(read_answer(bad).unwrap_err().contains("empty"), "{bad}");
        }
        assert!(read_answer("data: {\"error\":{\"message\":\"overloaded\"}}").unwrap_err().contains("overloaded"));
    }

    #[test]
    fn refusals_are_explained() {
        assert!(read_error(429, "").contains("Wait a minute"));
        assert!(read_error(400, "{\"error\":{\"code\":\"conversation_limit_exceeded\"}}").contains("new conversation"));
        assert!(read_error(400, "{\"error\":{\"message\":\"bad\\nmodel\"}}").contains("bad model"));
        assert!(read_error(502, "<html>").contains("502"));
    }

    #[test]
    fn a_question_without_an_answer_is_replaced() {
        let mut state = json!({"messages": []});
        add_question(&mut state, "one").unwrap();
        add_question(&mut state, "two").unwrap();
        assert_eq!(state["messages"], json!([{"role": "user", "content": "two"}]));
        for n in 0..MOST_QUESTIONS {
            state["messages"].as_array_mut().unwrap().push(json!({"role": "assistant", "content": "a"}));
            assert_eq!(add_question(&mut state, "next").is_ok(), n < MOST_QUESTIONS - 1);
        }
        assert_eq!(known_bible("eng-kjv"), "eng-kjv");
        assert_eq!(known_bible("другой"), "eng-us-niv");
    }
}