//! Easy Variable: translates a phrase into English with every chosen service and offers the result
//! as a variable name in five spellings.
mod services;

use crate::shared;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Named Variable";
const MOST: usize = 2000;

/// The words of a phrase without punctuation. Words in capitals, such as `API`, stay as they are.
fn words(text: &str) -> Vec<String> {
    let word = |part: &str| {
        let word: String = part.chars().filter(|c| c.is_alphanumeric()).collect();
        if capitals(&word) { word } else { word.to_lowercase() }
    };
    text.split(|c: char| c.is_whitespace() || c == '_' || c == '-').map(word).filter(|word| !word.is_empty()).collect()
}

fn capitals(word: &str) -> bool {
    word.chars().count() > 1 && word.to_uppercase() == word
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn spellings(text: &str) -> [(&'static str, String); 5] {
    let words = words(text);
    let lower: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    let pascal: Vec<String> = words.iter().map(|word| capital(word)).collect();
    let camel = lower.iter().take(1).chain(pascal.iter().skip(1)).cloned().collect();
    [
        ("camelCase", camel),
        ("PascalCase", pascal.concat()),
        ("snake_case", lower.join("_")),
        ("kebab-case", lower.join("-")),
        ("CONSTANT_CASE", lower.join("_").to_uppercase()),
    ]
}

/// A translation and the services that gave it.
type Found = (String, Vec<String>);

/// Equal translations become one row; the one that most services agree on comes first.
fn merge(answers: Vec<(&'static str, Result<Vec<String>, String>)>) -> (Vec<Found>, Vec<(String, String)>) {
    let (mut found, mut errors): (Vec<Found>, _) = (vec![], vec![]);
    for (service, answer) in answers {
        let texts = match answer {
            Ok(texts) => texts,
            Err(error) => {
                errors.push((service.to_owned(), error));
                continue;
            }
        };
        let several = texts.len() > 1;
        for (at, text) in texts.iter().enumerate().take(10) {
            let phrase = words(text).join(" ");
            let source = if several { format!("{service} {}", at + 1) } else { service.to_owned() };
            match found.iter_mut().find(|(known, _)| *known == phrase) {
                _ if phrase.is_empty() => {}
                Some((_, sources)) => sources.push(source),
                None => found.push((phrase, vec![source])),
            }
        }
    }
    found.sort_by_key(|(_, sources)| std::cmp::Reverse(sources.len()));
    (found, errors)
}

async fn translate(ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    let text = ui::clean_line(ui::text(state, "text"), MOST);
    let (mut found, errors) = merge(services::ask_all(ctx, &payload["preferences"], &text).await);
    let typed = words(&text).join(" ");
    // English needs no translation, so it can be spelled right away.
    if text.is_ascii() && !typed.is_empty() && !found.iter().any(|(phrase, _)| *phrase == typed) {
        found.push((typed, vec!["As typed".into()]));
    }
    state["found"] = json!(found);
    state["errors"] = json!(errors);
}

fn list(state: &mut Value, payload: &Value) -> Value {
    state["phrase"] = Value::Null;
    let mut view = View::default();
    let refresh = view.action("Translate Again", "refresh", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let common = vec![refresh, settings];
    let mut rows = vec![];
    for entry in state["found"].as_array().into_iter().flatten() {
        let phrase = entry[0].as_str().unwrap_or_default();
        let sources: Vec<&str> = entry[1].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let actions = vec![view.action("Format Options", "formats", phrase)];
        rows.push(ui::list_item(&format!("found-{phrase}"), phrase, &sources.join(", "), None, actions));
    }
    for entry in state["errors"].as_array().into_iter().flatten() {
        let service = entry[0].as_str().unwrap_or_default();
        rows.push(ui::list_item(&format!("error-{service}"), entry[1].as_str().unwrap_or_default(), service, None, common.clone()));
    }
    let (title, description) = if !services::any(&payload["preferences"]) {
        ("No translation service is on", "Turn one on in the extension settings, for example Youdao Translate, which needs no key")
    } else if ui::text(state, "text").trim().is_empty() {
        ("Enter Text to Translate", "Type what the variable means, in any language")
    } else {
        ("No Results Found", "Try other words or check the translation services in the settings")
    };
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", title, description, &common));
    }
    let props = json!({"navigationTitle": TITLE, "searchBarPlaceholder": "Enter text...", "__hasServerSearch": true, "filtering": false,
        "actionIds": common});
    shared::finish(view, state, TITLE, ui::node("List", props, rows))
}

fn formats(state: &mut Value, phrase: &str) -> Value {
    state["phrase"] = json!(phrase);
    let mut view = View::default();
    let back = view.action("Back to Translations", "back", Value::Null);
    let mut rows = vec![];
    for (name, text) in spellings(phrase) {
        let actions = vec![view.action("Paste", "paste", text.as_str()), view.action("Copy to Clipboard", "copy", text.as_str()), back.clone()];
        rows.push(ui::list_item(name, &text, name, None, actions));
    }
    // The search field still holds the text to translate, and typing there translates again.
    let props = json!({"navigationTitle": "Format Options", "searchBarPlaceholder": "Enter text...", "__hasServerSearch": true,
        "filtering": false, "backActionId": back});
    let section = ui::section(&format!("Spellings of \u{201c}{phrase}\u{201d}"), rows);
    shared::finish(view, state, "Format Options", ui::node("List", props, vec![section]))
}

async fn search(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str) -> Value {
    *state = json!({"text": text, "found": [], "errors": []});
    if !text.trim().is_empty() {
        translate(ctx, payload, state).await;
    }
    list(state, payload)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => return Ok(search(ctx, payload, state, "").await),
        "extension:search-text-changed" => {
            let text = ui::text(payload, "searchText");
            // The next key press cancels this call, so only a pause in typing reaches a service.
            if !text.trim().is_empty() {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            return Ok(search(ctx, payload, state, text).await);
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "settings" => shared::open_settings(ctx).await,
        "copy" => ui::copy_text(ctx, text, "Copied to the clipboard").await,
        "paste" => shared::paste(ctx, text).await,
        "formats" => Ok(formats(state, text)),
        "refresh" => {
            let text = ui::text(state, "text").to_owned();
            Ok(search(ctx, payload, state, &text).await)
        }
        _ => Ok(list(state, payload)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_spellings_come_from_one_phrase() {
        let all = spellings("get users' API key").map(|(_, text)| text);
        assert_eq!(all, ["getUsersAPIKey", "GetUsersAPIKey", "get_users_api_key", "get-users-api-key", "GET_USERS_API_KEY"]);
        assert_eq!(spellings("API e-mail").map(|(_, text)| text)[0], "apiEMail");
        assert_eq!(spellings("élan vital 2").map(|(_, text)| text)[1], "ÉlanVital2");
        assert_eq!(spellings("👋").map(|(_, text)| text), [""; 5]);
    }

    #[test]
    fn equal_answers_are_merged_and_errors_kept() {
        let (found, errors) = merge(vec![
            ("Google", Ok(vec!["User ID".into()])),
            ("OpenAI", Err("No key".into())),
            ("Youdao", Ok(vec!["username".into(), "user ID.".into(), " ".into()])),
        ]);
        assert_eq!(found[0], ("user ID".into(), vec!["Google".into(), "Youdao 2".into()]));
        assert_eq!((found.len(), errors), (2, vec![("OpenAI".into(), "No key".into())]));
    }
}
