//! Opens the first result for a text. The answer comes from an open redirect service, so only an
//! http or https address of it is ever opened.
use crate::kit::{self, text};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "Lucky Surf";
const LIMIT: usize = 1000;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let address = request(&query(ctx, payload).await?)?;
    let reply = kit::read(|| web::Request::get(&address).header("Accept", "application/json").limit(64 * 1024)).await?;
    let answer = kit::judge(&reply, SERVICE)?;
    let target = web::safe_link(text(&answer, "url")).ok_or("Lucky Surf found no page that can be opened")?;
    ui::open_url(ctx, &target).await?;
    let host = url::Url::parse(&target).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    Ok(sdk::no_view(&format!("Opened {}", ui::clean_line(&host, 200))))
}

/// The argument, else the selected text, else the clipboard.
async fn query(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let typed = ui::clean_line(text(&payload["argumentValues"], "query"), 100_000);
    if !typed.is_empty() {
        return Ok(typed);
    }
    for (method, what) in [("host.selection.read", json!({"kind": "text"})), ("host.clipboard.read", json!({"format": "text"}))] {
        let reply = ctx.host(method, what).await.unwrap_or_default();
        let found = ui::clean_line(reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default(), 100_000);
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Err("Nothing to look for: type a query, or select or copy some text".into())
}

fn request(query: &str) -> Result<String, String> {
    if query.len() > LIMIT {
        return Err("The text is too long for a search. Select or type less.".into());
    }
    // As a part of a path, "." and ".." would mean another page of the service.
    if query.chars().all(|c| c == '.') {
        return Err("Type more than dots".into());
    }
    Ok(format!("https://lucky.surf/{}", sdk::encode_component(query)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_stays_one_part_of_the_path() {
        assert_eq!(request("../a?b#c").unwrap(), "https://lucky.surf/..%2Fa%3Fb%23c");
        assert_eq!(request("Мир 👋").unwrap(), "https://lucky.surf/%D0%9C%D0%B8%D1%80%20%F0%9F%91%8B");
        assert!(request("..").is_err() && request(&"ы".repeat(600)).is_err());
    }
}
