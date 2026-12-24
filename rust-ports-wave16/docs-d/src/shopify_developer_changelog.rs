//! Shopify developer changelog: the public feed of shopify.dev.
use crate::{
    docs,
    feed::{self, Feed},
};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

static CHANGELOG: Feed = Feed {
    store: "changelog",
    title: "Shopify Developer Changelog",
    placeholder: "Search the changelog",
    address: "https://shopify.dev/changelog/feed.xml",
    website: "https://shopify.dev/changelog",
    describe,
};

/// The categories hold the topic, the kind of change and whether something must be done, in no
/// fixed order.
fn describe(entry: &mut Value) {
    let categories: Vec<String> =
        docs::list(&entry["categories"]).iter().filter_map(|c| c.as_str()).map(str::to_owned).collect();
    let is_kind = |name: &str| {
        let name = name.to_lowercase();
        matches!(name.as_str(), "new" | "update") || name.starts_with("deprecation") || name.starts_with("breaking")
    };
    let icon = match categories.iter().find(|name| is_kind(name)).map(|name| name.to_lowercase()) {
        Some(kind) if kind == "new" => "\u{2728}",
        Some(kind) if kind == "update" => "\u{1f680}",
        Some(kind) if kind.starts_with("deprecation") => "\u{1f480}",
        Some(_) => "\u{26a0}\u{fe0f}",
        None => "\u{1f4c4}",
    };
    let act = categories.iter().any(|name| name.eq_ignore_ascii_case("action required"));
    let topic = categories.iter().find(|name| !is_kind(name) && !name.eq_ignore_ascii_case("action required"));
    let labels: Vec<&str> = topic.map(String::as_str).into_iter().chain(act.then_some("Action required")).collect();
    entry["subtitle"] = labels.join(" \u{b7} ").into();
    entry["icon"] = icon.into();
    entry["keywords"] = categories.join(" ").into();
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    feed::handle(ctx, op, payload, state, &CHANGELOG).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn categories_give_topic_and_icon() {
        for (categories, subtitle, icon) in [
            (json!(["API", "New"]), "API", "\u{2728}"),
            (json!(["Action Required", "API", "Breaking API Change"]), "API \u{b7} Action required", "\u{26a0}\u{fe0f}"),
            (json!(["Themes", "Deprecation announcement"]), "Themes", "\u{1f480}"),
            (json!(["Tools", "Update"]), "Tools", "\u{1f680}"),
            (json!([]), "", "\u{1f4c4}"),
        ] {
            let mut entry = json!({"categories": categories});
            describe(&mut entry);
            assert_eq!((&entry["subtitle"], &entry["icon"]), (&json!(subtitle), &json!(icon)), "{categories}");
        }
    }
}
