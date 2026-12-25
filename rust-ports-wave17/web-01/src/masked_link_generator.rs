//! An ordinary Markdown link, `[title](<address>)`, on the clipboard.
use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::text;
use url::Url;

/// The brackets around the address stop chat apps from adding a preview.
fn markdown(name: &str, url: &str) -> Result<String, String> {
    // The address is written as it was typed, so characters that end it early are refused.
    if Url::parse(url).is_err() || url.contains(['<', '>', '\n', '\r']) {
        return Err("Invalid URL".into());
    }
    Ok(format!("[{name}](<{url}>)"))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let arguments = &payload["argumentValues"];
    kit::copy(ctx, &markdown(text(arguments, "name"), text(arguments, "url").trim())?).await?;
    Ok(sdk::no_view("Masked URL Copied to Clipboard!"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_addresses_become_links() {
        assert_eq!(markdown("Сайт 🎉", "https://a.example/x?y=(1)").unwrap(), "[Сайт 🎉](<https://a.example/x?y=(1)>)");
        assert_eq!(markdown("Mail", "mailto:a@b.example").unwrap(), "[Mail](<mailto:a@b.example>)");
        for bad in ["", "a.example", "https://", "/x", "https://a.example/>)[b](<c"] {
            assert_eq!(markdown("x", bad), Err("Invalid URL".into()), "{bad}");
        }
    }
}
