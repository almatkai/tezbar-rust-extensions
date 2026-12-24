//! What the ten extensions of this lane share: host calls, screens and plain text for searching.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
/// Rows on one page of a long list.
pub const PAGE: usize = 100;

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// What the user typed, as one short line.
pub fn term(payload: &Value) -> String {
    ui::clean_line(ui::text(payload, "searchText"), 400)
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(sdk::unchanged())
}

/// The verbs that mean the same in every extension; `None` for any other.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let value = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, value).await,
        "copy" => ui::copy_text(ctx, value, "Copied").await,
        "settings" => {
            let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await;
            reply.map(|_| sdk::unchanged())
        }
        _ => return None,
    })
}

/// A page of formatted text. `back` returns to the screen before it.
pub struct Page<'a> {
    pub title: &'a str,
    pub markdown: String,
    pub actions: Vec<String>,
    pub facts: Vec<(&'a str, String)>,
    pub back: bool,
}

impl Page<'_> {
    pub fn show(self, mut view: ui::View, state: &mut Value) -> Value {
        let mut props = json!({"markdown": self.markdown, "actionIds": self.actions});
        if self.back {
            props["backActionId"] = json!(view.callback("back", Value::Null));
        }
        let mut root = ui::node("Detail", props, vec![]);
        if !self.facts.is_empty() {
            root["metadata"] = facts("Detail", &self.facts);
        }
        view.finish(state, self.title, root)
    }
}

/// A list that Tezbar filters itself.
pub fn local_list(placeholder: &str, rows: Vec<Value>) -> Value {
    ui::node("List", json!({"searchBarPlaceholder": placeholder}), rows)
}

/// A list whose rows the extension filters itself.
pub fn search_list(query: &str, placeholder: &str, rows: Vec<Value>) -> Value {
    let props = json!({
        "searchText": query,
        "searchBarPlaceholder": placeholder,
        "filtering": false,
        "__hasServerSearch": true,
    });
    ui::node("List", props, rows)
}

/// A failed load: the reason and a way to try again. With `settings`, those come first.
pub fn failure(view: &mut ui::View, title: &str, reason: &str, link: &str, settings: bool) -> Value {
    let mut actions = vec![];
    if settings {
        actions.push(view.action("Open Settings", "settings", Value::Null));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    if !link.is_empty() {
        actions.push(view.action("Open in Browser", "open", link));
    }
    ui::empty("List.EmptyView", title, reason, &actions)
}

/// A metadata panel. A row without a title is a separator; a row without a text is left out.
/// `kind` is "Detail" or "List.Item.Detail".
pub fn facts(kind: &str, rows: &[(&str, String)]) -> Value {
    let children = rows
        .iter()
        .filter(|(title, text)| title.is_empty() || !text.trim().is_empty())
        .map(|(title, text)| match title.is_empty() {
            true => ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![]),
            false => ui::node(
                &format!("{kind}.Metadata.Label"),
                json!({"title": title, "text": ui::clean_line(text, 2000)}),
                vec![],
            ),
        })
        .collect();
    ui::node(&format!("{kind}.Metadata"), json!({}), children)
}

/// Gives a list row a side panel.
pub fn with_panel(mut row: Value, markdown: &str, rows: &[(&str, String)]) -> Value {
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !rows.is_empty() {
        panel["metadata"] = facts("List.Item.Detail", rows);
    }
    row["children"] = json!([panel]);
    row
}

pub fn with_icon(mut row: Value, icon: impl Into<Value>) -> Value {
    row["props"]["icon"] = icon.into();
    row
}

/// Lower case letters and digits without accents, words separated by single spaces.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// Whether every word of `query` starts a word of `text`. Both come from `plain`.
pub fn has_words(text: &str, query: &str) -> bool {
    query.split(' ').all(|word| text.starts_with(word) || text.contains(&format!(" {word}")))
}

/// Asks Tezbar AI and shows the answer. The answer stays in `state["screen"]["answer"]`, so a
/// redraw does not ask again; `force` does. The screen also has `title`, `prompt` and `note`.
pub async fn show_answer(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    if force || !state["screen"]["answer"].is_string() {
        let prompt = ui::text(&state["screen"], "prompt");
        let reply = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {"stream": false}})).await;
        let answer = reply.ok().and_then(|r| r.as_str().map(|text| ui::bounded(text.trim(), 96_000)));
        // Answers may not load pictures from the web.
        state["screen"]["answer"] = answer.filter(|a| !a.is_empty()).map(|a| a.replace("![", "[")).into();
    }
    let title = ui::text(&state["screen"], "title").to_owned();
    let note = ui::text(&state["screen"], "note");
    let mut view = ui::View::default();
    let (markdown, actions) = match state["screen"]["answer"].as_str() {
        Some(answer) => {
            let actions = vec![
                view.action("Copy Answer", "copy", answer),
                view.action("Ask Again", "refresh", Value::Null),
            ];
            (format!("# {}\n\n{answer}\n\n---\n\n*{note}*", ui::escape_markdown(&title)), actions)
        }
        None => {
            let actions = vec![
                view.action("Try Again", "refresh", Value::Null),
                view.action("Open Settings", "settings", Value::Null),
            ];
            let text = "# Tezbar AI did not answer\n\nCheck that an AI provider is set up in the AI settings, then try again.";
            (text.to_owned(), actions)
        }
    };
    Page { title: &title, markdown, actions, facts: vec![], back: true }.show(view, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searching_ignores_case_accents_and_signs() {
        assert_eq!(plain("  Código—Penal, § 1º "), "codigo penal 1º");
        assert_eq!(plain("ÉÇ😀Ж"), "ec ж");
        assert!(has_words("codigo de processo penal", "proc cod"));
        assert!(!has_words("codigo de processo penal", "rocesso"));
        assert!(has_words("abc", ""));
    }

    #[test]
    fn panels_leave_out_what_is_unknown() {
        let panel = facts("Detail", &[("A", "1".into()), ("", String::new()), ("B", " ".into())]);
        let kinds: Vec<_> = list(&panel["children"]).iter().map(|c| ui::text(c, "type")).collect();
        assert_eq!(kinds, ["Detail.Metadata.Label", "Detail.Metadata.Separator"]);
    }
}