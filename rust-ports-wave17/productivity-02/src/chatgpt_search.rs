//! ChatGPT Search: opens a question on chatgpt.com.
use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

/// Tezbar opens no longer addresses.
const MAX_ADDRESS: usize = 4_096;

fn address(query: &str, temporary: bool, extra: &str) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Type what you want to search for".into());
    }
    let mut url = Url::parse("https://chatgpt.com/").map_err(|_| "Invalid address")?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("q", query);
        if temporary {
            pairs.append_pair("temporary-chat", "true");
        }
        for (name, value) in extra.split(',').filter_map(|pair| pair.split_once('=')) {
            if !name.trim().is_empty() && !value.trim().is_empty() {
                pairs.append_pair(name.trim(), value.trim());
            }
        }
    }
    if url.as_str().len() > MAX_ADDRESS {
        return Err("This question is too long for a web address. Shorten it.".into());
    }
    Ok(url.into())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let query = ui::text(&payload["argumentValues"], "query");
    let temporary = payload["preferences"]["isTemporaryChat"] == true;
    let address = address(query, temporary, &kit::preference(payload, "extraQueryParams"))?;
    ui::open_url(ctx, &address).await?;
    Ok(sdk::no_view("Opened in ChatGPT"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_become_one_parameter() {
        let of = |query| address(query, false, "").unwrap();
        assert_eq!(of("tea & coffee?"), "https://chatgpt.com/?q=tea+%26+coffee%3F");
        assert_eq!(of("чай 👋"), "https://chatgpt.com/?q=%D1%87%D0%B0%D0%B9+%F0%9F%91%8B");
        assert!(address(" \n", false, "").is_err() && address(&"я".repeat(700), false, "").is_err());
    }

    #[test]
    fn extra_parameters_need_a_name_and_a_value() {
        let shown = address("a", true, " ref = x , bad, =1, b=, c=1=2 ,,").unwrap();
        assert_eq!(shown, "https://chatgpt.com/?q=a&temporary-chat=true&ref=x&c=1%3D2");
    }
}
