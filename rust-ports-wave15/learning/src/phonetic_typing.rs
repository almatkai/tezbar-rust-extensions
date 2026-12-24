//! Phonetic Typing: a sentence typed in Latin letters, written in another script word by word.
//!
//! An extension cannot empty the search field, so the whole field is the sentence. `marks` keeps
//! what the user decided about a word: another spelling, or that it is left out. A mark counts
//! only while the same word stands at the same place.
use crate::{google_input::{self, Word}, shared::{self, ACT, RUN, SEARCH}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const LANGUAGES: [(&str, &str); 25] = [
    ("am", "Amharic"), ("ar", "Arabic"), ("be", "Belarusian"), ("bn", "Bengali"), ("bg", "Bulgarian"),
    ("el", "Greek"), ("gu", "Gujarati"), ("he", "Hebrew"), ("hi", "Hindi"), ("kn", "Kannada"),
    ("ml", "Malayalam"), ("mr", "Marathi"), ("ne", "Nepali"), ("or", "Odia"), ("fa", "Persian"),
    ("pa", "Punjabi"), ("ru", "Russian"), ("sa", "Sanskrit"), ("sr", "Serbian"), ("si", "Sinhalese"),
    ("ta", "Tamil"), ("te", "Telugu"), ("ti", "Tigrinya"), ("uk", "Ukrainian"), ("ur", "Urdu"),
];
const DEFAULT: &str = "hi";

/// A typed word that is part of the sentence.
struct Token<'a> {
    index: usize,
    typed: &'a str,
    choice: Option<String>,
}

fn tokens<'a>(query: &'a str, marks: &Value) -> Vec<Token<'a>> {
    let words = query.split_whitespace().take(google_input::WORDS).enumerate();
    words
        .filter_map(|(index, typed)| {
            let mark = &marks[index.to_string()];
            let mark = if mark["word"] == typed { mark } else { &Value::Null };
            let left_out = mark.is_object() && mark["choice"].is_null();
            (!left_out).then(|| Token { index, typed, choice: mark["choice"].as_str().map(str::to_owned) })
        })
        .collect()
}

fn mark(state: &mut Value, index: usize, word: &str, choice: Value) {
    if !state["marks"].is_object() {
        state["marks"] = json!({});
    }
    state["marks"][index.to_string()] = json!({"word": word, "choice": choice});
}

fn sentence_actions(view: &mut View, sentence: &str) -> Vec<String> {
    let actions = vec![
        view.action("Paste Sentence", "paste", sentence),
        view.action("Copy Sentence", "copy", sentence),
        view.action("Undo Last Word", "undo", Value::Null),
        view.action("Start Over", "clear", Value::Null),
    ];
    shared::shortcut(view, &actions[0], true, "v");
    shared::shortcut(view, &actions[1], true, "c");
    shared::shortcut(view, &actions[2], false, "z");
    shared::shortcut(view, &actions[3], true, "backspace");
    actions
}

fn layout(view: &mut View, state: &Value, rows: Vec<Value>) -> Value {
    let chosen = ui::text(state, "language");
    let menu = view.dropdown("Language", chosen, "language", LANGUAGES.iter().copied());
    let mut root = shared::search_list(ui::text(state, "query"), "Type how the words sound", rows);
    root["props"]["searchBarAccessory"] = menu;
    root
}

