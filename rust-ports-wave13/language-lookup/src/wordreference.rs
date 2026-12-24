//! WordReference: word suggestions in Tezbar, translations in the browser.
//!
//! The site answers its dictionary pages with a browser check (HTTP 418) for every program.
//! That check is respected: this extension never requests those pages and opens them instead.
//! The suggestion service answers normally.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "wordreference";
const DEFAULT: &str = "enfr";
const RECENT_LIMIT: usize = 100;

const LANGUAGES: [(&str, &str); 19] = [
    ("en", "English"), ("es", "Spanish"), ("fr", "French"), ("pt", "Portuguese"), ("it", "Italian"),
    ("de", "German"), ("nl", "Dutch"), ("sv", "Swedish"), ("is", "Icelandic"), ("ru", "Russian"),
    ("pl", "Polish"), ("ro", "Romanian"), ("cz", "Czech"), ("gr", "Greek"), ("tr", "Turkish"),
    ("zh", "Chinese"), ("ja", "Japanese"), ("ko", "Korean"), ("ar", "Arabic"),
];

/// Every dictionary of the site: source and target code, grouped under one language.
const DICTIONARIES: [(&str, &str); 18] = [
    ("Spanish", "enes esen esfr espt esit esde"), ("French", "enfr fren fres"), ("Italian", "enit iten ites"),
    ("German", "ende deen dees"), ("Dutch", "ennl nlen"), ("Swedish", "ensv sven"), ("Icelandic", "enis"),
    ("Russian", "enru ruen"), ("Portuguese", "enpt pten ptes"), ("Polish", "enpl plen"), ("Romanian", "enro roen"),
    ("Czech", "encz czen"), ("Greek", "engr gren"), ("Turkish", "entr tren"), ("Chinese", "enzh zhen"),
    ("Japanese", "enja jaen"), ("Korean", "enko koen"), ("Arabic", "enar aren"),
];

fn known(key: &str) -> bool {
    key.len() == 4 && DICTIONARIES.iter().any(|(_, keys)| keys.split(' ').any(|k| k == key))
}

/// ("English", "French") for "enfr".
fn names(key: &str) -> (&'static str, &'static str) {
    let name = |code: Option<&str>| {
        LANGUAGES.iter().find(|(c, _)| Some(*c) == code).map_or("Unknown", |(_, name)| *name)
    };
    (name(key.get(..2)), name(key.get(2..)))
}

/// Suggestions come in both languages of a dictionary. A word of the second language needs the
/// opposite dictionary, where the site has one.
fn dictionary_for(key: &str, language: &str) -> String {
    let swapped = format!("{language}{}", key.replacen(language, "", 1));
    if known(&swapped) { swapped } else { key.to_owned() }
}

fn page_url(key: &str, word: &str) -> String {
    format!("https://www.wordreference.com/{key}/{}", sdk::encode_component(word))
}

/// Lines of "word TAB language TAB popularity": exact match first, then words that start with
/// the query, then words that contain it; shorter and more popular words lead.
fn suggestions(body: &str, query: &str) -> Vec<(String, String)> {
    let query = query.to_lowercase();
    let mut found: Vec<_> = body
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t').map(str::trim);
            let word = shared::term(parts.next()?);
            let language = parts.next().filter(|l| l.len() == 2 && l.is_ascii())?.to_owned();
            let popularity: u64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
            let lower = word.to_lowercase();
            let rank = match lower.find(&query) {
                Some(0) if lower.len() == query.len() => 0,
                Some(0) => 1,
                Some(_) => 2,
                None => 3,
            };
            (!word.is_empty()).then(|| ((rank, word.chars().count(), u64::MAX - popularity), word, language))
        })
        .collect();
    found.sort();
    found.into_iter().take(100).map(|(_, word, language)| (word, language)).collect()
}

