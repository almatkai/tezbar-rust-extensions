//! Code search with results while typing, and a closer look at one result.
use super::{
    client::{Fault, Source},
    history,
    stream::{self, Found, Hit, Kind, Suggestion},
    Step,
};
use crate::kit::{self, Panel, Place};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const PATTERNS: [(&str, &str); 4] = [("standard", "Standard"), ("literal", "Literal"), ("regexp", "Regular Expression"), ("keyword", "Keyword")];
const OPTIONS: &str = "options";
const LARGEST_FILE: u64 = 50_000;
const FILE: &str = "query File($repo: String!, $rev: String!, $path: String!) { repository(name: $repo) { commit(rev: $rev) { blob(path: $path) { content binary byteSize } } } }";

/// The page with the results of a query.
pub fn address(source: &Source, query: &str, pattern: &str) -> String {
    let pattern = if known(pattern) { pattern } else { PATTERNS[0].0 };
    source.link(&format!("/search?q={}&patternType={pattern}", sdk::encode_component(query)))
}

fn known(pattern: &str) -> bool {
    PATTERNS.iter().any(|(name, _)| *name == pattern)
}

/// Whether a query asks for anything besides the place to search in.
fn asks(query: &str) -> bool {
    query.split_whitespace().any(|word| !word.starts_with("context:"))
}

/// A text as a regular expression that finds only itself.
fn literal(text: &str) -> String {
    let mut out = String::from("^");
    for c in text.chars() {
        if c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '/' | '@' | ':') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('$');
    out
}

/// The start of a query inside the repository, or the file, of a result.
fn inside(query: &str, hit: &Hit, file: bool) -> String {
    let mut words: Vec<String> = query.split_whitespace().filter(|word| word.starts_with("context:")).map(str::to_owned).collect();
    let revision = if hit.revision.is_empty() || hit.kind == Kind::Commit { String::new() } else { format!("@{}", hit.revision) };
    words.push(format!("r:{}{revision}", literal(&hit.repository)));
    if file {
        words.push(format!("f:{}", literal(&hit.path)));
    }
    words.join(" ") + " "
}

fn pattern(state: &Value) -> String {
    let allowed = state["preferences"]["featureSearchPatternDropdown"] != false;
    Some(ui::text(state, "pattern")).filter(|pattern| allowed && known(pattern)).unwrap_or(PATTERNS[0].0).to_owned()
}

fn hit_row(view: &mut View, query: &str, index: usize, hit: &Hit) -> Value {
    let mut ids = vec![
        view.act("View Result", "look", index),
        view.act("Open in Browser", "open", hit.url.clone()),
        view.act("Copy Link", "copy", hit.url.clone()),
        view.act("Search in This Repository", "query", inside(query, hit, false)),
    ];
    view.shortcut(&ids[1], "o", false);
    view.shortcut(&ids[2], "c", true);
    if !hit.path.is_empty() {
        ids.push(view.act("Search in This File", "query", inside(query, hit, true)));
        ids.push(view.act("Copy File Path", "copy", hit.path.clone()));
    }
    let (title, subtitle) = match hit.kind {
        Kind::Repository => (&hit.title, &hit.message),
        _ => (&hit.title, &hit.repository),
    };
    let title = if title.is_empty() { "Untitled" } else { title };
    let mut row = ui::list_item(&format!("hit-{index}"), title, &kit::clip(&ui::clean_line(subtitle, 1000), 200), Some(&hit.note), ids);
    let icon = match hit.kind {
        Kind::Content | Kind::Symbol => "raycast-Code",
        Kind::Path => "raycast-document",
        Kind::Repository => "raycast-folder",
        Kind::Commit => "raycast-clock",
    };
    row["props"]["icon"] = json!(icon);
    row
}

fn summary(found: &Found) -> String {
    let count = usize::try_from(found.count).unwrap_or(usize::MAX).max(found.hits.len());
    let mut parts = vec![format!("{} result{}", kit::grouped(count as f64), if count == 1 { "" } else { "s" })];
    if found.millis > 0 {
        parts.push(format!("in {:.1} s", found.millis as f64 / 1000.0));
    }
    let mut line = parts.join(" ");
    if found.hits.len() == stream::HITS && count > stream::HITS {
        line.push_str(&format!(", the first {} are shown", stream::HITS));
    } else if !found.finished {
        line.push_str(", the search is not complete");
    }
    line
}

