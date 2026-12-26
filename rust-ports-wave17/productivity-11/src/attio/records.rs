//! The records of an object: people, companies, deals, or an object of the workspace.
use super::api::{self, Client, PAGE};
use super::export;
use super::value::{self, Names};
use crate::kit::{self, array, text, After, Fault, Page, Row, View};
use crate::net::part;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const PINS: &str = "pins";
/// How many names of linked records are looked up for one page.
const LOOKUPS: usize = 25;

/// The orders that Attio offers for an object: title, attribute, direction.
fn orders(slug: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    match slug {
        "companies" => &[("Last Interaction", "last_interaction", "desc"), ("Connection Strength", "strongest_connection_strength", "desc"), ("Alphabetical", "name", "asc"), ("Date Added", "created_at", "desc")],
        "people" => &[
            ("Connection Strength", "strongest_connection_strength", "desc"),
            ("Last Email Interaction", "last_email_interaction", "desc"),
            ("Last Calendar Interaction", "last_calendar_interaction", "desc"),
            ("Alphabetical", "name", "asc"),
            ("Date Added", "created_at", "desc"),
        ],
        "deals" => &[("Date Added", "created_at", "desc"), ("Deal Value", "value", "desc"), ("Alphabetical", "name", "asc")],
        _ => &[],
    }
}

pub fn icon(slug: &str) -> Value {
    kit::glyph(match slug {
        "people" | "users" => "👤",
        "companies" => "🏢",
        "deals" => "💰",
        "workspaces" => "🗂️",
        _ => "📄",
    })
}

/// How an object is called.
pub fn object(raw: &Value) -> Value {
    let slug = text(raw, "api_slug");
    let word = |name: &str| Some(kit::line(text(raw, name))).filter(|word| !word.is_empty());
    let (singular, plural) = (word("singular_noun"), word("plural_noun"));
    json!({"slug": slug, "singular": singular.clone().unwrap_or_else(|| "Record".into()), "plural": plural.or(singular).unwrap_or_else(|| kit::line(slug))})
}

/// The object with this name, if the workspace uses it.
pub async fn find_object(client: &Client, slug: &str) -> Result<Value, Fault> {
    let objects = client.objects().await?;
    objects.iter().find(|one| text(one, "api_slug") == slug).map(object).ok_or_else(|| {
        let name = slug.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default() + slug.get(1..).unwrap_or_default();
        Fault::titled(&format!("{name} Is Not Enabled"), "This workspace does not use this object. An admin can enable it in the settings of Attio.")
    })
}

async fn pins(ctx: &ExtensionContext, client: &Client, slug: &str) -> Vec<Value> {
    // Without the list of pins nothing is shown as pinned; the records are all there.
    let kept = sdk::read_store(ctx, PINS).await.unwrap_or_default();
    array(&kept[text(&client.account, "workspace_id")][slug]).to_vec()
}

async fn page(client: &Client, screen: &Value, start: usize) -> Result<Vec<Value>, Fault> {
    let slug = text(screen, "slug");
    let chosen = orders(slug).iter().find(|(title, ..)| *title == text(screen, "sort"));
    let (attribute, direction) = chosen.map_or(("created_at", "desc"), |(_, attribute, direction)| (attribute, direction));
    let mut body = json!({"limit": PAGE, "offset": start, "sorts": [{"direction": direction, "attribute": attribute}]});
    let mut filter = Map::new();
    if let Some(stage) = screen["stage"].as_str().filter(|stage| !stage.is_empty()) {
        filter.insert("stage".into(), json!(stage));
    }
    if let Some(id) = screen["owner"]["id"].as_str() {
        filter.insert("owner".into(), json!({"referenced_actor_id": id}));
    }
    if !filter.is_empty() {
        body["filter"] = Value::Object(filter);
    }
    client.query(&format!("objects/{}/records/query", part(slug)), body).await
}

