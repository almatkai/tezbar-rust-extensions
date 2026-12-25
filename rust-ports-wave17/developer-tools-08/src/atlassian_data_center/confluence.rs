//! Search of pages, people and spaces.
use super::api::{self, Site};
use super::query::{self, Language};
use super::{age, filter, heading, page_size, panel, panel_action, pause, stamp};
use crate::kit::{self, array, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, ExtensionContext};
use tezbar_port_kit::ui;

const HELP: &str = "https://developer.atlassian.com/server/confluence/rest/v1010/intro/#advanced-searching-using-cql";

pub async fn me(payload: &Value) -> Option<String> {
    let me = Site::confluence(payload).ok()?.get("/rest/api/user/current", &[]).await.ok()?;
    me["username"].as_str().filter(|name| !name.is_empty()).map(str::to_owned)
}

/// The query for what is typed and chosen, and the title of its results.
fn ask(screen: &Value, size: u64, filter: &query::Filter) -> (String, &'static str) {
    let input = text(screen, "query").trim();
    let complete = query::is_complete(input, Language::Cql);
    let cql = |filter: &query::Filter, words: &dyn Fn(&str, bool) -> String| query::build(input, filter, size, Language::Cql, words);
    match text(screen, "kind") {
        "people" => {
            let words = |words: &str, _: bool| format!("user.fullname ~ \"{words}\" AND type = user");
            (cql(&query::SPACES[0], &words), "Results")
        }
        "spaces" => {
            let idle = input.is_empty() && !filter.alone;
            let words = |words: &str, _: bool| format!("type = space AND space.title ~ \"{words}\"");
            (if idle { String::new() } else { cql(filter, &words) }, "Results")
        }
        _ => {
            let words = |words: &str, full: bool| format!("{} ~ \"{words}\"", if full { "text" } else { "title" });
            let all = filter.value == query::ALL;
            // Without words and without a filter, show what changed in the last days.
            let filter = if input.is_empty() && all { query::chosen(&query::CONTENTS, "updated_recently") } else { filter };
            let idle = input.chars().count() < 2 && !filter.alone && !all;
            let title = if filter.alone && !complete { filter.title } else { "Results" };
            (if idle { String::new() } else { cql(filter, &words) }, title)
        }
    }
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let site = Site::confluence(payload)?;
    let choices: &[query::Filter] = if screen["kind"] == "contents" { &query::CONTENTS } else { &query::SPACES };
    let filter = filter(ctx, screen, choices).await;
    let (cql, title) = ask(screen, page_size(payload), filter);
    pause(screen, &cql).await;
    for (field, value) in [("asked", json!(cql)), ("title", json!(title)), ("rows", json!([])), ("total", json!(0)), ("next", Value::Null)] {
        screen[field] = value;
    }
    if cql.is_empty() {
        return Ok(());
    }
    if screen["kind"] == "people" && screen["me"].is_null() {
        // Only for the mark at the user's own name.
        screen["me"] = site.get("/rest/api/user/current", &[]).await.map_or(json!(""), |me| json!(user_key(&me)));
    }
    fetch(payload, screen, 0).await
}

fn user_key(user: &Value) -> &str {
    // An anonymous user may have no key.
    user["userKey"].as_str().or(user["username"].as_str()).unwrap_or_default()
}

/// Adds the results from `start` on.
pub async fn fetch(payload: &Value, screen: &mut Value, start: u64) -> Result<(), Fault> {
    let site = Site::confluence(payload)?;
    let size = page_size(payload);
    let (path, expand) = match text(screen, "kind") {
        "people" => ("/rest/api/search", "user,user.status"),
        "spaces" => ("/rest/api/search", "space,space.description.plain,space.icon,space.metadata.labels"),
        _ => ("/rest/api/content/search", "space,history.createdBy,history.lastUpdated,metadata.currentuser.favourited"),
    };
    let query = [("cql", text(screen, "asked").to_owned()), ("start", start.to_string()), ("limit", size.to_string()), ("expand", expand.to_owned())];
    let answer = site.get(path, &query).await?;
    let found = api::rows(&answer, "results")?;
    let rows: Vec<Value> = match text(screen, "kind") {
        "people" => found.iter().filter(|row| row["user"].is_object()).map(|row| person(&site, row)).collect(),
        "spaces" => found.iter().filter(|row| row["space"].is_object()).map(|row| space(&site, &row["space"])).collect(),
        _ => found.iter().map(|row| content(&site, row)).collect(),
    };
    api::append(&mut screen["rows"], rows, "id");
    if start == 0 {
        screen["total"] = json!(answer["totalCount"].as_u64().or(answer["totalSize"].as_u64()));
    }
    screen["next"] = if answer["_links"]["next"].is_string() && !found.is_empty() { json!(start + size) } else { Value::Null };
    Ok(())
}

