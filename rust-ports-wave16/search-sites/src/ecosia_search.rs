//! Ecosia Search: suggestions only, no history.
use crate::{
    kit,
    suggest::{Engine, History},
};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const ENGINE: Engine = Engine {
    name: "Ecosia",
    search: |text| kit::link("https://www.ecosia.org/search", &[("q", text)]),
    suggest: |text| kit::link("https://ac.ecosia.org/", &[("q", text)]),
    parse,
    history: History::Off,
    browsers: &[],
    address_preference: None,
};

/// `{"suggestions": ["suggestion", ...]}`
fn parse(answer: &Value) -> Option<Vec<String>> {
    Some(answer["suggestions"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    ENGINE.handle(ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_error_answer_is_not_an_empty_one() {
        assert_eq!(parse(&json!({"query": "a", "suggestions": ["b"]})), Some(vec!["b".to_owned()]));
        assert_eq!(parse(&json!({"code": "x", "message": "no"})), None);
    }
}
