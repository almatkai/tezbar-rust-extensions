//! Forgejo: repositories and unread notifications of the server in the settings.
//!
//! The access token goes only to that server and only in a header.
use crate::kit::{self, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::{self, Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// Rows per request, as in the original.
const PAGE: usize = 20;

/// Value, title, and what the server calls it.
const SORTS: [(&str, &str, &str, &str); 6] = [
    ("most stars", "Most Stars", "stars", "desc"),
    ("fewest stars", "Fewest Stars", "stars", "asc"),
    ("newest", "Newest", "created", "desc"),
    ("oldest", "Oldest", "created", "asc"),
    ("recently updated", "Recently Updated", "updated", "desc"),
    ("least recently updated", "Least Recently Updated", "updated", "asc"),
];
const OWN: [(&str, &str); 2] = [("all", "All"), ("star", "Starred")];

struct Forgejo;

fn repository(value: &Value) -> Option<Value> {
    let name = kit::line(text(value, "full_name"));
    (!name.is_empty()).then(|| {
        json!({
            "id": kit::id(&value["id"]), "name": name, "about": kit::line(text(value, "description")), "url": text(value, "html_url"),
            "avatar": text(value, "avatar_url"), "language": kit::line(text(value, "language")), "stars": value["stars_count"].as_u64().unwrap_or(0),
        })
    })
}

/// `#12` for issues and pull requests, the start of its id for a commit.
fn number(address: &str) -> String {
    let path = address.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let last = path.rsplit_once('/').map_or("", |(_, last)| last);
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        format!("#{last}")
    } else if last.len() >= 40 && last.bytes().all(|b| b.is_ascii_hexdigit()) {
        last.chars().take(10).collect()
    } else {
        String::new()
    }
}

fn notification(value: &Value) -> Option<Value> {
    let (subject, repository) = (&value["subject"], &value["repository"]);
    let title = kit::line(text(subject, "title"));
    (!title.is_empty()).then(|| {
        json!({
            "id": kit::id(&value["id"]), "title": title, "repository": kit::line(text(repository, "full_name")), "avatar": text(repository, "avatar_url"),
            "kind": kit::line(text(subject, "type")), "url": text(subject, "html_url"), "number": number(text(subject, "html_url")), "home": text(repository, "html_url"),
        })
    })
}

fn sort(screen: &Value) -> (&'static str, &'static str, &'static str, &'static str) {
    SORTS.into_iter().find(|(value, ..)| *value == text(screen, "sort")).unwrap_or(SORTS[0])
}

/// Which of the user's repositories: the value of the dropdown.
fn own(screen: &Value) -> &'static str {
    if text(screen, "own") == "star" { "star" } else { "all" }
}

/// Fetches one page into `rows` and says whether there is another one.
async fn fetch(payload: &Value, screen: &mut Value, page: u64) -> Result<(), Fault> {
    let server = net::server(payload, "serverUrl", "Forgejo", "https://codeberg.org")?;
    let how = "Create an access token under Settings, Applications on your Forgejo server and enter it in the extension settings.";
    let token = kit::token(payload, "accessToken", "Access Token", how)?;
    let service = Service { name: "Forgejo", reason: |answer| answer["message"].as_str().map(str::to_owned), secret: token.clone() };
    let (number, size) = (page.to_string(), PAGE.to_string());
    let (path, mut query) = match text(screen, "kind") {
        "search" => {
            let (_, _, by, order) = sort(screen);
            ("/api/v1/repos/search", vec![("q", text(screen, "query").trim()), ("sort", by), ("order", order)])
        }
        "notifications" => ("/api/v1/notifications", vec![("all", "false")]),
        _ if own(screen) == "star" => ("/api/v1/user/starred", vec![]),
        _ => ("/api/v1/user/repos", vec![]),
    };
    query.extend([("limit", size.as_str()), ("page", number.as_str())]);
    let path = net::address(path, &query);
    let reply = service.ask(|| net::at(&server, reqwest::Method::GET, &path).header("Authorization", format!("token {token}"))).await?;
    let last = reply.header("link").is_some_and(|link| !link.contains("rel=\"next\""));
    let answer = service.judge(&reply)?;
    let list = if text(screen, "kind") == "search" { &answer["data"] } else { &answer };
    let list = list.as_array().ok_or_else(|| service.strange())?;
    let read = if text(screen, "kind") == "notifications" { notification } else { repository };
    let mut rows: Vec<Value> = if page > 1 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
    for row in list.iter().take(200).filter_map(read) {
        // A list that changes in between can show a row on two pages.
        if !rows.iter().any(|other| other["id"] == row["id"]) {
            rows.push(row);
        }
    }
    screen["next"] = if last || list.len() < PAGE { Value::Null } else { json!(page.saturating_add(1)) };
    screen["rows"] = Value::Array(rows);
    Ok(())
}

