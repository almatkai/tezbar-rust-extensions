//! The newest posts of MacRumors.
use crate::shared::{self, Board};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let look = Board {
        title: "MacRumors",
        placeholder: "Filter posts",
        icon: "🍎",
        failed: "Could not load MacRumors",
        empty: ("No posts", "The feed of MacRumors is empty right now."),
        ..Board::default()
    };
    shared::feed_command(ctx, op, payload, state, "https://feeds.macrumors.com/MacRumors-All", look).await
}