fn suggestion_row(view: &mut View, index: usize, suggestion: &Suggestion) -> Value {
    let ids = vec![view.act("Use This Query", "query", suggestion.query.clone())];
    ui::list_item(&format!("suggestion-{index}"), &suggestion.title, &suggestion.note, None, ids)
}

/// The rows below the results, or instead of them.
fn ways_on(view: &mut View, source: &Source, query: &str, page: &str) -> Vec<Value> {
    let title = if asks(query) { "Continue in Browser" } else { "Write a Query in Browser" };
    let recent = vec![view.act("Show Recent Searches", "recent", Value::Null)];
    let browser = vec![view.act("Open in Browser", "open", page), view.act("Copy Link", "copy", page)];
    let help = vec![view.act("Open Query Syntax", "open", source.link("/help/code_search/reference/queries"))];
    vec![
        ui::list_item("recent", "Recent Searches", "", None, recent),
        ui::list_item("browser", title, "", None, browser),
        ui::list_item("syntax", "Query Syntax", "Filters and operators", None, help),
    ]
}

/// The list. `problem` replaces the results; the search field stays.
fn list(source: &Source, state: &mut Value, found: Option<&Found>, problem: Option<&str>) -> Value {
    let (query, pattern) = (ui::text(state, "search").to_owned(), pattern(state));
    let page = address(source, &query, &pattern);
    let mut view = View::default();
    let mut children = vec![];
    if state["preferences"]["featureSearchPatternDropdown"] != false {
        children.push(kit::dropdown(&mut view, "How the query is read", &pattern, "pattern", &kit::pairs(&PATTERNS)));
    }
    if let Some(problem) = problem {
        let ids = [view.act("Refresh", "refresh", Value::Null), view.act("Open Settings", "settings", Value::Null)];
        children.push(ui::empty("List.EmptyView", "The search did not work", problem, &ids));
    } else if let Some(found) = found {
        let rows: Vec<Value> = found.hits.iter().enumerate().map(|(index, hit)| hit_row(&mut view, &query, index, hit)).collect();
        let heading = if rows.is_empty() { "No results".to_owned() } else { summary(found) };
        let mut remarks: Vec<&String> = [&found.alert].into_iter().chain(&found.notes).filter(|note| !note.is_empty()).collect();
        remarks.truncate(4);
        let tips: Vec<Value> = found.proposed.iter().chain(&found.narrower).enumerate().map(|(index, tip)| suggestion_row(&mut view, index, tip)).collect();
        let open = view.act("Open Query in Browser", "open", page.clone());
        if rows.is_empty() {
            children.push(ui::section(&heading, vec![]));
        } else {
            children.push(ui::section(&heading, rows));
        }
        if !remarks.is_empty() {
            let rows = remarks.iter().enumerate().map(|(index, note)| ui::list_item(&format!("note-{index}"), note, "", None, vec![open.clone()])).collect();
            children.push(ui::section("From the server", rows));
        }
        if !tips.is_empty() {
            children.push(ui::section("Suggestions", tips));
        }
        let title = if found.hits.is_empty() { "No results. Try another query" } else { "More" };
        children.push(ui::section(title, ways_on(&mut view, source, &query, &page)));
    } else {
        children.push(ui::section("Start typing to search", ways_on(&mut view, source, &query, &page)));
    }
    let hint = format!("Search code on {}", source.name());
    let props = json!({"filtering": false, "__hasServerSearch": true, "searchText": query, "searchBarPlaceholder": hint});
    view.finish(state, "Code Search", ui::node("List", props, children))
}

async fn results(ctx: &ExtensionContext, source: &Source, state: &mut Value) -> Result<Value, Fault> {
    let (query, pattern) = (ui::text(state, "search").to_owned(), pattern(state));
    if !asks(&query) {
        state["found"] = Value::Null;
        return Ok(list(source, state, None, None));
    }
    let known = Found::deserialize(&state["found"]).ok().filter(|found| found.query == query && found.pattern == pattern);
    if let Some(found) = known {
        return Ok(list(source, state, Some(&found), None));
    }
    let found = match stream::find(source, &query, &pattern).await {
        Ok(found) => found,
        Err(Fault::Token) => return Err(Fault::Token),
        Err(Fault::Other(reason)) => {
            state["found"] = Value::Null;
            return Ok(list(source, state, None, Some(&reason)));
        }
    };
    let saved = history::remember(ctx, source, &query, &pattern).await;
    let reply = list(source, state, Some(&found), None);
    state["found"] = serde_json::to_value(&found).unwrap_or_default();
    Ok(if saved.is_ok() { reply } else { kit::with_notice(reply, "This search could not be added to the history", false) })
}

