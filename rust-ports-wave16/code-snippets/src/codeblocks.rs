//! CodeBlocks: gives every fenced code block of a Markdown text one language.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// The marker of a fence line and what follows it: `("```", "js")`.
fn fence(line: &str) -> Option<(&str, &str)> {
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let info = line.trim_start_matches(mark);
    let marker = &line[..line.len() - info.len()];
    // Backticks further on make it inline code.
    (marker.len() >= 3 && !(mark == '`' && info.contains('`'))).then_some((marker, info))
}

/// The text with the new language, and how many blocks it has.
fn set_language(text: &str, language: &str) -> (String, usize) {
    let (mut open, mut count): (Option<&str>, usize) = (None, 0);
    let change = |line| {
        let body = str::trim_start(line);
        let Some((marker, info)) = fence(body) else { return line.to_owned() };
        match open {
            Some(start) => {
                if marker.starts_with(start) && info.trim().is_empty() {
                    open = None;
                }
                line.to_owned()
            }
            None => {
                open = Some(marker);
                count += 1;
                format!("{}{marker}{language}", &line[..line.len() - body.len()])
            }
        }
    };
    let changed = text.split('\n').map(change).collect::<Vec<_>>().join("\n");
    (changed, count)
}

fn show(state: &mut Value) -> Value {
    let (count, language) = (state["count"].as_u64().unwrap_or(0), ui::text(state, "language").to_owned());
    let mut view = View::default();
    let children = if count == 0 {
        let retry = view.action("Try Again", "read", Value::Null);
        let why = "Select Markdown with ``` blocks in another app or copy it, then try again.";
        vec![ui::empty("List.EmptyView", "No code blocks found", why, &[retry])]
    } else {
        let actions = vec![
            view.action("Paste with New Language", "paste", Value::Null),
            view.action("Copy with New Language", "copy", Value::Null),
            view.action("Read Text Again", "read", Value::Null),
        ];
        let title = if language.is_empty() { "Remove the Language".to_owned() } else { format!("Set Language: {language}") };
        let blocks = if count == 1 { "1 code block".to_owned() } else { format!("{count} code blocks") };
        vec![ui::list_item("set", &title, &format!("{blocks} from the {}", ui::text(state, "source")), None, actions)]
    };
    let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Type a language, such as js"});
    shared::finish(view, state, "Set Language", ui::node("List", props, children))
}

async fn read(ctx: &ExtensionContext, state: &mut Value) {
    let selected = shared::selection(ctx).await;
    shared::show_window(ctx).await;
    let mut found = (selected.trim().to_owned(), "selection");
    if set_language(&found.0, "").1 == 0 {
        found = (shared::clipboard(ctx).await.unwrap_or_default(), "clipboard");
    }
    state["count"] = json!(set_language(&found.0, "").1);
    state["text"] = json!(found.0);
    state["source"] = json!(found.1);
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let verb = match op {
        "extension:run-command" => {
            *state = json!({"language": ""});
            "read".to_owned()
        }
        "extension:search-text-changed" => {
            state["language"] = json!(ui::clean_line(ui::text(payload, "searchText"), 200).replace('`', ""));
            String::new()
        }
        "extension:invoke-action" => ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    let changed = || set_language(ui::text(state, "text"), ui::text(state, "language")).0;
    match verb.as_str() {
        "paste" => return shared::paste(ctx, &changed()).await,
        "copy" => return ui::copy_text(ctx, &changed(), "Copied to the clipboard").await,
        "read" => read(ctx, state).await,
        _ => {}
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_opening_fences_change() {
        let text = "a\n```js\nlet a;\n```\n\n  ```\nпривет 👋\n  ```\n~~~py title\n```\n~~~";
        let expected = "a\n```ts\nlet a;\n```\n\n  ```ts\nпривет 👋\n  ```\n~~~ts\n```\n~~~";
        assert_eq!(set_language(text, "ts"), (expected.into(), 3));
    }

    #[test]
    fn longer_fences_and_inline_code_are_respected() {
        assert_eq!(set_language("````md\n```js\n```\n````\n```\nx", "a"), ("````a\n```js\n```\n````\n```a\nx".into(), 2));
        assert_eq!(set_language("```inline``` text\n``", "a"), ("```inline``` text\n``".into(), 0));
        assert_eq!(set_language("```js\nx\n```", ""), ("```\nx\n```".into(), 1));
        assert_eq!(set_language("", "a"), (String::new(), 0));
    }
}
