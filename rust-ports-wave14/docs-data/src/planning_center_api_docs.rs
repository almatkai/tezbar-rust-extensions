//! Planning Center API reference. The service describes its own API as public JSON: one document
//! per app and version lists the resources, and one per resource gives the details.
use crate::shared::{self, Memory, Place, ACT, DAY, MORE, REFRESH, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const HOST: &str = "https://api.planningcenteronline.com";
const PAGE: usize = 100;
const DOCUMENT_LIMIT: usize = 250 * 1024;

struct App {
    id: &'static str,
    title: &'static str,
    preference: &'static str,
    version: &'static str,
}

const fn app(id: &'static str, title: &'static str, preference: &'static str, version: &'static str) -> App {
    App { id, title, preference, version }
}

const APPS: &[App] = &[
    app("api", "API", "apiVersion", "2025-09-30"),
    app("calendar", "Calendar", "calendarVersion", "2026-06-22"),
    app("check-ins", "Check-Ins", "checkInsVersion", "2025-05-28"),
    app("current", "Current", "currentVersion", "2018-08-01"),
    app("giving", "Giving", "givingVersion", "2019-10-18"),
    app("groups", "Groups", "groupsVersion", "2023-07-10"),
    app("people", "People", "peopleVersion", "2026-06-04"),
    app("publishing", "Publishing", "publishingVersion", "2024-03-25"),
    app("registrations", "Registrations", "registrationsVersion", "2025-05-01"),
    app("services", "Services", "servicesVersion", "2018-11-01"),
    app("webhooks", "Webhooks", "webhooksVersion", "2022-10-20"),
];

/// Pages outside the reference: group, title, and a path below `/docs/` or a full address.
const GUIDES: &[(&str, &str, &str)] = &[
    ("overview", "Getting Started", "overview/getting-started"),
    ("overview", "Authentication", "overview/authentication"),
    ("overview", "Rate Limiting", "overview/rate-limiting"),
    ("overview", "JSON:API", "overview/json-api"),
    ("overview", "Dates and Times", "overview/dates-times"),
    ("overview", "File Uploads", "overview/file-uploads"),
    ("overview", "Libraries", "overview/libraries"),
    ("overview", "Errors", "overview/errors"),
    ("overview", "Versioning", "overview/versioning"),
    ("overview", "Webhooks", "overview/webhooks"),
    ("overview", "Help", "overview/help"),
    ("overview", "Developer Community", "https://community.planningcenter.com/c/api-development"),
    ("overview", "Report an Issue", "https://github.com/planningcenter/developers/issues"),
    ("add-ons", "Add-ons Overview", "overview/add-ons"),
    ("add-ons", "Process", "overview/add-ons/process"),
    ("add-ons", "Terminology", "overview/add-ons/terminology"),
    ("add-ons", "Building Your First Add-on", "overview/add-ons/building-your-first-add-on"),
    ("add-ons", "Add-ons CLI", "overview/add-ons/add-ons-cli"),
    ("add-ons", "Insertion Points", "overview/add-ons/insertion-points"),
    ("add-ons", "Component Library", "overview/add-ons/component-library"),
    ("add-ons", "API Reference", "overview/add-ons/api-reference"),
    ("add-ons", "OAuth", "overview/add-ons/oauth"),
    ("add-ons", "Guidelines", "overview/add-ons/guidelines"),
    ("add-ons", "Submission Form", "https://form.asana.com/?k=QM-y2ePSqIXRSuln5kKONQ&d=1202585680506197"),
    ("add-ons", "Update Form", "https://form.asana.com/?k=ZXZ1l8LaJ0LxmTmCQv3S9A&d=1202585680506197"),
];

/// Everyday words for resources whose names differ from what people call them.
const ALSO_CALLED: &[(&str, &str)] = &[
    ("attendance", "present headcount"),
    ("background_check", "bg check screening"),
    ("birthday_people", "birthdays"),
    ("check_in", "attendance kiosk"),
    ("donation", "gift tithe offering"),
    ("email", "mail address"),
    ("event_instance", "occurrence date"),
    ("field_datum", "custom field value"),
    ("field_definition", "custom field"),
    ("field_option", "custom field choice"),
    ("fund", "designation"),
    ("household", "family"),
    ("item", "order of service"),
    ("message", "email sms text"),
    ("person", "member profile user"),
    ("phone_number", "mobile cell sms"),
    ("plan", "service order schedule"),
    ("plan_person", "team member volunteer schedule"),
    ("recurring_donation", "repeating gift"),
    ("song", "music worship"),
    ("webhook_subscription", "callback notification"),
];

#[derive(Clone)]
struct Entry {
    group: &'static str,
    title: String,
    /// The resource name, empty for a guide.
    vertex: String,
    version: String,
    about: String,
    url: String,
}

impl Entry {
    fn key(&self) -> String {
        format!("{}/{}", self.group, if self.vertex.is_empty() { &self.title } else { &self.vertex })
    }
}

fn group_title(group: &str) -> &'static str {
    match group {
        "overview" => "Overview",
        "add-ons" => "Add-ons",
        _ => APPS.iter().find(|app| app.id == group).map_or("", |app| app.title),
    }
}