// ---------------------------------------------------------------- One result

/// The text of a file as a code block, or why it is not shown.
async fn file(source: &Source, hit: &Hit) -> Result<(String, String), Fault> {
    let path = if hit.kind == Kind::Repository { "README.md" } else { &hit.path };
    let revision = if hit.revision.is_empty() { "HEAD" } else { &hit.revision };
    let data = source.graphql(FILE, json!({"repo": hit.repository, "rev": revision, "path": path})).await;
    let data = match data {
        // The server answers a missing file with an error.
        Err(Fault::Other(reason)) if hit.kind == Kind::Repository && reason.contains("not exist") => Value::Null,
        other => other?,
    };
    let blob = &data["repository"]["commit"]["blob"];
    let repository = hit.kind == Kind::Repository;
    let shown = if blob.is_null() {
        if repository { "This repository has no README.md." } else { "This file no longer exists." }
    } else if blob["binary"] == true {
        "This is a binary file."
    } else if blob["byteSize"].as_u64().unwrap_or(0) > LARGEST_FILE {
        "This file is too long to show here. Open it in the browser."
    } else {
        let content = ui::text(blob, "content");
        // A README is shown as Markdown, without loading its pictures.
        let markdown = if repository { content.replace("![", "!\\[").replace("<img", "\\<img") } else { kit::code(content, extension(path)) };
        return Ok((markdown, content.to_owned()));
    };
    Ok((shown.to_owned(), String::new()))
}

fn extension(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or_default();
    name.rsplit_once('.').map(|(_, extension)| extension).filter(|e| e.len() < 12 && e.bytes().all(|b| b.is_ascii_alphanumeric())).unwrap_or_default()
}

fn shared(view: &mut View, hit: &Hit) -> Vec<String> {
    let mut ids = vec![view.act("Open in Browser", "open", hit.url.clone()), view.act("Copy Link", "copy", hit.url.clone())];
    if !hit.path.is_empty() {
        ids.push(view.act("Copy File Path", "copy", hit.path.clone()));
    }
    ids
}

fn places(state: &mut Value, hit: &Hit) -> Value {
    let mut view = View::default();
    let shared = shared(&mut view, hit);
    let mut rows = vec![];
    for (index, place) in hit.places.iter().enumerate() {
        let mut ids = vec![view.act("Open This Place in Browser", "open", place.url.clone()), view.act("Copy Text", "copy", place.text.clone()), view.act("Copy Link to This Place", "copy", place.url.clone())];
        ids.extend(shared.iter().cloned());
        let title = if place.text.is_empty() { " " } else { &place.text };
        rows.push(ui::list_item(&format!("place-{index}"), title, "", Some(&place.note), ids));
    }
    let back = view.hook("back", Value::Null);
    let rows = vec![ui::section(&hit.repository, rows)];
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter lines", "backActionId": back}), rows);
    view.finish(state, &hit.title, root)
}

async fn look(source: &Source, state: &mut Value, hit: &Hit) -> Result<Value, Fault> {
    if !hit.places.is_empty() {
        return Ok(places(state, hit));
    }
    let mut view = View::default();
    let mut ids = shared(&mut view, hit);
    let mut lines = vec![Place::Detail.link("Repository", &hit.repository, &source.link(&hit.repository))];
    let mut markdown = String::new();
    match hit.kind {
        Kind::Commit => {
            markdown = kit::fenced(&hit.message);
            lines.push(Place::Detail.label("Author", &hit.note));
            lines.push(Place::Detail.label("Commit", &hit.revision));
        }
        _ => {
            if hit.kind == Kind::Repository && !hit.message.is_empty() {
                markdown = format!("> {}\n\n", ui::escape_markdown(&ui::clean_line(&hit.message, 2000)));
            }
            match file(source, hit).await {
                Ok((shown, content)) => {
                    markdown.push_str(&shown);
                    if !content.is_empty() {
                        ids.push(view.act("Copy Contents", "copy", content));
                    }
                }
                Err(fault) => {
                    markdown.push_str(&format!("The file could not be loaded. {}", ui::escape_markdown(&fault.text())));
                    ids.push(view.act("Refresh", "refresh", Value::Null));
                }
            }
            if !hit.path.is_empty() {
                lines.push(Place::Detail.label("File", &hit.path));
            }
            if !hit.revision.is_empty() {
                lines.push(Place::Detail.label("Revision", &hit.revision));
            }
        }
    }
    let back = view.hook("back", Value::Null);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![]);
    root["metadata"] = Place::Detail.metadata(lines);
    Ok(view.finish(state, &hit.title, root))
}