/// Search in the names of records; the best 25.
pub async fn search(client: &Client, query: &str, objects: &[&str]) -> Result<Vec<Value>, Fault> {
    if query.trim().is_empty() || objects.is_empty() {
        return Ok(vec![]);
    }
    let body = json!({"query": query.trim(), "objects": objects, "request_as": {"type": "workspace"}, "limit": 25});
    let hits = client.query("objects/records/search", body).await?;
    let hit = |one: &Value| json!({"id": one["id"]["record_id"], "hit": kit::line(text(one, "record_text")), "image": one["record_image"], "object": one["object_slug"]});
    Ok(hits.iter().map(hit).filter(|one| !text(one, "id").is_empty()).collect())
}

/// Finds out the names of records that the ones on screen point to.
async fn name_links(client: &Arc<Client>, screen: &mut Value, records: &[Value]) {
    let mut titles = screen["titles"].as_object().cloned().unwrap_or_default();
    let mut wanted: Vec<(String, String)> = vec![];
    for link in records.iter().flat_map(value::links) {
        if !titles.contains_key(&link.1) && !wanted.contains(&link) {
            wanted.push(link);
        }
    }
    let ask = |(object, id): (String, String)| {
        let client = client.clone();
        async move {
            let record = client.record(&object, &id).await.ok()?;
            let name = value::title(&record, &object);
            (name != value::short(&id)).then_some((id, name))
        }
    };
    let found = kit::side_by_side(wanted.into_iter().take(LOOKUPS).map(ask).collect(), 5).await;
    titles.extend(found.into_iter().flatten().flatten().map(|(id, name)| (id, json!(name))));
    screen["titles"] = Value::Object(titles);
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let client = Arc::new(Client::open(payload, api::RECORDS).await?);
    let slug = text(screen, "slug").to_owned();
    screen["object"] = find_object(&client, &slug).await?;
    let one = screen["kind"] == "record";
    let query = text(screen, "query").to_owned();
    let deals = slug == "deals" && !one;
    if !one && screen["sort"].is_null() {
        screen["sort"] = json!(kit::remembered(ctx, &format!("attio-sort-{slug}")).await.unwrap_or_default());
        screen["panel"] = json!(kit::remembered(ctx, "attio-panel").await.as_deref() != Some("off"));
        screen["stage"] = json!(if deals { kit::remembered(ctx, "attio-stage").await.unwrap_or_default() } else { String::new() });
    }
    let stages = async { if deals { client.choices(&slug, "stage", "status").await.unwrap_or_default() } else { vec![] } };
    let (attributes, members, pins, stages) = tokio::join!(client.attributes(&slug), client.members(), pins(ctx, &client, &slug), stages);
    if !stages.iter().any(|stage| stage == text(screen, "stage")) {
        // A stage that is gone would hide every deal.
        screen["stage"] = json!("");
    }
    screen["attributes"] = json!(attributes?);
    screen["members"] = json!(members?);
    screen["pins"] = json!(pins);
    screen["stages"] = json!(stages);
    screen["may"] = json!(client.may(api::CHANGE_RECORDS));
    let rows: Vec<Value> = if one {
        vec![client.record(&slug, text(screen, "id")).await?]
    } else if query.trim().is_empty() {
        let found = page(&client, screen, 0).await?;
        screen["next"] = if found.len() < PAGE { Value::Null } else { json!(PAGE) };
        found.iter().filter_map(api::slim).collect()
    } else {
        screen["next"] = Value::Null;
        search(&client, &query, &[&slug]).await?
    };
    name_links(&client, screen, &rows).await;
    screen["rows"] = json!(rows);
    Ok(())
}