fn version(app: &App, payload: &Value) -> String {
    let chosen = ui::text(&payload["preferences"], app.preference);
    let is_date = chosen.len() == 10 && chosen.bytes().all(|b| b.is_ascii_digit() || b == b'-');
    if is_date { chosen } else { app.version }.to_owned()
}

fn guides() -> impl Iterator<Item = Entry> {
    GUIDES.iter().map(|&(group, title, path)| Entry {
        group,
        title: title.into(),
        vertex: String::new(),
        version: String::new(),
        about: String::new(),
        url: if path.starts_with("https://") { path.into() } else { format!("{HOST}/docs/{path}") },
    })
}

// ---------------------------------------------------------------- The list of resources

static INDEX: Memory<Vec<Entry>> = Memory::new();

fn is_listing(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok_and(|v| v["data"]["relationships"]["vertices"]["data"].is_array())
}

/// A resource name goes into addresses, so only plain names are taken.
fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// "BackgroundCheck" as "Background Check".
fn spaced(name: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    for c in ui::clean_line(name, 200).replace('_', " ").chars() {
        if c.is_uppercase() && (before.is_lowercase() || before.is_ascii_digit()) {
            out.push(' ');
        }
        out.push(c);
        before = c;
    }
    out
}

fn entries(app: &App, version: &str, listing: &Value) -> Vec<Entry> {
    let entry = |vertex: &Value| {
        let id = vertex["id"].as_str().filter(|id| plain(id))?;
        let name = ui::text(&vertex["attributes"], "name");
        Some(Entry {
            group: app.id,
            title: spaced(if name.is_empty() { id } else { name }),
            vertex: id.into(),
            version: version.into(),
            about: ui::clean_line(ui::text(&vertex["attributes"], "description"), 400),
            url: format!("{HOST}/docs/apps/{}/versions/{version}/vertices/{id}", app.id),
        })
    };
    let mut found: Vec<Entry> =
        shared::list(&listing["data"]["relationships"]["vertices"]["data"]).iter().filter_map(entry).collect();
    found.sort_by(|a, b| a.title.cmp(&b.title));
    found
}

