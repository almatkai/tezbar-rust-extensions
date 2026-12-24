//! Swift Evolution: every language proposal with its status, people and full text.
use crate::{
    docs::{self, Listing, Step},
    markdown,
};
use chrono::{DateTime, Datelike, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const DATA: &str = "https://download.swift.org/swift-evolution/v1/evolution.json";
const PAGES: &str = "https://github.com/swiftlang/swift-evolution/blob/main/proposals/";
const SOURCES: &str = "https://raw.githubusercontent.com/swiftlang/swift-evolution/main/proposals/";
const WEBSITE: &str = "https://www.swift.org/swift-evolution/";
const LIMIT: usize = 16 * 1024 * 1024;
const STATES: [(&str, &str); 12] = [
    ("All", "All Statuses"),
    ("awaitingReview", "Awaiting Review"),
    ("scheduledForReview", "Scheduled for Review"),
    ("activeReview", "Active Review"),
    ("accepted", "Accepted"),
    ("acceptedWithRevisions", "Accepted with Revisions"),
    ("previewing", "Previewing"),
    ("implemented", "Implemented"),
    ("returnedForRevision", "Returned for Revision"),
    ("deferred", "Deferred"),
    ("rejected", "Rejected"),
    ("withdrawn", "Withdrawn"),
];
/// Key of a group of people or links, with its label for one and for many.
const GROUPS: [(&str, &str, &str); 3] = [
    ("authors", "Author", "Authors"),
    ("managers", "Review Manager", "Review Managers"),
    ("code", "Implementation", "Implementations"),
];

fn state_name(state: &str) -> &str {
    STATES.iter().find(|(id, _)| *id == state).map_or(state, |(_, name)| name)
}

fn color(state: &str) -> &'static str {
    match state {
        "awaitingReview" | "scheduledForReview" | "activeReview" => "orange",
        "accepted" | "acceptedWithRevisions" | "previewing" => "green",
        "implemented" => "blue",
        "returnedForRevision" => "purple",
        _ => "red",
    }
}

fn date(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.as_str()?).ok().map(|date| date.to_utc())
}

/// "June 3 - 17", or both months when the review crosses into another one.
fn period(start: DateTime<Utc>, end: DateTime<Utc>) -> String {
    let same = (start.year(), start.month()) == (end.year(), end.month());
    format!("{} - {}", start.format("%B %-d"), end.format(if same { "%-d" } else { "%B %-d" }))
}

fn people(value: &Value) -> Vec<Value> {
    let person = |p: &Value| json!({"text": ui::clean_line(ui::text(p, "name"), 200), "url": web::safe_link(ui::text(p, "link"))});
    docs::list(value).iter().map(person).filter(|p| p["text"] != "").collect()
}

fn entry(proposal: &Value) -> Option<Value> {
    let (id, link) = (ui::text(proposal, "id"), ui::text(proposal, "link"));
    let is_file = link.ends_with(".md") && !link.contains(['/', '\\', '?', '#']);
    if id.is_empty() || !is_file {
        return None;
    }
    let (status, implementation) = (&proposal["status"], docs::list(&proposal["implementation"]));
    let mut code: Vec<Value> = vec![];
    for item in implementation {
        let [account, repository, kind, number] = ["account", "repository", "type", "id"].map(|key| ui::text(item, key));
        let url = web::safe_link(&format!("https://github.com/{account}/{repository}/{kind}/{number}"));
        if !number.is_empty() && !code.iter().any(|known| known["url"] == json!(url)) {
            code.push(json!({"text": format!("{repository}#{number}"), "url": url}));
        }
    }
    let (state, version) = (ui::text(status, "state"), ui::text(status, "version"));
    let repositories: Vec<&str> = implementation.iter().map(|i| ui::text(i, "repository")).collect();
    Some(json!({
        "id": id,
        "title": ui::clean_line(ui::text(proposal, "title"), 300),
        "text": ui::clean_line(ui::text(proposal, "summary"), 2000),
        "keywords": format!("{id} {} swift {version} {}", state_name(state), repositories.join(" ")),
        "state": state,
        "version": version,
        "start": status["start"],
        "end": status["end"],
        "file": link,
        "authors": people(&proposal["authors"]),
        "managers": people(&proposal["reviewManagers"]),
        "code": code,
    }))
}

