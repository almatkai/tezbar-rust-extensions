//! Apple Developer: the search of developer.apple.com, with the pages opened before.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://developer.apple.com";
const SEARCH: &str = "https://devintserv.msc.sbz.apple.com/api/v1/query";
const MOST: usize = 50;
const RECENT: &str = "Recently opened";
const TYPES: [(&str, &str); 5] = [
    ("all", "All"),
    ("general", "General"),
    ("documentation", "Documentation"),
    ("sample_code", "Sample Code"),
    ("video", "Video"),
];

fn first<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key][0].as_str().unwrap_or_default()
}

/// "iOS 13.0+ | Mac Catalyst 13.0+" becomes "iOS, Mac Catalyst".
fn platforms(availability: &str) -> String {
    let names = availability.split('|').map(|part| {
        let words: Vec<&str> =
            part.split_whitespace().take_while(|w| !w.starts_with(|c: char| c.is_ascii_digit())).collect();
        words.join(" ")
    });
    names.filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ")
}

fn entry(result: &Value) -> Option<Value> {
    let data = &result["metadata"];
    let (title, link, kind, subtitle) = match ui::text(data, "metadataKind") {
        "documentation" => {
            let kind = if data["kind"] == "sampleCode" { "sample_code" } else { "documentation" };
            (ui::text(data, "title"), ui::text(data, "permalink"), kind, platforms(ui::text(data, "availability")))
        }
        "developer" => {
            let item = first(data, "itemTypes").to_lowercase();
            if item == "collection" {
                return None;
            }
            let video = matches!(item.as_str(), "session" | "video" | "special event");
            let kind = if video { "video" } else { "general" };
            (first(data, "titles"), first(data, "permalinks"), kind, first(data, "projectNames").to_owned())
        }
        "webPage" | "pdf" => (ui::text(data, "title"), ui::text(data, "sourceURL"), "general", String::new()),
        _ => return None,
    };
    let url = web::safe_link(Url::parse(SITE).ok()?.join(link).ok()?.as_str())?;
    let title = ui::clean_line(title, 300);
    let title = if title.is_empty() { "Untitled".to_owned() } else { title };
    let subtitle = ui::clean_line(&subtitle, 300);
    Some(json!({"title": title, "subtitle": subtitle, "url": url, "type": kind, "section": "Results"}))
}

/// The answer is one JSON event per line. The full results come as pieces of text that belong
/// together; the quick results stand in when those are missing or cut off.
fn parse(body: &str) -> Result<Vec<Value>, String> {
    let (mut quick, mut text, mut understood) = (vec![], String::new(), false);
    for line in body.lines().filter(|line| !line.trim().is_empty()) {
        // A broken line ends the answer; what came before it still counts.
        let Ok(event) = serde_json::from_str::<Value>(line) else { break };
        match ui::text(&event, "kind") {
            "quickSearch" => {
                understood = true;
                quick = docs::list(&event["response"]["results"]).to_vec();
            }
            "search" => {
                understood = true;
                for _ in 0..event["diff"]["removeLast"].as_u64().unwrap_or(0).min(text.len() as u64) {
                    text.pop();
                }
                text.push_str(ui::text(&event["diff"], "append"));
            }
            _ => {}
        }
    }
    if !understood {
        return Err("The search of developer.apple.com sent an unexpected answer".into());
    }
    let full: Value = serde_json::from_str(&text).unwrap_or_default();
    let full = docs::list(&full["results"]);
    let results = if full.is_empty() { &quick } else { full };
    let mut seen = std::collections::HashSet::new();
    let entries = results.iter().filter_map(|r| entry(if r["value"].is_object() { &r["value"] } else { r }));
    Ok(entries.filter(|e| seen.insert(ui::text(e, "url").to_owned())).take(MOST).collect())
}

async fn search(query: &str) -> Result<Vec<Value>, String> {
    let ask = json!({"text": query, "targetResultLocale": "en", "includedResponses": ["quickSearch", "search"]});
    let reply = web::Request::post(format!("{SEARCH}?q={}", docs::encode(query)), ask)
        .header("Accept", "application/jsonl")
        .timeout(15)
        .send()
        .await?;
    if matches!(reply.status, 401 | 403) {
        return Err(format!(
            "The search of developer.apple.com refused the request (HTTP {}). The website still works.",
            reply.status
        ));
    }
    parse(&reply.success()?.text())
}

