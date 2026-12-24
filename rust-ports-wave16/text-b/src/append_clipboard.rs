//! Append Clipboard: adds the selected text to the end or the beginning of the copied text.
use crate::shared::{self, switched_on};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// Raycast hands its extensions the clipboard history, Tezbar only what is on the clipboard now.
const NO_HISTORY: &str = "Merging needs the clipboard history, and Tezbar gives extensions only the text copied last. Use Append to Clipboard to collect texts one by one.";

struct Rules {
    separator: String,
    trim_copied: bool,
    trim_selected: bool,
    trim_result: bool,
}

fn rules(payload: &Value) -> Rules {
    let separator = payload["preferences"]["appendSeparator"].as_str().unwrap_or("{newline}");
    Rules {
        separator: separator.replace("{newline}", "\n").replace("{tab}", "\t"),
        trim_copied: switched_on(payload, "trimBeforeAppendClipboardText", false),
        trim_selected: switched_on(payload, "trimBeforeAppendSelectedText", false),
        trim_result: switched_on(payload, "trimAppendedText", false),
    }
}

/// The new clipboard. `None` when the selection adds nothing.
fn join(copied: &str, selected: &str, append: bool, rules: &Rules) -> Option<String> {
    let trim = |text: &str, wanted: bool| if wanted { text.trim().to_owned() } else { text.to_owned() };
    let (copied, selected) = (trim(copied, rules.trim_copied), trim(selected, rules.trim_selected));
    if selected.is_empty() {
        return None;
    }
    let result = match (copied.is_empty(), append) {
        (true, _) => selected,
        (false, true) => format!("{copied}{}{selected}", rules.separator),
        (false, false) => format!("{selected}{}{copied}", rules.separator),
    };
    Some(trim(&result, rules.trim_result)).filter(|text| !text.is_empty())
}

async fn add(ctx: &ExtensionContext, payload: &Value, append: bool) -> CoreResult {
    let selected = shared::selected_text(ctx).await?;
    if selected.is_empty() {
        return Err("No text is selected. Select text in any app and try again.".into());
    }
    let copied = shared::clipboard_text(ctx).await?;
    let text = join(&copied, &selected, append, &rules(payload)).ok_or("The selected text is only white space, so the clipboard was left alone")?;
    if text.len() > shared::TEXT_LIMIT {
        return Err("The clipboard would get longer than 4 MB, so it was left alone".into());
    }
    shared::copy(ctx, &text).await?;
    Ok(sdk::no_view(if append { "Appended to the clipboard" } else { "Prepended to the clipboard" }))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    if command == "merge-clipboard" {
        return Err(NO_HISTORY.into());
    }
    shared::step_aside(ctx).await?;
    let result = add(ctx, payload, command == "append-to-clipboard").await;
    shared::back_on_error(ctx, result).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn set(separator: &str, trims: [bool; 3]) -> Rules {
        rules(&json!({"preferences": {"appendSeparator": separator, "trimBeforeAppendClipboardText": trims[0],
            "trimBeforeAppendSelectedText": trims[1], "trimAppendedText": trims[2]}}))
    }

    #[test]
    fn texts_are_joined() {
        let plain = set("{newline}{tab}|", [false; 3]);
        assert_eq!(join("один", "👋", true, &plain).as_deref(), Some("один\n\t|👋"));
        assert_eq!(join("один", "👋", false, &plain).as_deref(), Some("👋\n\t|один"));
        assert_eq!(join("", "👋", true, &plain).as_deref(), Some("👋"));
        assert_eq!(join("a", "", true, &plain), None);
        assert_eq!(rules(&json!({})).separator, "\n");
    }

    #[test]
    fn every_trim_is_separate() {
        let joined = |trims| join(" a ", " b ", true, &set("+", trims));
        assert_eq!(joined([true, false, false]).as_deref(), Some("a+ b "));
        assert_eq!(joined([false, true, false]).as_deref(), Some(" a +b"));
        assert_eq!(joined([false, false, true]).as_deref(), Some("a + b"));
        assert_eq!(join("a", "  ", true, &set("+", [false, true, false])), None);
    }
}
