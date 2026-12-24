//! URL Designer: an ordered list of route patterns that is copied as a prompt for a coding agent.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "urls";
const LIMIT: usize = 500;

fn pattern(typed: &str) -> String {
    let text: String = typed.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect();
    if text.is_empty() || text.starts_with('/') { text } else { format!("/{text}") }
}

fn list(store: &Value) -> Vec<String> {
    store["patterns"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn prompt(urls: &[String]) -> String {
    format!("{}\n\nBuild these URL routes in the app.", urls.join("\n"))
}

async fn stored(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    Ok(list(&sdk::read_store(ctx, STORE).await?))
}

/// Changes the stored list, unless `change` says why it cannot be done.
async fn edit<F>(ctx: &ExtensionContext, change: F) -> Result<Vec<String>, String>
where
    F: FnOnce(&mut Vec<String>) -> Result<(), String> + Send + 'static,
{
    let store = sdk::update_store(ctx, STORE, move |store| {
        let mut urls = list(store);
        change(&mut urls)?;
        store["patterns"] = json!(urls);
        Ok(())
    });
    Ok(list(&store.await?))
}

/// Adds `new`, or puts it in the place of `old`.
fn put(urls: &mut Vec<String>, old: Option<&str>, new: &str) -> Result<(), String> {
    if new.is_empty() {
        return Err("Enter a URL pattern, such as /blog/[slug]".into());
    }
    if new.len() > 2000 {
        return Err("This pattern is too long".into());
    }
    if old != Some(new) && urls.iter().any(|url| url == new) {
        return Err(format!("{} is already in the list", shared::short(new, 100)));
    }
    match old.and_then(|old| urls.iter().position(|url| url == old)) {
        Some(at) => urls[at] = new.to_owned(),
        None if urls.len() >= LIMIT => return Err(format!("The list is full ({LIMIT} patterns)")),
        None => urls.insert(0, new.to_owned()),
    }
    Ok(())
}

fn shift(urls: &mut [String], url: &str, down: bool) {
    let Some(at) = urls.iter().position(|known| known == url) else { return };
    let to = if down { at + 1 } else { at.wrapping_sub(1) };
    if to < urls.len() {
        urls.swap(at, to);
    }
}

fn show(state: &mut Value, urls: &[String]) -> Value {
    let mut view = View::default();
    // The app cannot empty its search field, so text that was just added no longer counts.
    let typed = if state["used"] == true { String::new() } else { pattern(ui::text(state, "typed")) };
    let new = view.action("New URL", "new", Value::Null);
    let mut common = vec![new.clone()];
    if !urls.is_empty() {
        common.insert(0, view.action("Copy Prompt", "copy", Value::Null));
    }
    let mut sections = vec![];
    if !typed.is_empty() {
        let add = view.action("Add URL", "add", typed.as_str());
        let row = ui::list_item("new", &format!("Add {}", shared::short(&typed, 300)), "", None, vec![add]);
        sections.push(ui::section("New", vec![row]));
    }
    let mut rows = vec![];
    for (at, url) in urls.iter().enumerate() {
        let mut actions = vec![view.action("Edit URL", "edit", url.as_str())];
        if at > 0 {
            actions.push(view.action("Move Up", "up", url.as_str()));
        }
        if at + 1 < urls.len() {
            actions.push(view.action("Move Down", "down", url.as_str()));
        }
        actions.push(view.action("Remove URL", "remove", url.as_str()));
        rows.push(ui::list_item(&format!("url-{url}"), url, "", None, actions));
    }
    if !rows.is_empty() {
        sections.push(ui::section("URLs", rows));
    } else if typed.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No URLs yet", "Type a pattern such as /blog/[slug] and press Enter", &[new]));
    }
    let props = json!({"navigationTitle": "URL Designer", "searchBarPlaceholder": "/type-your-path", "__hasServerSearch": true,
        "filtering": false, "actionIds": common});
    shared::finish(view, state, "URL Designer", ui::node("List", props, sections))
}

/// The form for one pattern: empty for a new one.
fn editor(state: &mut Value, urls: &[String], text: &str, error: Option<&str>) -> Value {
    let editing = state["editing"].is_string();
    let mut view = View::default();
    let (title, button) = if editing { ("Edit URL", "Save URL") } else { ("New URL", "Add URL") };
    let save = view.submit(button, "save", Value::Null);
    let back = view.action("Back to List", "back", Value::Null);
    let mut field = json!({"id": "pattern", "title": "URL Pattern", "placeholder": "/blog/[slug]", "value": text});
    if let Some(error) = error {
        field["error"] = json!(error);
    }
    let known = if urls.is_empty() { "None yet".into() } else { shared::short(&urls.join("\n"), 4000) };
    let fields = vec![
        ui::node("Form.TextField", field, vec![]),
        ui::node("Form.Description", json!({"title": "In the List", "text": known}), vec![]),
    ];
    let root = ui::node("Form", json!({"navigationTitle": title, "actionIds": [save, back], "backActionId": back}), fields);
    shared::finish(view, state, title, root)
}

async fn save(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let typed = ui::text(&payload["formValues"], "pattern").to_owned();
    let (new, old) = (pattern(&typed), state["editing"].as_str().map(str::to_owned));
    let fresh = old.is_none();
    match edit(ctx, move |urls| put(urls, old.as_deref(), &new)).await {
        // The form stays for the next new pattern.
        Ok(urls) if fresh => Ok(shared::with_notice(editor(state, &urls, "", None), "URL added", true)),
        Ok(urls) => Ok(show(state, &urls)),
        Err(error) => {
            let urls = stored(ctx).await?;
            Ok(editor(state, &urls, &typed, Some(&error)))
        }
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let url = data.as_str().unwrap_or_default().to_owned();
    let urls = match verb.as_str() {
        "copy" => return ui::copy_text(ctx, &prompt(&stored(ctx).await?), "Copied the prompt").await,
        "save" => return save(ctx, payload, state).await,
        "new" | "edit" => {
            state["editing"] = if verb == "edit" { json!(url) } else { Value::Null };
            return Ok(editor(state, &stored(ctx).await?, &url, None));
        }
        "add" => {
            let urls = edit(ctx, move |urls| put(urls, None, &url)).await?;
            state["used"] = json!(true);
            urls
        }
        "up" | "down" => {
            let down = verb == "down";
            let change = move |urls: &mut Vec<String>| {
                shift(urls, &url, down);
                Ok(())
            };
            edit(ctx, change).await?
        }
        "remove" => {
            let change = move |urls: &mut Vec<String>| {
                urls.retain(|known| *known != url);
                Ok(())
            };
            edit(ctx, change).await?
        }
        _ => stored(ctx).await?,
    };
    Ok(show(state, &urls))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"typed": ""});
            Ok(show(state, &stored(ctx).await?))
        }
        "extension:search-text-changed" => {
            state["typed"] = json!(ui::text(payload, "searchText"));
            state["used"] = json!(false);
            Ok(show(state, &stored(ctx).await?))
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_get_a_slash_and_lose_spaces() {
        for (typed, clean) in [(" blog / [id] ", "/blog/[id]"), ("/a", "/a"), ("  ", ""), ("привет\n", "/привет")] {
            assert_eq!(pattern(typed), clean);
        }
    }

    #[test]
    fn the_list_has_no_duplicates_and_keeps_its_order() {
        let mut urls = vec![];
        for url in ["/a", "/b", "/c"] {
            put(&mut urls, None, url).unwrap();
        }
        for (old, new) in [(None, "/a"), (Some("/a"), "/b"), (None, "")] {
            assert!(put(&mut urls, old, new).is_err(), "{new}");
        }
        put(&mut urls, Some("/b"), "/b").unwrap();
        put(&mut urls, Some("/b"), "/x").unwrap();
        shift(&mut urls, "/c", false);
        shift(&mut urls, "/a", true);
        shift(&mut urls, "/gone", true);
        assert_eq!(urls, ["/c", "/x", "/a"]);
        shift(&mut urls, "/a", false);
        assert_eq!(urls, ["/c", "/a", "/x"]);
        assert!(prompt(&urls).starts_with("/c\n/a\n/x\n\n"));
    }
}
