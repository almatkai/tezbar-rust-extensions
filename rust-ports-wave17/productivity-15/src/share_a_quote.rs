//! Share a Quote: the selected text as a Markdown quote, followed by the address of the page it is on.
use crate::{kit, tab};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const LONGEST: usize = 200_000;

/// The selection may come as text or inside an object.
fn said(reply: &Value) -> &str {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default()
}

/// Every line of a longer selection belongs to the quote.
fn quote(selection: &str, page: &str) -> String {
    let lines: Vec<&str> = selection.trim().lines().map(str::trim_end).collect();
    format!("> \"{}\"\n\n{page}", lines.join("\n> "))
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, _: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await;
    let selection = reply.map_err(|_| "The selected text could not be read. Select some text on a web page, then try again.")?;
    let selection = said(&selection);
    if selection.trim().is_empty() {
        return Err("No text is selected. Select some text on a web page, then try again.".into());
    }
    if selection.len() > LONGEST {
        return Err("The selected text is too long for a quote.".into());
    }
    let page = tab::current().await?;
    let page = web::safe_link(&page).ok_or("The open page has no web address that can be shared.")?;
    if !kit::copied(ctx, &quote(selection, &page)).await {
        return Err("Tezbar could not write to the clipboard.".into());
    }
    Ok(sdk::no_view("Copied the quote with its link"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_keeps_the_words_and_ends_with_the_page() {
        assert_eq!(quote(" Привет 🙂 ", "https://a.example/"), "> \"Привет 🙂\"\n\nhttps://a.example/");
        assert_eq!(quote("> one\r\n\r\ntwo", "https://a.example/"), "> \"> one\n> \n> two\"\n\nhttps://a.example/");
        assert_eq!(said(&json!({"text": "a"})), "a");
        assert_eq!(said(&json!("b")), "b");
        assert_eq!(said(&json!(["b"])), "");
    }
}