fn content(site: &Site, row: &Value) -> Value {
    let (id, history) = (api::id(&row["id"]), &row["history"]);
    let own = matches!(text(row, "type"), "page" | "blogpost");
    let star = &row["metadata"]["currentuser"]["favourited"];
    json!({
        "id": id,
        "title": row["title"],
        "type": row["type"],
        "space": row["space"]["name"],
        "url": site.link(text(&row["_links"], "webui")),
        "edit": if own { site.link(&format!("/pages/editpage.action?pageId={}", encode_component(&id))) } else { String::new() },
        "home": site.link(text(&row["space"]["_links"], "webui")),
        "own": own,
        "star": star["isFavourite"] == true,
        "starred": star["favouritedDate"],
        "created": history["createdDate"],
        "creator": history["createdBy"]["displayName"],
        "updated": history["lastUpdated"]["when"],
        "updater": history["lastUpdated"]["by"]["displayName"],
    })
}

fn person(site: &Site, row: &Value) -> Value {
    let user = &row["user"];
    json!({"id": user_key(user), "title": user["displayName"], "name": user["username"], "status": user["status"], "url": site.link(text(row, "url"))})
}

fn space(site: &Site, space: &Value) -> Value {
    let labels = array(&space["metadata"]["labels"]["results"]);
    json!({
        "id": space["key"],
        "title": space["name"],
        "about": ui::clean_line(text(&space["description"]["plain"], "value"), 500),
        "type": space["type"],
        "star": labels.iter().any(|label| label["prefix"] == "my" && label["name"] == "favourite"),
        "url": site.link(text(&space["_links"], "webui")),
    })
}

/// Marks a page as a favourite, or takes the mark away.
pub async fn star(payload: &Value, screen: &mut Value, data: &Value) -> Result<After, Fault> {
    let (id, on) = (text(data, "id"), data["on"] == true);
    let path = format!("/rest/experimental/relation/user/current/favourite/toContent/{}", encode_component(id));
    Site::confluence(payload)?.change(if on { Method::PUT } else { Method::DELETE }, &path, None, false).await?;
    if let Some(row) = screen["rows"].as_array_mut().and_then(|rows| rows.iter_mut().find(|row| row["id"] == id)) {
        row["star"] = json!(on);
        row["starred"] = if on { json!(kit::now()) } else { Value::Null };
    }
    Ok(After::Said(if on { "Added to Favourites" } else { "Removed from Favourites" }.into(), text(data, "title").into()))
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().into_iter().flat_map(char::to_uppercase).chain(chars).collect()
}

fn content_row(screen: &Value, row: &Value, view: &mut View) -> Value {
    let (label, sign) = match text(row, "type") {
        "page" => ("Page", "▤"),
        "blogpost" => ("Blog Post", "❝"),
        "comment" => ("Comment", "✎"),
        "attachment" => ("Attachment", "⎙"),
        _ => ("Content", "▢"),
    };
    let mut actions = links(view, row);
    if row["own"] == true {
        let on = row["star"] != true;
        actions.push(view.action(if on { "Add to Favourites" } else { "Remove from Favourites" }, "star", json!({"id": row["id"], "on": on, "title": row["title"]})));
        kit::key(view, "f");
    }
    let (space, home) = (text(row, "space"), text(row, "home"));
    if !home.is_empty() {
        let title = if space.is_empty() { "Open Space Homepage".to_owned() } else { format!("Open Space Homepage ({})", ui::clean_line(space, 60)) };
        actions.push(view.action(&title, "open", home));
    }
    let star = if row["star"] == true { "★" } else { "" };
    finish(view, screen, &mut actions);
    let accessories = vec![kit::note(star), age(if row["updated"].is_null() { &row["created"] } else { &row["updated"] })];
    let mut item = Row { id: text(row, "id"), title: text(row, "title"), subtitle: space, icon: kit::glyph(sign, "blue"), accessories, actions }.build();
    let by = |time: &str, who: &str| [stamp(&row[time]), text(row, who).to_owned()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" by ");
    let changed = if row["updated"] == row["created"] { String::new() } else { by("updated", "updater") };
    panel(screen, &mut item, text(row, "title"), &[("Type", label.into()), ("Space", space.into()), ("Created", by("created", "creator")), ("Updated", changed), ("Favourite Since", stamp(&row["starred"]))]);
    item
}

/// Open, edit and copy.
fn links(view: &mut View, row: &Value) -> Vec<String> {
    let mut actions = vec![];
    if !text(row, "url").is_empty() {
        actions.push(view.action("Open in Browser", "open", text(row, "url")));
    }
    if !text(row, "edit").is_empty() {
        actions.push(view.action("Edit in Browser", "open", text(row, "edit")));
        kit::key(view, "e");
    }
    if !text(row, "url").is_empty() {
        actions.push(kit::copy(view, "Copy Link", text(row, "url"), "Link Copied"));
    }
    actions
}

fn finish(view: &mut View, screen: &Value, actions: &mut Vec<String>) {
    if screen["kind"] != "people" {
        actions.push(view.action("Copy CQL", "copy-cql", Value::Null));
    }
    actions.push(panel_action(view, screen));
    actions.push(kit::refresh(view));
}

