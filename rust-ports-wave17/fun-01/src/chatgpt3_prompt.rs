//! A searchable list of the prompts that the Awesome ChatGPT Prompts project publishes.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const SOURCE: &str =
    "https://raw.githubusercontent.com/awesome-chatgpt-prompts/awesome-chatgpt-prompts-github/awesome-chatgpt-prompts/prompts.csv";
const TITLE: &str = "ChatGPT Prompts";

/// The records of a CSV text. A field in quotes may contain commas, line breaks and doubled quotes.
fn records(text: &str) -> Vec<Vec<String>> {
    let (mut records, mut record, mut field, mut quoted) = (vec![], vec![], String::new(), false);
    let mut letters = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '"' if quoted && letters.peek() == Some(&'"') => {
                letters.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.trim().is_empty() => {
                field.clear();
                quoted = true;
            }
            ',' if !quoted => record.push(std::mem::take(&mut field)),
            '\n' if !quoted => {
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
            }
            '\r' if !quoted => {}
            letter => field.push(letter),
        }
    }
    if !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    records
}

/// Every prompt as `{"act", "prompt"}`.
fn prompts(text: &str) -> Result<Value, String> {
    let records = records(text);
    let head = records.first().map(|head| head.iter().map(|name| name.trim().to_lowercase()).collect::<Vec<_>>()).unwrap_or_default();
    let column = |name: &str| head.iter().position(|known| known == name);
    let (Some(act), Some(prompt)) = (column("act"), column("prompt")) else {
        return Err("The prompt list has changed and cannot be read".into());
    };
    let found: Vec<Value> = records
        .iter()
        .skip(1)
        .filter_map(|record| {
            let act = ui::clean_line(record.get(act)?, 300);
            let prompt = ui::bounded(record.get(prompt)?.trim(), 50_000);
            (!act.is_empty() && !prompt.is_empty()).then(|| json!({"act": act, "prompt": prompt}))
        })
        .take(5000)
        .collect();
    if found.is_empty() { Err("The prompt list is empty".into()) } else { Ok(json!(found)) }
}

async fn load(fresh: bool) -> Result<Arc<Value>, String> {
    let age = if fresh { shared::FRESH } else { Duration::from_secs(3600) };
    shared::cached(SOURCE, age, async { prompts(&shared::send("GitHub", web::Request::get(SOURCE)).await?.text()) }).await
}

/// The two actions with text, the preferred one first.
fn text_actions(payload: &Value, view: &mut View, prompt: &str) -> Vec<String> {
    let mut actions = vec![view.action("Copy Prompt", "copy", prompt), view.action("Paste Prompt", "paste", prompt)];
    if payload["preferences"]["primaryAction"] == "paste" {
        actions.reverse();
    }
    actions
}

fn list(payload: &Value, state: &mut Value, data: &Value) -> Value {
    let screen = shared::top(state);
    let query = ui::text(&screen, "q");
    let named = |entry: &&Value| shared::matches(ui::text(entry, "act"), query);
    let (mut found, others): (Vec<&Value>, Vec<&Value>) = shared::list(data).iter().partition(named);
    // Prompts whose title fits come first, then those that only mention the words.
    found.extend(others.into_iter().filter(|entry| shared::matches(&format!("{} {}", ui::text(entry, "act"), ui::text(entry, "prompt")), query)));
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if found.is_empty() {
        return shared::notice(state, view, "No prompts", "No prompt matches the search.", &[refresh]);
    }
    let (shown, pagination) = shared::page(state, found.len());
    let rows = found
        .iter()
        .take(shown)
        .enumerate()
        .map(|(index, entry)| {
            let (act, prompt) = (ui::text(entry, "act"), ui::text(entry, "prompt"));
            let mut actions = text_actions(payload, &mut view, prompt);
            actions.push(view.action("Show Prompt", "push", json!({"v": "prompt", "act": act, "prompt": prompt})));
            actions.push(refresh.clone());
            let about = shared::shorten(&ui::clean_line(prompt, 1000), 120);
            shared::with_icon(shared::row(&format!("p{index}"), act, &about, &[], &actions), "Document")
        })
        .collect();
    let props = json!({"searchBarPlaceholder": "Search prompts", "actionIds": [refresh], "pagination": pagination});
    shared::finish(state, view, TITLE, ui::node("List", props, rows))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "list", "q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Other => false,
        Step::Done(reply) => return Ok(reply),
    };
    let screen = shared::top(state);
    if screen["v"] == "prompt" {
        let (act, prompt) = (ui::text(&screen, "act"), ui::text(&screen, "prompt"));
        let mut view = View::default();
        let actions = text_actions(payload, &mut view, prompt);
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(act), ui::escape_markdown(prompt));
        return Ok(shared::finish(state, view, act, shared::detail(&markdown, &actions, vec![])));
    }
    Ok(match load(fresh).await {
        Ok(data) => list(payload, state, &data),
        Err(reason) => shared::failed(state, TITLE, &reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_commas_and_line_breaks() {
        let text = "\u{feff}act,prompt\r\n\"A \"\"B\"\"\",\"one, two\nthree\"\r\nПлан,слово \"в\" тексте 🎉\n\n\"open,end";
        let read = records(text);
        assert_eq!(read[1], ["A \"B\"", "one, two\nthree"]);
        assert_eq!(read[2], ["План", "слово \"в\" тексте 🎉"]);
        assert_eq!(read[4], ["open,end"]);
        assert!(records("").is_empty());
    }

    #[test]
    fn columns_are_found_by_name() {
        let read = prompts("id,prompt,act\n1,Do it,Doer\n2,,Empty\n3\n").unwrap();
        assert_eq!(read, json!([{"act": "Doer", "prompt": "Do it"}]));
        for bad in ["", "<html>no</html>", "act,prompt\n", "a,b\n1,2"] {
            assert!(prompts(bad).is_err(), "{bad}");
        }
    }
}
