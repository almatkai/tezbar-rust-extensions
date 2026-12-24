//! What the five extensions of this lane share: host calls, list shells and small HTML text tools.
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
/// A search waits this long, so that typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A word or phrase from the user as one short line.
pub fn term(raw: &str) -> String {
    ui::clean_line(raw, 400)
}

pub async fn confirm(ctx: &ExtensionContext, message: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": button,
                "message": message,
                "buttons": ["Cancel", button],
                "cancelId": 0,
                "defaultId": 0,
                "type": "warning",
                "primaryAction": {"title": button, "style": "destructive"},
            }),
        )
        .await?;
    Ok(reply["response"] == 1)
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(tezbar_extension_sdk::unchanged())
}

/// Selected text, or nothing when the focused program has no selection or does not share it.
pub async fn selection(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await;
    reply.ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

pub async fn clipboard(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await;
    reply.ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Closing the launcher is a courtesy after the real work, so a refusal is not an error.
pub async fn hide(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
}

/// A list whose rows the extension filters itself.
pub fn search_list(query: &str, placeholder: &str, rows: Vec<Value>) -> Value {
    ui::node(
        "List",
        json!({
            "searchText": query,
            "searchBarPlaceholder": placeholder,
            "filtering": false,
            "__hasServerSearch": true,
        }),
        rows,
    )
}

pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_toast(mut reply: Value, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(message, "", success)["effects"].take();
    reply
}

/// Replaces character references. Unknown ones stay as they are.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').filter(|end| *end <= 10);
        let decoded = end.and_then(|end| {
            let name = &rest[1..end];
            Some(match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            })
        });
        match (decoded, end) {
            (Some(c), Some(end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of an HTML fragment. Line-breaking tags become line breaks.
pub fn html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        let tag = &rest[open + 1..];
        // A lone "<" is text, not markup.
        let is_tag = tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let Some(close) = tag.find('>').filter(|_| is_tag) else {
            out.push_str(&rest[..=open]);
            rest = tag;
            continue;
        };
        out.push_str(&rest[..open]);
        let name: String = tag[..close]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '/')
            .collect::<String>()
            .to_ascii_lowercase();
        if matches!(
            name.trim_end_matches('/'),
            "br" | "/p" | "/div" | "/li" | "/tr" | "/h1" | "/h2" | "/h3" | "/h4" | "/h5" | "/h6"
        ) {
            out.push('\n');
        }
        rest = &tag[close + 1..];
    }
    out.push_str(rest);
    unescape(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_decoded_and_broken_ones_kept() {
        assert_eq!(unescape("a &amp;lt; &#39;b&#x27; &Uuml; & é &"), "a &lt; 'b' &Uuml; & é &");
        assert_eq!(unescape("&#99999999; &#xD800; &ünïcödé;"), "&#99999999; &#xD800; &ünïcödé;");
    }

    #[test]
    fn markup_goes_and_line_breaks_stay() {
        assert_eq!(html_text("<p>Да 😀</p>2 < 3<br/>x &lt;b&gt; <unclosed"), "Да 😀\n2 < 3\nx <b> <unclosed");
    }

    #[test]
    fn terms_are_one_bounded_line() {
        assert_eq!(term("  two\r\n words\t"), "two words");
        assert!(term(&"ж😀".repeat(5000)).len() <= 400);
    }
}
