//! The newest articles of TechCrunch.
use crate::shared::{self, Board};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let look = Board {
        title: "TechCrunch",
        placeholder: "Filter articles",
        icon: "📰",
        failed: "Could not load TechCrunch",
        empty: ("No articles", "The feed of TechCrunch is empty right now."),
        ..Board::default()
    };
    shared::feed_command(ctx, op, payload, state, "https://techcrunch.com/feed/", look).await
}