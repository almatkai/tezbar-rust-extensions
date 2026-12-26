//! Opens a search on Rate Your Music in the browser.
use crate::kit::text;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://rateyourmusic.com";

fn target(query: &str, category: &str) -> Option<String> {
    // Long enough for any title, short enough for an address.
    let query = ui::clean_line(query, 600);
    if query.is_empty() {
        return None;
    }
    let query = sdk::encode_component(&query);
    Some(match category {
        "genre" => format!("{SITE}/genre/{query}"),
        "artist" => format!("{SITE}/search?searchterm={query}&searchtype=a"),
        "release" => format!("{SITE}/search?searchterm={query}&searchtype=l"),
        _ => format!("{SITE}/search?searchterm={query}"),
    })
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let typed = &payload["argumentValues"];
    let target = target(text(typed, "query"), text(typed, "category")).ok_or("Type what to search for")?;
    ui::open_url(ctx, &target).await?;
    Ok(sdk::no_view("Opened Rate Your Music"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(target(" AC/DC & co ", "").as_deref(), Some("https://rateyourmusic.com/search?searchterm=AC%2FDC%20%26%20co"));
        assert_eq!(target("Кино", "artist").as_deref(), Some("https://rateyourmusic.com/search?searchterm=%D0%9A%D0%B8%D0%BD%D0%BE&searchtype=a"));
        assert_eq!(target("👋", "release").as_deref(), Some("https://rateyourmusic.com/search?searchterm=%F0%9F%91%8B&searchtype=l"));
        assert_eq!(target("dream pop", "genre").as_deref(), Some("https://rateyourmusic.com/genre/dream%20pop"));
        assert_eq!((target(" \n", "artist"), target("", "")), (None, None));
        assert!(tezbar_port_kit::web::safe_link(&target(&"д".repeat(5000), "artist").unwrap()).is_some());
    }
}