fn person_row(screen: &Value, row: &Value, view: &mut View) -> Value {
    let (id, name, status) = (text(row, "id"), text(row, "name"), text(row, "status"));
    let mut actions = links(view, row);
    if !id.is_empty() {
        actions.push(kit::copy(view, "Copy User Key", id, "User Key Copied"));
    }
    finish(view, screen, &mut actions);
    let status = if status == "current" { String::new() } else { capital(status) };
    let you = !id.is_empty() && screen["me"] == id;
    let accessories = vec![kit::note(status.clone()), kit::note(if you { "You" } else { "" })];
    let mut item = Row { id, title: text(row, "title"), subtitle: name, icon: kit::glyph("☺", "blue"), accessories, actions }.build();
    panel(screen, &mut item, text(row, "title"), &[("Username", name.into()), ("User Key", id.into()), ("Status", status)]);
    item
}

fn space_row(screen: &Value, row: &Value, view: &mut View) -> Value {
    let (id, about) = (text(row, "id"), text(row, "about"));
    let kind = match text(row, "type") {
        "personal" => "Personal Space",
        "global" => "Global Space",
        "favourite" => "Favourite",
        other => other,
    };
    let mut actions = links(view, row);
    actions.push(kit::copy(view, "Copy Space Key", id, "Space Key Copied"));
    finish(view, screen, &mut actions);
    let accessories = vec![kit::note(if row["star"] == true { "★" } else { "" }), kit::note(kind)];
    let mut item = Row { id, title: text(row, "title"), subtitle: if about.is_empty() { id } else { about }, icon: kit::glyph("▥", "blue"), accessories, actions }.build();
    panel(screen, &mut item, text(row, "title"), &[("Key", id.into()), ("Type", kind.into()), ("Description", about.into())]);
    item
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    type Draw = fn(&Value, &Value, &mut View) -> Value;
    let (title, placeholder, hint, row): (_, _, _, Draw) = match text(screen, "kind") {
        "people" => ("Search Users", "Search by name", "Type a part of the name.", person_row),
        "spaces" => ("Search Spaces", "Search by name", "Type a part of the name, or a query in CQL.", space_row),
        _ => ("Search Contents", "Search by title", "Type at least two characters of the title, or a query in CQL.", content_row),
    };
    let rows: Vec<Value> = array(&screen["rows"]).iter().map(|found| row(screen, found, view)).collect();
    let details = screen["panel"] == true && !rows.is_empty();
    let children = if !rows.is_empty() {
        vec![ui::section(&heading(text(screen, "title"), screen), rows)]
    } else if text(screen, "asked").is_empty() {
        vec![ui::empty("List.EmptyView", title, hint, &[])]
    } else {
        let actions = [view.action("Open CQL Documentation", "open", HELP), view.action("Copy CQL", "copy-cql", Value::Null), kit::refresh(view)];
        vec![ui::empty("List.EmptyView", "No Results", "Try other words or another filter. If you typed a query, check its CQL.", &actions)]
    };
    let mut props = kit::searched(placeholder, screen, !screen["next"].is_null());
    props["isShowingDetail"] = json!(details);
    Page::new(title, kit::list(children, props))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cql(kind: &str, input: &str, filter: &str) -> String {
        let choices: &[query::Filter] = if kind == "contents" { &query::CONTENTS } else { &query::SPACES };
        ask(&json!({"kind": kind, "query": input}), 20, query::chosen(choices, filter)).0
    }

    #[test]
    fn nothing_is_asked_without_words_unless_the_filter_stands_alone() {
        assert_eq!(cql("people", " ", query::ALL), "");
        assert_eq!([cql("spaces", "", query::ALL), cql("spaces", "", "personal_spaces")], ["", ""]);
        assert!(cql("spaces", "", "favourite_spaces").starts_with("type = space AND space.type = favourite ORDER BY"));
        assert_eq!(cql("contents", "a", "content_type_page"), "");
        assert!(cql("contents", "a", query::ALL).starts_with("title ~ \"a\" "));
        assert!(cql("contents", "", query::ALL).starts_with("(type in (page, blogpost, comment)) AND "));
    }

    #[test]
    fn odd_answers_still_make_rows() {
        let site = Site::confluence(&json!({"preferences": {"confluenceBaseUrl": "https://c.example.com", "confluencePAT": "t"}})).ok().unwrap();
        let screen = json!({"kind": "contents", "panel": true});
        for odd in [json!({}), json!({"id": 5, "title": null, "history": "x", "space": []}), json!({"title": "\u{1F680}".repeat(900)})] {
            content_row(&screen, &content(&site, &odd), &mut View::default());
            person_row(&screen, &person(&site, &json!({"user": odd})), &mut View::default());
            space_row(&screen, &space(&site, &odd), &mut View::default());
        }
        assert_eq!(capital("deactivated"), "Deactivated");
        assert_eq!(capital(""), "");
    }
}
