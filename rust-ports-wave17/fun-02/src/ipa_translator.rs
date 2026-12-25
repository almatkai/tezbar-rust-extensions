//! IPA Translator: writes English, Danish, Swedish or Czech text in the phonetic alphabet, word by
//! word, with the dictionaries of the original.
use crate::shared;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};

const TITLE: &str = "IPA Translator";
/// The dictionaries at the revision this port was made from. They are not part of this extension but
/// are loaded when a language is used for the first time, and kept.
const SOURCE: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/ipa-translator/assets/data";
/// The largest one has four megabytes.
const LIMIT: usize = 8 * 1024 * 1024;
const LONGEST_TEXT: usize = 20_000;

type Words = HashMap<String, String>;

fn language(command: &str) -> Option<(&'static str, &'static str)> {
    Some(match command {
        "english-to-ipa" => ("English", "EN_dictionary"),
        "danish-to-ipa" => ("Danish", "DA_dictionary"),
        "swedish-to-ipa" => ("Swedish", "SV_dictionary"),
        "czech-to-ipa" => ("Czech", "CZ_dictionary"),
        _ => return None,
    })
}

// ---- Dictionaries ----

/// A word (`o`) and its sounds (`i`).
#[derive(Deserialize)]
struct Entry {
    o: String,
    i: String,
}

fn parse(bytes: &[u8]) -> Result<Words, String> {
    let entries: Vec<Entry> = serde_json::from_slice(bytes).map_err(|_| "The dictionary has an unknown format")?;
    let mut words = Words::with_capacity(entries.len());
    for entry in entries {
        // Some words are listed twice; the first one counts.
        words.entry(entry.o).or_insert(entry.i);
    }
    if words.is_empty() { Err("The dictionary is empty".into()) } else { Ok(words) }
}

async fn in_background<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The dictionary could not be read")?
}

/// Written completely or not at all, so a kept dictionary is never cut off.
fn keep(file: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(file);
    let mut part = tempfile::NamedTempFile::new_in(folder)?;
    part.write_all(bytes)?;
    part.persist(file)?;
    Ok(())
}

async fn dictionary(ctx: &ExtensionContext, name: &'static str) -> Result<Arc<Words>, String> {
    static LOADED: Mutex<BTreeMap<&'static str, Arc<Words>>> = Mutex::new(BTreeMap::new());
    if let Some(words) = LOADED.lock().ok().and_then(|loaded| loaded.get(name).cloned()) {
        return Ok(words);
    }
    let file = ctx.paths.data_dir.join(format!("{name}.json"));
    let kept = file.clone();
    let words = match in_background(move || parse(&std::fs::read(kept).map_err(|_| "Not kept yet")?)).await {
        Ok(words) => words,
        Err(_) => {
            let request = Request::get(format!("{SOURCE}/{name}.json")).limit(LIMIT).timeout(60);
            let bytes = shared::send("GitHub", request).await?.body;
            in_background(move || {
                let words = parse(&bytes)?;
                // Without a copy it is loaded again next time.
                let _ = keep(&file, &bytes);
                Ok(words)
            })
            .await?
        }
    };
    let words = Arc::new(words);
    if let Ok(mut loaded) = LOADED.lock() {
        loaded.insert(name, words.clone());
    }
    Ok(words)
}

// ---- Translation ----

/// The sounds, and the words that are not in the dictionary.
fn translate(text: &str, words: &Words) -> (String, Vec<String>) {
    let find = |word: &str| words.get(word).filter(|sounds| !sounds.is_empty());
    let clean = text.to_lowercase().replace(
        ['.', ',', '/', '#', '!', '$', '%', '^', '&', '*', ';', '?', '+', ':', '{', '}', '=', '-', '_', '`', '~', '(', ')', '@', '[', ']', '<', '>', '"'],
        " ",
    );
    let (mut sounds, mut unknown) = (vec![], vec![]);
    for word in clean.split_whitespace() {
        if let Some(found) = find(word) {
            sounds.push(found.clone());
            continue;
        }
        // An unknown word is spelled out.
        unknown.push(word.to_owned());
        for letter in word.chars().map(String::from) {
            sounds.push(find(&letter).cloned().unwrap_or(letter));
        }
    }
    (sounds.join(" "), unknown)
}

// ---- Screen ----

