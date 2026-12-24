//! Code Wiki: opens Google's generated documentation for a repository, or its search page.
use crate::{shared, tab};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const SITE: &str = "https://codewiki.google";

/// The page for a repository address. `owner/name` alone means GitHub.
fn page(input: &str) -> Option<String> {
    let text = input.trim();
    let text = text.split_once("://").map_or(text, |(_, rest)| rest);
    let path = text.split(['?', '#']).next()?;
    let mut parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.first().is_some_and(|host| host.eq_ignore_ascii_case("codewiki.google")) {
        parts.remove(0);
    }
    let host = match parts.first() {
        Some(host) if host.contains('.') && parts.len() > 2 => parts.remove(0).to_ascii_lowercase(),
        Some(owner) if !owner.contains('.') && parts.len() == 2 => "github.com".to_owned(),
        _ => return None,
    };
    let host = host.trim_start_matches("www.");
    let (owner, name) = (parts.first()?, parts.get(1)?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    if [host, owner, name].iter().any(|part| part.is_empty() || part.len() > 200 || part.contains(char::is_whitespace)) {
        return None;
    }
    let mut url = Url::parse(SITE).ok()?;
    url.path_segments_mut().ok()?.extend([host, owner, name]);
    Some(url.into())
}

fn search(query: &str) -> Option<String> {
    let mut url = Url::parse(SITE).ok()?;
    url.set_path("/search");
    url.query_pairs_mut().append_pair("q", query);
    Some(url.into())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    let (url, done) = match command {
        "open-page" => {
            let given = shared::argument(payload, "url");
            let source = if given.is_empty() { tab::current().await? } else { given };
            let url = page(&source).ok_or("That is not a repository. Use an address like github.com/owner/name.")?;
            (url, "Opened Code Wiki")
        }
        "search-repos" => {
            let query = shared::argument(payload, "query");
            if query.is_empty() {
                return Err("Type what to search for".into());
            }
            (search(&query).ok_or("That search cannot be opened")?, "Opened the Code Wiki search")
        }
        _ => return Err("Unknown command".into()),
    };
    ui::open_url(ctx, &url).await?;
    Ok(sdk::no_view(done))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_addresses_become_pages() {
        for (input, expected) in [
            ("github.com/rust-lang/rust", "https://codewiki.google/github.com/rust-lang/rust"),
            ("https://www.GitHub.com/rust-lang/rust/issues?q=1#top", "https://codewiki.google/github.com/rust-lang/rust"),
            ("rust-lang/rust.git", "https://codewiki.google/github.com/rust-lang/rust"),
            ("https://codewiki.google/github.com/a/b", "https://codewiki.google/github.com/a/b"),
            ("gitlab.com/группа/проект", "https://codewiki.google/gitlab.com/%D0%B3%D1%80%D1%83%D0%BF%D0%BF%D0%B0/%D0%BF%D1%80%D0%BE%D0%B5%D0%BA%D1%82"),
        ] {
            assert_eq!(page(input).as_deref(), Some(expected), "{input}");
        }
        for input in ["", "https://example.com", "one", "github.com/a", "a b/c", "😀"] {
            assert_eq!(page(input), None, "{input}");
        }
    }

    #[test]
    fn a_query_is_encoded() {
        assert_eq!(search("c++ & 😀").unwrap(), "https://codewiki.google/search?q=c%2B%2B+%26+%F0%9F%98%80");
    }
}
