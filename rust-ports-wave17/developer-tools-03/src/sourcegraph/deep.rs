//! Deep Search: questions in plain language, their answers, and earlier conversations.
use super::{
    client::{Fault, Source},
    when, with_result, Step,
};
use crate::kit::{self, Panel, Place};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const API: &str = "/.api/deepsearch/v1";
const LONGEST_QUESTION: usize = 20_000;
const LONGEST_ANSWER: usize = 300_000;
/// How many times in a row the server may fail to tell the progress.
const MISSES: u64 = 5;

fn waiting(question: &Value) -> bool {
    matches!(ui::text(question, "status"), "pending" | "processing")
}

fn unfinished(conversation: &Value) -> bool {
    kit::list(&conversation["questions"]).iter().any(waiting)
}

/// `/<id>` of a conversation. The id is a number, or a text on newer servers.
fn place(id: &Value) -> Option<String> {
    let id = id.as_u64().map(|id| id.to_string()).or_else(|| id.as_str().filter(|id| !id.is_empty()).map(sdk::encode_component))?;
    Some(format!("{API}/{id}"))
}

fn address(source: &Source, conversation: &Value) -> String {
    let given = web::safe_link(ui::text(conversation, "share_url")).filter(|url| url.starts_with(&format!("{}/", source.instance)));
    given.unwrap_or_else(|| source.link(&format!("/deepsearch/{}", sdk::encode_component(ui::text(conversation, "read_token")))))
}

fn title_of(conversation: &Value) -> String {
    let first = kit::list(&conversation["questions"]).first().map(|question| ui::text(question, "question")).unwrap_or_default();
    let title = [ui::text(conversation, "title"), first].into_iter().find(|text| !text.trim().is_empty()).unwrap_or("Deep Search Conversation");
    kit::clip(&ui::clean_line(title, 1000), 200)
}

/// The name and the color of a state.
fn status(question: &Value) -> (String, &'static str) {
    if question["error"].is_object() {
        return ("Failed".into(), "red");
    }
    match ui::text(question, "status") {
        "completed" => ("Completed".into(), "green"),
        "cancelled" => ("Cancelled".into(), "secondary"),
        "pending" => ("Waiting".into(), "orange"),
        "processing" => ("Working".into(), "blue"),
        other => (ui::clean_line(other, 60), "secondary"),
    }
}

/// What a question shows: the answer, the reason of a failure, or the thoughts so far.
fn answer(question: &Value) -> String {
    let error = &question["error"];
    if error.is_object() {
        let line = |name: &str| ui::escape_markdown(&ui::clean_line(ui::text(error, name), 2000));
        let title = if line("title").is_empty() { "Deep Search could not answer".to_owned() } else { line("title") };
        return [format!("# {title}"), line("message"), line("details")].join("\n\n");
    }
    let text = ui::text(question, "answer");
    if !text.trim().is_empty() {
        return kit::clip(text, LONGEST_ANSWER).replace("![", "!\\[");
    }
    if !waiting(question) {
        return "There is no answer.".into();
    }
    let thoughts = kit::list(&question["turns"]).iter().rev().filter(|turn| turn["role"] != "user").map(|turn| ui::text(turn, "reasoning").trim()).find(|text| !text.is_empty());
    match thoughts {
        Some(thoughts) => format!("*Deep Search is working on the answer…*\n\n{}", kit::clip(thoughts, 20_000).replace("![", "!\\[")),
        None => "*Deep Search is working on the answer…*".into(),
    }
}

fn form(source: &Source, state: &mut Value) -> Value {
    let mut view = View::default();
    let ids = [view.send("Ask Deep Search", "ask", Value::Null), view.send("Open in Browser", "browse", Value::Null)];
    let field = json!({"id": "question", "title": "Question", "defaultValue": ui::text(state, "typed"), "placeholder": "How does the login work?"});
    let root = ui::node("Form", json!({"actionIds": ids}), vec![ui::node("Form.TextArea", field, vec![])]);
    let title = format!("Deep Search on {}", source.name());
    view.finish(state, &title, root)
}

