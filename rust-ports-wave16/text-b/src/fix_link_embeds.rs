//! Fix Link Embeds: swaps the host of social media links for one that chats can preview.
use crate::shared::{self, plural, switched_on};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Service {
    setting: &'static str,
    hosts: &'static [&'static str],
    /// Whether a path leads to a post. Other pages are left alone.
    post: fn(&[&str]) -> bool,
    proxy: &'static str,
}

const SERVICES: [Service; 5] = [
    Service {
        setting: "replaceTwitter",
        hosts: &["twitter.com", "x.com"],
        post: |path| matches!(path, [_, "status", id, ..] if !id.is_empty()),
        proxy: "fxtwitter.com",
    },
    Service {
        setting: "replaceTiktok",
        hosts: &["tiktok.com", "vm.tiktok.com", "vt.tiktok.com"],
        post: |path| path.first().is_some_and(|part| !part.is_empty()),
        proxy: "tnktok.com",
    },
    Service {
        setting: "replaceInstagram",
        hosts: &["instagram.com"],
        post: |path| matches!(path, ["p" | "reel" | "reels", id, ..] if !id.is_empty()),
        proxy: "fxig.seria.moe",
    },
    Service {
        setting: "replaceReddit",
        hosts: &["reddit.com", "old.reddit.com", "new.reddit.com"],
        post: |path| matches!(path, ["r" | "user", _, "comments" | "s", id, ..] | ["comments", id, ..] if !id.is_empty()),
        proxy: "vxreddit.com",
    },
    Service {
        setting: "replaceBluesky",
        hosts: &["bsky.app"],
        post: |path| matches!(path, ["profile", _, "post", id, ..] if !id.is_empty()),
        proxy: "fxbsky.app",
    },
];

/// The scheme and host of a proxy for the link at the start of `text`, and how many bytes of
/// the link they replace.
fn better_host(text: &str, wanted: &impl Fn(&str) -> bool) -> Option<(String, usize)> {
    let scheme = ["https://", "http://"].into_iter().find(|s| text.get(..s.len()).is_some_and(|start| start.eq_ignore_ascii_case(s)))?;
    let rest = &text[scheme.len()..];
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-')).unwrap_or(rest.len());
    // A name with a password or a port is some other server.
    let path = rest[end..].strip_prefix('/')?;
    let host = rest[..end].to_ascii_lowercase();
    let host = ["www.", "mobile.", "m."].into_iter().find_map(|prefix| host.strip_prefix(prefix)).unwrap_or(&host);
    let stop = path.find(|c: char| c.is_whitespace() || matches!(c, '?' | '#' | '<' | '>' | '"')).unwrap_or(path.len());
    let path: Vec<&str> = path[..stop].split('/').collect();
    let service = SERVICES.iter().find(|service| service.hosts.contains(&host))?;
    ((service.post)(&path) && wanted(service.setting)).then(|| (format!("https://{}", service.proxy), scheme.len() + end))
}

/// The text with every known link changed, and how many there were.
fn fix(text: &str, wanted: impl Fn(&str) -> bool) -> (String, usize) {
    let (mut result, mut count, mut rest) = (String::with_capacity(text.len()), 0, text);
    // The byte before a link: `xhttps://` is not a link.
    let mut before = None;
    while let Some(next) = rest.char_indices().find(|(_, c)| matches!(c, 'h' | 'H')).map(|(at, _)| at) {
        let previous = rest[..next].chars().next_back().or(before);
        result.push_str(&rest[..next]);
        rest = &rest[next..];
        let found = if previous.is_some_and(|c: char| c.is_ascii_alphanumeric()) { None } else { better_host(rest, &wanted) };
        if let Some((proxy, length)) = found {
            result.push_str(&proxy);
            rest = &rest[length..];
            count += 1;
            before = None;
        } else {
            before = rest.chars().next();
            result.push_str(&rest[..1]);
            rest = &rest[1..];
        }
    }
    result.push_str(rest);
    (result, count)
}