fn wanted(command: &str, state: &Value) -> Result<(&'static str, &'static str), String> {
    let (language, file) = language(command).ok_or("Unknown command")?;
    Ok((language, if language == "English" && state["accents"] == false { "EN_dictionary-no-accents" } else { file }))
}

async fn result(ctx: &ExtensionContext, command: &str, state: &Value) -> Result<(String, Vec<String>), String> {
    let (_, file) = wanted(command, state)?;
    Ok(translate(ui::text(state, "text"), &*dictionary(ctx, file).await?))
}

async fn draw(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    let (language, _) = wanted(command, state)?;
    let (sounds, unknown) = match result(ctx, command, state).await {
        Ok(done) => done,
        Err(error) => {
            // The form is gone while the error is shown, and what was typed with it.
            *state = json!({"nav": [{}], "text": "", "accents": state["accents"]});
            return Ok(shared::failed(state, TITLE, &error));
        }
    };
    let mut view = View::default();
    let actions = [view.action("Copy Translated IPA", "copy", "ipa"), view.action("Copy Original Text", "copy", "text")];
    let note = |title: &str, text: &str| ui::node("Form.Description", json!({"title": title, "text": text}), vec![]);
    let typed = view.callback("text", Value::Null);
    let mut fields = vec![
        note("", &format!("Type a text in {language} to see how it is pronounced.")),
        // No value of ours: the app would put it over what is being typed.
        ui::node("Form.TextField", json!({"id": "textarea", "title": format!("{language} input"), "placeholder": "Enter or paste text", "actionId": typed}), vec![]),
    ];
    if language == "English" {
        let changed = view.callback("accents", Value::Null);
        fields.push(ui::node("Form.Checkbox", json!({"id": "accents", "label": "Include accents", "value": state["accents"] != false, "actionId": changed}), vec![]));
    }
    fields.extend([ui::node("Form.Separator", json!({}), vec![]), note("Translated IPA", &sounds), ui::node("Form.Separator", json!({}), vec![])]);
    let listed = unknown.join(", ");
    match unknown.len() {
        0 => {}
        1 => fields.push(note("Not found in dictionary", &format!("This word is not in the dictionary: {listed}"))),
        _ => fields.push(note("Not found in dictionary", &format!("These words are not in the dictionary: {listed}"))),
    }
    Ok(view.finish(state, &format!("Translate {language} to IPA"), ui::node("Form", json!({"actionIds": actions}), fields)))
}

fn set(state: &mut Value, key: &str, value: Value) {
    if let Some(state) = state.as_object_mut() {
        state.insert(key.into(), value);
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => *state = json!({"text": "", "accents": true}),
        "extension:invoke-action" => {
            let value = &payload["formValues"]["value"];
            match ui::route(state, payload) {
                Some((verb, _)) if verb == "text" => set(state, "text", json!(ui::bounded(value.as_str().unwrap_or_default(), LONGEST_TEXT))),
                Some((verb, _)) if verb == "accents" => set(state, "accents", json!(value != false)),
                Some((verb, what)) if verb == "copy" => {
                    let text = if what == "ipa" { result(ctx, command, state).await?.0 } else { ui::text(state, "text").to_owned() };
                    if text.is_empty() {
                        return Err("There is no text yet".into());
                    }
                    return ui::copy_text(ctx, &text, "Copied to Clipboard").await;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    draw(ctx, command, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words() -> Words {
        parse(r#"[{"o":"hello","i":"həˈloʊ"},{"o":"hello","i":"wrong"},{"o":"world","i":"ˈwɝld"},{"o":"q","i":"kjˈu"},{"o":"it's","i":"ˈɪts"},{"o":"void","i":""}]"#.as_bytes()).unwrap()
    }

    #[test]
    fn words_are_looked_up_without_punctuation() {
        assert_eq!(translate("Hello,  WORLD!", &words()), ("həˈloʊ ˈwɝld".into(), vec![]));
        assert_eq!(translate("(hello)-world\tit's", &words()).0, "həˈloʊ ˈwɝld ˈɪts");
        assert_eq!(translate(" ?! ", &words()), (String::new(), vec![]));
    }

    #[test]
    fn unknown_words_are_spelled_out() {
        assert_eq!(translate("qж🎉 hello void", &words()), ("kjˈu ж 🎉 həˈloʊ v o i d".into(), vec!["qж🎉".into(), "void".into()]));
    }

    #[test]
    fn damaged_dictionaries_are_refused() {
        for bad in ["", "[]", "{}", "[{\"o\":1}]", "<html>"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
