use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

const COMMANDS: &[&str] = &[
    "google-search",
    "github-search",
    "github-repo",
    "deepl-trans",
];
const MAX_TEXT_BYTES: usize = 8192;

fn web_url(input: &str) -> Option<Url> {
    Url::parse(input).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn search_target(command: &str, text: &str) -> Result<Url, &'static str> {
    let query_base = match command {
        "google-search" => "https://google.com/search",
        "github-search" => "https://github.com/search",
        "github-repo" => return repository_target(text),
        "deepl-trans" => {
            let mut url = Url::parse("https://deepl.com/translator").unwrap();
            let encoded = utf8_percent_encode(text, NON_ALPHANUMERIC);
            url.set_fragment(Some(&format!("auto/auto/{encoded}")));
            return Ok(url);
        }
        _ => return Err("Unknown Quick Search command"),
    };
    if text.starts_with("http://") || text.starts_with("https://") {
        return web_url(text).ok_or("Enter a valid web URL");
    }
    let mut url = Url::parse(query_base).unwrap();
    url.query_pairs_mut().append_pair("q", text);
    Ok(url)
}

fn repository_target(text: &str) -> Result<Url, &'static str> {
    const ERROR: &str = "Enter a GitHub repository path or a github.com URL";
    let mut url = Url::parse("https://github.com/").unwrap();
    if let Some(link) = web_url(text) {
        return if link.host_str() == Some("github.com") && link.port().is_none() {
            Ok(link)
        } else {
            Err(ERROR)
        };
    }
    let path = text.trim_matches('/');
    if path.is_empty()
        || path.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
    {
        return Err(ERROR);
    }
    url.path_segments_mut()
        .unwrap()
        .pop_if_empty()
        .extend(path.split('/'));
    Ok(url)
}

fn text_from(reply: &Value) -> Option<&str> {
    reply
        .as_str()
        .or_else(|| reply["text"].as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn acknowledged(reply: &Value) -> bool {
    reply == true || reply["ok"] == true
}

async fn selected_or_copied(ctx: &ExtensionContext, payload: &Value) -> Option<String> {
    if let Some(text) = text_from(&payload["launchContext"]["fallbackText"]) {
        return Some(text.to_owned());
    }
    // Restore the previous application before asking the host for its selected text.
    let hidden = ctx
        .host("host.window.visibility", json!({"visible":false}))
        .await;
    if hidden.is_ok_and(|reply| reply.is_null() || acknowledged(&reply)) {
        if let Ok(selection) = ctx
            .host("host.selection.read", json!({"kind":"text"}))
            .await
        {
            if let Some(text) = text_from(&selection) {
                return Some(text.to_owned());
            }
        }
    }
    ctx.host("host.clipboard.read", json!({"format":"text"}))
        .await
        .ok()
        .and_then(|reply| text_from(&reply).map(str::to_owned))
}

struct QuickSearch;

impl Extension for QuickSearch {
    fn id(&self) -> &'static str {
        "com.tezbar.native.quick-search"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !COMMANDS.contains(&command) {
                return Err("Unknown Quick Search command".into());
            }
            if operation != "extension:run-command" {
                return Ok(sdk::unchanged());
            }
            let Some(text) = selected_or_copied(ctx, payload).await else {
                return Ok(sdk::no_view("Select or copy text first"));
            };
            if text.len() > MAX_TEXT_BYTES {
                return Ok(sdk::no_view("The selected text is too long"));
            }
            let url = match search_target(command, &text) {
                Ok(url) => url,
                Err(message) => return Ok(sdk::no_view(message)),
            };
            let opened = ctx
                .host("host.shell.open", json!({"target": url.as_str()}))
                .await
                .is_ok_and(|reply| acknowledged(&reply));
            if opened {
                Ok(sdk::no_view("Opened in the browser"))
            } else {
                Err("Tezbar could not open the browser".into())
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(QuickSearch).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_pinned_targets_and_encodes_text() {
        let google = search_target("google-search", "c++ & தமிழ்").unwrap();
        assert_eq!(google.host_str(), Some("google.com"));
        assert_eq!(google.query_pairs().next().unwrap().1, "c++ & தமிழ்");
        let github = search_target("github-search", "rust lang").unwrap();
        assert_eq!(github.query_pairs().next().unwrap().1, "rust lang");
        let direct = search_target("github-search", "https://example.invalid/a").unwrap();
        assert_eq!(direct.as_str(), "https://example.invalid/a");
        let repo = search_target("github-repo", "rust-lang/rust").unwrap();
        assert_eq!(repo.path(), "/rust-lang/rust");
        let translator = search_target("deepl-trans", "Bonjour / #テスト").unwrap();
        assert_eq!(
            translator.fragment(),
            Some("auto/auto/Bonjour%20%2F%20%23%E3%83%86%E3%82%B9%E3%83%88")
        );
    }

    #[test]
    fn refuses_wrong_repository_origins_and_credential_urls() {
        for text in [
            "../x",
            "https://github.com.example.invalid/repo",
            "https://github.com:8080/repo",
            "https://github.com@other.invalid/repo",
        ] {
            assert!(search_target("github-repo", text).is_err());
        }
        assert!(search_target("google-search", "https://name:password@example.invalid").is_err());
        assert_eq!(
            search_target("google-search", "file:///secret")
                .unwrap()
                .host_str(),
            Some("google.com")
        );
    }
}
