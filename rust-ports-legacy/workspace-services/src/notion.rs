use crate::{array, http, required, text, ui, Command, Port};
use serde_json::{json, Value};
use tezbar_extension_sdk::CoreResult;

pub async fn handle(port: &Port, input: &mut Command<'_>) -> CoreResult {
    let prefs = input.prefs();
    let token = required(
        &prefs,
        "notionToken",
        "Notion integration token in extension preferences",
    )?;
    let base = http::api("https://api.notion.com/v1/", "/notion/")?;
    let query = input.query().to_owned();
    let cursor = match input.verb() {
        "next" => input.data().as_str().unwrap_or_default(),
        "first" => "",
        _ => text(input.state, "cursor"),
    }
    .to_owned();
    let mut body = json!({"page_size":50,"filter":{"property":"object","value":"page"},
        "sort":{"direction":"descending","timestamp":"last_edited_time"}});
    if !query.is_empty() {
        body["query"] = json!(query);
    }
    if !cursor.is_empty() {
        body["start_cursor"] = json!(cursor);
    }
    let response = http::send(
        port.client
            .post(http::endpoint(&base, &["search"]))
            .bearer_auth(token)
            .header("Notion-Version", "2022-06-28")
            .json(&body),
    )
    .await?;
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    for page in array(&response["results"])? {
        if page["archived"] == true || page["in_trash"] == true || page["object"] != "page" {
            continue;
        }
        let Some(url) = http::link(text(page, "url")) else {
            continue;
        };
        let title = page["properties"]
            .as_object()
            .and_then(|props| {
                props.values().find_map(|prop| {
                    let direct_title = prop.as_array();
                    let named_title = prop["title"].as_array().filter(|_| prop["type"] == "title");
                    direct_title.or(named_title)
                })
            })
            .map(|parts| {
                parts
                    .iter()
                    .map(|part| text(part, "plain_text"))
                    .collect::<String>()
            })
            .unwrap_or_default();
        let title = if title.is_empty() {
            "Untitled Page"
        } else {
            &title
        };
        let actions = ui::links(&mut view, "Open Page", &url);
        rows.push(view.row(
            title,
            text(page, "last_edited_time").get(..10).unwrap_or(""),
            actions,
        ));
    }
    let next = text(&response, "next_cursor");
    if response["has_more"] == true && !next.is_empty() && next != cursor {
        view.global("Next Page", "next", json!(next));
    }
    if !cursor.is_empty() {
        view.global("First Page", "first", Value::Null);
    }
    input.state["cursor"] = json!(cursor);
    Ok(view.list(
        input.state,
        "Notion Page Search",
        Some(&query),
        rows,
        "No Shared Pages Found",
    ))
}
