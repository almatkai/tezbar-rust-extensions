//! ESPN News: the headlines of a sport from the public ESPN feeds.
use crate::{
    feed,
    kit::{self, After, App, Fault, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const STORE: &str = "espn";
/// The path of each feed below `https://www.espn.com/espn/rss/`.
const FEEDS: [(&str, &str); 17] = [
    ("news", "Top Headlines"),
    ("nfl/news", "NFL Headlines"),
    ("nba/news", "NBA Headlines"),
    ("mlb/news", "MLB Headlines"),
    ("nhl/news", "NHL Headlines"),
    ("rpm/news", "Motorsports Headlines"),
    ("boxing/news", "Boxing"),
    ("mma/news", "MMA"),
    ("golf/news", "Golf"),
    ("soccer/news", "Soccer"),
    ("f1/news", "F1"),
    ("tennis/news", "Tennis"),
    ("wwe/news", "WWE"),
    ("espnu/news", "ESPNU"),
    ("ncb/news", "College Basketball Headlines"),
    ("ncf/news", "College Football Headlines"),
    ("poker/master", "Poker News"),
];

/// A feed of the list above; anything else means the first one.
fn known(path: &str) -> &'static str {
    FEEDS.iter().find(|(known, _)| *known == path).map_or("news", |(known, _)| known)
}

/// ① and so on. The app cannot draw letters inside a picture, but it can draw these.
fn number(index: usize) -> Value {
    let code = match index {
        1..=20 => 0x2460 + index - 1,
        21..=35 => 0x3251 + index - 21,
        36..=50 => 0x32B1 + index - 36,
        _ => 0x25CF,
    };
    let glyph = u32::try_from(code).ok().and_then(char::from_u32).unwrap_or('●');
    kit::icon(&glyph.to_string(), "red")
}

struct Espn;

impl App for Espn {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if !screen["feed"].is_string() {
            let store = sdk::read_store(ctx, STORE).await?;
            screen["feed"] = json!(known(kit::text(&store, "feed")));
        }
        let url = format!("https://www.espn.com/espn/rss/{}", known(kit::text(screen, "feed")));
        screen["stories"] = json!([]);
        screen["stories"] = Value::Array(feed::load("ESPN", &url).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (index, story) in kit::array(&screen["stories"]).iter().enumerate() {
            let at = story["at"].as_i64().map(|at| kit::local(at, "%b %-d, %H:%M")).unwrap_or_default();
            rows.push(feed::row(view, index, story, number(index + 1), vec![at]));
        }
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            rows.push(kit::nothing(screen, "No Stories", "ESPN lists no stories here at the moment.", &[refresh]));
        }
        ("ESPN News".into(), kit::collection(screen, rows, json!({"searchBarPlaceholder": "Search headlines"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "feed" {
            return Ok(After::Redraw);
        }
        let feed = known(kit::text(&payload["formValues"], "value"));
        if screen["feed"] == feed {
            return Ok(After::Stay);
        }
        screen["feed"] = json!(feed);
        let save = move |store: &mut Value| {
            store["feed"] = json!(feed);
            Ok(())
        };
        sdk::update_store(ctx, STORE, save).await?;
        Ok(After::Reload)
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        Some(view.dropdown("Select a category", known(kit::text(screen, "feed")), "feed", FEEDS.into_iter()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Espn, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_single_characters() {
        let glyph = |n| number(n)["source"].as_str().unwrap_or_default().to_owned();
        assert_eq!([1, 20, 21, 35, 36, 50, 51].map(glyph).concat(), "①⑳㉑㉟㊱㊿●");
    }

    #[test]
    fn only_listed_feeds_are_asked() {
        assert_eq!((known("wwe/news"), known("../../x"), known("")), ("wwe/news", "news", "news"));
    }
}