async fn index(ctx: &ExtensionContext, payload: &Value, force: bool) -> Result<shared::Loaded<Vec<Entry>>, String> {
    let versions: Vec<String> = APPS.iter().map(|app| version(app, payload)).collect();
    let key = format!("{}|{}", ctx.paths.data_dir.display(), versions.join("|"));
    INDEX
        .load(&key, force, async {
            let mut running = tokio::task::JoinSet::new();
            for (app, version) in APPS.iter().zip(versions) {
                let ctx = ctx.clone();
                running.spawn(async move {
                    let url = format!("{HOST}/{}/v2/documentation/{version}", app.id);
                    let name = format!("{}-{version}", app.id);
                    let place = Place { folder: "apps", name: &name, max_age: 7 * DAY };
                    let request = web::Request::get(url).timeout(25);
                    let stored = shared::fetch(&ctx, place, force, request, is_listing).await;
                    let read = stored.map(|stored| {
                        let listing = serde_json::from_slice(&stored.bytes).unwrap_or_default();
                        (entries(app, &version, &listing), stored.notice)
                    });
                    (app, read)
                });
            }
            let mut found: Vec<Entry> = guides().collect();
            let mut problems: Vec<(&str, String)> = vec![];
            while let Some(done) = running.join_next().await {
                match done {
                    Ok((_, Ok((entries, None)))) => found.extend(entries),
                    Ok((app, Ok((entries, Some(reason))))) => {
                        found.extend(entries);
                        problems.push((app.title, reason));
                    }
                    Ok((app, Err(reason))) => problems.push((app.title, reason)),
                    Err(_) => problems.push(("One app", "The list could not be read".into())),
                }
            }
            let order = |group: &str| APPS.iter().position(|app| app.id == group).map_or(0, |at| at + 1);
            found.sort_by_key(|entry| order(entry.group));
            problems.sort();
            let notice = problems.first().map(|(_, reason)| {
                let names: Vec<&str> = problems.iter().map(|(title, _)| *title).collect();
                format!("Not up to date: {}. {reason}", names.join(", "))
            });
            Ok((found, notice))
        })
        .await
}

fn score(entry: &Entry, words: &[&str]) -> Option<i64> {
    let title = entry.title.to_lowercase();
    let query = words.join(" ");
    let also = ALSO_CALLED.iter().find(|(name, _)| *name == entry.vertex).map_or("", |(_, words)| words);
    let near = format!("{title} {} {} {also}", entry.vertex, group_title(entry.group).to_lowercase());
    Some(if title == query || entry.vertex == query {
        100
    } else if title.starts_with(&query) {
        80
    } else if title.contains(&query) {
        60
    } else if words.iter().all(|word| near.contains(word)) {
        40
    } else if words.iter().all(|word| near.contains(word) || entry.about.to_lowercase().contains(word)) {
        20
    } else {
        return None;
    })
}

fn matches<'a>(entries: &'a [Entry], group: &str, query: &str) -> Vec<&'a Entry> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let in_group = entries.iter().filter(|entry| group == "all" || entry.group == group);
    if words.is_empty() {
        return in_group.collect();
    }
    let mut found: Vec<(i64, &Entry)> = in_group.filter_map(|entry| Some((score(entry, &words)?, entry))).collect();
    found.sort_by_key(|(score, _)| -score);
    found.into_iter().map(|(_, entry)| entry).collect()
}