async fn suggest(key: &str, query: &str) -> Result<Vec<(String, String)>, String> {
    let url = format!("https://www.wordreference.com/autocomplete?dict={key}&query={}", sdk::encode_component(query));
    let reply = web::Request::get(url).send().await?;
    if matches!(reply.status, 401 | 403 | 418) {
        return Err("WordReference refused the request. Open the page in your browser instead.".into());
    }
    let body = reply.success()?.text();
    if body.trim_start().starts_with('<') {
        return Err("WordReference answered with a web page instead of suggestions".into());
    }
    Ok(suggestions(&body, query))
}

fn selector(view: &mut ui::View, key: &str) -> Value {
    let mut node = view.dropdown("Dictionary", key, "dictionary", std::iter::empty());
    node["children"] = DICTIONARIES
        .iter()
        .map(|(group, keys)| {
            let items = keys.split(' ').map(|k| {
                let (from, to) = names(k);
                ui::node("List.Dropdown.Item", json!({"value": k, "title": format!("{from} - {to} ({k})")}), vec![])
            });
            ui::node("List.Dropdown.Section", json!({"title": group}), items.collect())
        })
        .collect();
    node
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let key = Some(ui::text(&store, "translationKey")).filter(|k| known(k)).unwrap_or(DEFAULT);
    let query = ui::text(state, "query").to_owned();
    let (from, to) = names(key);
    let mut view = ui::View::default();
    let selector = selector(&mut view, key);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let mut rows = vec![];
    if query.is_empty() {
        let mut recent = vec![];
        for (index, item) in list(&store["recentSearches"]).iter().enumerate() {
            let (word, source, target) = (ui::text(item, "word"), ui::text(item, "sourceLangKey"), ui::text(item, "targetLangKey"));
            let dictionary = format!("{source}{target}");
            let actions = vec![
                view.action("Open Translation in Browser", "translate", json!({"word": word, "dictionary": dictionary})),
                view.action("Delete", "forget", item.clone()),
                view.action("Clear Recent Searches", "clear", Value::Null),
                settings.clone(),
            ];
            recent.push(ui::list_item(&format!("recent-{index}"), word, &format!("{source} -> {target}"), None, actions));
        }
        rows.push(match recent.is_empty() {
            true => ui::empty("List.EmptyView", "Type a word", &format!("Looks up {from} to {to}. The translation opens in your browser."), &[settings]),
            false => ui::section("Recent Searches", recent),
        });
    } else {
        let direct = view.action("Open Translation in Browser", "translate", json!({"word": query, "dictionary": key}));
        match suggest(key, &query).await {
            Ok(found) if !found.is_empty() => {
                let mut results = vec![];
                for (index, (word, language)) in found.iter().enumerate() {
                    let dictionary = dictionary_for(key, language);
                    let actions = vec![
                        view.action("Open Translation in Browser", "translate", json!({"word": word, "dictionary": dictionary})),
                        view.action("Copy Word", "copy", word.as_str()),
                        settings.clone(),
                    ];
                    results.push(ui::list_item(&format!("result-{index}"), word, language, None, actions));
                }
                rows.push(ui::section("Results", results));
            }
            Ok(_) => {
                let hint = format!("Press Enter to look for \"{query}\" on the WordReference website.");
                rows.push(ui::empty("List.EmptyView", "No suggestions", &hint, &[direct, settings]));
            }
            Err(error) => {
                let refresh = view.action("Refresh", "refresh", Value::Null);
                rows.push(ui::empty("List.EmptyView", "Search unavailable", &error, &[direct, refresh, settings]));
            }
        }
    }
    let mut root = shared::search_list(&query, &format!("Search {from} to {to}"), rows);
    root["props"]["searchBarAccessory"] = selector;
    Ok(shared::finish(view, state, "WordReference", root))
}

async fn save_dictionary(ctx: &ExtensionContext, key: &str) -> CoreResult {
    let key = key.to_owned();
    sdk::update_store(ctx, STORE, move |store| {
        store["translationKey"] = json!(key);
        Ok(())
    })
    .await
}

