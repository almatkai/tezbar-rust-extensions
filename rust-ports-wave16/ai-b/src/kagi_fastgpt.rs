//! Kagi FastGPT: one question, an answer from the web, and where it comes from.
use crate::{
    kit,
    task::{self, Fault, Page, Run},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const SERVICE: &str = "https://kagi.com/api/v0/fastgpt";
const MAX_REFERENCES: usize = 50;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, _)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Create an API key at kagi.com/settings/api, add credit to it, and paste it into the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "apiKey", "Kagi API key", hint) {
        return Ok(screen);
    }
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    if verb == "copy-references" {
        return ui::copy_text(ctx, &addresses(payload), "References copied").await;
    }
    let run = match task::run(payload).filter(|_| !matches!(verb.as_str(), "start" | "again")) {
        Some(run) => run,
        None => {
            let query = ui::text(&payload["argumentValues"], "query").trim().to_owned();
            if query.is_empty() {
                return Err("Type a question for FastGPT".into());
            }
            state["query"] = json!(kit::clip(&query, 2000));
            let key = kit::key(payload, "apiKey", "Kagi API key")?;
            task::start(ctx, payload, move |_, run| ask(run, key, query))?
        }
    };
    let extra = run.snapshot().extra;
    let references = kit::list(&extra["references"]);
    let mut rows = vec![kit::label("Detail", "Question", &ui::clean_line(ui::text(state, "query"), 1000))];
    rows.extend(references.iter().enumerate().map(|(i, reference)| {
        let title = format!("[{}] {}", i + 1, ui::text(reference, "title"));
        ui::node("Detail.Metadata.Link", json!({"title": title, "text": ui::text(reference, "text"), "target": ui::text(reference, "url")}), vec![])
    }));
    let shape = Page {
        title: "Kagi FastGPT",
        waiting: "Kagi is searching the web…",
        failed: "FastGPT did not answer",
        copy: "Copy Response",
        rows,
        more: if references.is_empty() { vec![] } else { vec![("Copy References", "copy-references")] },
        ..Page::default()
    };
    Ok(task::page(state, &run, shape))
}

fn addresses(payload: &Value) -> String {
    let extra = task::run(payload).map(|r| r.snapshot().extra).unwrap_or_default();
    kit::list(&extra["references"]).iter().map(|r| ui::text(r, "url")).collect::<Vec<_>>().join(", ")
}

async fn ask(run: Arc<Run>, key: String, query: String) -> Result<(), Fault> {
    let body = json!({"query": query, "web_search": true, "cache": true});
    let reply = Request::post(SERVICE, body).header("Authorization", format!("Bot {key}")).timeout(60).send().await?;
    if reply.status == 401 {
        return Err(Fault::key("Kagi rejected the API key. Check it in the extension settings."));
    }
    let answer = kit::read(reply, &key)?;
    let text = ui::text(&answer["data"], "output").trim();
    if text.is_empty() {
        let said = kit::said(&answer, &key);
        return Err(if said.is_empty() { "Kagi returned no answer. Try another question.".into() } else { said.into() });
    }
    run.add("references", references(&answer["data"]["references"]));
    run.append(text)
}

/// The references that can be opened, numbered as in the answer.
fn references(all: &Value) -> Vec<Value> {
    let one = |reference: &Value| {
        let url = web::safe_link(ui::text(reference, "url"));
        let snippet = without_tags(ui::text(reference, "snippet"));
        let link = url.clone().unwrap_or_default();
        let text = if snippet.is_empty() { link.as_str() } else { snippet.as_str() };
        let title = without_tags(ui::text(reference, "title"));
        json!({"title": if title.is_empty() { &link } else { &title }, "text": text, "url": url.unwrap_or_default()})
    };
    kit::list(all).iter().take(MAX_REFERENCES).map(one).collect()
}

/// Kagi marks the words it found with `<b>`.
fn without_tags(text: &str) -> String {
    let mut text = text.to_owned();
    for (mark, plain) in [("<b>", ""), ("</b>", ""), ("&quot;", "\""), ("&#39;", "'"), ("&#x27;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
        text = text.replace(mark, plain);
    }
    ui::clean_line(&text, 300)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_cleaned_and_keep_their_number() {
        let found = references(&json!([
            {"title": "A <b>dog</b> &amp; кот", "snippet": "", "url": "https://a.example/x"},
            {"title": "", "snippet": "1 &lt; 2", "url": "javascript:alert(1)"},
        ]));
        assert_eq!(found[0], json!({"title": "A dog & кот", "text": "https://a.example/x", "url": "https://a.example/x"}));
        assert_eq!(found[1], json!({"title": "", "text": "1 < 2", "url": ""}));
        assert!(references(&json!(null)).is_empty());
    }
}