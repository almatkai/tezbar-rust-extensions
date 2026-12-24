//! Bing Search. The extension has no setting for a stored history, so searches are only kept
//! while the command is open.
use crate::{
    kit,
    suggest::{Engine, History},
};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const ENGINE: Engine = Engine {
    name: "Bing",
    search: |text| kit::link("https://www.bing.com/search", &[("q", text)]),
    suggest: |text| kit::link("https://www.bing.com/asjson.aspx", &[("query", text)]),
    parse,
    history: History::Session,
    browsers: &[],
    address_preference: None,
};

/// `["typed", ["suggestion", ...]]`
fn parse(answer: &Value) -> Option<Vec<String>> {
    Some(answer[1].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    ENGINE.handle(ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn suggestions_are_the_second_item() {
        assert_eq!(parse(&json!(["a", ["b", 1, "ж"]])), Some(vec!["b".to_owned(), "ж".to_owned()]));
        for other in [json!({}), json!([]), json!(["a", {}]), Value::Null] {
            assert_eq!(parse(&other), None, "{other}");
        }
        assert_eq!((ENGINE.search)("c++ & ж"), "https://www.bing.com/search?q=c%2B%2B+%26+%D0%B6");
    }
}
