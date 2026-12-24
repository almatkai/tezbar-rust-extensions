//! Reading web addresses out of text, and the few host calls every extension here makes.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::{Host, Url};

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const REFRESH: &str = "extension:refresh-session";

/// The web address that makes up all of `text`. `https://` is assumed when it is missing.
pub fn web_url(text: &str) -> Option<Url> {
    let text = text.trim();
    if text.is_empty() || text.len() > 4096 || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    let explicit = lower.starts_with("http://") || lower.starts_with("https://");
    if !explicit {
        let host = text.split(['/', '?', '#']).next().unwrap_or_default();
        // Another scheme, or an e-mail address.
        if text.contains("://") || host.contains('@') {
            return None;
        }
    }
    let mut url = Url::parse(&if explicit { text.to_owned() } else { format!("https://{text}") }).ok()?;
    let named = match url.host()? {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            name.rsplit_once('.').is_some_and(|(rest, last)| {
                !rest.is_empty()
                    && (last.starts_with("xn--") || (last.len() > 1 && last.chars().all(|c| c.is_ascii_alphabetic())))
            })
        }
        // Without a scheme, `1.2.3` is far more often a version number.
        _ => explicit,
    };
    // `https://bank.com@evil.net` is a way to hide the real host, so the first part goes.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    named.then_some(url)
}

fn trim_token(token: &str) -> &str {
    let mut token = token.trim_start_matches(['(', '[', '{', '\'', '"', '*', '_']);
    loop {
        let before = token;
        token = token.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '"', ']', '}', '*']);
        if token.ends_with(')') && token.matches(')').count() > token.matches('(').count() {
            token = &token[..token.len() - 1];
        }
        if token.len() == before.len() {
            return token;
        }
    }
}

/// Web addresses found in running text, in order and without repeats.
pub fn extract_urls(text: &str, limit: usize) -> Vec<Url> {
    let mut found: Vec<Url> = Vec::new();
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '|')) {
        let parts: Vec<_> = token.split(',').map(trim_token).filter(|p| !p.is_empty()).map(web_url).collect();
        // A comma separates addresses only when every piece is one; otherwise it is part of a path.
        let urls: Vec<Url> = if parts.len() > 1 && parts.iter().all(Option::is_some) {
            parts.into_iter().flatten().collect()
        } else {
            web_url(trim_token(token)).into_iter().collect()
        };
        for url in urls {
            if found.len() >= limit {
                return found;
            }
            if !found.contains(&url) {
                found.push(url);
            }
        }
    }
    found
}

/// An address shortened for a dialog or a message.
pub fn brief(url: &str) -> String {
    let line = ui::clean_line(url, 160);
    if line.len() < url.len() { format!("{line}...") } else { line }
}

/// A key from the settings, or `None` if it is missing or cannot be sent in a header.
pub fn api_key(payload: &Value, name: &str) -> Option<String> {
    let key = payload["preferences"][name].as_str()?.trim();
    (!key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic())).then(|| key.to_owned())
}

pub async fn selected_text(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.ok()?;
    reply.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

pub async fn clipboard_text(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.clipboard.read", json!({})).await.ok()?;
    let text = reply.as_str().or_else(|| reply["text"].as_str())?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// Gives the focus back to the app underneath, so that its selection can be read.
pub async fn hide_window(ctx: &ExtensionContext) {
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_ok() {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title": title, "message": title, "detail": message, "buttons": ["Cancel", button], "type": "warning"}),
        )
        .await?;
    Ok(reply["response"] == 1 || reply == true)
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

/// Finishes a view that updates only when something happens.
pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].clone();
    reply
}

/// What to do when a key is missing. The caller handles the verb `settings`.
pub fn setup(state: &mut Value, title: &str, text: &str) -> Value {
    let mut view = ui::View::default();
    let ids = [view.action("Open Settings", "settings", Value::Null)];
    let root = ui::node(
        "Detail",
        json!({"markdown": format!("# {title} needs a key\n\n{text}"), "actionIds": ids}),
        vec![],
    );
    finish(view, state, title, root)
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        extract_urls(text, 100).into_iter().map(String::from).collect()
    }

    #[test]
    fn addresses_need_a_real_host() {
        assert_eq!(web_url(" example.com/a ").unwrap().as_str(), "https://example.com/a");
        assert_eq!(web_url("HTTP://Example.com").unwrap().as_str(), "http://example.com/");
        assert_eq!(web_url("пример.рф").unwrap().host_str(), Some("xn--e1afmkfd.xn--p1ai"));
        assert_eq!(web_url("https://bank.com:x@evil.net/").unwrap().as_str(), "https://evil.net/");
        assert_eq!(web_url("http://8.8.8.8/x").unwrap().host_str(), Some("8.8.8.8"));
        let long = format!("https://example.com/{}", "a".repeat(5000));
        for bad in ["", "   ", "hello", "1.2.3", "me@example.com", "ftp://example.com", "javascript:alert(1)", "a b.com", "e.g", "😀", &long] {
            assert!(web_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn addresses_are_found_in_text() {
        assert_eq!(
            found("Смотри (https://ru.wikipedia.org/wiki/Foo_(bar)), потом example.com/x?a=1. Пока! 😀"),
            ["https://ru.wikipedia.org/wiki/Foo_(bar)", "https://example.com/x?a=1"]
        );
        assert_eq!(found("a.com,b.com\na.com"), ["https://a.com/", "https://b.com/"]);
        assert_eq!(found("https://a.com/map/1,2,3"), ["https://a.com/map/1,2,3"]);
        assert_eq!(extract_urls("a.com b.com", 1).len(), 1);
        assert!(found("nothing here, v1.2.3 (really)").is_empty());
    }
}
