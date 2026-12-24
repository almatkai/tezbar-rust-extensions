//! NodebookMD: search the Houdini docs that the NodebookMD app keeps on this computer.
mod ranking;
mod server;

use crate::shared;
use ranking::{Hit, Page, Scope};
use serde_json::{json, Value};
use server::Preview;
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const HISTORY: usize = 20;
const SHOWN: usize = 30;

async fn recent(ctx: &ExtensionContext) -> Vec<Hit> {
    let store = sdk::read_store(ctx, "history").await.unwrap_or_default();
    shared::list(&store["pages"]).iter().filter_map(Hit::read).take(HISTORY).collect()
}

async fn save(ctx: &ExtensionContext, pages: &[Hit]) -> Result<(), String> {
    let pages: Vec<Value> = pages.iter().take(HISTORY).map(Hit::save).collect();
    sdk::update_store(ctx, "history", move |store| {
        *store = json!({"pages": pages});
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn remember(ctx: &ExtensionContext, page: &Value) {
    let Some(page) = Hit::read(page) else { return };
    let mut pages = recent(ctx).await;
    pages.retain(|known| known.path != page.path);
    pages.insert(0, page);
    // The page was opened; a failed note about it is not worth an error.
    let _ = save(ctx, &pages).await;
}

/// The page without its settings block, with labelled notes.
fn preview(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let body = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).map_or(text.as_str(), |(_, body)| body);
    let lines: Vec<String> = body
        .lines()
        .map(|line| match line.strip_prefix("> [!").and_then(|rest| rest.split_once(']')) {
            Some((kind, rest)) => {
                let mut letters = kind.chars();
                let first: String = letters.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                format!("> **{first}{}**{rest}", letters.as_str().to_lowercase())
            }
            None => line.to_owned(),
        })
        .collect();
    shared::excerpt(lines.join("\n").trim_start(), 12_000)
}

async fn find(query: &str, history: &[Hit]) -> Result<(Vec<Hit>, bool), String> {
    let (scope, words) = Scope::split(query);
    let pages = server::pages().await?;
    if matches!(scope, Scope::History) || words.is_empty() {
        if words.is_empty() {
            return Ok((history.to_vec(), true));
        }
        let known: Vec<Page> = history.iter().cloned().map(Page::new).collect();
        return Ok((ranking::titles(known.iter(), words, SHOWN).into_iter().cloned().collect(), true));
    }
    let titles = ranking::titles(pages.iter().filter(|page| scope.contains(&page.hit.path)), words, SHOWN);
    let mut bodies = vec![];
    if words.chars().count() > 2 {
        // The next key cancels this search, so a word being typed is not searched letter by letter.
        tokio::time::sleep(Duration::from_millis(120)).await;
        // The server cannot search one part of the docs, so more hits are asked for and filtered.
        let limit = if matches!(scope, Scope::All) { 18 } else { 120 };
        bodies = server::search(words, limit).await?;
        bodies.retain(|hit| scope.contains(&hit.path));
    }
    Ok((ranking::combine(titles, bodies, words), false))
}

fn page_row(view: &mut View, hit: &Hit, preview_of: &Preview, history: bool) -> Value {
    let page = hit.save();
    let mut ids = vec![
        view.action("Open in NodebookMD", "app", page.clone()),
        view.action("Copy as Markdown", "markdown", page.clone()),
        view.action("Open on SideFX", "site", page),
    ];
    if history {
        ids.push(view.action("Remove from History", "remove", hit.path.as_str()));
    }
    let mut row = shared::row(&hit.path, &hit.title, hit.label(), preview_of.icon.as_deref().unwrap_or("Document"), vec![]);
    let text = match &preview_of.text {
        Some(Ok(text)) => preview(text),
        Some(Err(reason)) => format!("This page could not be loaded. {}", ui::escape_markdown(reason)),
        None => format!("# {}\n\n{}", ui::escape_markdown(&hit.title), ui::escape_markdown(&hit.summary)),
    };
    row["children"] = json!([shared::item_detail(&text, vec![])]);
    row["props"]["actionIds"] = json!(ids);
    row
}

async fn render(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let query = ui::text(state, "query").to_owned();
    let history = recent(ctx).await;
    let (hits, from_history) = match find(&query, &history).await {
        Ok(found) => found,
        Err(reason) => {
            server::forget();
            let mut reply = shared::failure(state, "NodebookMD is not reachable", &reason, false);
            // A search already typed must survive the failure.
            reply["root"]["props"]["searchText"] = json!(query);
            reply["root"]["props"]["__hasServerSearch"] = json!(true);
            return Ok(reply);
        }
    };
    let previews = server::previews(&hits).await;
    let mut view = View::default();
    let mut shared_ids = vec![];
    if !state["undo"].is_null() {
        shared_ids.push(view.action("Undo Remove", "undo", Value::Null));
    }
    if !history.is_empty() {
        shared_ids.push(view.action("Clear History", "clear", Value::Null));
    }
    let rows: Vec<Value> = hits
        .iter()
        .zip(&previews)
        .map(|(hit, preview)| {
            let mut row = page_row(&mut view, hit, preview, from_history);
            if let Some(ids) = row["props"]["actionIds"].as_array_mut() {
                ids.extend(shared_ids.iter().map(|id| json!(id)));
            }
            row
        })
        .collect();
    let empty = rows.is_empty();
    let children = if empty {
        let (title, text) = if query.is_empty() || from_history {
            ("Search the Houdini docs", "Type a node, a VEX function or any words. sop:, lop: or vex: searches one part, h: the pages you opened.")
        } else {
            ("No pages found", "Try fewer letters, or remove the part before the colon.")
        };
        vec![ui::empty("List.EmptyView", title, text, &shared_ids)]
    } else {
        vec![ui::section(if from_history { "Recent" } else { "Pages" }, rows)]
    };
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "searchText": query, "isShowingDetail": !empty, "actionIds": shared_ids,
        "searchBarPlaceholder": "Search Houdini docs, v:point for VEX, h: for history",
    });
    Ok(shared::finish(view, state, "Houdini Docs", ui::node("List", props, children)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => state["query"] = json!(shared::argument(payload, "query")),
        shared::SEARCH => state["query"] = json!(shared::typed(payload)),
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return render(ctx, state).await };
            match verb.as_str() {
                "app" | "site" => {
                    let (app, site) = server::links(ui::text(&data, "path"));
                    if verb == "site" {
                        ui::open_url(ctx, &site).await?;
                    } else {
                        ui::checked(sdk::open(ctx, &app).await?, "Tezbar could not open NodebookMD")?;
                    }
                    remember(ctx, &data).await;
                    return Ok(sdk::unchanged());
                }
                "markdown" => {
                    let text = server::markdown(ui::text(&data, "path")).await?;
                    let done = ui::copy_text(ctx, &text, "Page copied as Markdown").await?;
                    remember(ctx, &data).await;
                    return Ok(done);
                }
                "remove" => {
                    let before = recent(ctx).await;
                    let after: Vec<Hit> = before.iter().filter(|hit| data != hit.path.as_str()).cloned().collect();
                    save(ctx, &after).await?;
                    state["undo"] = json!(before.iter().map(Hit::save).collect::<Vec<_>>());
                    return Ok(shared::with_notice(render(ctx, state).await?, "Removed from the history", true));
                }
                "undo" => {
                    let before: Vec<Hit> = shared::list(&state["undo"]).iter().filter_map(Hit::read).collect();
                    save(ctx, &before).await?;
                    state["undo"] = Value::Null;
                }
                "clear" => {
                    if !shared::confirm(ctx, "Clear the history?", "The list of pages you opened is emptied.", "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    save(ctx, &[]).await?;
                    state["undo"] = Value::Null;
                    return Ok(shared::with_notice(render(ctx, state).await?, "History cleared", true));
                }
                _ => server::forget(),
            }
        }
        _ => {}
    }
    render(ctx, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_start_at_the_title() {
        let page = "---\r\ntitle: Box\r\n---\r\n# Box\r\n> [!TIP]\r\n> Привет 😀\r\n> [!NOTE] more";
        assert_eq!(preview(page), "# Box\n> **Tip**\n> Привет 😀\n> **Note** more");
        assert_eq!(preview("---\nopen"), "---\nopen");
        assert_eq!(preview("> [!]"), "> ****");
        assert!(preview(&"строка\n".repeat(20_000)).len() < 13_000);
    }
}
