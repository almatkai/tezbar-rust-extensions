//! GraphQL as GitHub speaks it: problems come inside a successful answer.
use crate::kit::{array, text, Fault, Service};
use reqwest::Method;
use serde_json::{json, Value};

/// The data of an answer. A part that is missing is no problem for a question, but it is for a change.
fn data(service: &Service, body: Value, strict: bool) -> Result<Value, Fault> {
    let empty = |data: &Value| data.as_object().is_none_or(|fields| fields.values().all(Value::is_null));
    let failed = !array(&body["errors"]).is_empty();
    if !(failed && (strict || empty(&body["data"]))) {
        return if body["data"].is_object() { Ok(body["data"].clone()) } else { Err("GitHub sent an answer this extension does not understand".into()) };
    }
    let said = service.complaint(&body);
    let said = if said.is_empty() { "GitHub could not do that".to_owned() } else { said };
    Err(match text(&body["errors"][0], "type") {
        "INSUFFICIENT_SCOPES" | "FORBIDDEN" => Fault { status: 403, ..Fault::setup("Access Refused", said, None) },
        _ => said.into(),
    })
}

pub async fn ask(service: &Service, endpoint: &str, query: &str, variables: Value) -> Result<Value, Fault> {
    let body = service.ask(endpoint, &json!({"query": query, "variables": variables})).await?;
    data(service, body, false)
}

/// Runs the mutation `name` with one `input` of the type GitHub names after it, and returns the
/// fields asked for in `wanted`.
pub async fn change(service: &Service, endpoint: &str, name: &str, wanted: &str, input: Value) -> Result<Value, Fault> {
    let kind = format!("{}{}Input", name[..1].to_uppercase(), &name[1..]);
    let query = format!("mutation($input: {kind}!) {{ {name}(input: $input) {{ {wanted} }} }}");
    let body = service.send(Method::POST, endpoint, Some(json!({"query": query, "variables": {"input": input}}))).await?;
    Ok(data(service, body, true)?[name].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_inside_an_answer_are_found() {
        let service = Service::new("Authorization", "Bearer s3cret", "s3cret");
        let get = |body: Value, strict| data(&service, body, strict).map_err(|f| (f.message, f.settings));
        assert_eq!(get(json!({"data": {"a": 1}}), true), Ok(json!({"a": 1})));
        let partial = json!({"data": {"a": 1, "b": null}, "errors": [{"message": "No access to b"}]});
        assert_eq!(get(partial.clone(), false).unwrap()["a"], 1);
        assert_eq!(get(partial, true), Err(("No access to b".into(), false)));
        assert_eq!(get(json!({"data": {"a": null}, "errors": [{"type": "INSUFFICIENT_SCOPES", "message": "s3cret needs repo"}]}), false), Err(("[hidden] needs repo".into(), true)));
        for odd in [json!(null), json!([1]), json!({"data": 5}), json!({"errors": "x"})] {
            assert!(get(odd, false).is_err());
        }
    }
}