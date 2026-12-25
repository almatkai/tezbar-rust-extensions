//! Word lists for passwords. They are loaded from their public sources once and then kept.
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum List {
    /// Common English words, by the Electronic Frontier Foundation.
    Common,
    /// Chinese idioms and lines of poetry, by the natural language group of Tsinghua University.
    Idioms,
    Poetry,
    /// Names from the public domain collection "corpora".
    Tech,
    Nature,
}

macro_rules! corpora {
    ($($path:literal),+) => {
        &[$(concat!("https://raw.githubusercontent.com/dariusk/corpora/master/data/", $path, ".json")),+]
    };
}

impl List {
    /// The name of the saved copy, the sources, and how many words a usable list has at least.
    fn source(self) -> (&'static str, &'static [&'static str], usize) {
        match self {
            Self::Common => ("words-common", &["https://www.eff.org/files/2016/07/18/eff_large_wordlist.txt"], 7000),
            Self::Idioms => {
                ("words-idioms", &["https://raw.githubusercontent.com/thunlp/THUOCL/master/data/THUOCL_chengyu.txt"], 5000)
            }
            Self::Poetry => {
                ("words-poetry", &["https://raw.githubusercontent.com/thunlp/THUOCL/master/data/THUOCL_poem.txt"], 5000)
            }
            Self::Tech => (
                "words-tech",
                corpora!("technology/computer_sciences", "technology/programming_languages", "technology/new_technologies"),
                150,
            ),
            Self::Nature => {
                ("words-nature", corpora!("animals/common", "plants/flowers", "plants/plants", "materials/gemstones"), 300)
            }
        }
    }

    fn parse(self, text: &str) -> Vec<String> {
        match self {
            // Five dice digits, a tab and a word. Entries with a hyphen are left out.
            Self::Common => text.lines().filter_map(|line| line.trim_end().split_once('\t')).filter_map(|(_, word)| english(word)).collect(),
            // A phrase, a tab and how often it occurs.
            Self::Idioms | Self::Poetry => text.lines().filter_map(|line| line.split('\t').next()).filter_map(chinese).collect(),
            Self::Tech | Self::Nature => {
                let mut found = vec![];
                names(&serde_json::from_str(text).unwrap_or_default(), &mut found);
                found
            }
        }
    }
}

fn english(word: &str) -> Option<String> {
    let word = word.trim();
    ((3..=12).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_alphabetic())).then(|| word.to_ascii_lowercase())
}

fn chinese(phrase: &str) -> Option<String> {
    let phrase = phrase.trim();
    ((2..=10).contains(&phrase.chars().count()) && phrase.chars().all(is_chinese)).then(|| phrase.to_owned())
}

pub fn is_chinese(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

/// All usable words in a JSON document, apart from the notes about the document itself.
fn names(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::String(text) => found.extend(english(text)),
        Value::Array(items) => items.iter().for_each(|item| names(item, found)),
        Value::Object(fields) => {
            fields.iter().filter(|(key, _)| !matches!(key.as_str(), "description" | "source")).for_each(|(_, item)| names(item, found));
        }
        _ => {}
    }
}

static LOADED: Mutex<BTreeMap<&str, Arc<Vec<String>>>> = Mutex::new(BTreeMap::new());

fn remember(name: &'static str, words: BTreeSet<String>) -> Arc<Vec<String>> {
    let words = Arc::new(words.into_iter().collect::<Vec<_>>());
    if let Ok(mut loaded) = LOADED.lock() {
        loaded.insert(name, words.clone());
    }
    words
}

/// The words of a list, each once.
pub async fn load(ctx: &ExtensionContext, list: List) -> Result<Arc<Vec<String>>, String> {
    let (name, sources, enough) = list.source();
    if let Some(words) = LOADED.lock().ok().and_then(|loaded| loaded.get(name).cloned()) {
        return Ok(words);
    }
    let check = if matches!(list, List::Idioms | List::Poetry) { chinese } else { english };
    let stored = sdk::read_store(ctx, name).await.unwrap_or_default();
    let words: BTreeSet<String> = stored["words"].as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(check).collect();
    if words.len() >= enough {
        return Ok(remember(name, words));
    }
    let mut words = BTreeSet::new();
    for source in sources {
        let text = web::Request::get(*source).limit(2 * 1024 * 1024).send().await?.success()?.text();
        words.extend(list.parse(&text));
    }
    if words.len() < enough {
        // Passwords from a damaged list would be weak.
        return Err("The word list has changed and cannot be used".into());
    }
    let copy = json!(words);
    // Without the copy the list is simply loaded again next time.
    let _ = sdk::update_store(ctx, name, move |stored| {
        *stored = json!({"words": copy});
        Ok(())
    })
    .await;
    Ok(remember(name, words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_source_gives_clean_words() {
        assert_eq!(List::Common.parse("11111\tabacus\n11112\tt-shirt\n11113\tab\r\nbroken\n"), ["abacus"]);
        assert_eq!(List::Idioms.parse("画蛇添足\t12\nabc\t1\n一\t3\n\n"), ["画蛇添足"]);
        let json = r#"{"description": "Names", "plants": [{"name": "Alder", "species": "Alnus glutinosa"}, "Aloe", 5, "№"]}"#;
        assert_eq!(List::Nature.parse(json), ["alder", "aloe"]);
        assert!(List::Tech.parse("<html>").is_empty() && List::Poetry.parse("").is_empty());
    }
}
