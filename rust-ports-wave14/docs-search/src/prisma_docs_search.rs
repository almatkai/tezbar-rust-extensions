//! Prisma Docs Search: asks the docs assistant of Prisma one question and shows its answer.
use crate::docs;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
    time::Instant,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

// The public relay and identifiers that the Raycast extension uses. They are not a user's key.
const RELAY: &str = "https://ask-ai-proxy.raycast-0ef.workers.dev/query/v1";
const PROJECT: &str = "6af273b4-8b7b-4569-b76d-0ba12ccb88bc";
const INTEGRATION: &str = "8daa37bb-c142-4fad-addc-cb189fb7c53d";
/// Stands between the JSON parts of an answer.
const SEPARATOR: char = '\u{241e}';
const MAX_QUESTION: usize = 4000;
const TITLE: &str = "Prisma Docs";

#[derive(Clone, Debug, Default, PartialEq)]
struct Answer {
    text: String,
    sources: Vec<(String, String)>,
    uncertain: Option<bool>,
    id: String,
    complete: bool,
    seconds: f64,
}

/// `None` while the assistant is still working.
type Jobs = HashMap<String, Option<Result<Answer, String>>>;

fn jobs() -> MutexGuard<'static, Jobs> {
    static JOBS: OnceLock<Mutex<Jobs>> = OnceLock::new();
    JOBS.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random number")?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

/// The random id that the service asks for. It is made once and says nothing about the user.
async fn user_id(ctx: &ExtensionContext) -> Result<String, String> {
    let fresh = random_id()?;
    let store = sdk::update_store(ctx, "user", move |store| {
        if ui::text(store, "id").is_empty() {
            store["id"] = fresh.into();
        }
        Ok(())
    })
    .await
    .map_err(|_| "The extension could not write to its own folder")?;
    Ok(ui::text(&store, "id").to_owned())
}

/// "Schema|Schema" and "|" are common titles of sources.
fn source_title(raw: &str, url: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for part in raw.split('|').map(str::trim).filter(|p| !p.is_empty()) {
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        let page = url.split(['#', '?']).next().unwrap_or_default().trim_end_matches('/');
        return docs::title_case(page.rsplit('/').next().unwrap_or_default());
    }
    ui::clean_line(&parts.join(" | "), 200)
}

fn parse(body: &str) -> Result<Answer, String> {
    let mut answer = Answer::default();
    for part in body.split(SEPARATOR).filter(|p| !p.trim().is_empty()) {
        let Ok(part) = serde_json::from_str::<Value>(part) else { continue };
        let (chunk, content) = (&part["chunk"], &part["chunk"]["content"]);
        match ui::text(chunk, "type") {
            "partial_answer" => answer.text.push_str(ui::text(content, "text")),
            "relevant_sources" => {
                for source in docs::list(&content["relevant_sources"]) {
                    let Some(url) = web::safe_link(ui::text(source, "source_url")) else { continue };
                    if !answer.sources.iter().any(|(_, known)| *known == url) {
                        answer.sources.push((source_title(ui::text(source, "title"), &url), url));
                    }
                }
            }
            "metadata" => answer.uncertain = content["is_uncertain"].as_bool(),
            "identifiers" => answer.id = ui::text(content, "question_answer_id").to_owned(),
            _ => {}
        }
        answer.complete |= chunk["stream_end"] == true;
    }
    answer.text = ui::bounded(answer.text.trim(), 400_000);
    if answer.text.is_empty() {
        return Err("The assistant sent no answer. Ask again in a moment.".into());
    }
    Ok(answer)
}

async fn ask(ctx: &ExtensionContext, question: &str) -> Result<Answer, String> {
    let user = user_id(ctx).await?;
    let started = Instant::now();
    let url = format!("{RELAY}/projects/{PROJECT}/chat/stream/");
    let reply = web::Request::post(url, json!({"integration_id": INTEGRATION, "query": question}))
        .header("X-UUID", user)
        .timeout(90)
        .send()
        .await?;
    if matches!(reply.status, 401 | 403) {
        return Err(format!("The assistant refused the question (HTTP {}). It has no key to set, so try again later.", reply.status));
    }
    let mut answer = parse(&reply.success()?.text())?;
    answer.seconds = started.elapsed().as_secs_f64();
    Ok(answer)
}

