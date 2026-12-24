//! Music headlines from eight magazines, collected in one public JSON file.
use crate::{feed, markup, shared::{self, Board, ACTION, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const FEED: &str = "https://raw.githubusercontent.com/agilek/rss-to-json/main/data/feed.json";
const ALL: &str = "all";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, _)) if verb == "source" => {
                state["source"] = json!(shared::chosen(payload));
                return Ok(draw(state));
            }
            Some((verb, data)) if verb != "refresh" => {
                return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            }
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = shared::json(FEED).await.and_then(|data| stories(&data));
    shared::keep(state, loaded)?;
    Ok(draw(state))
}

/// Newest first, without rows that say nothing.
fn stories(data: &Value) -> Result<Value, String> {
    let items = data.as_array().ok_or("The news file has an unexpected format")?;
    let mut stories: Vec<_> = items
        .iter()
        .filter(|item| !ui::text(item, "title").trim().is_empty())
        .map(|item| {
            json!({
                "title": markup::title(ui::text(item, "title")),
                "link": web::safe_link(ui::text(item, "url")).unwrap_or_default(),
                "published": feed::moment(ui::text(item, "publishedAt")),
                "summary": shared::shorten(&markup::markdown(ui::text(item, "summary")), 3000),
                "source": magazine(ui::text(item, "source")),
            })
        })
        .collect();
    stories.sort_by_key(|story| -story["published"].as_i64().unwrap_or_default());
    Ok(json!(stories))
}

/// `louder-than-war` is how the file writes "Louder Than War".
fn magazine(id: &str) -> String {
    match id {
        "nme" => return "NME".into(),
        "kerrang" => return "Kerrang!".into(),
        _ => {}
    }
    let capital = |word: &str| {
        let mut chars = word.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>())
    };
    ui::clean_line(id, 80).split(['-', ' ']).filter_map(capital).collect::<Vec<_>>().join(" ")
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let stories = state["data"].take();
    let mut sources: Vec<&str> = shared::list(&stories).iter().map(|story| ui::text(story, "source")).collect();
    sources.sort_unstable();
    sources.dedup();
    sources.retain(|source| !source.is_empty());
    let chosen = match ui::text(state, "source") {
        "" => ALL.to_owned(),
        source => source.to_owned(),
    };
    if chosen != ALL && !sources.contains(&chosen.as_str()) {
        // A magazine without news today stays selectable, so the menu shows what is filtered.
        sources.push(&chosen);
    }
    let options = [(ALL, "All Sources")].into_iter().chain(sources.iter().map(|source| (*source, *source)));
    let menu = view.dropdown("Magazine", &chosen, "source", options);
    let rows: Vec<_> = shared::list(&stories).iter().filter(|s| chosen == ALL || ui::text(s, "source") == chosen).collect();
    let look = Board {
        title: "Music News",
        placeholder: "Filter music news",
        icon: "🎵",
        failed: "Could not load music news",
        empty: ("No music news", "There are no stories from this source. Choose another one in the menu."),
    };
    let reply = shared::board(state, view, &look, Some(menu), &rows);
    state["data"] = stories;
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magazine_names() {
        for (id, name) in [("nme", "NME"), ("rolling-stone", "Rolling Stone"), ("", ""), ("été-🎉", "Été 🎉")] {
            assert_eq!(magazine(id), name);
        }
    }

    #[test]
    fn stories_are_sorted_and_checked() {
        let data = json!([
            {"title": "Old", "url": "https://e.org/1", "publishedAt": "2026-04-17T05:37:49.000Z", "source": "uncut"},
            {"title": "New &amp; <i>loud</i>", "url": "javascript:x", "publishedAt": "2026-12-23T12:00:00Z", "summary": "a*b", "source": "nme"},
            {"title": " ", "url": "https://e.org/2"}, 5, null
        ]);
        let stories = stories(&data).unwrap();
        assert_eq!(shared::list(&stories).len(), 2);
        assert_eq!((&stories[0]["title"], &stories[0]["link"]), (&json!("New & loud"), &json!("")));
        assert_eq!(stories[0]["summary"], "a\\*b");
        assert!(super::stories(&json!({"message": "x"})).is_err());
    }
}