pub async fn more(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let client = Arc::new(Client::open(payload, api::RECORDS).await?);
    let start = screen["next"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(Fault::unknown)?;
    let found = page(&client, screen, start).await?;
    screen["next"] = if found.len() < PAGE { Value::Null } else { json!(start + PAGE) };
    let mut rows = array(&screen["rows"]).to_vec();
    let new: Vec<Value> = found.iter().filter_map(api::slim).filter(|record| !rows.iter().any(|known| known["id"] == record["id"])).collect();
    name_links(&client, screen, &new).await;
    rows.extend(new);
    screen["rows"] = json!(rows);
    Ok(())
}

/// The dropdown with the stages of deals.
pub fn menu(screen: &Value, view: &mut View) -> Option<Value> {
    let stages = array(&screen["stages"]);
    if stages.is_empty() || screen["kind"] != "records" {
        return None;
    }
    let mut options = kit::options(&[("", "All Stages")]);
    options.extend(stages.iter().filter_map(Value::as_str).map(|stage| (stage.to_owned(), kit::line(stage))));
    Some(kit::Choice { tooltip: "Filter by Deal Stage", key: "stage", selected: text(screen, "stage"), reload: true, keep: Some("attio-stage") }.build(view, &options))
}

/// The panel beside a record: every filled attribute in the order of the object.
fn facts(record: &Value, screen: &Value, names: &Names, most: usize) -> Vec<(String, String)> {
    let filled = array(&screen["attributes"]).iter().filter(|one| !array(&record["values"][text(one, "slug")]).is_empty());
    filled.take(most).map(|one| kit::fact(text(one, "title"), value::all(&record["values"][text(one, "slug")], names))).collect()
}

fn owner(record: &Value) -> Option<&str> {
    array(&record["values"]["owner"]).iter().map(|value| text(value, "referenced_actor_id")).find(|id| !id.is_empty())
}

fn pin_action(id: &str, screen: &Value, view: &mut View) -> String {
    let pinned = array(&screen["pins"]).iter().any(|pin| pin == id);
    let action = view.action(if pinned { "Unpin Record" } else { "Pin Record" }, "pin", id);
    kit::key(view, "p");
    action
}

/// The actions of one record.
fn actions(record: &Value, screen: &Value, names: &Names, view: &mut View) -> Vec<String> {
    let (slug, id, url) = (text(screen, "slug"), text(record, "id"), text(record, "url"));
    let singular = text(&screen["object"], "singular");
    let title = value::title(record, slug);
    let mut ids = vec![];
    if !url.is_empty() {
        ids.push(view.action("Open in Attio", "open", url));
    }
    let links = value::links(record);
    let push = |object: &str, id: &str| json!({"kind": "record", "slug": object, "id": id});
    if slug == "people" {
        let own = array(&record["values"]["company"]).iter().find(|value| value["target_object"] == "companies").map(|value| text(value, "target_record_id"));
        if let Some(company) = own.or_else(|| links.iter().find(|(object, _)| object == "companies").map(|(_, id)| id.as_str())) {
            ids.push(view.action("Open Company", "push", push("companies", company)));
        }
    }
    ids.push(pin_action(id, screen, view));
    if screen["may"] == true {
        ids.push(view.action(&format!("Edit {singular}"), "push", json!({"kind": "form", "slug": slug, "id": id})));
        kit::key(view, "e");
    }
    if title != value::short(id) {
        ids.push(kit::copy(view, "Copy Name", &title, "Name Copied"));
    }
    let mut values = record["values"].as_object().into_iter().flatten().flat_map(|(_, list)| array(list));
    if let Some(mail) = values.find(|value| value["attribute_type"] == "email-address").map(|value| text(value, "email_address")) {
        ids.push(kit::copy(view, "Copy Email Address", mail, "Email Address Copied"));
    }
    if !url.is_empty() {
        ids.push(kit::copy(view, "Copy Record URL", url, "Record URL Copied"));
    }
    for (object, noun) in [("people", "Person"), ("companies", "Company")] {
        if object == "companies" && slug == "companies" {
            continue;
        }
        for (_, id) in links.iter().filter(|(linked, _)| linked == object).take(8) {
            let name = names.records.get(id).cloned().unwrap_or_else(|| value::short(id));
            ids.push(view.action(&format!("View {noun}: {name}"), "push", push(object, id)));
        }
    }
    if slug == "deals" && screen["kind"] == "records" && screen["owner"].is_null() {
        if let Some(id) = owner(record) {
            ids.push(view.action("Show Only This Owner's Deals", "owner", json!({"id": id, "name": names.member(id)})));
        }
    }
    if screen["may"] == true {
        ids.push(kit::danger(view, &format!("Delete {singular}…"), "delete", json!({"id": id, "title": title})));
    }
    ids
}

/// The actions that are the same for every row.
fn shared(screen: &Value, view: &mut View) -> Vec<String> {
    let slug = text(screen, "slug");
    let mut ids = vec![];
    if screen["may"] == true {
        ids.push(view.action(&format!("New {}", text(&screen["object"], "singular")), "push", json!({"kind": "form", "slug": slug})));
        kit::key(view, "n");
    }
    if text(screen, "query").trim().is_empty() {
        if screen["owner"].is_object() {
            ids.push(view.action("Show All Deals", "owner", Value::Null));
        }
        ids.push(view.action("Toggle Sidebar", "panel", Value::Null));
        kit::key(view, "d");
        for (title, ..) in orders(slug) {
            let mark = if text(screen, "sort") == *title { " ✓" } else { "" };
            ids.push(view.action(&format!("Sort by {title}{mark}"), "sort", *title));
        }
        ids.extend(export::actions(screen, view));
    }
    ids.push(kit::refresh(view));
    ids
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (slug, object) = (text(screen, "slug"), &screen["object"]);
    let names = Names::of(screen);
    let rows = array(&screen["rows"]);
    if screen["kind"] == "record" {
        let Some(record) = rows.first() else { return Page::new("Record", kit::detail("This record is gone.", &[], vec![kit::refresh(view)])) };
        let title = value::title(record, slug);
        let mut ids = actions(record, screen, &names, view);
        ids.push(kit::refresh(view));
        let under = value::subtitle(record, slug);
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&title), kit::prose(&under));
        return Page::new(title, kit::detail(&markdown, &facts(record, screen, &names, 200), ids));
    }
    let shared = shared(screen, view);
    let searching = !text(screen, "query").trim().is_empty();
    let plural = text(object, "plural");
    let panel = screen["panel"] == true && !searching && !rows.is_empty();
    // All panels together have to stay below the size limit of a view.
    let most = (9000 / rows.len().max(1)).clamp(10, 60);
    let mut build = |record: &Value| {
        let id = text(record, "id");
        if searching {
            let picture = record["image"].as_str().filter(|link| link.starts_with("https://"));
            let mut ids = vec![view.action("Show Record", "push", json!({"kind": "record", "slug": slug, "id": id})), pin_action(id, screen, view)];
            ids.extend(shared.iter().cloned());
            return Row { id, title: text(record, "hit"), icon: picture.map_or_else(|| icon(slug), |link| json!({"source": link})), actions: ids, ..Row::default() }.build();
        }
        let mut ids = actions(record, screen, &names, view);
        ids.extend(shared.iter().cloned());
        let under = value::subtitle(record, slug);
        let mut row = Row { id, title: &value::title(record, slug), subtitle: if panel { "" } else { &under }, icon: icon(slug), actions: ids, ..Row::default() }.build();
        if panel {
            kit::aside(&mut row, "", &facts(record, screen, &names, most));
        }
        row
    };
    let pinned = |record: &&Value| !searching && array(&screen["pins"]).contains(&record["id"]);
    let first: Vec<Value> = rows.iter().filter(pinned).map(&mut build).collect();
    let rest: Vec<Value> = rows.iter().filter(|record| !pinned(record)).map(&mut build).collect();
    let place = screen["owner"]["name"].as_str().map_or(plural.to_owned(), |name| format!("{plural} of {}", kit::line(name)));
    let mut sections = vec![];
    if !first.is_empty() {
        sections.push(ui::section("Pinned", first));
    }
    if !rest.is_empty() {
        sections.push(ui::section(&format!("{place} ({})", rest.len()), rest));
    }
    let nothing = if searching { format!("No Matches in {plural}") } else { format!("No {plural}") };
    let sections = kit::rows_or(sections, &nothing, if searching { "Try another part of the name." } else { "There is nothing here yet." }, &shared);
    let mut props = kit::searched(&format!("Search {plural}"), screen, !searching && !screen["next"].is_null());
    props["isShowingDetail"] = json!(panel);
    Page::new(place, kit::list(sections, props))
}

