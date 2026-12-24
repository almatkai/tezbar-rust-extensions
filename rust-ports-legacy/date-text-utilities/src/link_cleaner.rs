use crate::ui;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

struct Rule {
    url: &'static str,
    allow_params: &'static [&'static str],
}

const RULES: &[Rule] = &[
    Rule {
        url: "google.com",
        allow_params: &["q", "ie"],
    },
    Rule {
        url: "baidu.com",
        allow_params: &["wd", "ie"],
    },
    Rule {
        url: "bing.com",
        allow_params: &["q"],
    },
    Rule {
        url: "music.163.com",
        allow_params: &["id"],
    },
    Rule {
        url: "bilibili.com",
        allow_params: &["keyword", "page", "p", "t"],
    },
    Rule {
        url: "youtube.com",
        allow_params: &["v", "search_query"],
    },
    Rule {
        url: "open.spotify.com",
        allow_params: &["context", "highlight", "t"],
    },
    Rule {
        url: "instagram.com/reel",
        allow_params: &[],
    },
];

pub fn find_url_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut pos = 0;
    while pos < text.len() {
        let rest = &text[pos..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let offset = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => break,
        };
        let start = pos + offset;
        let tail = &text[start..];
        let end_rel = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let end = start + end_rel;
        if tail.starts_with("http://") && end_rel > "http://".len()
            || tail.starts_with("https://") && end_rel > "https://".len()
        {
            spans.push((start, end));
        }
        pos = end;
    }
    spans
}

pub fn remove_query_params(url: &str, allow_params: &[&str]) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_string();
    };
    if allow_params.is_empty() {
        return base.to_string();
    }
    let kept: Vec<&str> = query
        .split('&')
        .filter(|param| {
            let key = param.split('=').next().unwrap_or("");
            allow_params.contains(&key)
        })
        .collect();
    if kept.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

pub fn allow_params_for(url: &str) -> &'static [&'static str] {
    RULES
        .iter()
        .find(|rule| url.contains(rule.url))
        .map(|rule| rule.allow_params)
        .unwrap_or(&[])
}

pub fn clean_urls_in_text(raw_text: &str) -> Option<String> {
    let spans = find_url_spans(raw_text);
    if spans.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(raw_text.len());
    let mut cursor = 0;
    for (start, end) in spans {
        out.push_str(&raw_text[cursor..start]);
        let url = &raw_text[start..end];
        let cleaned = remove_query_params(url, allow_params_for(url));
        out.push_str(&cleaned);
        cursor = end;
    }
    out.push_str(&raw_text[cursor..]);
    Some(out)
}

fn extract_text(reply: &Value) -> Option<&str> {
    reply
        .as_str()
        .or_else(|| reply.get("text").and_then(Value::as_str))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    _operation: &str,
    state: &Value,
) -> CoreResult {
    let raw_text = match command {
        "clean-clipboard-text" => match ctx.host("host.clipboard.read", json!({})).await {
            Ok(val) => match extract_text(&val).filter(|s| !s.is_empty()) {
                Some(text) => text.to_string(),
                None => {
                    return Ok(ui::no_view_with_toast(
                        "Failed to get clipboard text",
                        "failure",
                        "Failed to get clipboard text",
                        None,
                    ));
                }
            },
            Err(_) => {
                return Ok(ui::no_view_with_toast(
                    "Failed to get clipboard text",
                    "failure",
                    "Failed to get clipboard text",
                    None,
                ));
            }
        },
        "clean-selected-text" => match ctx.host("host.selection.read", json!({})).await {
            Ok(val) => match extract_text(&val) {
                Some(text) => text.to_string(),
                None => {
                    return Ok(ui::no_view_with_toast(
                        "Failed to get selected text",
                        "failure",
                        "Failed to get selected text",
                        None,
                    ));
                }
            },
            Err(_) => {
                return Ok(ui::no_view_with_toast(
                    "Failed to get selected text",
                    "failure",
                    "Failed to get selected text",
                    None,
                ));
            }
        },
        _ => return Err("Unknown command".into()),
    };

    let Some(new_text) = clean_urls_in_text(&raw_text) else {
        return Ok(ui::no_view_with_toast(
            "No URL found",
            "failure",
            "No URL found",
            None,
        ));
    };

    ui::copy_text(ctx, &new_text).await?;

    if ui::pref_bool(&state["preferences"], "exitAfterCleaning", false) {
        let _ = ctx
            .host("host.window.visibility", json!({"visible": false}))
            .await;
    }

    Ok(ui::no_view_with_toast(
        "Tracking parameters removed",
        "success",
        "Tracking parameters removed",
        Some(&new_text),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_rules_and_unknown_urls_faithfully() {
        assert_eq!(
            clean_urls_in_text("https://www.google.com/search?q=rust+lang&oq=rust&sourceid=chrome&ie=UTF-8"),
            Some("https://www.google.com/search?q=rust+lang&ie=UTF-8".to_string())
        );
        assert_eq!(
            clean_urls_in_text("https://www.youtube.com/watch?v=dQw4w9WgXcQ&si=tracking123"),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            clean_urls_in_text("https://open.spotify.com/track/123?si=abc&t=42"),
            Some("https://open.spotify.com/track/123?t=42".to_string())
        );
        assert_eq!(
            clean_urls_in_text("https://www.instagram.com/reel/abc/?igsh=xyz"),
            Some("https://www.instagram.com/reel/abc/".to_string())
        );
        assert_eq!(
            clean_urls_in_text("Check https://example.com/post?utm_source=x and https://www.bing.com/search?q=hi&form=QBLH!"),
            Some("Check https://example.com/post and https://www.bing.com/search?q=hi".to_string())
        );
        assert_eq!(clean_urls_in_text("plain text without url"), None);
    }
}