/// Opened pages that match, then the results of the website.
async fn rows(ctx: &ExtensionContext, query: &str, wanted: &str) -> Result<Vec<Value>, String> {
    let found = search(if query.is_empty() { "SwiftUI" } else { query }).await?;
    let needle = query.to_lowercase();
    let mut rows = docs::recent(ctx).await;
    rows.retain(|entry| ui::text(entry, "title").to_lowercase().contains(&needle));
    rows.iter_mut().for_each(|entry| entry["section"] = RECENT.into());
    rows.extend(found);
    rows.retain(|entry| wanted == "all" || entry["type"] == wanted);
    Ok(rows)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(_) => {}
        Step::Verb(verb, data) => match verb.as_str() {
            "visit" | "copied" => {
                let entry = &data["entry"];
                let reply = if verb == "visit" {
                    ui::open_url(ctx, ui::text(entry, "url")).await?
                } else {
                    ui::copy_text(ctx, ui::text(&data, "text"), "Copied").await?
                };
                docs::save_recent(ctx, entry.clone(), true).await;
                return Ok(reply);
            }
            "forget" => docs::save_recent(ctx, data, false).await,
            "type" => docs::choose(ctx, state, "type", payload).await?,
            _ => return Ok(sdk::unchanged()),
        },
    }
    docs::pause(op).await;
    let query = ui::text(state, "query").to_owned();
    let wanted = docs::choice(ctx, state, "type", "all").await;
    let wanted = TYPES.iter().find(|(id, _)| *id == wanted).map_or("all", |(id, _)| id);
    let found = rows(ctx, &query, wanted).await;
    let mut view = ui::View::default();
    let listing = Listing {
        title: "Apple Developer",
        placeholder: "Search the Apple Developer documentation",
        nothing: "Nothing found",
        dropdown: Some(view.dropdown("Result type", wanted, "type", TYPES.into_iter())),
        ..Listing::default()
    };
    Ok(docs::show_hits(view, state, listing, found, SITE, |view, entry| {
        let (title, url) = (ui::text(entry, "title"), ui::text(entry, "url"));
        let label = TYPES.iter().find(|(id, _)| entry["type"] == *id).map(|(_, label)| *label);
        let markdown = format!("[{}]({url})", title.replace('[', "\\[").replace(']', "\\]"));
        let mut actions = vec![
            view.action("Open in Browser", "visit", json!({"entry": entry})),
            view.action("Copy URL", "copied", json!({"entry": entry, "text": url})),
            view.action("Copy URL in Markdown", "copied", json!({"entry": entry, "text": markdown})),
        ];
        let mut id = url.to_owned();
        if entry["section"] == RECENT {
            actions.push(view.action("Remove from Recent", "forget", entry.clone()));
            // The same page can also be in the results.
            id.insert_str(0, "recent ");
        }
        ui::list_item(&id, title, ui::text(entry, "subtitle"), label, actions)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quick() -> String {
        let page = json!({"metadataKind": "webPage", "title": "Quick", "sourceURL": "https://developer.apple.com/q"});
        json!({"kind": "quickSearch", "response": {"results": [{"metadata": page}]}}).to_string()
    }

    fn piece(remove: u64, append: &str) -> String {
        json!({"kind": "search", "diff": {"removeLast": remove, "append": append}}).to_string()
    }

    #[test]
    fn pieces_of_the_answer_are_joined() {
        let whole = json!({"results": [
            {"value": {"metadata": {"metadataKind": "documentation", "kind": "sampleCode", "title": "Caf\u{e9}",
                "permalink": "/documentation/x", "availability": "iOS 13.0+ | Mac Catalyst 13.0+"}}},
            {"metadata": {"metadataKind": "developer", "itemTypes": ["Session"], "titles": ["Talk"],
                "permalinks": ["https://developer.apple.com/videos/1"], "projectNames": ["WWDC19"]}},
            {"metadata": {"metadataKind": "developer", "itemTypes": ["Collection"], "titles": ["Set"]}},
            {"metadata": {"metadataKind": "new"}}, {}]})
        .to_string();
        let (a, b) = whole.split_at(whole.find('\u{e9}').unwrap());
        let body = [quick(), String::new(), piece(0, &format!("{a}\u{44f}\u{1f642}")), piece(2, b)].join("\n");
        let found = parse(&body).unwrap();
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(
            found[0],
            json!({"title": "Caf\u{e9}", "subtitle": "iOS, Mac Catalyst", "type": "sample_code", "section": "Results",
                "url": "https://developer.apple.com/documentation/x"})
        );
        assert_eq!((&found[1]["type"], &found[1]["subtitle"]), (&json!("video"), &json!("WWDC19")));
    }

    #[test]
    fn quick_results_stand_in_for_a_broken_answer() {
        let cut = [quick(), piece(0, "{\"results\":["), "{\"kind\":".into()].join("\n");
        assert_eq!(parse(&cut).unwrap()[0]["title"], "Quick");
        assert!(parse("").is_err() && parse("<html>").is_err());
        assert!(parse(&piece(99, "")).unwrap().is_empty());
    }
}