async fn toggle_pin(ctx: &ExtensionContext, client: &Client, slug: &str, id: &str) -> Result<Vec<Value>, Fault> {
    let (workspace, slug, id) = (text(&client.account, "workspace_id").to_owned(), slug.to_owned(), json!(id));
    let edit = {
        let (workspace, slug) = (workspace.clone(), slug.clone());
        move |kept: &mut Value| {
            let mut pins = array(&kept[&workspace][&slug]).to_vec();
            let before = pins.len();
            pins.retain(|pin| *pin != id);
            if pins.len() == before {
                pins.push(id);
            }
            if !kept[&workspace].is_object() {
                kept[&workspace] = json!({});
            }
            kept[&workspace][&slug] = json!(pins);
            Ok(())
        }
    };
    let kept = sdk::update_store(ctx, PINS, edit).await?;
    Ok(array(&kept[&workspace][&slug]).to_vec())
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let slug = text(screen, "slug").to_owned();
    match verb {
        "panel" => {
            let on = screen["panel"] != true;
            kit::remember(ctx, "attio-panel", json!(if on { "on" } else { "off" })).await?;
            screen["panel"] = json!(on);
            Ok(After::Redraw)
        }
        "sort" => {
            kit::remember(ctx, &format!("attio-sort-{slug}"), data.clone()).await?;
            screen["sort"] = data;
            Ok(After::Reload)
        }
        "owner" => {
            screen["owner"] = data;
            Ok(After::Reload)
        }
        "pin" => {
            let client = Client::open(payload, api::RECORDS).await?;
            screen["pins"] = json!(toggle_pin(ctx, &client, &slug, data.as_str().unwrap_or_default()).await?);
            Ok(After::Redraw)
        }
        "export" => {
            let names = Names::of(screen);
            let attributes = array(&screen["attributes"]);
            let columns = attributes.iter().map(|one| text(one, "title").to_owned()).collect();
            let rows = array(&screen["rows"]).iter().map(|record| attributes.iter().map(|one| value::all(&record["values"][text(one, "slug")], &names)).collect()).collect();
            export::save(screen, &slug, data.as_str().unwrap_or_default(), columns, rows).await
        }
        "delete" => {
            let singular = text(&screen["object"], "singular").to_owned();
            let title = text(&data, "title");
            if !kit::confirm(ctx, &format!("Delete {singular} “{title}”?"), "It is deleted in Attio for the whole workspace. This cannot be undone here.", "Delete").await? {
                return Ok(After::Stay);
            }
            let client = Client::open(payload, api::CHANGE_RECORDS).await?;
            client.send("DELETE", &format!("objects/{}/records/{}", part(&slug), part(text(&data, "id"))), None).await?;
            if screen["kind"] == "record" {
                return Ok(After::Done(format!("{singular} Deleted"), title.to_owned()));
            }
            screen["rows"] = array(&screen["rows"]).iter().filter(|record| record["id"] != data["id"]).cloned().collect();
            Ok(After::Said(format!("{singular} Deleted"), title.to_owned()))
        }
        _ => Err(Fault::unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_always_have_names() {
        assert_eq!(object(&json!({"api_slug": "shops"})), json!({"slug": "shops", "singular": "Record", "plural": "shops"}));
        assert_eq!(text(&object(&json!({"api_slug": "people", "singular_noun": "Person", "plural_noun": "People"})), "plural"), "People");
    }

    #[test]
    fn the_panel_follows_the_order_of_the_object() {
        let screen = json!({"attributes": [{"slug": "b", "title": "B"}, {"slug": "none", "title": "None"}, {"slug": "a", "title": "A"}]});
        let record = json!({"values": {"a": [{"attribute_type": "text", "value": "1"}], "b": [{"attribute_type": "text", "value": "2"}]}});
        assert_eq!(facts(&record, &screen, &Names::default(), 9), [("B".to_owned(), "2".to_owned()), ("A".to_owned(), "1".to_owned())]);
    }
}