async fn proposals() -> Result<Vec<Value>, String> {
    let data = docs::get_json(DATA, LIMIT).await?;
    // The newest proposals come last.
    let found: Vec<Value> = docs::list(&data["proposals"]).iter().rev().filter_map(entry).collect();
    if found.is_empty() {
        return Err("The list of Swift proposals has changed and could not be read".into());
    }
    Ok(found)
}

fn is_new(proposal: &Value, now: DateTime<Utc>) -> bool {
    date(&proposal["start"]).is_some_and(|start| start < now && (now - start).num_days() < 7)
}

fn facts(proposal: &Value) -> Value {
    let node = |kind: &str, props, children| ui::node(&format!("List.Item.Detail.Metadata.{kind}"), props, children);
    let label = |title: &str, text: &str| node("Label", json!({"title": title, "text": text}), vec![]);
    let state = ui::text(proposal, "state");
    let tag = node("TagList.Item", json!({"text": state_name(state), "color": color(state)}), vec![]);
    let mut rows = vec![
        label("ID", ui::text(proposal, "id")),
        label("Title", ui::text(proposal, "title")),
        node("TagList", json!({"title": "Status"}), vec![tag]),
    ];
    if let (Some(start), Some(end)) = (date(&proposal["start"]), date(&proposal["end"])) {
        rows.push(label("Review", &period(start, end)));
    }
    if proposal["version"] != "" {
        rows.push(label("Implemented in", &format!("Swift {}", ui::text(proposal, "version"))));
    }
    for (key, one, many) in GROUPS {
        let items = docs::list(&proposal[key]);
        for (at, item) in items.iter().take(20).enumerate() {
            let title = match at {
                0 if items.len() > 1 => many,
                0 => one,
                _ => "",
            };
            rows.push(match item["url"].as_str() {
                Some(url) => node("Link", json!({"title": title, "text": item["text"], "target": url}), vec![]),
                None => label(title, ui::text(item, "text")),
            });
        }
    }
    ui::node("List.Item.Detail.Metadata", json!({}), rows)
}

/// One proposal, with a side panel or on a single line.
fn row(view: &mut ui::View, proposal: &Value, detail: bool, now: DateTime<Utc>) -> Value {
    let (id, title, file) = (ui::text(proposal, "id"), ui::text(proposal, "title"), ui::text(proposal, "file"));
    let mut actions = vec![
        view.action("Read Proposal", "read", json!({"title": format!("{id} {title}"), "file": file})),
        view.action("Toggle Details", "details", Value::Null),
    ];
    actions.extend(view.link_actions("Open in Browser", "Copy URL", &format!("{PAGES}{file}")));
    let mark = if is_new(proposal, now) { "\u{1f195} " } else { "" };
    if detail {
        let mut side = ui::node(
            "List.Item.Detail",
            json!({"markdown": ui::escape_markdown(ui::text(proposal, "text"))}),
            vec![],
        );
        side["metadata"] = facts(proposal);
        let mut item = ui::list_item(id, &format!("{mark}{title}"), "", None, actions);
        item["children"] = json!([side]);
        return item;
    }
    let mut item = ui::list_item(id, &format!("{mark}{id}"), title, None, actions);
    let mut tags = vec![json!({"tag": state_name(ui::text(proposal, "state"))})];
    if proposal["version"] != "" {
        tags.push(json!({"tag": proposal["version"]}));
    }
    item["props"]["accessories"] = tags.into();
    item
}