// ---------------------------------------------------------------- Steps

pub async fn handle(ctx: &ExtensionContext, source: &Source, step: &Step<'_>, state: &mut Value) -> Result<Value, Fault> {
    match step.verb {
        "start" => {
            let launched = state["launch"]["search"].take();
            let typed = ui::text(step.payload, "searchText").trim();
            let search = match ui::text(&launched, "query") {
                "" if !typed.is_empty() => typed.to_owned(),
                "" if source.context.is_empty() => String::new(),
                "" => format!("context:{} ", source.context),
                query => query.to_owned(),
            };
            state["search"] = json!(search);
            state["pattern"] = match ui::text(&launched, "pattern") {
                "" => sdk::read_store(ctx, OPTIONS).await.unwrap_or_default()["pattern"].take(),
                pattern => json!(pattern),
            };
        }
        "type" => {
            // Only the list of results searches; the lines of a result are filtered by the app.
            if !state["subject"].is_null() {
                return Ok(sdk::unchanged());
            }
            state["search"] = json!(ui::text(step.payload, "searchText"));
            // Whoever is still typing starts another search, which ends this one.
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        "pattern" => {
            let chosen = Some(kit::field(step.payload, "value")).filter(|pattern| known(pattern)).ok_or("Choose one of the listed patterns")?.to_owned();
            state["pattern"] = json!(chosen);
            sdk::update_store(ctx, OPTIONS, move |store| {
                store["pattern"] = json!(chosen);
                Ok(())
            })
            .await?;
        }
        "query" => {
            state["search"] = step.data.clone();
            state["subject"] = Value::Null;
        }
        "look" => state["subject"] = step.data.clone(),
        "back" => state["subject"] = Value::Null,
        "recent" => {
            let command = if step.command == "searchDotCom" { "searchHistoryDotCom" } else { "searchHistoryInstance" };
            return Ok(history::launch(ctx, command, json!({})).await?);
        }
        "refresh" if state["subject"].is_null() => state["found"] = Value::Null,
        "refresh" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let chosen = state["subject"].as_u64().and_then(|index| usize::try_from(index).ok());
    let hit = chosen.and_then(|index| Hit::deserialize(state["found"]["hits"].get(index)?).ok());
    match hit {
        Some(hit) => look(source, state, &hit).await,
        None => {
            state["subject"] = Value::Null;
            results(ctx, source, state).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_needs_more_than_a_context() {
        assert!(!asks(" context:global  "));
        assert!(!asks(""));
        assert!(asks("context:global привет"));
    }

    #[test]
    fn a_result_leads_into_its_repository() {
        let hit = Hit { repository: "github.com/a/b.c".into(), path: "src/a (1).rs".into(), revision: "dev".into(), ..Hit::default() };
        assert_eq!(inside("context:me foo", &hit, true), "context:me r:^github\\.com/a/b\\.c$@dev f:^src/a\\ \\(1\\)\\.rs$ ");
        assert_eq!(inside("foo", &Hit { kind: Kind::Commit, ..hit }, false), "r:^github\\.com/a/b\\.c$ ");
    }

    #[test]
    fn pages_and_languages() {
        let source = Source::new(&json!({}), true).unwrap();
        assert_eq!(address(&source, "a b&c", "nonsense"), "https://sourcegraph.com/search?q=a%20b%26c&patternType=standard");
        assert_eq!((extension("a/b.rs"), extension("a.b/Makefile"), extension("x.``` "), extension("")), ("rs", "", "", ""));
    }

    #[test]
    fn the_summary_says_what_is_missing() {
        let mut found = Found { count: 1, finished: true, millis: 1234, ..Found::default() };
        assert_eq!(summary(&found), "1 result in 1.2 s");
        found.finished = false;
        found.count = 2500;
        assert_eq!(summary(&found), "2,500 results in 1.2 s, the search is not complete");
        found.hits = vec![Hit::default(); stream::HITS];
        assert!(summary(&found).ends_with("the first 100 are shown"));
    }
}
