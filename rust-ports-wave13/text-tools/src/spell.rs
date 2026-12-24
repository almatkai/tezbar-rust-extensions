//! Spell: words that match what was typed, from the Datamuse API behind OneLook.
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "spell-cache";
const SAVED: usize = 200;
const SHOWN: usize = 100;
const LONGEST: usize = 200;

fn language(payload: &Value) -> &'static str {
    match payload["preferences"]["language"].as_str() {
        Some("es") => "es",
        _ => "en",
    }
}

/// Repeats the case of the typed text, because the service answers in lower case.
fn spelled(word: &str, typed: &str) -> String {
    let letters = typed.chars().any(char::is_alphabetic);
    let mut chars = word.chars();
    if letters && !typed.chars().any(char::is_lowercase) {
        word.to_uppercase()
    } else if typed.starts_with(char::is_uppercase) {
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    } else {
        word.to_owned()
    }
}

/// Keeps only what the list needs, as `[word, score]` pairs.
fn pairs(reply: &Value) -> Result<Value, String> {
    let rows = reply.as_array().ok_or("The word service sent an unexpected answer")?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let word = ui::clean_line(ui::text(row, "word"), 200);
            (!word.is_empty()).then(|| json!([word, row["score"].as_i64().unwrap_or(0)]))
        })
        .take(SHOWN)
        .collect())
}

async fn look_up(language: &str, word: &str) -> Result<Value, String> {
    let mut url = url::Url::parse("https://api.datamuse.com/words").map_err(|_| "Invalid address")?;
    url.query_pairs_mut().append_pair("sp", word);
    if language != "en" {
        url.query_pairs_mut().append_pair("v", language);
    }
    pairs(&web::Request::get(url).json().await?)
}

async fn save(ctx: &ExtensionContext, key: String, rows: Value) {
    // The cache only saves time, so a full disk must not hide the answer.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        let mut saved = store["words"].as_array().cloned().unwrap_or_default();
        saved.retain(|entry| entry["key"] != key.as_str());
        saved.push(json!({"key": key, "rows": rows}));
        let extra = saved.len().saturating_sub(SAVED);
        saved.drain(..extra);
        store["words"] = Value::Array(saved);
        Ok(())
    })
    .await;
}

fn screen(state: &mut Value, language: &str, summary: &str, outcome: Result<&[Value], &str>) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let mut children = vec![];
    match outcome {
        Err(error) => {
            let retry = [view.action("Refresh", "refresh", Value::Null)];
            children.push(ui::empty("List.EmptyView", "Could not look up words", error, &retry));
        }
        Ok(_) if query.trim().is_empty() => children.push(ui::empty(
            "List.EmptyView",
            "Type a word",
            "A guess is enough. Use * for any letters and ? for one letter.",
            &[],
        )),
        Ok([]) => children.push(ui::empty("List.EmptyView", "No matching words", "Try another spelling.", &[])),
        Ok(rows) => {
            let clear = view.action("Clear Saved Words", "clear", Value::Null);
            let items = rows
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    let word = spelled(row[0].as_str().unwrap_or_default(), query.trim());
                    let actions = vec![
                        view.action("Copy Word", "copy", word.as_str()),
                        view.action("Paste Word", "paste", word.as_str()),
                        clear.clone(),
                    ];
                    ui::list_item(&i.to_string(), &word, &row[1].to_string(), None, actions)
                })
                .collect();
            let mut section = ui::section("Results", items);
            section["props"]["subtitle"] = json!(summary);
            children.push(section);
        }
    }
    let hint = if language == "es" { "Search Spanish words" } else { "Search English words" };
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": hint, "searchText": query, "filtering": false, "__hasServerSearch": true}),
        children,
    );
    let mut reply = view.finish(state, "Spell", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn search(ctx: &ExtensionContext, payload: &Value, state: &mut Value, wait: bool) -> Value {
    let language = language(payload);
    let word = ui::text(state, "query").trim().to_lowercase();
    if word.is_empty() {
        return screen(state, language, "", Ok(&[]));
    }
    if word.len() > LONGEST {
        return screen(state, language, "", Err("This is too long for one word."));
    }
    let key = format!("{language}:{word}");
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let saved = store["words"].as_array().and_then(|all| all.iter().find(|entry| entry["key"] == key.as_str()));
    if let Some(rows) = saved.and_then(|entry| entry["rows"].as_array()) {
        return screen(state, language, &format!("{} found (saved)", rows.len()), Ok(rows));
    }
    if wait {
        // A newer keystroke cancels this one here, before it reaches the network.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let start = Instant::now();
    match look_up(language, &word).await {
        Ok(rows) => {
            save(ctx, key, rows.clone()).await;
            let rows = rows.as_array().map(Vec::as_slice).unwrap_or_default();
            let summary = format!("{} found in {} ms", rows.len(), start.elapsed().as_millis());
            screen(state, language, &summary, Ok(rows))
        }
        Err(error) => screen(state, language, "", Err(&error)),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" | "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 1000));
            Ok(search(ctx, payload, state, op != "extension:run-command").await)
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let word = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => {
                    ui::checked(sdk::copy(ctx, word).await?, "Tezbar could not write to the clipboard")?;
                    Ok(sdk::no_view("Copied"))
                }
                "paste" => {
                    let reply = ctx.host("host.clipboard.pasteText", json!({"text": word})).await?;
                    ui::checked(reply, "Tezbar could not paste the word")?;
                    Ok(sdk::no_view("Pasted"))
                }
                "clear" => {
                    sdk::update_store(ctx, STORE, |store| {
                        store["words"] = json!([]);
                        Ok(())
                    })
                    .await?;
                    Ok(sdk::no_view("Cleared the saved words"))
                }
                _ => Ok(search(ctx, payload, state, false).await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_follow_the_typed_case() {
        assert_eq!(spelled("receive", "recieve"), "receive");
        assert_eq!(spelled("receive", "Recieve"), "Receive");
        assert_eq!(spelled("receive", "RECIEVE"), "RECEIVE");
        assert_eq!(spelled("émile", "Émil"), "Émile");
        assert_eq!(spelled("слово", "СЛОВ"), "СЛОВО");
        assert_eq!(spelled("one", "123"), "one");
        assert_eq!(spelled("", "A"), "");
    }

    #[test]
    fn odd_answers_are_not_shown_as_words() {
        assert_eq!(pairs(&json!([{"word": "a", "score": 5}, {"score": 1}, 7, {"word": "b\n"}])), Ok(json!([["a", 5], ["b", 0]])));
        assert!(pairs(&json!({"code": "400", "message": "no"})).is_err());
    }
}