// ---------------------------------------------------------------- Screens

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        RUN => *state = json!({"query": shared::typed(payload), "group": "all", "shown": PAGE, "open": null}),
        SEARCH => {
            state["query"] = json!(shared::typed(payload));
            state["shown"] = json!(PAGE);
            state["open"] = Value::Null;
        }
        MORE => state["shown"] = json!(state["shown"].as_u64().unwrap_or(0).saturating_add(PAGE as u64)),
        REFRESH => force = true,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                match verb.as_str() {
                    "show" => state["open"] = data,
                    "back" => state["open"] = Value::Null,
                    "refresh" => force = true,
                    "group" => {
                        let chosen = ui::text(&payload["formValues"], "value");
                        state["group"] = json!(if group_title(chosen).is_empty() { "all" } else { chosen });
                        state["shown"] = json!(PAGE);
                    }
                    "markdown" => {
                        let entry = find(ctx, payload, data.as_str().unwrap_or_default()).await?;
                        let (document, _) = document(ctx, &entry, false).await?;
                        let text = markdown(&document, &entry, false);
                        return ui::copy_text(ctx, &text, "Docs copied as Markdown").await;
                    }
                    _ => {
                        if let Some(done) = shared::common(ctx, &verb, &data).await {
                            return done;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    match state["open"].as_str().map(str::to_owned) {
        Some(key) => show(ctx, payload, &key, force, state).await,
        None => search(ctx, payload, force, state).await,
    }
}

async fn find(ctx: &ExtensionContext, payload: &Value, key: &str) -> Result<Entry, String> {
    let index = index(ctx, payload, false).await?;
    index.data.iter().find(|entry| entry.key() == key).cloned().ok_or_else(|| "This page is no longer listed".into())
}

async fn search(ctx: &ExtensionContext, payload: &Value, force: bool, state: &mut Value) -> CoreResult {
    let index = index(ctx, payload, force).await?;
    let (query, group) = (ui::text(state, "query").to_owned(), ui::text(state, "group").to_owned());
    let found = matches(&index.data, &group, &query);
    let shown = usize::try_from(state["shown"].as_u64().unwrap_or(PAGE as u64)).unwrap_or(PAGE);
    let copy_first = payload["preferences"]["defaultAction"] == "copy-markdown";
    let mut view = ui::View::default();
    let mut children = vec![];
    if let Some(reason) = &index.notice {
        children.push(shared::stale_row(&mut view, reason));
    }
    if found.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        children.push(ui::empty("List.EmptyView", "No matching pages", "Try other words or another app.", &[refresh]));
    }
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for entry in found.iter().take(shown) {
        // Ranked results stay in their order; the plain list is grouped by app.
        let title = if query.is_empty() { group_title(entry.group) } else { "Results" };
        let row = row(&mut view, entry, copy_first);
        match sections.last_mut() {
            Some((last, rows)) if *last == title => rows.push(row),
            _ => sections.push((title, vec![row])),
        }
    }
    children.extend(sections.into_iter().map(|(title, rows)| ui::section(title, rows)));
    let mut root = shared::search_list("List", &query, "Search resources and guides", children);
    root["props"]["__hasMore"] = json!(found.len() > shown);
    let groups = [("all", "All"), ("overview", "Overview"), ("add-ons", "Add-ons")];
    let options = groups.into_iter().chain(APPS.iter().map(|app| (app.id, app.title)));
    root["props"]["searchBarAccessory"] = view.dropdown("Filter by app", &group, "group", options);
    Ok(view.finish(state, "Planning Center API Docs", root))
}

fn row(view: &mut ui::View, entry: &Entry, copy_first: bool) -> Value {
    let key = entry.key();
    let mut ids = vec![view.action("Open in Browser", "open", entry.url.as_str())];
    if !entry.vertex.is_empty() {
        let copy = view.action("Copy Docs as Markdown", "markdown", key.as_str());
        ids.insert(if copy_first { 0 } else { 1 }, copy);
        ids.push(view.action("View Documentation", "show", key.as_str()));
    }
    ids.push(view.action("Copy URL", "copy", entry.url.as_str()));
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let mut row = ui::list_item(&key, &entry.title, &entry.about, Some(group_title(entry.group)), ids);
    row["props"]["icon"] = json!(if entry.vertex.is_empty() { "Book" } else { "Code" });
    row
}

fn is_document(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok_and(|v| v["data"]["attributes"].is_object())
}

async fn document(ctx: &ExtensionContext, entry: &Entry, force: bool) -> Result<(Value, Option<String>), String> {
    if entry.vertex.is_empty() {
        return Err("This page can only be read in the browser".into());
    }
    let url = format!("{HOST}/{}/v2/documentation/{}/vertices/{}", entry.group, entry.version, entry.vertex);
    let place = Place { folder: "resources", name: &url, max_age: DAY };
    let stored = shared::fetch(ctx, place, force, web::Request::get(&url).timeout(25), is_document).await?;
    let mut value: Value = serde_json::from_slice(&stored.bytes).map_err(|_| "The service returned invalid JSON")?;
    Ok((value["data"].take(), stored.notice))
}

async fn show(ctx: &ExtensionContext, payload: &Value, key: &str, force: bool, state: &mut Value) -> CoreResult {
    let entry = find(ctx, payload, key).await?;
    let (document, notice) = match document(ctx, &entry, force).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::trouble_page(ui::View::default(), state, &entry.title, &reason, &entry.url)),
    };
    let mut text = String::new();
    if let Some(notice) = notice {
        text.push_str(&format!("> {}\n\n", ui::escape_markdown(&notice)));
    }
    text.push_str(&markdown(&document, &entry, true));
    let mut view = ui::View::default();
    let ids = vec![
        view.action("Open in Browser", "open", entry.url.as_str()),
        view.action("Copy Docs as Markdown", "markdown", key),
        view.action("Copy URL", "copy", entry.url.as_str()),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let metadata = vec![
        shared::label("Detail", "App", group_title(entry.group)),
        shared::label("Detail", "Version", &entry.version),
        shared::link("Detail", "Reference", "Planning Center", &entry.url),
    ];
    let root = shared::page(&mut view, shared::cut(text, DOCUMENT_LIMIT), ids, metadata);
    Ok(view.finish(state, &entry.title, root))
}

