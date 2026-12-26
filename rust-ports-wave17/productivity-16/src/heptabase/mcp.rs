//! Calls to the tools of Heptabase's MCP server: one JSON-RPC request, one answer.
use super::signin;
use crate::{kit::{self, array, text, Fault}, net::{self, Service}};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::{Reply, Request};

const PLACE: &str = "https://api.heptabase.com/mcp";
const LARGEST: usize = 16 * 1024 * 1024;

/// The JSON of an answer, which can also be the data of an event stream.
fn message(reply: &Reply) -> Option<Value> {
    if let Ok(answer) = reply.json() {
        return answer.is_object().then_some(answer);
    }
    let body = reply.text().replace("\r\n", "\n");
    body.split("\n\n").find_map(|event| {
        let data: Vec<&str> = event.lines().filter_map(|line| line.strip_prefix("data:")).map(|data| data.strip_prefix(' ').unwrap_or(data)).collect();
        serde_json::from_str::<Value>(&data.join("\n")).ok().filter(|answer| answer["result"].is_object() || answer["error"].is_object())
    })
}

/// The text of a result, or what the tool complains about.
fn outcome(answer: &Value) -> Result<String, Fault> {
    let refused = |said: &str| {
        let said = kit::line(said);
        Fault::titled("Heptabase Refused", if said.is_empty() { "It gave no reason.".to_owned() } else { said })
    };
    if answer["error"].is_object() {
        return Err(refused(text(&answer["error"], "message")));
    }
    let parts: Vec<&str> = array(&answer["result"]["content"]).iter().filter(|part| part["type"] == "text").filter_map(|part| part["text"].as_str()).collect();
    let said = parts.join("\n\n");
    if answer["result"]["isError"] == true { Err(refused(&said)) } else { Ok(said) }
}

/// Runs a tool. With `look`, which says how to check it, the call changes something: it is sent once.
pub async fn call(ctx: &ExtensionContext, tool: &str, arguments: Value, look: Option<&str>) -> Result<String, Fault> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
    let mut refused: Option<String> = None;
    loop {
        let token = signin::access(ctx, refused.as_deref()).await?;
        let service = Service { name: "Heptabase", reason: |answer| Some(answer["error"]["message"].as_str().or(answer["error_description"].as_str())?.to_owned()), secret: token.clone() };
        let request = || Request::post(PLACE, body.clone()).bearer(&token).header("Accept", "application/json, text/event-stream;q=0.1").limit(LARGEST).timeout(45);
        let reply = match look {
            Some(look) => request().send().await.map_err(|error| net::unsure(&error, look))?,
            None => service.ask(request).await?,
        };
        // Nothing was done with a token that is not accepted, so one more try is safe.
        if reply.status == 401 {
            if refused.is_some() {
                return Err(signin::needed("Heptabase does not accept the sign-in."));
            }
            refused = Some(token);
            continue;
        }
        if !reply.ok() {
            return Err(look.and_then(|look| service.settled(&reply, look).err()).unwrap_or_else(|| service.refused(&reply)));
        }
        let strange = || look.map_or_else(|| service.strange(), |look| net::unsure(&service.strange().message, look));
        return outcome(&message(&reply).ok_or_else(strange)?);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(body: &str) -> Reply {
        Reply { status: 200, headers: Default::default(), body: body.as_bytes().to_vec() }
    }

    #[test]
    fn answers_come_as_json_or_as_events() {
        let answer = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"а"},{"type":"image"},{"type":"text","text":"🙂"}]}}"#;
        let events = format!("event: message\r\ndata: {{\"method\":\"note\"}}\r\n\r\n: ping\r\n\r\nevent: message\r\ndata: {}\r\n\r\n", answer.replacen(",", ",\r\ndata: ", 1));
        for body in [answer, &events] {
            assert_eq!(outcome(&message(&reply(body)).unwrap()).unwrap(), "а\n\n🙂");
        }
        for odd in ["", "[1]", "data: x", "<html>"] {
            assert!(message(&reply(odd)).is_none(), "{odd}");
        }
    }

    #[test]
    fn complaints_are_errors() {
        assert_eq!(outcome(&json!({"error": {"message": "No\nsuch tool"}})).unwrap_err().message, "No such tool");
        assert_eq!(outcome(&json!({"result": {"isError": true, "content": [{"type": "text", "text": "bad"}]}})).unwrap_err().message, "bad");
        assert_eq!(outcome(&json!({"error": {}})).unwrap_err().message, "It gave no reason.");
        assert_eq!(outcome(&json!({"result": {"content": 5}})).unwrap(), "");
    }
}