async fn run(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let arguments = &payload["argumentValues"];
    let mut word = shared::term(ui::text(arguments, "word"));
    if payload["preferences"]["useSelectedText"] == true {
        let selected = shared::term(&shared::selection(ctx).await);
        if !selected.is_empty() {
            word = selected;
        }
    }
    state["query"] = json!(word);
    let language = ui::text(arguments, "language").trim().to_lowercase();
    if known(&language) {
        save_dictionary(ctx, &language).await?;
    }
    let reply = show(ctx, state).await?;
    if language.is_empty() || known(&language) {
        return Ok(reply);
    }
    let message = "Unknown dictionary. Use a four-letter code such as \"fren\" for French to English.";
    Ok(shared::with_toast(reply, message, false))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return show(ctx, state).await;
    };
    match verb.as_str() {
        "translate" => {
            let (word, key) = (ui::text(&data, "word").to_owned(), ui::text(&data, "dictionary").to_owned());
            let reply = ui::open_url(ctx, &page_url(&key, &word)).await?;
            let (source, target) = (key.get(..2).unwrap_or_default(), key.get(2..).unwrap_or_default());
            let item = json!({"word": word, "sourceLangKey": source, "targetLangKey": target});
            sdk::update_store(ctx, STORE, move |store| {
                let mut recent = list(&store["recentSearches"]).to_vec();
                recent.retain(|r| *r != item);
                recent.insert(0, item);
                recent.truncate(RECENT_LIMIT);
                store["recentSearches"] = json!(recent);
                Ok(())
            })
            .await?;
            return Ok(reply);
        }
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Word copied").await,
        "settings" => return shared::open_settings(ctx).await,
        "dictionary" => {
            let key = payload["formValues"]["value"].as_str().unwrap_or_default();
            if !known(key) {
                return Err("Unknown dictionary".into());
            }
            save_dictionary(ctx, key).await?;
        }
        "forget" | "clear" => {
            let (question, button) = match verb.as_str() {
                "clear" => ("Remove all recent searches?".to_owned(), "Clear"),
                _ => (format!("Remove \"{}\" from your recent searches?", ui::text(&data, "word")), "Delete"),
            };
            if !shared::confirm(ctx, &question, button).await? {
                return Ok(sdk::unchanged());
            }
            sdk::update_store(ctx, STORE, move |store| {
                let mut recent = list(&store["recentSearches"]).to_vec();
                recent.retain(|r| verb == "forget" && *r != data);
                store["recentSearches"] = json!(recent);
                Ok(())
            })
            .await?;
        }
        _ => {}
    }
    show(ctx, state).await
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => run(ctx, payload, state).await,
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            if state["query"] != "" {
                tokio::time::sleep(shared::TYPING_PAUSE).await;
            }
            show(ctx, state).await
        }
        ACT => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_dictionaries_have_two_named_languages() {
        let keys: Vec<&str> = DICTIONARIES.iter().flat_map(|(_, keys)| keys.split(' ')).collect();
        assert_eq!(keys.len(), 43);
        for key in keys {
            let (from, to) = names(key);
            assert!(from != to && from != "Unknown" && to != "Unknown", "{key}");
        }
        assert_eq!(names("ж"), ("Unknown", "Unknown"));
    }

    #[test]
    fn a_word_of_the_second_language_uses_the_opposite_dictionary() {
        assert_eq!(dictionary_for("enfr", "fr"), "fren");
        assert_eq!(dictionary_for("enfr", "en"), "enfr");
        assert_eq!(dictionary_for("enis", "is"), "enis");
        assert_eq!(dictionary_for("enfr", "de"), "enfr");
    }

    #[test]
    fn suggestions_are_ranked_and_broken_lines_dropped() {
        let body = "unglim\ten\t900\nglimmer\ten\t5\nGlim\tfr\t1\nglims\ten\t2\nglima\ten\t8\nbroken\n\t\nглим\n";
        let words: Vec<_> = suggestions(body, "glim").into_iter().map(|(w, l)| format!("{w}:{l}")).collect();
        assert_eq!(words, ["Glim:fr", "glima:en", "glims:en", "glimmer:en", "unglim:en"]);
        assert!(suggestions("", "x").is_empty());
    }
}
