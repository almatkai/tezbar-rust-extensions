//! Jisho: Japanese and English words from jisho.org, with a local history.
use crate::shared::{self, array, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const STORE: &str = "jisho";
const REMEMBERED: usize = 200;

/// The first writing and meaning of every word the service found.
fn words(reply: &Value) -> Vec<Value> {
    let word = |word: &Value| {
        let slug = ui::clean_line(ui::text(word, "slug"), 200);
        let written = &word["japanese"][0];
        let kanji = ui::clean_line(ui::text(written, "word"), 200);
        let reading = ui::clean_line(ui::text(written, "reading"), 200);
        let meanings: Vec<_> = list(&word["senses"][0]["english_definitions"]).iter().filter_map(Value::as_str).collect();
        (!slug.is_empty() && !(kanji.is_empty() && reading.is_empty())).then(|| {
            json!({
                "type": "result",
                "kanji": kanji,
                "reading": reading,
                "definition": ui::clean_line(&meanings.join(", "), 400),
                "url": format!("https://jisho.org/word/{}", sdk::encode_component(&slug)),
            })
        })
    };
    list(&reply["data"]).iter().filter_map(word).take(50).collect()
}

fn same(a: &Value, b: &Value) -> bool {
    let key = if a["type"] == "query" { "query" } else { "url" };
    a["type"] == b["type"] && a[key] == b[key]
}

async fn remember(ctx: &ExtensionContext, item: Value, keep: bool) -> Result<(), String> {
    shared::change(ctx, STORE, move |data| {
        let history = array(data, "history");
        history.retain(|old| !same(old, &item));
        if keep {
            history.insert(0, item);
            history.truncate(REMEMBERED);
        }
        Ok(())
    })
    .await
}

fn row(view: &mut View, id: String, item: &Value, history: bool) -> Value {
    if item["type"] == "query" {
        let again = view.action("Search Again", "again", item.clone());
        let remove = view.action("Remove from History", "remove", item.clone());
        shared::shortcut(view, &remove, false, "delete");
        return ui::list_item(&id, ui::text(item, "query"), "", Some("search"), vec![again, remove]);
    }
    let (kanji, reading) = (ui::text(item, "kanji"), ui::text(item, "reading"));
    let (title, subtitle) = if kanji.is_empty() { (reading, "") } else { (kanji, reading) };
    let open = view.action("Open in Browser", "visit", item.clone());
    let copy = view.action("Copy", "take", item.clone());
    shared::shortcut(view, &copy, false, ".");
    let mut actions = vec![open, copy];
    if !reading.is_empty() {
        let copy = view.action("Copy Reading", "copy", reading);
        shared::shortcut(view, &copy, true, ".");
        actions.push(copy);
    }
    let add = view.action("Add to History", "add", item.clone());
    shared::shortcut(view, &add, false, "enter");
    actions.push(add);
    if history {
        let remove = view.action("Remove from History", "remove", item.clone());
        shared::shortcut(view, &remove, false, "delete");
        actions.push(remove);
    }
    let meaning = ui::text(item, "definition");
    let meaning = if meaning.is_empty() { "No definition" } else { meaning };
    ui::list_item(&id, title, subtitle, Some(meaning), actions)
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    if state["screen"] == "history" {
        let data = sdk::read_store(ctx, STORE).await?;
        let shown = |item: &&Value| {
            ["query", "kanji", "reading", "definition"].iter().any(|key| shared::contains(ui::text(item, key), &query))
        };
        let rows: Vec<_> = list(&data["history"])
            .iter()
            .filter(shown)
            .enumerate()
            .map(|(index, item)| row(&mut view, format!("h-{index}"), item, true))
            .collect();
        let body = if !rows.is_empty() {
            ui::section(&format!("Search History ({})", rows.len()), rows)
        } else if query.is_empty() {
            shared::empty("No history yet", "Words you open or copy in Translate Japanese appear here.", &[])
        } else {
            shared::empty("Nothing in the history matches", "Try another word.", &[])
        };
        let root = shared::search_list(&query, "Search history", vec![body]);
        return Ok(shared::finish(view, state, "Search History", root));
    }
    let rows: Vec<_> = list(&state["rows"])
        .iter()
        .enumerate()
        .map(|(index, item)| row(&mut view, format!("w-{index}"), item, false))
        .collect();
    let body = if let Some(error) = state["error"].as_str() {
        shared::trouble(&mut view, "Jisho could not be searched", error)
    } else if !rows.is_empty() {
        ui::section(&format!("Results ({})", rows.len()), rows)
    } else if query.is_empty() {
        shared::empty("Search Jisho", "Type an English word, Japanese or romaji.", &[])
    } else {
        shared::empty("No words found", "Check the spelling or try another word.", &[])
    };
    let mut root = shared::search_list(&query, "Type an English or Japanese word", vec![body]);
    if state["from"] == "history" {
        shared::back(&mut view, &mut root);
    }
    Ok(shared::finish(view, state, "Translate Japanese", root))
}

async fn find(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    state["rows"] = json!([]);
    state["error"] = Value::Null;
    if query.is_empty() || state["screen"] == "history" {
        return;
    }
    let url = format!("https://jisho.org/api/v1/search/words?keyword={}", sdk::encode_component(&query));
    match web::Request::get(url).json().await {
        Ok(reply) => state["rows"] = json!(words(&reply)),
        Err(error) => state["error"] = json!(error),
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::basic(ctx, &verb, &data).await {
        return done;
    }
    match verb.as_str() {
        "visit" => {
            let url = ui::text(&data, "url").to_owned();
            remember(ctx, data, true).await?;
            return ui::open_url(ctx, &url).await;
        }
        "take" => {
            let kanji = ui::text(&data, "kanji");
            let word = if kanji.is_empty() { ui::text(&data, "reading") } else { kanji }.to_owned();
            remember(ctx, data, true).await?;
            return ui::copy_text(ctx, &word, "Copied").await;
        }
        "add" => {
            remember(ctx, data, true).await?;
            return Ok(shared::with_toast(show(ctx, state).await?, "Added to history", true));
        }
        "remove" => {
            remember(ctx, data, false).await?;
            return Ok(shared::with_toast(show(ctx, state).await?, "Removed from history", true));
        }
        "again" => {
            remember(ctx, data.clone(), true).await?;
            state["screen"] = json!("search");
            state["from"] = json!("history");
            shared::turn(state);
            state["query"] = data["query"].clone();
            find(state).await;
        }
        "retry" => find(state).await,
        "back" => {
            state["screen"] = json!("history");
            state["from"] = Value::Null;
            shared::turn(state);
        }
        _ => {}
    }
    show(ctx, state).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"prefs": payload["preferences"], "screen": command});
            shared::typed(payload, state, 300);
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            let last = ui::text(state, "query").to_owned();
            shared::typed(payload, state, 300);
            let cleared = state["screen"] == "search" && state["query"] == "" && !last.is_empty();
            if cleared && shared::on(state, "save-to-history-on-clear") {
                remember(ctx, json!({"type": "query", "query": last}), true).await?;
            }
        }
        ACT => return act(ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    find(state).await;
    show(ctx, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_read_and_incomplete_ones_dropped() {
        let reply = json!({"data": [
            {"slug": "猫", "japanese": [{"word": "猫", "reading": "ねこ"}], "senses": [{"english_definitions": ["cat", "feline"]}]},
            {"slug": "a/b?c", "japanese": [{"reading": "テスト😀"}], "senses": []},
            {"slug": "empty", "japanese": []},
            {"japanese": [{"word": "x"}]},
            null,
        ]});
        let found = words(&reply);
        assert_eq!(found.len(), 2);
        assert_eq!((&found[0]["kanji"], &found[0]["definition"]), (&json!("猫"), &json!("cat, feline")));
        assert_eq!(found[1]["url"], "https://jisho.org/word/a%2Fb%3Fc");
        assert!(words(&json!({"data": "no"})).is_empty());
        let long = json!({"data": [{"slug": "ж".repeat(9000), "japanese": [{"word": "x".repeat(9000)}]}]});
        assert!(ui::text(&words(&long)[0], "kanji").len() <= 200);
    }

    #[test]
    fn a_query_and_a_word_are_different_entries() {
        let (query, word) = (json!({"type": "query", "query": "a"}), json!({"type": "result", "url": "a"}));
        assert!(same(&query, &query) && same(&word, &word) && !same(&query, &word));
    }
}
