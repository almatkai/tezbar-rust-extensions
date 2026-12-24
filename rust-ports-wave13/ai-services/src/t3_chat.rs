//! T3 Chat: opens a new conversation in the browser with the question filled in.
use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const NEW_CHAT: &str = "https://t3.chat/new";
/// The longest link `ui::open_url` accepts.
const LINK_LIMIT: usize = 4096;

fn link(query: &str, model: &str, search: bool) -> Result<String, String> {
    let mut url = Url::parse(NEW_CHAT).map_err(|_| "The T3 Chat address is invalid")?;
    url.query_pairs_mut().append_pair("q", query);
    if !model.is_empty() {
        url.query_pairs_mut().append_pair("model", model);
    }
    if search {
        url.query_pairs_mut().append_pair("search", "true");
    }
    let link = String::from(url);
    if link.len() > LINK_LIMIT {
        return Err("This question is too long for a link. Shorten it, or paste it into T3 Chat.".into());
    }
    Ok(link)
}

/// T3 Chat offers search grounding for its Gemini models.
fn can_search(model: &str) -> bool {
    model.contains("gemini")
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let mut query = kit::argument(payload, "query");
    if query.is_empty() {
        query = ui::text(payload, "searchText").trim().to_owned();
    }
    if query.is_empty() {
        return Err("Type a question for T3 Chat first".into());
    }
    let model = kit::preference(payload, "model");
    let search = kit::argument(payload, "search") == "true";
    ui::open_url(ctx, &link(&query, &model, search)?).await?;
    Ok(sdk::no_view(if search && !can_search(&model) {
        "Opened T3 Chat. This model does not support search grounding."
    } else {
        "Opened T3 Chat"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_are_encoded() {
        let url = Url::parse(&link("a&model=x #1 привет 👋", "gpt-5.5", true).unwrap()).unwrap();
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs[0], ("q".into(), "a&model=x #1 привет 👋".into()));
        assert_eq!(pairs[1], ("model".into(), "gpt-5.5".into()));
        assert_eq!(pairs[2], ("search".into(), "true".into()));
        assert_eq!(url.fragment(), None);
    }

    #[test]
    fn a_very_long_question_is_refused() {
        assert!(link(&"я".repeat(5000), "", false).unwrap_err().contains("too long"));
    }
}