/// Starts the request in the background, so that the view opens at once.
fn start(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    let (id, question) = (random_id()?, ui::text(state, "question").to_owned());
    jobs().remove(ui::text(state, "job"));
    jobs().insert(id.clone(), None);
    state["job"] = id.clone().into();
    state["drawn"] = false.into();
    state["voted"] = Value::Null;
    let session = ctx.clone();
    ctx.spawn(async move {
        let result = ask(&session, &question).await;
        // The entry is gone when the view was closed or the question was asked again.
        if let Some(slot) = jobs().get_mut(&id) {
            *slot = Some(result);
        }
        let _ = session.invalidate();
    })
}

fn details(answer: &Answer) -> Value {
    let words = answer.text.split_whitespace().count();
    let mut rows = vec![
        docs::fact("Time to Answer", &format!("{:.1} s", answer.seconds)),
        docs::fact("Characters", &answer.text.chars().count().to_string()),
        docs::fact("Words", &words.to_string()),
    ];
    if let Some(uncertain) = answer.uncertain {
        let (text, colour) = if uncertain { ("Low", "yellow") } else { ("High", "green") };
        let tag = ui::node("Detail.Metadata.TagList.Item", json!({"text": text, "color": colour}), vec![]);
        rows.push(ui::node("Detail.Metadata.TagList", json!({"title": "Confidence"}), vec![tag]));
    }
    rows.extend(answer.sources.iter().filter_map(|(title, url)| docs::fact_link("Source", title, url)));
    ui::node("Detail.Metadata", json!({}), rows)
}