fn one(source: &Source, state: &mut Value, question: &Value) -> Value {
    let (address, title) = (address(source, &state["conversation"]), title_of(&state["conversation"]));
    let mut view = View::default();
    let mut ids = vec![view.act("Continue in Browser", "open", address.clone()), view.act("Copy Link", "copy", address)];
    let text = ui::text(question, "answer");
    if !text.is_empty() {
        let copy = view.act("Copy Answer", "copy", text);
        view.shortcut(&copy, "c", true);
        ids.push(copy);
    }
    ids.push(view.act("Refresh", "refresh", Value::Null));
    let mut lines = vec![Place::Detail.label("Question", &kit::clip(&ui::clean_line(ui::text(question, "question"), 4000), 1000))];
    let asked = when(&question["created_at"]);
    if !asked.is_empty() {
        lines.push(Place::Detail.label("Asked", &asked));
    }
    lines.push(Place::Detail.tags("Status", &[status(question)]));
    for link in kit::list(&question["sources"]).iter().take(30) {
        if let Some(target) = Some(ui::text(link, "link")).filter(|link| !link.is_empty()).and_then(|link| web::safe_link(&source.link(link))) {
            let label = ui::clean_line(ui::text(link, "label"), 200);
            lines.push(Place::Detail.link("Source", if label.is_empty() { "Open" } else { &label }, &target));
        }
    }
    let mut markdown = answer(question);
    if let Some(problem) = state["problem"].as_str() {
        markdown = format!("> {} Refresh to look again.\n\n{markdown}", ui::escape_markdown(problem));
    }
    let back = view.hook("back", Value::Null);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back, "isLoading": waiting(question)}), vec![]);
    root["metadata"] = Place::Detail.metadata(lines);
    view.finish(state, &title, root)
}

fn questions(source: &Source, state: &mut Value) -> Value {
    let conversation = state["conversation"].clone();
    let address = address(source, &conversation);
    let mut view = View::default();
    let browser = view.act("Continue in Browser", "open", address.clone());
    let copy = view.act("Copy Link", "copy", address);
    let mut rows = vec![];
    for (index, question) in kit::list(&conversation["questions"]).iter().enumerate() {
        let ids = vec![view.act("Open Question", "pick", index), browser.clone(), copy.clone()];
        let title = kit::clip(&ui::clean_line(ui::text(question, "question"), 2000), 300);
        rows.push(ui::list_item(&format!("question-{index}"), if title.is_empty() { "Question" } else { &title }, &when(&question["created_at"]), Some(&status(question).0), ids));
    }
    let back = view.hook("back", Value::Null);
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter questions", "backActionId": back}), rows);
    view.finish(state, &title_of(&conversation), root)
}

fn conversation(source: &Source, state: &mut Value) -> Value {
    let all = kit::list(&state["conversation"]["questions"]);
    let chosen = state["question"].as_u64().and_then(|index| all.get(usize::try_from(index).ok()?)).cloned();
    match chosen {
        Some(question) => one(source, state, &question),
        None if all.len() > 1 => questions(source, state),
        None => {
            // A server that has not taken up the question yet lists none.
            let question = all.first().cloned().unwrap_or_else(|| json!({"question": state["typed"], "status": "pending"}));
            one(source, state, &question)
        }
    }
}

async fn list(source: &Source, state: &mut Value) -> Result<Value, Fault> {
    let reply = source.json(Method::GET, &format!("{API}?page_first=50&sort=-id&minimal=true"), None).await?;
    let all = reply.as_array().or_else(|| reply["conversations"].as_array()).ok_or("The Sourcegraph server sent something Tezbar cannot read.")?;
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    view.shortcut(&refresh, "r", false);
    let mut rows = vec![];
    for (index, conversation) in all.iter().enumerate().take(100) {
        let address = address(source, conversation);
        let title = title_of(conversation);
        let ids = vec![
            view.act("Open", "show", conversation["id"].clone()),
            view.act("Continue in Browser", "open", address.clone()),
            view.act("Copy Link", "copy", address),
            refresh.clone(),
            view.danger("Delete Conversation", "delete", json!({"id": conversation["id"], "title": title})),
        ];
        let count = kit::list(&conversation["questions"]).len();
        let subtitle = if count > 1 { format!("{count} questions") } else { String::new() };
        rows.push(ui::list_item(&format!("conversation-{index}"), &title, &subtitle, Some(&when(&conversation["updated_at"])), ids));
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No conversations yet", "Ask something with the Ask Deep Search command.", &[refresh]));
    }
    let title = format!("Deep Search on {}", source.name());
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter conversations"}), rows);
    Ok(view.finish(state, &title, root))
}

async fn load(source: &Source, id: &Value) -> Result<Value, Fault> {
    let path = place(id).ok_or("This conversation cannot be opened here.")?;
    let conversation = source.json(Method::GET, &path, None).await?;
    if conversation.is_object() { Ok(conversation) } else { Err("The Sourcegraph server sent something Tezbar cannot read.".into()) }
}

