//! The front page of Lobsters.
use crate::{feed::{self, Entry}, shared::{self, Row, ACTION, PAGE, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) if verb != "refresh" => return shared::common(ctx, &verb, &data).await,
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = feed::load("https://lobste.rs/rss", 4 * 1024 * 1024).await;
    shared::keep(state, loaded.map(|entries| entries.iter().take(PAGE).map(story).collect()))?;
    Ok(draw(state))
}

fn story(entry: &Entry) -> Value {
    json!({
        "title": entry.title,
        "link": entry.link,
        "comments": web::safe_link(&entry.guid).unwrap_or_default(),
        "author": entry.author,
        "person": person(&entry.author),
        "published": entry.published,
        "tags": entry.tags.join(", "),
    })
}

/// Who posted it: the feed writes `example.org via name`, or `example.org by name` for own work.
fn person(author: &str) -> &str {
    let found = [" via ", " by "].iter().find_map(|word| author.rsplit_once(word)).map(|(_, name)| name.trim());
    let known = |name: &&str| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    found.filter(known).unwrap_or_default()
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let stories = state["data"].take();
    let children = if let Some(reason) = state["error"].as_str() {
        vec![shared::failed(&mut view, "Could not load Lobsters", reason)]
    } else if shared::list(&stories).is_empty() {
        let ids = [shared::refresh(&mut view)];
        vec![ui::empty("List.EmptyView", "No stories", "The front page is empty right now.", &ids)]
    } else {
        let again = shared::refresh(&mut view);
        shared::list(&stories).iter().enumerate().map(|(index, story)| row(&mut view, index, story, &again)).collect()
    };
    state["data"] = stories;
    view.finish(state, "Lobsters", ui::node("List", json!({"searchBarPlaceholder": "Filter by title, tag or person"}), children))
}

fn row(view: &mut View, index: usize, story: &Value, again: &str) -> Value {
    let field = |name| ui::text(story, name);
    let mut ids: Vec<_> = shared::open_action(view, "Open in Browser", field("link")).into_iter().collect();
    ids.extend(shared::open_action(view, "Open Comments in Browser", field("comments")));
    if !field("link").is_empty() {
        let copy = view.action("Copy Link", "copy", field("link"));
        shared::key(view, &copy, ".", &["cmd"]);
        ids.push(copy);
    }
    ids.push(again.to_owned());
    let icon = match field("person") {
        "" => "🦞".to_owned(),
        name => format!("https://lobste.rs/avatars/{name}-100.png"),
    };
    Row::new(format!("s{index}"), &icon, field("title"))
        .subtitle(field("tags"))
        .note(field("author"))
        .note(&shared::ago(story["published"].as_i64().unwrap_or_default()))
        .words(&[field("person"), field("author")])
        .actions(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people() {
        assert_eq!(person("eieio.games via gavin_m"), "gavin_m");
        assert_eq!(person("stand by me.org by Quin"), "Quin");
        for unknown in ["", "someone@example.org", "x via ../a", "x via Аня", "a via "] {
            assert_eq!(person(unknown), "", "{unknown}");
        }
    }
}