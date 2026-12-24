//! YouTube Companion: three shortcuts that open YouTube, two of them from the clipboard.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const SUBSCRIPTIONS: &str = "https://www.youtube.com/feed/subscriptions";

/// The copied video without the playlist it was opened from. A start time is kept.
fn without_playlist(copied: &str) -> Result<String, &'static str> {
    let mut url = Url::parse(copied.trim()).map_err(|_| "The copied text is not a link")?;
    let host = url.host_str().unwrap_or_default().trim_start_matches("www.");
    let is_video = matches!(url.scheme(), "https" | "http")
        && match host {
            "youtube.com" | "m.youtube.com" | "music.youtube.com" => {
                url.path() == "/watch" && url.query_pairs().any(|(key, value)| key == "v" && !value.is_empty())
            }
            "youtu.be" => url.path().len() > 1,
            _ => false,
        };
    if !is_video {
        return Err("The copied link is not a YouTube video");
    }
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| !matches!(key.as_ref(), "list" | "index" | "start_radio" | "pp"))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.set_query(None);
    if !kept.is_empty() {
        url.query_pairs_mut().extend_pairs(kept);
    }
    Ok(url.into())
}

fn search(copied: &str) -> String {
    let words = ui::clean_line(copied, 500);
    format!("https://www.youtube.com/results?search_query={}", sdk::encode_form_query(&words))
}

async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    let text = reply.as_str().unwrap_or_default();
    if ui::clean_line(text, 500).is_empty() {
        return Err("The clipboard has no text".into());
    }
    Ok(text.to_owned())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (target, done) = match command {
        "play-without-playlist" => (without_playlist(&clipboard(ctx).await?)?, "Opening the video"),
        "search-with-youtube" => (search(&clipboard(ctx).await?), "Searching YouTube"),
        "open-subscriptions" => (SUBSCRIPTIONS.to_owned(), "Opening your subscriptions"),
        _ => return Err("Unknown command".into()),
    };
    ui::open_url(ctx, &target).await?;
    Ok(sdk::no_view(done))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_are_removed_and_the_rest_is_kept() {
        assert_eq!(
            without_playlist(" https://www.youtube.com/watch?v=abc&list=PL1&index=4&t=30s\n").unwrap(),
            "https://www.youtube.com/watch?v=abc&t=30s"
        );
        assert_eq!(without_playlist("https://youtu.be/abc?list=PL1").unwrap(), "https://youtu.be/abc");
    }

    #[test]
    fn other_links_are_refused() {
        for bad in ["", "привет", "https://example.com/?u=youtube.com/watch?v=1", "https://youtube.com.evil.example/watch?v=1",
            "https://www.youtube.com/playlist?list=PL1", "https://www.youtube.com/watch?list=PL1", "file://youtube.com/watch?v=1"] {
            assert!(without_playlist(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn any_copied_text_becomes_one_query() {
        assert_eq!(search(" lo-fi & chill\n#1 "), "https://www.youtube.com/results?search_query=lo-fi+%26+chill+%231");
        assert!(search(&"привет 🙂 ".repeat(9000)).len() < 4096);
    }
}
