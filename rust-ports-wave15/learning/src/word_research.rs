//! Word Research: has anyone looked up this word on wordresearch.xyz before?
use crate::shared::{self, list, ACT, RUN};
use chrono::{DateTime, NaiveDateTime};
use serde_json::{json, Value};
use std::fmt::Write;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const SITE: &str = "https://wordresearch.xyz";
/// The service accepts a request only with a hash that starts like this.
const PROOF: &str = "0000";
/// On average 65,536 tries are enough.
const TRIES: u64 = 3_000_000;

/// The word as the service stores it.
fn normalize(raw: &str) -> Result<String, String> {
    let word = ui::clean_line(raw, 400).replace('’', "'").to_lowercase();
    if word.is_empty() {
        return Err("Enter a word".into());
    }
    let letters = word.chars().any(char::is_alphabetic);
    if !letters || !word.chars().all(|c| c.is_alphabetic() || matches!(c, '\'' | '-')) || word.chars().count() > 100 {
        return Err("Enter one word made of letters. Hyphens and apostrophes are fine.".into());
    }
    Ok(word)
}

/// Finds the number that makes the hash of "word|time|number" start with zeros.
fn prove(word: &str, time: i64) -> Option<u64> {
    let start = format!("{word}|{time}|");
    let mut text = start.clone();
    (0..TRIES).find(|number| {
        text.truncate(start.len());
        let _ = write!(text, "{number}");
        let hash = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
        hash.as_ref().starts_with(&[0; PROOF.len() / 2])
    })
}

/// The service sends times as "2025-01-31T10:00:00Z" or "2025-01-31 10:00:00", both in UTC.
fn date(raw: &str) -> String {
    let time = DateTime::parse_from_rfc3339(raw)
        .map(|time| time.timestamp_millis())
        .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S").map(|time| time.and_utc().timestamp_millis()));
    time.map_or_else(|_| "unknown date".into(), |ms| shared::local_time(ms, "%Y-%m-%d"))
}

fn wiktionary(word: &str) -> String {
    format!("https://en.wiktionary.org/wiki/{}", sdk::encode_component(word))
}

async fn check(word: &str) -> Result<Value, String> {
    let time = shared::now();
    let copy = word.to_owned();
    let proof = tokio::task::spawn_blocking(move || prove(&copy, time)).await.ok().flatten();
    let proof = proof.ok_or("The request could not be prepared. Try again.")?;
    let body = json!({"word": word, "nonce": proof.to_string(), "timestamp": time});
    let reply = web::Request::post(format!("{SITE}/api/check"), body).send().await?;
    if !reply.ok() {
        let reason = reply.json().ok().map(|body| ui::clean_line(ui::text(&body, "error"), 200));
        if let Some(reason) = reason.filter(|reason| !reason.is_empty()) {
            return Err(format!("Word Research: {reason}"));
        }
    }
    let result = reply.success()?.json()?;
    if !result["is_new"].is_boolean() {
        return Err("Word Research sent an answer that was not understood".into());
    }
    Ok(result)
}

fn result_view(state: &mut Value, word: &str, result: &Value) -> Value {
    let mut view = View::default();
    let another = view.action("Discover Another Word", "form", Value::Null);
    let copy = view.action("Copy Word", "copy", word);
    let look_up = view.action("Open in Wiktionary", "open", wiktionary(word));
    let site = view.action("Open Word Research", "open", SITE);
    let searches = result["search_count"].as_u64().unwrap_or(0);
    let (title, body) = if result["is_new"] == true {
        ("New word", "Nobody has looked this word up here before. You are the first.".to_owned())
    } else {
        let found = date(ui::text(result, "discovered_at"));
        ("Already known", format!("First found on {found}. Looked up {} so far.", shared::count(searches as usize, "time")))
    };
    let markdown = format!("# {}\n\n**{title}**\n\n{}", ui::escape_markdown(word), ui::escape_markdown(&body));
    shared::finish(view, state, "Discover Word", shared::detail(&markdown, &[another, copy, look_up, site]))
}

fn form(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Check Word", "check", Value::Null);
    let field = shared::field("TextField", "word", "Word", json!({"required": true, "placeholder": "petrichor"}));
    let hint = shared::description("", "The word is sent to wordresearch.xyz, which counts it.");
    shared::finish(view, state, "Discover Word", shared::form(None, &[submit], vec![field, hint]))
}

