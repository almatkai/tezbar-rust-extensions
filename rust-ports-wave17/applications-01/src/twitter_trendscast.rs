//! Trends: ready-made searches on X.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// Icon, title and search.
const SEARCHES: [(&str, &str, &str); 4] = [
    ("⚡", "Top posts from people you follow", "min_faves:50 filter:follows"),
    ("🔥", "Popular posts from people you follow", "min_faves:25 min_retweets:25 filter:follows"),
    ("📰", "Media from people you follow", "filter:media filter:follows"),
    ("✅", "Posts from verified accounts", "filter:verified"),
];

fn address(search: &str) -> String {
    format!("https://x.com/search?q={}&src=typed_query&f=top", sdk::encode_component(search))
}

struct Trends;

impl App for Trends {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, _screen: &Value, view: &mut View) -> Page {
        let rows = SEARCHES
            .iter()
            .map(|(icon, title, search)| {
                let url = address(search);
                let actions = vec![view.action("Open in Browser", "open", url.as_str()), kit::copy(view, "Copy Link", &url, "Copied link")];
                Row { id: search, title, icon: json!(icon), actions, ..Row::default() }.build()
            })
            .collect();
        Page::new("Trends", kit::list(rows, json!({"searchBarPlaceholder": "Search by title"})))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Trends, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_are_encoded() {
        assert_eq!(address("min_faves:50 filter:follows"), "https://x.com/search?q=min_faves%3A50%20filter%3Afollows&src=typed_query&f=top");
    }
}