// ---------------------------------------------------------------- Markdown

/// Writes a resource as Markdown. For the screen, text from the service is escaped; the copy
/// keeps it as written.
fn markdown(document: &Value, entry: &Entry, for_screen: bool) -> String {
    let (info, parts) = (&document["attributes"], &document["relationships"]);
    let say = |text: &str| {
        let text = ui::clean_line(text, 4000);
        if for_screen { ui::escape_markdown(&text) } else { text.replace('|', "\\|") }
    };
    let code = shared::code_span;
    let rows = |name: &str| shared::list(&parts[name]["data"]).iter().map(|part| &part["attributes"]).collect::<Vec<_>>();
    let mut out = vec![format!(
        "# {}\n\nPlanning Center {} API, version {}",
        say(&entry.title),
        say(group_title(entry.group)),
        entry.version
    )];
    let mut add = |heading: &str, body: String| {
        if !body.is_empty() {
            out.push(if heading.is_empty() { body } else { format!("## {heading}\n\n{body}") });
        }
    };
    add("", say(ui::text(info, "description")));
    let flags = [
        ("deprecated", "**Deprecated.**"),
        ("collection_only", "Only available as a collection."),
        ("resource_only", "Only available as a single resource."),
    ];
    add("", flags.iter().filter(|(key, _)| info[*key] == true).map(|(_, text)| *text).collect::<Vec<_>>().join(" "));
    add("Endpoints", endpoints(info, &parts["permissions"]["data"]["attributes"], &say));
    add(
        "Attributes",
        table(&["Name", "Type", "Description"], rows("attributes").iter().map(|a| {
            let notes = [say(ui::text(a, "description")), say(ui::text(a, "note"))];
            let notes: Vec<String> = notes.into_iter().filter(|n| !n.is_empty()).collect();
            vec![code(ui::text(a, "name")), say(ui::text(&a["type_annotation"], "name")), notes.join(". ")]
        })),
    );
    add(
        "Relationships",
        table(&["Name", "Association", "Type", "Note"], rows("relationships").iter().map(|r| {
            vec![code(ui::text(r, "name")), say(ui::text(r, "association")), say(ui::text(r, "graph_type")), say(ui::text(r, "note"))]
        })),
    );
    add(
        "Query Parameters",
        table(&["Parameter", "Type", "Description", "Example"], rows("can_query").iter().map(|q| {
            let example = code(ui::text(q, "example")).replace('|', "\\|");
            vec![code(ui::text(q, "parameter")), say(ui::text(q, "type")), say(ui::text(q, "description")), example]
        })),
    );
    let includes = rows("can_include").into_iter().map(|i| {
        let assign = match (i["can_assign_on_create"] == true, i["can_assign_on_update"] == true) {
            (true, true) => " (can be assigned on create and update)",
            (true, false) => " (can be assigned on create)",
            (false, true) => " (can be assigned on update)",
            _ => "",
        };
        format!("- {} {}{assign}", code(&format!("?include={}", value_or_name(i))), say(ui::text(i, "description")))
    });
    add("Includes", includes.collect::<Vec<_>>().join("\n"));
    let orders: Vec<String> = rows("can_order").into_iter().map(|o| code(value_or_name(o))).collect();
    if !orders.is_empty() {
        add("Ordering", format!("Use `?order=` with one of {}. A leading `-` reverses the order.", orders.join(", ")));
    }
    for (name, heading) in [("outbound_edges", "Leads To"), ("inbound_edges", "Reached From")] {
        let edges = rows(name).into_iter().filter(|edge| edge["deprecated"] != true).map(|edge| edge_line(edge, &say));
        add(heading, edges.collect::<Vec<_>>().join("\n"));
    }
    let actions = rows("actions").into_iter().map(|action| {
        let about = [ui::text(action, "details"), ui::text(action, "description")].into_iter().find(|t| !t.is_empty());
        let call = code(&format!("POST {}", ui::text(action, "path")));
        format!("### {}\n\n{call}\n\n{}", say(ui::text(action, "name")), say(about.unwrap_or_default()))
    });
    add("Actions", actions.collect::<Vec<_>>().join("\n\n"));
    let paging = ["per_page", "offset"].iter().map(|name| &parts[name]["data"]["attributes"]);
    let paging = paging.filter(|p| p["description"].is_string());
    let paging = paging.map(|p| format!("- {} {}", code(ui::text(p, "parameter")), say(ui::text(p, "description"))));
    add("Pagination", paging.collect::<Vec<_>>().join("\n"));
    let example = ui::text(info, "example");
    if !example.is_empty() {
        let parsed = serde_json::from_str::<Value>(example).and_then(|value| serde_json::to_string_pretty(&value));
        add("Example", shared::code_block("json", &parsed.unwrap_or_else(|_| example.to_owned())));
    }
    out.join("\n\n") + "\n"
}

