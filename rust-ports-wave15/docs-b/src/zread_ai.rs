//! Zread.ai: opens the generated guide of a GitHub repository, or the list of trending ones.
use crate::{shared, tab};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

fn page(input: &str) -> Option<String> {
    let (owner, name) = shared::github_repo(input)?;
    Some(format!("https://zread.ai/{owner}/{name}"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    match command {
        "open-page" => {
            let given = shared::argument(payload, "repoIdentifier");
            let source = if given.is_empty() { tab::current().await? } else { given };
            let url = page(&source).ok_or("That is not a GitHub repository. Use its address or owner/name.")?;
            ui::open_url(ctx, &url).await?;
            Ok(sdk::no_view("Opened zread.ai"))
        }
        "trending-repositories" => {
            ui::open_url(ctx, "https://zread.ai/trending").await?;
            Ok(sdk::no_view("Opened trending repositories"))
        }
        _ => Err("Unknown command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_github_repositories_have_a_page() {
        assert_eq!(page("https://github.com/a/b.git").as_deref(), Some("https://zread.ai/a/b"));
        assert_eq!(page("a/b").as_deref(), Some("https://zread.ai/a/b"));
        assert_eq!(page("https://gitlab.com/a/b"), None);
        assert_eq!(page("репозиторий"), None);
    }
}
