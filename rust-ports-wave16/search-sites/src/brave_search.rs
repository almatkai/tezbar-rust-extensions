//! Brave Search: suggestions, a stored history and a choice of browsers.
use crate::{
    kit,
    suggest::{Engine, History},
};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const ENGINE: Engine = Engine {
    name: "Brave",
    search: |text| kit::link("https://search.brave.com/search", &[("q", text)]),
    suggest: |text| kit::link("https://search.brave.com/api/suggest", &[("q", text), ("rich", "true")]),
    parse,
    history: History::Preference("rememberSearchHistory"),
    browsers: if cfg!(target_os = "macos") {
        &["Safari", "Brave", "Chrome", "Firefox"]
    } else {
        &["Brave", "Chrome", "Firefox"]
    },
    address_preference: Some("enableSearchForURLs"),
};

/// `["typed", [{"q": "suggestion", ...}, ...]]`
fn parse(answer: &Value) -> Option<Vec<String>> {
    Some(answer[1].as_array()?.iter().filter_map(|item| item["q"].as_str()).map(str::to_owned).collect())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    ENGINE.handle(ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn suggestions_are_objects() {
        assert_eq!(parse(&json!(["a", [{"q": "b"}, {}, "c"]])), Some(vec!["b".to_owned()]));
        assert_eq!(parse(&json!({"error": "x"})), None);
    }
}