fn value_or_name(parameter: &Value) -> &str {
    let value = ui::text(parameter, "value");
    if value.is_empty() { ui::text(parameter, "name") } else { value }
}

fn endpoints(info: &Value, allowed: &Value, say: &dyn Fn(&str) -> String) -> String {
    let path = ui::text(info, "path");
    if path.is_empty() {
        return String::new();
    }
    let one = format!("{path}/{{id}}");
    let calls = [
        (info["resource_only"] != true, "List", "GET", path, "read"),
        (info["collection_only"] != true, "Read", "GET", &one, "read"),
        (allowed["can_create"] == true, "Create", "POST", path, "create"),
        (allowed["can_update"] == true, "Update", "PATCH", &one, "update"),
        (allowed["can_destroy"] == true, "Delete", "DELETE", &one, "destroy"),
    ];
    let mut lines = vec![];
    for (_, title, method, path, note) in calls.into_iter().filter(|call| call.0) {
        let note = say(ui::text(allowed, note));
        let note = if note.is_empty() { note } else { format!(" ({note})") };
        lines.push(format!("- {title}: {}{note}", shared::code_span(&format!("{method} {path}"))));
    }
    let mut text = lines.join("\n");
    for (key, action) in [("create_assignable", "create"), ("update_assignable", "update")] {
        let names: Vec<String> = shared::list(&allowed[key]).iter().filter_map(Value::as_str).map(shared::code_span).collect();
        if !names.is_empty() {
            text.push_str(&format!("\n\nCan be set on {action}: {}", names.join(", ")));
        }
    }
    text
}

fn edge_line(edge: &Value, say: &dyn Fn(&str) -> String) -> String {
    let mut line = format!("- {}: {}", shared::code_span(ui::text(edge, "name")), shared::code_span(ui::text(edge, "path")));
    let filters: Vec<String> = shared::list(&edge["filters"]).iter().filter_map(Value::as_str).map(shared::code_span).collect();
    if !filters.is_empty() {
        line.push_str(&format!(", filters: {}", filters.join(", ")));
    }
    for scope in shared::list(&edge["scopes"]).iter().filter(|scope| !ui::text(scope, "scope_help").is_empty()) {
        line.push_str(&format!("\n  - {}: {}", shared::code_span(ui::text(scope, "name")), say(ui::text(scope, "scope_help"))));
    }
    line
}

