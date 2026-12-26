//! Opens the web address in the clipboard, or the selected one.
use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// The address, when the settings allow its protocol. Only web addresses are ever opened.
fn allowed(raw: &str, http: bool, https: bool) -> Result<String, &'static str> {
    let url = web::safe_link(raw.trim()).ok_or("no web address")?;
    let on = if url.starts_with("https:") { https } else { http };
    if on { Ok(url) } else { Err("turned off") }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != kit::RUN {
        return Ok(sdk::unchanged());
    }
    let selected = command == "open-selected-url";
    let found = if selected { kit::selection(ctx).await } else { kit::clipboard(ctx).await };
    // A selected text with spaces is a sentence, even when it starts with an address.
    let single = !selected || !found.trim().contains(char::is_whitespace);
    let url = match allowed(&found, kit::on(payload, "allowHttp"), kit::on(payload, "allowHttps")) {
        Ok(url) if single => url,
        Err("turned off") => return Err("The settings of this command do not allow this kind of address".into()),
        _ if selected => return Err("Select a single web address (http or https)".into()),
        _ => return Err("The newest clipboard entry is not a web address. Tezbar shows extensions only that entry.".into()),
    };
    ui::open_url(ctx, &url).await?;
    Ok(sdk::no_view(if selected { "" } else { "Opened URL from clipboard" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allowed_web_addresses_pass() {
        assert_eq!(allowed(" https://пример.рф/путь?q=😀\n", false, true).as_deref(), Ok("https://xn--e1afmkfd.xn--p1ai/%D0%BF%D1%83%D1%82%D1%8C?q=%F0%9F%98%80"));
        assert_eq!(allowed("http://e.org", true, false).as_deref(), Ok("http://e.org/"));
        assert_eq!(allowed("http://e.org", false, true), Err("turned off"));
        for no in ["", "text", "ftp://e.org", "file:///etc/passwd", "mailto:a@e.org", "tel:1", "javascript:alert(1)", "obsidian://x", "https://a.org\nhttps://b.org"] {
            assert_eq!(allowed(no, true, true), Err("no web address"), "{no}");
        }
        assert!(allowed(&format!("https://e.org/{}", "я".repeat(9000)), true, true).is_err());
    }
}