async fn show(state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let language = ui::text(state, "language").to_owned();
    let tokens = tokens(&query, &state["marks"]);
    let Some(last) = tokens.last() else {
        let name = LANGUAGES.iter().find(|(code, _)| *code == language).map_or("", |(_, name)| name);
        let hint = format!("Type {name} words in Latin letters. A space finishes a word.");
        let empty = ui::empty("List.EmptyView", "Start typing", &hint, &[]);
        let root = layout(&mut view, state, vec![empty]);
        return Ok(shared::finish(view, state, "Phonetic Typing", root));
    };
    let words: Vec<_> = tokens.iter().map(|token| Word::new(token.typed)).collect();
    let cores: Vec<_> = words.iter().map(|word| word.core).collect();
    let found = match google_input::suggestions(&language, &cores).await {
        Ok(found) => found,
        Err(error) => {
            let retry = view.action("Try Again", "refresh", Value::Null);
            let empty = ui::empty("List.EmptyView", "The words could not be converted", &error, &[retry]);
            let root = layout(&mut view, state, vec![empty]);
            return Ok(shared::finish(view, state, "Phonetic Typing", root));
        }
    };
    let written: Vec<_> = tokens
        .iter()
        .zip(&words)
        .zip(&found)
        .map(|((token, word), found)| word.with(token.choice.as_deref().unwrap_or(&found[0])))
        .collect();
    let (before, now) = written.split_at(written.len() - 1);
    let sentence = written.join(" ");
    let actions = sentence_actions(&mut view, &sentence);
    let total = shared::count(written.len(), "word");
    let whole = ui::section("Sentence", vec![ui::list_item("sentence", &sentence, "", Some(&total), actions)]);

    // The last word is still open while no space follows it and no spelling was chosen.
    let open = last.choice.is_none() && !query.ends_with(char::is_whitespace);
    let word = &words[words.len() - 1];
    let mut spellings = found[found.len() - 1].clone();
    if !word.core.is_empty() && !spellings.iter().any(|spelling| spelling == word.core) {
        spellings.push(word.core.to_owned());
    }
    let mut rows = vec![];
    for (index, spelling) in spellings.iter().enumerate() {
        let new = word.with(spelling);
        let sentence = before.iter().chain([&new]).cloned().collect::<Vec<_>>().join(" ");
        let choice = json!({"index": last.index, "word": last.typed, "choice": spelling});
        let mut actions = vec![view.action("Commit Word", "choose", choice)];
        actions.extend(sentence_actions(&mut view, &sentence));
        let current = if !open && new == now[0] { Some("chosen") } else { None };
        rows.push(ui::list_item(&format!("spelling-{index}"), &new, &sentence, current, actions));
    }
    let title = if open { "This word" } else { "Another spelling of the last word" };
    let spellings = ui::section(title, rows);
    let sections = if open { vec![spellings, whole] } else { vec![whole, spellings] };
    let root = layout(&mut view, state, sections);
    Ok(shared::finish(view, state, "Phonetic Typing", root))
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let typed = || ui::bounded(ui::text(payload, "searchText"), 4000).replace(['\n', '\t'], " ");
    match op {
        RUN => {
            let preferred = ui::text(&payload["preferences"], "language");
            let known = LANGUAGES.iter().any(|(code, _)| *code == preferred);
            *state = json!({"language": if known { preferred } else { DEFAULT }, "query": typed()});
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            state["query"] = json!(typed());
            if ui::text(state, "query").trim().is_empty() {
                state["marks"] = Value::Null;
            }
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let query = ui::text(state, "query").to_owned();
            match verb.as_str() {
                "paste" => return shared::paste(ctx, data.as_str().unwrap_or_default()).await,
                "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Sentence copied").await,
                "choose" => mark(state, data["index"].as_u64().unwrap_or(0) as usize, ui::text(&data, "word"), data["choice"].clone()),
                "undo" => {
                    if let Some(last) = tokens(&query, &state["marks"]).last() {
                        mark(state, last.index, last.typed, Value::Null);
                    }
                }
                "clear" => {
                    for token in tokens(&query, &state["marks"]) {
                        mark(state, token.index, token.typed, Value::Null);
                    }
                }
                "language" => {
                    let chosen = payload["formValues"]["value"].as_str().unwrap_or_default();
                    if LANGUAGES.iter().any(|(code, _)| *code == chosen) {
                        state["language"] = json!(chosen);
                        // Spellings belong to the old script. Words that were left out stay out.
                        if let Some(marks) = state["marks"].as_object_mut() {
                            marks.retain(|_, mark| mark["choice"].is_null());
                        }
                    }
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    show(state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(query: &str, state: &Value) -> Vec<(usize, String, Option<String>)> {
        tokens(query, &state["marks"]).into_iter().map(|t| (t.index, t.typed.to_owned(), t.choice)).collect()
    }

    #[test]
    fn marks_count_only_for_the_same_word() {
        let mut state = json!({});
        mark(&mut state, 0, "main", json!("मैं"));
        mark(&mut state, 1, "ghar", Value::Null);
        assert_eq!(read("main ghar ja", &state), [(0, "main".into(), Some("मैं".into())), (2, "ja".into(), None)]);
        assert_eq!(read("mai  gharon", &state), [(0, "mai".into(), None), (1, "gharon".into(), None)]);
        assert!(read("  ", &state).is_empty());
    }

    #[test]
    fn long_sentences_are_cut() {
        assert_eq!(read(&"a ".repeat(5000), &json!({})).len(), google_input::WORDS);
    }

    #[test]
    fn the_default_language_exists() {
        assert!(LANGUAGES.iter().any(|(code, _)| *code == DEFAULT));
    }
}