/// Shows an error with a way to try again.
fn failed(state: &mut Value, title: &str, error: &str, data: Value) -> Value {
    let mut view = View::default();
    let retry = view.action("Try Again", "retry", data);
    let mut actions = vec![retry];
    if title == "Discover Word" {
        actions.push(view.action("Enter Another Word", "form", Value::Null));
    }
    shared::finish(view, state, title, shared::page("That did not work", error, &actions))
}

async fn discover(state: &mut Value, raw: &str) -> CoreResult {
    let result = match normalize(raw) {
        Ok(word) => check(&word).await.map(|result| (word, result)),
        Err(error) => Err(error),
    };
    Ok(match result {
        Ok((word, result)) => result_view(state, &word, &result),
        Err(error) => failed(state, "Discover Word", &error, json!(raw)),
    })
}

async fn stats(state: &mut Value) -> CoreResult {
    let data = match web::Request::get(format!("{SITE}/api/stats")).json().await {
        Ok(data) if data["top_words"].is_array() => data,
        Ok(_) => return Ok(failed(state, "Word Stats", "Word Research sent an answer that was not understood", Value::Null)),
        Err(error) => return Ok(failed(state, "Word Stats", &error, Value::Null)),
    };
    let mut view = View::default();
    let mut rows = vec![];
    for (index, item) in list(&data["top_words"]).iter().take(200).enumerate() {
        let word = ui::clean_line(ui::text(item, "word"), 200);
        if word.is_empty() {
            continue;
        }
        let actions = vec![
            view.action("Open Stats Page", "open", format!("{SITE}/stats")),
            view.action("Copy Word", "copy", word.as_str()),
            view.action("Open in Wiktionary", "open", wiktionary(&word)),
            view.action("Refresh", "retry", Value::Null),
        ];
        let searches = shared::count(item["search_count"].as_u64().unwrap_or(0) as usize, "search").replace("searchs", "searches");
        let found = format!("found {}", date(ui::text(item, "discovered_at")));
        rows.push(ui::list_item(&format!("word-{index}"), &format!("{}. {word}", index + 1), &found, Some(&searches), actions));
    }
    let number = |key: &str| shared::grouped(data[key].as_u64().unwrap_or(0));
    let title = format!("{} words found in {} searches", number("total_words"), number("total_count"));
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search the top words"}), vec![ui::section(&title, rows)]);
    Ok(shared::finish(view, state, "Word Stats", root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let stats_command = command == "view-stats";
    let (verb, data) = match op {
        RUN => ("retry".to_owned(), payload["argumentValues"]["word"].clone()),
        ACT => ui::route(state, payload).unwrap_or_else(|| (if stats_command { "retry" } else { "form" }.into(), Value::Null)),
        _ => return Ok(sdk::unchanged()),
    };
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "copy" => ui::copy_text(ctx, text, "Word copied").await,
        "open" => ui::open_url(ctx, text).await,
        "retry" if stats_command => stats(state).await,
        "retry" => discover(state, text).await,
        "check" => discover(state, ui::text(&payload["formValues"], "word")).await,
        _ => Ok(form(state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_normalized_or_refused() {
        assert_eq!(normalize("  Mother-in-LAW ").unwrap(), "mother-in-law");
        assert_eq!(normalize("Don’t").unwrap(), "don't");
        assert_eq!(normalize("Ёлка").unwrap(), "ёлка");
        for bad in ["", "two words", "a1", "😀", "--", &"a".repeat(101)] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_proof_starts_with_four_zeros() {
        let number = prove("hello", 1_700_000_000_000).unwrap();
        let text = format!("hello|1700000000000|{number}");
        let hash = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
        let hex: String = hash.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
        assert!(hex.starts_with(PROOF), "{hex}");
    }

    #[test]
    fn both_date_formats_are_read() {
        assert_eq!(date("2025-01-31T12:00:00Z"), date("2025-01-31 12:00:00"));
        assert!(date("2025-01-31T12:00:00Z").starts_with("2025-0"));
        assert_eq!(date(""), "unknown date");
    }
}