fn repositories(screen: &Value, view: &mut View) -> Page {
    let search = text(screen, "kind") == "search";
    let (rows, more) = if search { kit::chosen(screen, |_| true) } else { kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "about"))) };
    let again = kit::refresh(view);
    let mut items = vec![];
    for row in rows {
        let url = text(row, "url");
        let actions = vec![view.action("Open in Browser", "open", url), kit::copy(view, "Copy to Clipboard", url, "Address copied"), again.clone()];
        let stars = row["stars"].as_u64().unwrap_or(0);
        items.push(
            Row {
                id: text(row, "id"),
                title: text(row, "name"),
                subtitle: text(row, "about"),
                icon: kit::picture(text(row, "avatar"), "▤"),
                accessories: vec![kit::note(text(row, "language")), kit::note(format!("★ {stars}"))],
                actions,
            }
            .build(),
        );
    }
    let mut help = vec![again];
    if !screen["next"].is_null() {
        help.insert(0, view.action("Search Further Pages", "more", Value::Null));
    }
    let hint = if search { "Try another name." } else { "Nothing here matches. Look at the choice beside the search field, too." };
    let items = kit::rows_or(items, "No Repositories Found", hint, &help);
    Page::new(if search { "Search Repositories" } else { "My Repositories" }, kit::list(items, kit::searched("Search repositories…", screen, more)))
}

fn notifications(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| format!("{} {} {}", text(row, "title"), text(row, "repository"), text(row, "number")));
    let again = kit::refresh(view);
    let mut items = vec![];
    for row in rows {
        let mut actions = vec![];
        for (title, field) in [("Open in Browser", "url"), ("Open Source Repository", "home")] {
            // A repository that was handed over has no page of its own in the notification.
            if !text(row, field).is_empty() {
                actions.push(view.action(title, "open", text(row, field)));
            }
        }
        actions.push(again.clone());
        items.push(
            Row {
                id: text(row, "id"),
                title: text(row, "title"),
                subtitle: text(row, "repository"),
                icon: kit::picture(text(row, "avatar"), "▤"),
                accessories: vec![kit::note(text(row, "kind")), kit::note(text(row, "number"))],
                actions,
            }
            .build(),
        );
    }
    let items = kit::rows_or(items, "No Unread Notifications", "Nothing new, or nothing that matches the search.", &[again]);
    Page::new("Unread Notifications", kit::list(items, kit::searched("Search notifications…", screen, more)))
}

impl App for Forgejo {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "repo-search" => json!({"kind": "search", "server": true}),
            "notifications" => json!({"kind": "notifications", "local": true}),
            _ => json!({"kind": "own", "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        for (kind, field) in [("search", "sort"), ("own", "own")] {
            if text(screen, "kind") == kind && screen[field].is_null() {
                screen[field] = json!(kit::remembered(ctx, field).await.unwrap_or_default());
            }
        }
        fetch(payload, screen, 1).await
    }

    async fn more(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let page = screen["next"].as_u64().unwrap_or(1);
        fetch(payload, screen, page).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "notifications" { notifications(screen, view) } else { repositories(screen, view) }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let (tooltip, key, selected, options) = match text(screen, "kind") {
            "search" => ("Sort Repositories", "sort", sort(screen).0, SORTS.iter().map(|(value, title, ..)| ((*value).to_owned(), (*title).to_owned())).collect()),
            "own" => ("Which Repositories", "own", own(screen), kit::options(&OWN)),
            _ => return None,
        };
        Some(Choice { tooltip, key, selected, reload: true, keep: Some(key) }.build(view, &options))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Forgejo, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_are_numbered_by_their_address() {
        assert_eq!(number("https://a.example/u/r/issues/12"), "#12");
        assert_eq!(number("https://a.example/u/r/pulls/7#issuecomment-99"), "#7");
        assert_eq!(number(&format!("https://a.example/u/r/commit/{}", "ab".repeat(20))), "ababababab");
        assert_eq!([number("https://a.example/u/r"), number(""), number("x")], ["", "", ""]);
    }

    #[test]
    fn odd_rows_are_left_out() {
        assert_eq!(repository(&json!({"id": 5, "full_name": "a/b\u{202e}", "stars_count": -1})).unwrap()["name"], "a/b");
        for odd in [json!(null), json!([]), json!("x"), json!({"full_name": 5})] {
            assert!(repository(&odd).is_none() && notification(&odd).is_none(), "{odd}");
        }
        assert_eq!(notification(&json!({"id": 1, "subject": {"title": "T"}, "repository": null})).unwrap()["repository"], "");
    }

    #[test]
    fn a_choice_that_is_gone_falls_back() {
        assert_eq!(sort(&json!({"sort": "Least recently updated"})).0, "most stars");
        assert_eq!(sort(&json!({"sort": "least recently updated"})).3, "asc");
        assert_eq!(own(&json!({"own": 5})), "all");
    }
}
