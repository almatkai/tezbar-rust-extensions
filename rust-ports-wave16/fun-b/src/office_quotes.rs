//! 'The Office' Quotes: browse, copy and paste quotes. The collection is loaded once from the
//! original extension's public repository and kept, so it works offline afterwards.
use crate::{
    random,
    shared::{self, Step},
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// One commit, so that the file cannot change its shape.
const SOURCE: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/office-quotes/src/data";
const TITLE: &str = "'The Office' Quotes";
const STORE: &str = "quotes";
const DAY: Duration = Duration::from_secs(86_400);

/// Keeps only complete quotes, each with the picture of its character.
fn tidy(quotes: &Value, avatars: &Value) -> Vec<Value> {
    shared::list(quotes)
        .iter()
        .take(5000)
        .filter_map(|quote| {
            let (who, text) = (shared::show(&quote["character"]), shared::show(&quote["content"]));
            let portrait = shared::list(avatars).iter().find(|avatar| shared::show(&avatar["character"]) == who);
            let picture = portrait.map(|avatar| shared::picture(&avatar["character_avatar_url"])).unwrap_or_default();
            (!who.is_empty() && !text.is_empty()).then(|| {
                json!({"who": who, "text": text, "season": shared::show(&quote["season"]),
                       "episode": shared::show(&quote["episode"]), "picture": picture})
            })
        })
        .collect()
}

async fn download() -> Result<Value, String> {
    let get = |file: &str| shared::send("GitHub", web::Request::get(format!("{SOURCE}/{file}")));
    let (quotes, avatars) = tokio::join!(get("quotes.json"), get("avatars.json"));
    // The pictures are not needed for the quotes.
    let avatars = avatars.and_then(|reply| reply.json()).unwrap_or_default();
    let quotes = tidy(&quotes?.json()?, &avatars);
    if quotes.is_empty() { Err("The collection of quotes has changed and cannot be read".into()) } else { Ok(json!(quotes)) }
}

async fn load(ctx: &ExtensionContext) -> Result<Arc<Value>, String> {
    shared::cached("office-quotes", DAY, async {
        let mut stored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        if !shared::list(&stored["quotes"]).is_empty() {
            return Ok(stored["quotes"].take());
        }
        let quotes = download().await?;
        let copy = quotes.clone();
        // Without the copy the quotes are simply loaded again next time.
        let _ = sdk::update_store(ctx, STORE, move |store| {
            *store = json!({"quotes": copy});
            Ok(())
        })
        .await;
        Ok(quotes)
    })
    .await
}

fn shuffle(state: &mut Value, count: usize) -> Result<(), String> {
    state["order"] = json!(random::order(count)?);
    Ok(())
}

/// The quotes in their current order, as pairs of place and quote.
fn ordered<'a>(state: &Value, quotes: &'a [Value]) -> Vec<(usize, &'a Value)> {
    let order = shared::list(&state["order"]).iter();
    order.filter_map(|index| quotes.get(index.as_u64()? as usize)).enumerate().collect()
}

fn overview(state: &mut Value, quotes: &[Value]) -> Value {
    let query = ui::text(&shared::top(state), "q").to_owned();
    let mut view = ui::View::default();
    let mix = view.action("Shuffle Quotes", "shuffle", Value::Null);
    let found: Vec<(usize, &Value)> = ordered(state, quotes)
        .into_iter()
        .filter(|(_, quote)| shared::matches(&format!("{} {}", ui::text(quote, "text"), ui::text(quote, "who")), &query))
        .collect();
    if found.is_empty() {
        return shared::notice(state, view, "No quotes found", "No quote or character matches these words.", &[mix]);
    }
    let (shown, pagination) = shared::page(state, found.len());
    let rows = found
        .iter()
        .take(shown)
        .map(|(place, quote)| {
            let text = ui::text(quote, "text");
            let actions = [
                view.action("Copy to Clipboard", "copy", text),
                view.action("View Details", "push", json!({"v": "quote", "at": place})),
                view.action("Paste", "paste", text),
                mix.clone(),
            ];
            shared::row(&format!("q{place}"), &shared::shorten(text, 160), "", &[ui::text(quote, "who").to_owned()], &actions)
        })
        .collect();
    let props = json!({"searchBarPlaceholder": "Search quotes and characters", "actionIds": [mix], "pagination": pagination});
    let root = ui::node("List", props, vec![ui::section(&shared::count(found.len(), "quote"), rows)]);
    shared::finish(state, view, TITLE, root)
}

fn details(state: &mut Value, quotes: &[Value], at: usize) -> Value {
    let order = ordered(state, quotes);
    let Some((_, quote)) = order.get(at) else { return overview(state, quotes) };
    let next = (at + 1) % order.len();
    let (who, text) = (ui::text(quote, "who"), ui::text(quote, "text"));
    let mut view = ui::View::default();
    let actions = [
        view.action("Next Quote", "set", json!({"at": next})),
        view.action("Copy to Clipboard", "copy", text),
        view.action("Paste", "paste", text),
    ];
    let mut markdown = format!("> {}\n\n**{}**", ui::escape_markdown(text), ui::escape_markdown(who));
    if !ui::text(quote, "picture").is_empty() {
        markdown.push_str(&format!("\n\n![Portrait](<{}>)", ui::text(quote, "picture")));
    }
    let known = |key: &str| Some(ui::text(quote, key)).filter(|text| !text.is_empty()).unwrap_or("Unknown").to_owned();
    let rows = shared::labels("Detail", &[("Character", who.to_owned()), ("Season", known("season")), ("Episode", known("episode"))]);
    shared::finish(state, view, who, shared::detail(&markdown, &actions, rows))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mix = match shared::step(ctx, op, payload, state, json!({"v": "quotes", "q": ""})).await? {
        Step::Show(_) => false,
        Step::Other => true,
        Step::Done(reply) => return Ok(reply),
    };
    let quotes = match load(ctx).await {
        Ok(quotes) => quotes,
        Err(reason) => return Ok(shared::failed(state, TITLE, &reason)),
    };
    let quotes = shared::list(&quotes);
    if mix || !state["order"].is_array() {
        shuffle(state, quotes.len())?;
    }
    let screen = shared::top(state);
    Ok(match screen["at"].as_u64() {
        Some(at) => details(state, quotes, at as usize),
        None => overview(state, quotes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_quotes_are_left_out() {
        let quotes = json!([{"character": "A", "content": "One\ntwo", "season": 3}, {"character": "B"}, {"content": "x"}, 5]);
        let avatars = json!([{"character": "A", "character_avatar_url": "https://p.example/a.png"}]);
        let found = tidy(&quotes, &avatars);
        assert_eq!(found, [json!({"who": "A", "text": "One two", "season": "3", "episode": "", "picture": "https://p.example/a.png"})]);
        assert!(tidy(&json!({"odd": 1}), &Value::Null).is_empty());
    }

    #[test]
    fn the_last_quote_is_followed_by_the_first() {
        let quotes = [json!({"who": "A", "text": "a"}), json!({"who": "B", "text": "b"})];
        let mut state = json!({"nav": [{"q": ""}, {"at": 1}], "order": [1, 0]});
        let view = details(&mut state, &quotes, 1);
        assert_eq!(view["title"], "A");
        let id = ui::text(&view["actions"][0], "id").to_owned();
        assert_eq!(state["actions"][id]["data"]["at"], 0);
    }
}