async fn show_list(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let wanted = STATES.iter().find(|(id, _)| *id == ui::text(state, "status")).map_or("All", |(id, _)| id);
    let detail = state["compact"] != true;
    let mut view = ui::View::default();
    let mut listing = Listing {
        title: "Swift Evolution",
        placeholder: "Search by name, status, number, Swift version or summary",
        nothing: "No proposals with this status",
        dropdown: Some(view.dropdown("Status", wanted, "status", STATES.into_iter())),
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "proposals", force, proposals()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, WEBSITE),
    };
    listing.warning = loaded.warning;
    let known = docs::list(&loaded.data);
    let rows: Vec<Value> = known.iter().filter(|p| wanted == "All" || p["state"] == wanted).cloned().collect();
    listing.detail = detail && !docs::rank(&rows, ui::text(state, "query")).is_empty();
    let now = Utc::now();
    docs::show_list(view, state, listing, &rows, |view, proposal| row(view, proposal, detail, now))
}

async fn show_proposal(state: &mut Value, force: bool) -> Value {
    let title = ui::text(&state["screen"], "title").to_owned();
    let file = ui::text(&state["screen"], "file").to_owned();
    let page = format!("{PAGES}{file}");
    let text = docs::page(&format!("{SOURCES}{file}"), 4 * 1024 * 1024, force).await;
    let mut view = ui::View::default();
    let mut actions = view.link_actions("Open in Browser", "Copy URL", &page);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let text = match text {
        Ok(text) => {
            actions.push(refresh);
            let base = Url::parse(&page).ok();
            let resolve = |target: &str| web::safe_link(base.as_ref()?.join(target).ok()?.as_str());
            ui::bounded(&markdown::clean(&text, &resolve), 1_500_000)
        }
        Err(reason) => {
            actions.insert(0, refresh);
            docs::failure_text("Could not load the proposal", &reason)
        }
    };
    docs::show_page(view, state, &title, &text, actions, vec![])
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "status" => {
                    state["status"] = docs::chosen(payload).into();
                    state["shown"] = docs::PAGE.into();
                }
                "details" => state["compact"] = (state["compact"] != true).into(),
                "read" => docs::push(state, json!({"page": true, "title": data["title"], "file": data["file"]})),
                _ => return Ok(sdk::unchanged()),
            }
            false
        }
    };
    if state["screen"].is_object() {
        return Ok(show_proposal(state, force).await);
    }
    Ok(show_list(ctx, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        date(&json!(text)).unwrap()
    }

    #[test]
    fn a_proposal_is_read() {
        let code = json!({"account": "apple", "repository": "swift", "type": "pull", "id": "7"});
        let raw = json!({"id": "SE-0001", "link": "0001-a.md", "title": " `A` b\n", "summary": "S",
            "status": {"state": "implemented", "version": "6.0"}, "implementation": [code, code],
            "authors": [{"name": " Ann ", "link": "https://github.com/ann"}, {"name": "Bo", "link": ""}, {"name": ""}]});
        let found = entry(&raw).unwrap();
        assert_eq!((ui::text(&found, "title"), ui::text(&found, "version")), ("`A` b", "6.0"));
        assert_eq!(found["authors"], json!([{"text": "Ann", "url": "https://github.com/ann"}, {"text": "Bo", "url": null}]));
        assert_eq!(found["code"], json!([{"text": "swift#7", "url": "https://github.com/apple/swift/pull/7"}]));
        for query in ["se-0001", "implemented", "swift 6.0"] {
            assert_eq!(docs::rank(std::slice::from_ref(&found), query).len(), 1, "{query}");
        }
        for link in ["../x.md", "a.md?x", "", "a.html"] {
            assert!(entry(&json!({"id": "SE-1", "link": link})).is_none(), "{link}");
        }
        assert!(entry(&json!({"id": "SE-1", "link": "a.md"})).is_some());
    }

    #[test]
    fn reviews_have_a_period() {
        assert_eq!(period(at("2026-06-03T00:00:00Z"), at("2026-06-17T00:00:00Z")), "June 3 - 17");
        assert_eq!(period(at("2026-12-22T00:00:00Z"), at("2027-01-05T00:00:00Z")), "December 22 - January 5");
        let now = at("2026-06-08T00:00:00Z");
        assert!(is_new(&json!({"start": "2026-06-03T00:00:00Z"}), now));
        for start in [json!("2026-05-30T00:00:00Z"), json!("2026-06-09T00:00:00Z"), json!("soon"), Value::Null] {
            assert!(!is_new(&json!({"start": start}), now), "{start}");
        }
    }
}