fn draw(state: &mut Value) -> Value {
    let job = jobs().get(ui::text(state, "job")).cloned();
    let question = ui::escape_markdown(ui::text(state, "question"));
    let mut view = ui::View::default();
    let mut root = ui::node("Detail", json!({"isLoading": matches!(job, Some(None))}), vec![]);
    let mut actions = vec![];
    state["drawn"] = (!matches!(job, Some(None))).into();
    let markdown = match job {
        Some(None) => format!("# {question}\n\nWaiting for the answer. This takes about ten seconds."),
        Some(Some(Ok(answer))) => {
            actions.push(view.action("Copy Answer", "copy", Value::Null));
            for (title, url) in answer.sources.iter().take(12) {
                actions.push(view.action(&format!("Open: {title}"), "open", url.as_str()));
            }
            let shown = state["details"] == true;
            actions.push(view.action(if shown { "Hide Details" } else { "Show Details" }, "details", Value::Null));
            actions.push(view.action("Ask Again", "ask", Value::Null));
            if !answer.id.is_empty() && state["voted"].is_null() {
                actions.push(view.action("Good Answer", "vote", "upvote"));
                actions.push(view.action("Bad Answer", "vote", "downvote"));
            }
            actions.push(view.action("Open Settings", "settings", Value::Null));
            if shown {
                root["metadata"] = details(&answer);
            }
            let note = if answer.complete { "" } else { "\n\n---\n\nThe connection ended early, so this answer may be incomplete." };
            format!("{}{note}", answer.text)
        }
        failed => {
            let reason = match failed {
                Some(Some(Err(reason))) => reason,
                _ => "The answer is no longer available. Ask again.".to_owned(),
            };
            actions.push(view.action("Ask Again", "ask", Value::Null));
            format!("# No answer\n\n{}\n\nQuestion: {question}", ui::escape_markdown(&reason))
        }
    };
    root["props"]["markdown"] = markdown.into();
    root["props"]["actionIds"] = json!(actions);
    let mut reply = view.finish(state, TITLE, root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn vote(ctx: &ExtensionContext, state: &mut Value, reaction: &str) -> CoreResult {
    let answer = match jobs().get(ui::text(state, "job")) {
        Some(Some(Ok(answer))) => answer.id.clone(),
        _ => return Err("The answer is no longer available. Ask again.".into()),
    };
    if !state["voted"].is_null() {
        return Ok(sdk::unchanged());
    }
    let detail = "Your rating of this answer is sent to Prisma's docs assistant.";
    if !docs::confirm(ctx, "Send feedback?", detail, "Send").await? {
        return Ok(sdk::unchanged());
    }
    let user = user_id(ctx).await?;
    let body = json!({"user_identifier": user, "reaction": reaction, "question_answer": answer});
    web::Request::post(format!("{RELAY}/feedback/upsert/"), body)
        .header("X-UUID", user)
        .send()
        .await?
        .success()?;
    state["voted"] = reaction.into();
    let mut reply = draw(state);
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": "Feedback sent", "message": ""}]);
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let question = ui::bounded(ui::text(&payload["argumentValues"], "query").trim(), MAX_QUESTION);
            if question.is_empty() {
                return Err("Type a question for the Prisma docs assistant first".into());
            }
            *state = json!({"question": question, "details": payload["preferences"]["showMetadata"] != false});
            start(ctx, state)?;
        }
        "extension:refresh-session" => {
            let waiting = matches!(jobs().get(ui::text(state, "job")), Some(None));
            if waiting || state["drawn"] == true {
                return Ok(sdk::unchanged());
            }
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(state)) };
            match verb.as_str() {
                "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
                "copy" => {
                    let text = match jobs().get(ui::text(state, "job")) {
                        Some(Some(Ok(answer))) => answer.text.clone(),
                        _ => return Err("The answer is no longer available. Ask again.".into()),
                    };
                    return ui::copy_text(ctx, &text, "Answer copied").await;
                }
                "settings" => return docs::open_settings(ctx).await,
                "vote" => return vote(ctx, state, data.as_str().unwrap_or_default()).await,
                "details" => state["details"] = (state["details"] != true).into(),
                "ask" => start(ctx, state)?,
                _ => {}
            }
        }
        "extension:dispose-session" => {
            jobs().remove(ui::text(state, "job"));
            return Ok(sdk::unchanged());
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(kind: &str, content: Value, end: bool) -> String {
        format!("{}{SEPARATOR}", json!({"chunk": {"type": kind, "content": content, "stream_end": end}}))
    }

    #[test]
    fn parts_become_one_answer() {
        let body = [
            part("partial_answer", json!({"text": "Use `db "}), false),
            part("partial_answer", json!({"text": "push` \u{1f642}"}), false),
            "not json\u{241e}".to_owned(),
            part("relevant_sources", json!({"relevant_sources": [
                {"source_url": "https://p.example/a", "title": "A|A| B"},
                {"source_url": "https://p.example/a", "title": "again"},
                {"source_url": "https://p.example/docs/prisma-schema#x", "title": "|"},
                {"source_url": "javascript:alert(1)", "title": "bad"},
            ]}), false),
            part("metadata", json!({"is_uncertain": true}), false),
            part("identifiers", json!({"question_answer_id": "q1"}), true),
        ]
        .concat();
        let answer = parse(&body).unwrap();
        assert_eq!(answer.text, "Use `db push` \u{1f642}");
        assert_eq!(
            answer.sources,
            [("A | B".to_owned(), "https://p.example/a".to_owned()), ("Prisma Schema".to_owned(), "https://p.example/docs/prisma-schema#x".to_owned())]
        );
        assert_eq!((answer.uncertain, answer.id.as_str(), answer.complete), (Some(true), "q1", true));
    }

    #[test]
    fn a_cut_or_empty_answer_is_noticed() {
        assert!(!parse(&part("partial_answer", json!({"text": "Half"}), false)).unwrap().complete);
        for body in ["", "<html>", "\u{241e}\u{241e}", "{\"chunk\": 5}"] {
            assert!(parse(body).is_err(), "{body}");
        }
    }

    #[test]
    fn ids_look_like_the_service_expects() {
        let id = random_id().unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'4');
        assert_ne!(id, random_id().unwrap());
    }
}