/// Looks whether an answer made progress.
async fn poll(source: &Source, state: &mut Value) -> Result<Value, Fault> {
    if !unfinished(&state["conversation"]) || !state["problem"].is_null() {
        return Ok(sdk::unchanged());
    }
    match load(source, &state["conversation"]["id"]).await {
        Ok(news) => {
            state["misses"] = json!(0);
            if news == state["conversation"] {
                return Ok(sdk::unchanged());
            }
            state["conversation"] = news;
        }
        Err(fault) => {
            let misses = state["misses"].as_u64().unwrap_or(0) + 1;
            state["misses"] = json!(misses);
            if fault != Fault::Token && misses < MISSES {
                return Ok(sdk::unchanged());
            }
            state["problem"] = json!(fault.text());
        }
    }
    Ok(conversation(source, state))
}

pub async fn handle(ctx: &ExtensionContext, source: &Source, step: &Step<'_>, state: &mut Value) -> Result<Value, Fault> {
    let listing = step.command == "deepSearchConversationsInstance";
    let mut notice = "";
    match step.verb {
        "start" => {}
        "ask" => {
            let question = kit::field(step.payload, "question").trim().to_owned();
            if question.is_empty() {
                return Err("Enter a question".into());
            }
            if question.len() > LONGEST_QUESTION {
                return Err("The question is too long".into());
            }
            let mut asked = source.json(Method::POST, API, Some(&json!({"question": question}))).await?;
            if place(&asked["id"]).is_none() {
                return Err("The Sourcegraph server sent something Tezbar cannot read.".into());
            }
            if kit::list(&asked["questions"]).is_empty() {
                asked["questions"] = json!([{"question": question, "status": "pending"}]);
            }
            state["typed"] = json!(question);
            state["conversation"] = asked;
        }
        "browse" => {
            let page = source.link(&format!("/deepsearch?q={}", sdk::encode_component(kit::field(step.payload, "question").trim())));
            return Ok(ui::open_url(ctx, &page).await?);
        }
        "poll" => return poll(source, state).await,
        "show" => {
            state["conversation"] = load(source, step.data).await?;
            state["question"] = Value::Null;
        }
        "pick" => state["question"] = step.data.clone(),
        "back" => {
            let inner = !state["question"].is_null() && kit::list(&state["conversation"]["questions"]).len() > 1;
            state["question"] = Value::Null;
            state["problem"] = Value::Null;
            if !inner {
                state["conversation"] = Value::Null;
                state["typed"] = Value::Null;
            }
        }
        "delete" => {
            let body = format!("“{}” is deleted on the server and cannot be restored.", ui::text(step.data, "title"));
            if !kit::confirm(ctx, "Delete this conversation?", &body, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let path = place(&step.data["id"]).ok_or("This conversation cannot be deleted here.")?;
            source.order(Method::DELETE, &path).await?;
            notice = "Conversation deleted";
        }
        "refresh" => {
            state["problem"] = Value::Null;
            state["misses"] = json!(0);
            if state["conversation"].is_object() {
                state["conversation"] = load(source, &state["conversation"]["id"]).await?;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    if state["conversation"].is_object() {
        return Ok(conversation(source, state));
    }
    if !listing {
        return Ok(form(source, state));
    }
    let reply = list(source, state).await;
    with_result(state, reply, notice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_shows_what_there_is() {
        assert!(answer(&json!({"status": "processing"})).contains("working"));
        let thinking = json!({"status": "processing", "turns": [{"role": "user", "reasoning": "no"}, {"role": "assistant", "reasoning": "Читаю файлы"}, {"role": "assistant", "reasoning": ""}]});
        assert!(answer(&thinking).ends_with("Читаю файлы"));
        assert_eq!(answer(&json!({"status": "completed", "answer": "See ![a](https://x)"})), "See !\\[a](https://x)");
        let failed = json!({"status": "completed", "answer": "x", "error": {"title": "Too long", "message": "Token *limit*"}});
        assert!(answer(&failed).starts_with("# Too long\n\nToken \\*limit\\*"));
        assert_eq!((status(&failed).0.as_str(), answer(&json!({}))), ("Failed", "There is no answer.".into()));
    }

    #[test]
    fn conversations_are_named_and_linked() {
        let source = Source::new(&json!({"customInstance": "https://a.example"}), false).unwrap();
        let conversation = json!({"id": 7, "read_token": "a/b", "share_url": "https://evil.example/x", "questions": [{"question": "Why\n👋?", "status": "pending"}]});
        assert_eq!(address(&source, &conversation), "https://a.example/deepsearch/a%2Fb");
        assert_eq!((title_of(&conversation).as_str(), unfinished(&conversation)), ("Why 👋?", true));
        assert_eq!(title_of(&json!({})), "Deep Search Conversation");
        assert_eq!((place(&json!(7)), place(&json!("a/b")), place(&Value::Null)), (Some(format!("{API}/7")), Some(format!("{API}/a%2Fb")), None));
    }
}