fn table(head: &[&str], rows: impl Iterator<Item = Vec<String>>) -> String {
    let rows: Vec<String> = rows.map(|cells| format!("| {} |", cells.join(" | "))).collect();
    if rows.is_empty() {
        return String::new();
    }
    format!("| {} |\n|{}\n{}", head.join(" | "), " --- |".repeat(head.len()), rows.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> Entry {
        let listing = json!({"data": {"relationships": {"vertices": {"data": [
            {"id": "person", "attributes": {"name": "Person", "description": "A member"}},
            {"id": "background_check", "attributes": {"name": "BackgroundCheck", "description": null}},
            {"id": "../evil", "attributes": {}}, {}]}}}});
        let found = entries(&APPS[6], "2026-06-04", &listing);
        assert_eq!(found.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Background Check", "Person"]);
        found[1].clone()
    }

    #[test]
    fn resources_are_listed_and_found_by_everyday_words() {
        let entry = person();
        assert_eq!(entry.url, "https://api.planningcenteronline.com/docs/apps/people/versions/2026-06-04/vertices/person");
        let mut all: Vec<Entry> = guides().collect();
        all.push(Entry { title: "Background Check".into(), vertex: "background_check".into(), ..entry.clone() });
        all.push(entry);
        let find = |group: &str, query: &str| matches(&all, group, query).iter().map(|e| e.title.as_str()).collect::<Vec<_>>();
        assert_eq!(find("all", "bg check"), ["Background Check"]);
        assert_eq!(find("all", "PERSON")[0], "Person");
        assert_eq!(find("people", ""), ["Background Check", "Person"]);
        assert_eq!(find("overview", "person").len(), 0);
        assert!(find("all", "привет 🙂").is_empty() && find("all", &"x ".repeat(3000)).is_empty());
        assert_eq!(find("add-ons", "").len(), 12);
    }

    #[test]
    fn only_real_versions_are_used() {
        let chosen = |version_: &str| version(&APPS[6], &json!({"preferences": {"peopleVersion": version_}}));
        assert_eq!(chosen("2018-08-01"), "2018-08-01");
        assert_eq!((chosen(""), chosen("../../x-10")), ("2026-06-04".into(), "2026-06-04".into()));
    }

    #[test]
    fn a_resource_becomes_markdown() {
        let part = |attributes: Value| json!({"data": [{"attributes": attributes}]});
        let document = json!({
            "attributes": {"name": "Person", "description": "A *member*", "path": "https://x.example/people", "collection_only": false,
                "resource_only": false, "deprecated": true, "example": "{\"id\":\"1\"}"},
            "relationships": {
                "attributes": part(json!({"name": "age", "type_annotation": {"name": "integer"}, "note": "years | full", "description": null})),
                "relationships": part(json!({"name": "campus", "association": "to_one", "graph_type": "Campus", "note": null})),
                "permissions": {"data": {"attributes": {"can_create": true, "can_update": false, "can_destroy": false, "create": "Admins only",
                    "create_assignable": ["age"]}}},
                "can_query": part(json!({"parameter": "where[age]", "type": "integer", "description": "By age", "example": "?where[age]=3"})),
                "can_include": part(json!({"value": "emails", "description": "with emails", "can_assign_on_create": true})),
                "can_order": part(json!({"value": "age"})),
                "outbound_edges": {"data": [{"attributes": {"name": "emails", "path": "https://x.example/e", "filters": ["new"],
                    "scopes": [{"name": "new", "scope_help": "recent ones"}]}}, {"attributes": {"name": "old", "deprecated": true}}]},
                "actions": part(json!({"name": "merge", "path": "https://x.example/m", "details": "Joins two"})),
                "per_page": {"data": {"attributes": {"parameter": "per_page", "description": "how many"}}}
            }});
        let copy = markdown(&document, &person(), false);
        for expected in [
            "# Person\n\nPlanning Center People API, version 2026-06-04\n\nA *member*\n\n**Deprecated.**",
            "- List: `GET https://x.example/people`\n- Read: `GET https://x.example/people/{id}`\n- Create: `POST https://x.example/people` (Admins only)\n\nCan be set on create: `age`",
            "| Name | Type | Description |\n| --- | --- | --- |\n| `age` | integer | years \\| full |",
            "| `campus` | to_one | Campus |  |",
            "| `where[age]` | integer | By age | `?where[age]=3` |",
            "- `?include=emails` with emails (can be assigned on create)",
            "one of `age`. A leading",
            "- `emails`: `https://x.example/e`, filters: `new`\n  - `new`: recent ones",
            "### merge\n\n`POST https://x.example/m`\n\nJoins two",
            "- `per_page` how many",
            "```json\n{\n  \"id\": \"1\"\n}\n```",
        ] {
            assert!(copy.contains(expected), "{expected}\n---\n{copy}");
        }
        assert!(!copy.contains("PATCH") && !copy.contains("`old`"));
        assert!(markdown(&document, &person(), true).contains("A \\*member\\*"));
        markdown(&Value::Null, &person(), true);
    }
}
