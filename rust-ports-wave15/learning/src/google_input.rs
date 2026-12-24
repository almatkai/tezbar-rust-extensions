//! Google Input Tools: other scripts for words typed in Latin letters.
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;

/// Words in one text.
pub const WORDS: usize = 100;
const PARALLEL: usize = 6;
const CACHE_LIMIT: usize = 4000;

/// A typed word and the signs around it, which stay as they are.
pub struct Word<'a> {
    before: &'a str,
    pub core: &'a str,
    after: &'a str,
}

impl<'a> Word<'a> {
    pub fn new(typed: &'a str) -> Self {
        let rest = typed.trim_start_matches(|c: char| !c.is_alphabetic());
        let core = rest.trim_end_matches(|c: char| !c.is_alphabetic());
        Self { before: &typed[..typed.len() - rest.len()], core, after: &rest[core.len()..] }
    }

    /// Another spelling between the same signs. A word without letters stays unchanged.
    pub fn with(&self, spelling: &str) -> String {
        let core = if self.core.is_empty() { "" } else { spelling };
        format!("{}{core}{}", self.before, self.after)
    }
}

type Cache = Mutex<HashMap<(String, String), Vec<String>>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Cache::default)
}

fn cached(language: &str, word: &str) -> Option<Vec<String>> {
    cache().lock().ok()?.get(&(language.to_owned(), word.to_owned())).cloned()
}

fn parse(reply: &Value) -> Result<Vec<String>, String> {
    if reply[0] != "SUCCESS" {
        return Err("Google Input Tools could not transliterate this".into());
    }
    let words = reply[1][0][1].as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(words
        .iter()
        .filter_map(Value::as_str)
        .map(|word| ui::clean_line(word, 1000))
        .filter(|word| !word.is_empty())
        .take(8)
        .collect())
}

async fn fetch(language: String, word: String) -> Result<(), String> {
    let url = format!(
        "https://inputtools.google.com/request?text={}&itc={language}-t-i0-und&num=8&cp=0&cs=1&ie=utf-8&oe=utf-8",
        sdk::encode_component(&word)
    );
    let mut found = parse(&web::Request::get(url).json().await?)?;
    if found.is_empty() {
        found.push(word.clone());
    }
    if let Ok(mut cache) = cache().lock() {
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert((language, word), found);
    }
    Ok(())
}

/// Suggestions for every word, best first and never empty. Each word is asked for once per run.
pub async fn suggestions(language: &str, words: &[&str]) -> Result<Vec<Vec<String>>, String> {
    let mut missing: Vec<&str> = words.iter().copied().filter(|word| !word.is_empty() && cached(language, word).is_none()).collect();
    missing.sort_unstable();
    missing.dedup();
    for group in missing.chunks(PARALLEL) {
        let mut jobs = JoinSet::new();
        for word in group {
            jobs.spawn(fetch(language.to_owned(), (*word).to_owned()));
        }
        while let Some(done) = jobs.join_next().await {
            done.map_err(|_| "The request was stopped")??;
        }
    }
    Ok(words
        .iter()
        .map(|word| cached(language, word).unwrap_or_else(|| vec![(*word).to_owned()]))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn signs_around_a_word_are_kept() {
        for (typed, core, written) in [
            ("namaste", "namaste", "X"),
            ("(kerala),", "kerala", "(X),"),
            ("it's!", "it's", "X!"),
            ("2024", "", "2024"),
            ("😀дом😀", "дом", "😀X😀"),
            ("", "", ""),
        ] {
            let word = Word::new(typed);
            assert_eq!((word.core, word.with("X").as_str()), (core, written), "{typed}");
        }
    }

    #[test]
    fn replies_are_read_and_failures_are_errors() {
        let reply = json!(["SUCCESS", [["namaste", ["नमस्ते", "", "नमसते"], [], {}]]]);
        assert_eq!(parse(&reply).unwrap(), ["नमस्ते", "नमसते"]);
        assert!(parse(&json!(["SUCCESS", []])).unwrap().is_empty());
        for bad in [json!(["FAILED_TO_PARSE_REQUEST_BODY"]), json!({}), json!(null)] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }
}