async fn source(ctx: &ExtensionContext, command: &str, payload: &Value) -> Result<String, String> {
    let (text, missing) = match command {
        "selected" => (shared::selected_text(ctx).await?, "No text is selected. Select a link in any app and try again."),
        "clipboard" => (shared::clipboard_text(ctx).await?, "There is no text on the clipboard. Copy a link and try again."),
        _ => (ui::text(&payload["argumentValues"], "link").to_owned(), "Enter a link"),
    };
    if text.trim().is_empty() {
        return Err(missing.into());
    }
    Ok(text)
}

async fn run(ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
    let text = source(ctx, command, payload).await?;
    let (fixed, count) = fix(&text, |setting| switched_on(payload, setting, true));
    if count == 0 {
        return Err("No Twitter, TikTok, Instagram, Reddit or Bluesky post was found that the settings allow to change".into());
    }
    shared::copy(ctx, &fixed).await?;
    Ok(sdk::no_view(&format!("Copied with {} fixed", plural(count, "link"))))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    if !switched_on(payload, "enabled", true) {
        return Err("Fix Link Embeds is switched off in its settings".into());
    }
    if command != "selected" {
        return run(ctx, command, payload).await;
    }
    shared::step_aside(ctx).await?;
    let result = run(ctx, command, payload).await;
    shared::back_on_error(ctx, result).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(text: &str) -> String {
        fix(text, |_| true).0
    }

    #[test]
    fn posts_get_a_host_with_previews() {
        for (link, expected) in [
            ("https://twitter.com/a/status/1?s=20", "https://fxtwitter.com/a/status/1?s=20"),
            ("http://www.X.com/a/status/1", "https://fxtwitter.com/a/status/1"),
            ("https://mobile.twitter.com/a/status/1", "https://fxtwitter.com/a/status/1"),
            ("https://www.tiktok.com/@a/video/1", "https://tnktok.com/@a/video/1"),
            ("https://vm.tiktok.com/ZM1/", "https://tnktok.com/ZM1/"),
            ("https://www.instagram.com/p/A1/", "https://fxig.seria.moe/p/A1/"),
            ("https://instagram.com/reels/A1", "https://fxig.seria.moe/reels/A1"),
            ("https://www.reddit.com/r/rust/comments/1/x/", "https://vxreddit.com/r/rust/comments/1/x/"),
            ("https://reddit.com/r/rust/s/abc", "https://vxreddit.com/r/rust/s/abc"),
            ("https://reddit.com/comments/1", "https://vxreddit.com/comments/1"),
            ("https://bsky.app/profile/a.b/post/1", "https://fxbsky.app/profile/a.b/post/1"),
        ] {
            assert_eq!(fixed(link), expected);
        }
    }

    #[test]
    fn other_addresses_are_left_alone() {
        for link in [
            "https://x.com/a",
            "https://x.com.evil.example/a/status/1",
            "https://x.com:8080/a/status/1",
            "https://me@x.com/a/status/1",
            "https://netflix.com/a/status/1",
            "https://www.tiktok.com/",
            "https://www.instagram.com/someone/",
            "https://www.reddit.com/r/rust/",
            "https://bsky.app/profile/a.b",
            "https://fxtwitter.com/a/status/1",
            "xhttps://x.com/a/status/1",
            "x.com/a/status/1",
            "h",
            "",
        ] {
            assert_eq!(fixed(link), link);
        }
    }

    #[test]
    fn links_inside_a_text_are_changed() {
        let (text, count) = fix("Смотри 👋 (https://x.com/a/status/1), https://bsky.app/profile/b/post/2\nhttps://x.com/c", |_| true);
        assert_eq!(text, "Смотри 👋 (https://fxtwitter.com/a/status/1), https://fxbsky.app/profile/b/post/2\nhttps://x.com/c");
        assert_eq!(count, 2);
        let only_x = fix("https://x.com/a/status/1 https://reddit.com/comments/1", |setting| setting != "replaceReddit");
        assert_eq!(only_x, ("https://fxtwitter.com/a/status/1 https://reddit.com/comments/1".into(), 1));
        assert_eq!(fix(&"h".repeat(100_000), |_| true).1, 0);
    }
}
