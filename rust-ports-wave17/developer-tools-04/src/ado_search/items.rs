//! Lists of work items, one work item with its details, and what can be done with them.
//!
//! Every screen with work items keeps them in `rows`; an action names one by its number.
use super::{api::{self, artifact, distinct, person, quoted, quoted_all, segment, set, Artifact, Azure}, forms, html};
use crate::kit::{self, array, id, tag, text, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

pub const STORE: &str = "settings";
/// The most work items one list asks for.
const MOST: usize = 1000;
const PICTURES: usize = 1_100_000;

pub fn type_icon(kind: &str) -> Value {
    let (name, tint) = match kind {
        "Bug" => ("exclamationmark", "red"),
        "Task" => ("checkmark", "yellow"),
        "Feature" => ("star", "purple"),
        "Epic" => ("star", "orange"),
        "Issue" | "Impediment" => ("warning", "orange"),
        "User Story" | "Product Backlog Item" | "Requirement" => ("document", "blue"),
        _ => ("circle", "secondarytext"),
    };
    kit::icon(name, tint)
}

pub fn state_color(state: &str) -> &'static str {
    match state.to_lowercase().as_str() {
        "active" | "in progress" | "doing" | "committed" | "open" => "blue",
        "resolved" | "in review" | "testing" | "ready for test" => "orange",
        "closed" | "done" | "completed" => "green",
        "removed" => "red",
        _ => "secondarytext",
    }
}

fn amount(value: &Value) -> String {
    value.as_f64().map(|n| n.to_string()).unwrap_or_default()
}

fn worked(item: &Value) -> String {
    let parts: Vec<String> = [("done", "done"), ("left", "left"), ("estimate", "estimated")]
        .iter()
        .filter(|(key, _)| !item[*key].is_null())
        .map(|(key, word)| format!("{} h {word}", amount(&item[*key])))
        .collect();
    parts.join(", ")
}

/// The last part of a sprint or area path.
fn leaf(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

fn facts(item: &Value) -> Vec<(&'static str, String)> {
    vec![
        ("Number", id(&item["id"])),
        ("Type", text(item, "type").into()),
        ("State", text(item, "state").into()),
        ("Assigned To", match text(item, "person") { "" => "Nobody".into(), name => name.into() }),
        ("Project", text(item, "project").into()),
        ("Sprint", leaf(text(item, "sprint")).into()),
        ("Priority", id(&item["priority"])),
        ("Points", amount(&item["points"])),
        ("Hours", worked(item)),
        ("Changed", kit::moment(text(item, "changed"), kit::MINUTE)),
    ]
}

/// What a list allows besides the actions of the single work item.
#[derive(Default)]
pub struct Around {
    /// The number of selected rows, in a list where rows can be selected.
    pub picked: Option<usize>,
    pub details: bool,
    /// The verb of the settings of this list.
    pub settings: Option<&'static str>,
}

pub fn words(item: &Value) -> String {
    ["id", "title", "type", "state", "person", "project", "sprint"].iter().map(|key| text(item, key)).collect::<Vec<_>>().join("\n")
}

/// A row of a list of work items.
pub fn row(view: &mut View, screen: &Value, item: &Value, around: &Around) -> Value {
    let number = text(item, "id");
    let picked = array(&screen["picked"]).iter().any(|one| one == number);
    let mut ids = vec![view.action("Show Details", "show", number)];
    ids.extend(actions(view, item));
    if let Some(count) = around.picked {
        let select = if picked { "Remove from Selection" } else { "Add to Selection" };
        ids.push(view.action(select, "pick", number));
        ids.push(view.action("Select All Shown Items", "pick-shown", Value::Null));
        if count > 0 {
            ids.push(view.action(&format!("Change State of {}", kit::plural(count, "Selected Item")), "state-picked", Value::Null));
            ids.push(view.action("Clear Selection", "pick-none", Value::Null));
        }
    }
    ids.push(view.action(if around.details { "Hide Details" } else { "Show Details at the Side" }, "aside", Value::Null));
    ids.push(view.action("New Work Item", "create", Value::Null));
    if let Some(verb) = around.settings {
        ids.push(view.action("Change Settings", verb, Value::Null));
    }
    ids.push(kit::refresh(view));
    let (key, state) = (format!("item-{number}"), text(item, "state"));
    let mut accessories = vec![];
    if !around.details {
        accessories = vec![kit::note(worked(item)), kit::note(text(item, "person")), tag(state, state_color(state))];
    }
    let mut row = Row {
        id: &key,
        title: text(item, "title"),
        subtitle: &format!("#{number}"),
        icon: if picked { kit::icon("check-circle", "green") } else { type_icon(text(item, "type")) },
        accessories,
        actions: ids,
    }
    .build();
    if around.details {
        kit::aside(&mut row, "", &facts(item));
    }
    row
}

/// Everything that can be done with one work item.
pub fn actions(view: &mut View, item: &Value) -> Vec<String> {
    let (number, title, page) = (text(item, "id"), text(item, "title"), text(item, "url"));
    let mut ids = vec![view.action("Open in Browser", "open", page)];
    kit::key(view, "o");
    ids.push(view.action("Change State", "state", number));
    kit::key(view, "s");
    ids.push(view.action("Create Branch", "branch", number));
    kit::key(view, "b");
    ids.push(view.action("Write Comment", "comment", number));
    ids.push(view.action("Log Hours", "hours", number));
    if item["here"] == true {
        ids.push(view.action("Move to Another Sprint", "move", number));
    }
    ids.push(view.action("Show Linked Items", "linked", number));
    ids.push(view.action("Show Comments", "comments", number));
    ids.push(view.action("Add Child Item", "child", number));
    ids.push(kit::copy(view, "Copy Branch Name", &forms::branch_name(number, title), "Copied the branch name"));
    ids.push(kit::copy(view, "Copy Number", number, "Copied the number"));
    ids.push(kit::copy(view, "Copy Title", title, "Copied the title"));
    ids.push(kit::copy(view, "Copy Link", page, "Copied the link"));
    ids.push(kit::copy(view, "Copy Markdown Link", &format!("[{}]({page})", ui::escape_markdown(&format!("#{number} {title}"))), "Copied the link"));
    ids.push(kit::copy(view, "Copy as Table Row", &format!("| {number} | {} |", title.replace('|', "\\|")), "Copied the table row"));
    ids.push(view.action("Copy Description", "copy-description", number));
    ids.push(view.action("Copy Comments", "copy-comments", number));
    ids
}

pub fn find(screen: &Value, number: &Value) -> Result<Value, Fault> {
    array(&screen["rows"]).iter().find(|item| item["id"] == *number && !text(item, "url").is_empty()).cloned().ok_or_else(|| "This work item is not in the list any more. Refresh the list.".into())
}

// --- the user's own work items ---------------------------------------------------------------

/// The project a list is limited to: the configured one unless the user chose another. Empty means
/// all projects.
pub fn chosen_project(azure: &Azure, saved: &Value) -> String {
    saved["project"].as_str().unwrap_or(&azure.project).to_owned()
}

fn wiql(project: &str, saved: &Value) -> String {
    let mut rules = vec![];
    if !project.is_empty() {
        rules.push(format!("[System.TeamProject] = {}", quoted(project)));
    }
    if saved["everyone"] != true || project.is_empty() {
        rules.push("[System.AssignedTo] = @Me".into());
    }
    let (states, types) = (kit::strings(&saved["states"]), kit::strings(&saved["types"]));
    rules.push(if states.is_empty() { "[System.State] NOT IN ('Closed', 'Removed', 'Done')".into() } else { format!("[System.State] IN ({})", quoted_all(&states)) });
    if !types.is_empty() {
        rules.push(format!("[System.WorkItemType] IN ({})", quoted_all(&types)));
    }
    format!("SELECT [System.Id] FROM WorkItems WHERE {} ORDER BY [System.ChangedDate] DESC", rules.join(" AND "))
}

/// Puts the rows of one state together, in the order the user gave, then as they come.
fn by_state(rows: Vec<Value>, order: &str) -> Vec<Value> {
    let wanted: Vec<String> = order.split(',').map(|name| name.trim().to_lowercase()).filter(|name| !name.is_empty()).collect();
    let seen = distinct(&rows, "state");
    let place = |row: &Value| {
        let state = text(row, "state");
        let own = wanted.iter().position(|name| *name == state.to_lowercase()).unwrap_or(wanted.len());
        (own, seen.iter().position(|name| name == state))
    };
    let mut rows = rows;
    rows.sort_by_key(place);
    rows
}

pub async fn load_mine(azure: &Azure, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let saved = kit::recall(ctx, STORE).await["items"].take();
    let project = chosen_project(azure, &saved);
    let (ids, cut) = azure.query(&project, &wiql(&project, &saved), MOST).await?;
    let rows = by_state(azure.items(&ids).await?, text(&saved, "order"));
    let kept: Vec<Value> = array(&screen["picked"]).iter().filter(|one| rows.iter().any(|row| row["id"] == **one)).cloned().collect();
    (screen["rows"], screen["picked"], screen["cut"]) = (json!(rows), json!(kept), json!(cut));
    (screen["project"], screen["everyone"]) = (json!(project), saved["everyone"].clone());
    Ok(())
}

fn fits(item: &Value, filter: &str) -> bool {
    match filter.split_once(':') {
        Some((key @ ("type" | "project"), value)) => text(item, key) == value,
        _ => true,
    }
}

/// The rows of "My Work Items" that match the filter and the query, at most as many as are drawn.
fn shown(screen: &Value) -> (Vec<&Value>, bool) {
    let filter = text(screen, "filter");
    kit::window(screen, array(&screen["rows"]).iter().filter(|item| fits(item, filter)), |item| words(item))
}

pub fn draw_mine(screen: &Value, view: &mut View) -> Page {
    let details = screen["aside"] == true;
    let around = Around { picked: Some(array(&screen["picked"]).len()), details, settings: Some("items-settings") };
    let (rows, hidden) = shown(screen);
    let rows: Vec<(String, Value)> = rows.into_iter().map(|item| (text(item, "state").to_owned(), row(view, screen, item, &around))).collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("Change Settings", "items-settings", Value::Null), view.action("New Work Item", "create", Value::Null), kit::refresh(view)];
        let place = match text(screen, "project") { "" => "any project".to_owned(), name => name.to_owned() };
        children.push(kit::nothing(screen, "No Work Items", &format!("No work item of {place} fits your settings."), &ids));
    }
    let all = &screen["rows"];
    let mut options = vec![(String::new(), "All Items".to_owned())];
    for (key, label) in [("type", "Type"), ("project", "Project")] {
        let names = distinct(array(all), key);
        if names.len() > 1 || key == "type" {
            options.extend(names.into_iter().map(|name| (format!("{key}:{name}"), format!("{label}: {name}"))));
        }
    }
    let mut root = kit::searchable(screen, "Search by number, title, state or type", hidden, children);
    root["props"]["isShowingDetail"] = json!(details);
    root["props"]["searchBarAccessory"] = view.dropdown("Filter", text(screen, "filter"), "filter", options.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    let whose = if screen["everyone"] == true { "Work Items" } else { "My Work Items" };
    let title = if screen["cut"] == true { format!("{whose} (the {MOST} changed last)") } else { whose.to_owned() };
    Page::new(title, root)
}

// --- the search over all work items ------------------------------------------------------------

pub fn search_wiql(query: &str) -> String {
    let contains = |field: &str, word: &str| format!("[{field}] CONTAINS {}", quoted(word));
    let rule = match query.trim_start_matches('#').parse::<u32>() {
        Ok(number) => format!("([System.Id] = {number} OR {})", contains("System.Title", query)),
        Err(_) => query
            .split_whitespace()
            .map(|word| format!("({} OR {})", contains("System.Title", word), contains("System.Description", word)))
            .collect::<Vec<_>>()
            .join(" AND "),
    };
    format!("SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project AND [System.State] <> 'Removed' AND {rule} ORDER BY [System.ChangedDate] DESC")
}

pub async fn load_found(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let query = text(screen, "query").to_owned();
    screen["rows"] = json!([]);
    if !query.trim_start_matches('#').is_empty() {
        let (ids, _) = azure.query(&azure.project, &search_wiql(&query), 50).await?;
        screen["rows"] = json!(azure.items(&ids).await?);
    }
    Ok(())
}

pub fn draw_found(screen: &Value, view: &mut View) -> Page {
    let details = screen["aside"] == true;
    let around = Around { picked: None, details, settings: None };
    let mut children: Vec<Value> = array(&screen["rows"]).iter().map(|item| row(view, screen, item, &around)).collect();
    if children.is_empty() {
        let ids = vec![view.action("New Work Item", "create", Value::Null), kit::refresh(view)];
        children.push(kit::nothing(screen, "Search Work Items", "Type a number, or words from a title or description.", &ids));
    }
    let mut root = kit::searchable(screen, "Number, or words from the title or description", false, children);
    root["props"]["isShowingDetail"] = json!(details);
    Page::new("Search Work Items", root)
}

// --- one work item -----------------------------------------------------------------------------

async fn full(azure: &Azure, number: &str) -> Result<Value, Fault> {
    azure.get(&format!("/_apis/wit/workitems/{}", segment(number)), &[("$expand", "relations")]).await
}

/// A rich text field: Markdown if it was written as Markdown, otherwise HTML.
fn rich(item: &Value, field: &str, image: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let body = ui::bounded(text(&item["fields"], field), 200_000);
    if text(&item["multilineFieldsFormat"], field).eq_ignore_ascii_case("markdown") { body } else { html::markdown(&body, image) }
}

const LONG: [(&str, &str); 3] = [("System.Description", ""), (api::CRITERIA, "Acceptance Criteria"), (api::STEPS, "Steps to Reproduce")];

fn attached(item: &Value) -> Vec<(&str, &str)> {
    array(&item["relations"]).iter().filter(|link| link["rel"] == "AttachedFile").map(|link| (text(&link["attributes"], "name"), text(link, "url"))).collect()
}

pub async fn load_item(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let item = full(azure, text(screen, "number")).await?;
    // First find the pictures, then fetch them, then write the text with them in place.
    let mut sources: Vec<String> = vec![];
    for (field, _) in LONG {
        rich(&item, field, &mut |source| {
            sources.push(source.to_owned());
            None
        });
    }
    let files = attached(&item);
    let is_picture = |name: &str| [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|end| name.to_lowercase().ends_with(end));
    let extra: Vec<(&str, &str)> = files.iter().copied().filter(|(name, url)| is_picture(name) && !sources.iter().any(|source| source.split('?').next() == url.split('?').next())).collect();
    sources.extend(extra.iter().map(|(_, url)| (*url).to_owned()));
    sources.dedup();
    sources.truncate(10);
    let loaded = kit::fan_out(sources, 4, |source| {
        let azure = azure.clone();
        async move { (azure.picture(&source, PICTURES).await, source) }
    })
    .await;
    let (mut room, mut pictures) = (PICTURES, HashMap::new());
    for (picture, source) in loaded {
        if let Some((address, size)) = picture.filter(|(_, size)| *size <= room) {
            room -= size;
            pictures.insert(source, address);
        }
    }
    let mut body = String::new();
    for (field, title) in LONG {
        let part = rich(&item, field, &mut |source| pictures.remove(source));
        if !part.is_empty() {
            body.push_str(&if title.is_empty() { format!("{part}\n\n") } else { format!("## {title}\n\n{part}\n\n") });
        }
    }
    let shown: Vec<String> = extra.iter().filter_map(|(name, url)| Some(format!("{}\n\n![picture]({})", ui::escape_markdown(name), pictures.remove(*url)?))).collect();
    if !shown.is_empty() {
        body.push_str(&format!("## Attached Pictures\n\n{}\n\n", shown.join("\n\n")));
    }
    let fields = &item["fields"];
    let mut brief = azure.brief(&item);
    brief["area"] = json!(text(fields, "System.AreaPath"));
    brief["tags"] = json!(text(fields, "System.Tags"));
    brief["reason"] = json!(text(fields, "System.Reason"));
    brief["author"] = json!(person(&fields["System.CreatedBy"]));
    brief["created"] = json!(text(fields, "System.CreatedDate"));
    brief["files"] = json!(files.iter().map(|(name, _)| ui::clean_line(name, 200)).collect::<Vec<_>>());
    (screen["rows"], screen["body"]) = (json!([brief]), json!(body));
    Ok(())
}

pub fn draw_item(screen: &Value, view: &mut View) -> Page {
    let item = &screen["rows"][0];
    let mut ids = actions(view, item);
    ids.push(view.action("New Work Item", "create", Value::Null));
    ids.push(kit::refresh(view));
    let body = match text(screen, "body") { "" => "*This work item has no description.*", body => body };
    let mut rows = facts(item);
    rows.extend([
        ("Area", text(item, "area").to_owned()),
        ("Tags", text(item, "tags").to_owned()),
        ("Reason", text(item, "reason").to_owned()),
        ("Created", [text(item, "author"), &kit::moment(text(item, "created"), kit::MINUTE)].join(" ").trim().to_owned()),
        ("Files", kit::strings(&item["files"]).join(", ")),
    ]);
    let title = format!("{} {}", text(item, "type"), text(item, "id"));
    Page::new(title, kit::detail(&format!("# {}\n\n{body}", ui::escape_markdown(text(item, "title"))), &rows, ids))
}

// --- linked items --------------------------------------------------------------------------------

fn link_name(link: &Value) -> String {
    match text(link, "rel") {
        "System.LinkTypes.Hierarchy-Reverse" => "Parent".into(),
        "System.LinkTypes.Hierarchy-Forward" => "Children".into(),
        "System.LinkTypes.Related" => "Related".into(),
        _ => match text(&link["attributes"], "name") { "" => "Linked".into(), name => ui::clean_line(name, 80) },
    }
}

async fn code_row(azure: Azure, found: Artifact) -> Value {
    let base = |project: &str, repo: &str| format!("/{}/_apis/git/repositories/{}", segment(project), segment(repo));
    let (project, repo) = match &found {
        Artifact::Pull { project, repo, .. } | Artifact::Commit { project, repo, .. } | Artifact::Branch { project, repo, .. } => (project, repo),
    };
    let web = azure.page(&format!("/{}/_git/{}", segment(project), segment(repo)));
    match &found {
        Artifact::Pull { id: number, .. } => {
            let pull = azure.get(&format!("{}/pullrequests/{}", base(project, repo), segment(number)), &[]).await.unwrap_or_default();
            let title = match text(&pull, "title") { "" => format!("Pull Request {number}"), title => title.to_owned() };
            json!({"group": "Pull Requests", "kind": "pull", "id": format!("pull-{number}"), "title": title, "note": format!("!{number}"), "state": kit::title_case(text(&pull, "status")), "link": format!("{web}/pullrequest/{}", segment(number))})
        }
        Artifact::Commit { id: hash, .. } => {
            let commit = azure.get(&format!("{}/commits/{}", base(project, repo), segment(hash)), &[]).await.unwrap_or_default();
            let short: String = hash.chars().take(8).collect();
            let mut branch = String::new();
            if let Some(push) = commit["push"]["pushId"].as_u64() {
                let push = azure.get(&format!("{}/pushes/{push}", base(project, repo)), &[("includeRefUpdates", "true")]).await.unwrap_or_default();
                branch = api::short_branch(text(&push["refUpdates"][0], "name")).to_owned();
            }
            let title = text(&commit, "comment").lines().next().filter(|line| !line.is_empty()).map_or(format!("Commit {short}"), str::to_owned);
            json!({"group": "Commits", "kind": "commit", "id": format!("commit-{hash}"), "title": title, "note": format!("{short} {branch}"), "state": person(&commit["author"]["name"]), "link": format!("{web}/commit/{}", segment(hash))})
        }
        Artifact::Branch { name, .. } => {
            json!({"group": "Branches", "kind": "branch", "id": format!("branch-{name}"), "title": name, "note": "", "state": "", "link": kit::address(&web, &[("version", &format!("GB{name}"))])})
        }
    }
}

pub async fn load_linked(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let item = full(azure, text(screen, "number")).await?;
    let (mut groups, mut ids, mut code, mut rest): (HashMap<String, String>, Vec<u64>, Vec<Artifact>, Vec<Value>) = Default::default();
    for (index, link) in array(&item["relations"]).iter().enumerate() {
        let (kind, url) = (text(link, "rel"), text(link, "url"));
        if kind == "ArtifactLink" {
            code.extend(artifact(url));
        } else if kind == "AttachedFile" {
            rest.push(json!({"group": "Files", "kind": "file", "id": format!("file-{index}"), "title": text(&link["attributes"], "name"), "note": "", "state": "", "link": url}));
        } else if kind == "Hyperlink" {
            rest.push(json!({"group": "Links", "kind": "link", "id": format!("link-{index}"), "title": url, "note": text(&link["attributes"], "comment"), "state": "", "link": url}));
        } else if let Some(number) = url.rsplit('/').next().and_then(|last| last.parse::<u64>().ok()) {
            if groups.insert(number.to_string(), link_name(link)).is_none() {
                ids.push(number);
            }
        }
    }
    let mut rows = azure.items(&ids).await?;
    for row in &mut rows {
        row["group"] = json!(groups.remove(text(row, "id")));
    }
    let place = |name: &str| ["Parent", "Children", "Related"].iter().position(|known| *known == name).unwrap_or(3);
    rows.sort_by_key(|row| (place(text(row, "group")), text(row, "group").to_owned()));
    code.truncate(60);
    let mut found = kit::fan_out(code, 6, |one| code_row(azure.clone(), one)).await;
    found.sort_by_key(|row| text(row, "group").to_owned());
    rows.extend(found);
    rows.extend(rest);
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn draw_linked(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |item| format!("{}\n{}", words(item), text(item, "note")));
    let around = Around::default();
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|item| {
            let drawn = if text(item, "kind").is_empty() { row(view, screen, item, &around) } else { other_row(view, item) };
            (text(item, "group").to_owned(), drawn)
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![kit::refresh(view)];
        children.push(kit::nothing(screen, "Nothing Linked", "This work item has no parent, children, code or files.", &ids));
    }
    Page::new(format!("Linked to {}", text(screen, "number")), kit::searchable(screen, "Search linked items", hidden, children))
}

fn other_row(view: &mut View, item: &Value) -> Value {
    let (kind, link) = (text(item, "kind"), text(item, "link"));
    let mut ids = vec![];
    kit::link(view, &mut ids, "Open in Browser", link);
    ids.push(kit::copy(view, "Copy Link", link, "Copied the link"));
    if kind == "branch" {
        ids.push(kit::copy(view, "Copy Branch Name", text(item, "title"), "Copied the branch name"));
    }
    ids.push(kit::refresh(view));
    let icon = match kind {
        "file" => kit::icon("document", "secondarytext"),
        "link" => kit::icon("link", "blue"),
        "commit" => kit::icon("code", "secondarytext"),
        _ => kit::icon("branch", "purple"),
    };
    Row { id: text(item, "id"), title: text(item, "title"), subtitle: text(item, "note"), icon, accessories: vec![kit::note(text(item, "state"))], actions: ids }.build()
}

// --- comments ------------------------------------------------------------------------------------

pub const COMMENTS: (&str, &str) = ("api-version", "7.1-preview.4");

pub fn comments_path(item: &Value) -> String {
    format!("/{}/_apis/wit/workItems/{}/comments", segment(text(item, "project")), segment(text(item, "id")))
}

async fn comments(azure: &Azure, item: &Value) -> Result<Vec<Value>, Fault> {
    let answer = azure.get(&comments_path(item), &[("$top", "100"), ("order", "desc"), COMMENTS]).await?;
    Ok(array(&answer["comments"]).to_vec())
}

/// One comment after another, as Markdown or as plain text.
fn write_comments(all: &[Value], plain: bool) -> String {
    let written: Vec<String> = all
        .iter()
        .map(|comment| {
            let (who, when) = (person(&comment["createdBy"]), kit::moment(text(comment, "createdDate"), kit::MINUTE));
            let raw = ui::bounded(text(comment, "text"), 50_000);
            if plain {
                format!("{who}, {when}:\n{}", html::plain(&raw))
            } else {
                format!("**{}** · {when}\n\n{}", ui::escape_markdown(&who), html::markdown(&raw, &mut |_| None))
            }
        })
        .collect();
    written.join(if plain { "\n\n" } else { "\n\n---\n\n" })
}

pub async fn load_comments(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let all = comments(azure, &screen["rows"][0]).await?;
    screen["body"] = json!(write_comments(&all, false));
    Ok(())
}

pub fn draw_comments(screen: &Value, view: &mut View) -> Page {
    let item = &screen["rows"][0];
    let number = text(item, "id");
    let ids = vec![view.action("Write Comment", "comment", number), view.action("Copy Comments", "copy-comments", number), view.action("Open in Browser", "open", text(item, "url")), kit::refresh(view)];
    let body = match text(screen, "body") { "" => "*Nobody has commented yet.*", body => body };
    Page::new(format!("Comments on {number}"), kit::detail(&format!("# {}\n\n{body}", ui::escape_markdown(text(item, "title"))), &[], ids))
}

// --- states and sprints ----------------------------------------------------------------------------

/// The states that every one of the chosen work items can have.
pub async fn load_states(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let mut kinds: Vec<(String, String)> = array(&screen["items"]).iter().map(|item| (text(item, "project").to_owned(), text(item, "type").to_owned())).collect();
    kinds.sort();
    kinds.dedup();
    let mut common: Option<Vec<Value>> = None;
    for (project, kind) in kinds {
        let states = azure.states(&project, &kind).await?;
        common = Some(match common {
            None => states,
            Some(before) => before.into_iter().filter(|state| states.iter().any(|other| other["name"] == state["name"])).collect(),
        });
    }
    screen["rows"] = json!(common.unwrap_or_default());
    Ok(())
}

pub fn draw_states(screen: &Value, view: &mut View) -> Page {
    let items = array(&screen["items"]);
    let now = items.first().map(|item| text(item, "state")).filter(|state| items.iter().all(|item| text(item, "state") == *state)).unwrap_or_default();
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |state| text(state, "name").to_owned());
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|state| {
            let name = text(state, "name");
            let color = text(state, "color");
            let color = if color.len() == 6 && color.chars().all(|c| c.is_ascii_hexdigit()) { format!("#{color}") } else { state_color(name).to_owned() };
            let ids = if name == now { vec![] } else { vec![view.action("Set State", "set-state", state.clone())] };
            let accessories = if name == now { vec![kit::note("Current")] } else { vec![] };
            Row { id: name, title: name, subtitle: "", icon: kit::icon("circle-filled", &color), accessories, actions: ids }.build()
        })
        .collect();
    if children.is_empty() {
        let ids = vec![kit::refresh(view)];
        children.push(kit::nothing(screen, "No Common State", "The selected work items have no state in common. Change them one type at a time.", &ids));
    }
    let title = if items.len() == 1 { format!("State of {}", text(&items[0], "id")) } else { format!("State of {}", kit::plural(items.len(), "Item")) };
    Page::new(title, kit::searchable(screen, "Search states", hidden, children))
}

async fn set_state(azure: &Azure, ctx: &ExtensionContext, state: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (name, items) = (text(state, "name").to_owned(), array(&screen["items"]).to_vec());
    let what = if items.len() == 1 { format!("#{} {}", text(&items[0], "id"), text(&items[0], "title")) } else { kit::plural(items.len(), "work item") };
    let ends = matches!(text(state, "category"), "Completed" | "Removed") || matches!(name.as_str(), "Closed" | "Removed" | "Done");
    if (ends || items.len() > 1) && !kit::confirm(ctx, &format!("Set the state to {name}?"), &format!("This changes {what} for everyone in the project."), &format!("Set to {name}")).await? {
        return Ok(After::Stay);
    }
    let changes = json!([set("System.State", name.as_str())]);
    let results = kit::fan_out(items, 4, |item| {
        let (azure, changes) = (azure.clone(), changes.clone());
        async move { azure.change(text(&item, "id"), &changes).await.map_err(|fault| (item, fault.message)) }
    })
    .await;
    let all = results.len();
    let failed: Vec<(Value, String)> = results.into_iter().filter_map(Result::err).collect();
    let Some((first, reason)) = failed.first() else {
        return kit::done(&format!("Now {name}"), what);
    };
    let message = format!("{} of {all} changed. #{}: {reason}", all - failed.len(), text(first, "id"));
    // Try only the others again.
    screen["items"] = failed.iter().map(|(item, _)| item.clone()).collect();
    Ok(After::Partly("Not Every State Was Changed".into(), message))
}

pub async fn load_move(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let mut sprints = azure.sprints().await?;
    sprints.reverse();
    screen["rows"] = json!(sprints);
    Ok(())
}

pub fn period(sprint: &Value) -> String {
    let days: Vec<String> = ["start", "finish"]
        .iter()
        // Sprint days have no time zone: they are written as midnight UTC.
        .filter_map(|key| chrono::DateTime::parse_from_rfc3339(text(sprint, key)).ok().map(|at| at.format("%b %-d").to_string()))
        .collect();
    days.join(" – ")
}

pub fn draw_move(screen: &Value, view: &mut View) -> Page {
    let item = &screen["item"];
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |sprint| text(sprint, "path").to_owned());
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|sprint| {
            let current = text(sprint, "path") == text(item, "sprint");
            let ids = if current { vec![] } else { vec![view.action("Move Here", "set-sprint", sprint.clone())] };
            let when = if current { "The item is here".to_owned() } else { kit::title_case(text(sprint, "when")) };
            Row { id: text(sprint, "id"), title: text(sprint, "name"), subtitle: &period(sprint), icon: kit::icon("calendar", "blue"), accessories: vec![kit::note(when)], actions: ids }.build()
        })
        .collect();
    if children.is_empty() {
        let ids = vec![kit::refresh(view)];
        children.push(kit::nothing(screen, "No Sprints", "The team has no sprints.", &ids));
    }
    Page::new(format!("Move {}", text(item, "id")), kit::searchable(screen, "Search sprints", hidden, children))
}

// --- actions -----------------------------------------------------------------------------------------

pub async fn act(azure: &Azure, ctx: &ExtensionContext, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    let push = |kind: &str, item: Value| Ok(After::Push(json!({"kind": kind, "number": item["id"], "item": item, "rows": [item]})));
    match verb {
        "aside" => {
            screen["aside"] = json!(screen["aside"] != true);
            Ok(After::Redraw)
        }
        "pick" => {
            let mut picked = array(&screen["picked"]).to_vec();
            match picked.iter().position(|one| one == data) {
                Some(index) => drop(picked.remove(index)),
                None => picked.push(data.clone()),
            }
            screen["picked"] = json!(picked);
            Ok(After::Redraw)
        }
        "pick-shown" => {
            screen["picked"] = shown(screen).0.iter().map(|item| item["id"].clone()).collect();
            Ok(After::Redraw)
        }
        "pick-none" => {
            screen["picked"] = json!([]);
            Ok(After::Redraw)
        }
        "state-picked" => {
            let picked = array(&screen["picked"]);
            let items: Vec<&Value> = array(&screen["rows"]).iter().filter(|item| picked.contains(&item["id"])).collect();
            Ok(After::Push(kit::listing("states", json!({"items": items}))))
        }
        "state" => Ok(After::Push(kit::listing("states", json!({"items": [find(screen, data)?]})))),
        "set-state" => set_state(azure, ctx, data, screen).await,
        "move" => Ok(After::Push(kit::listing("move", json!({"item": find(screen, data)?})))),
        "set-sprint" => {
            let number = text(&screen["item"], "id");
            azure.change(number, &json!([set("System.IterationPath", text(data, "path"))])).await?;
            kit::done(&format!("Moved #{number}"), format!("It is in {} now", text(data, "name")))
        }
        "show" => push("item", find(screen, data)?),
        "linked" => Ok(After::Push(kit::listing("linked", json!({"number": find(screen, data)?["id"]})))),
        "comments" | "comment" | "hours" | "branch" => push(verb, find(screen, data)?),
        "child" => {
            let item = find(screen, data)?;
            Ok(After::Push(json!({"kind": "create", "parent": item})))
        }
        "create" => Ok(After::Push(json!({"kind": "create"}))),
        "copy-description" => {
            let item = full(azure, data.as_str().unwrap_or_default()).await?;
            let body = text(&item["fields"], "System.Description");
            let words = if text(&item["multilineFieldsFormat"], "System.Description").eq_ignore_ascii_case("markdown") { body.to_owned() } else { html::plain(body) };
            copy(ctx, &words, "description").await
        }
        "copy-comments" => {
            let all = comments(azure, &find(screen, data)?).await?;
            copy(ctx, &write_comments(&all, true), "comments").await
        }
        _ => Err("Unknown action".into()),
    }
}

async fn copy(ctx: &ExtensionContext, words: &str, what: &str) -> Result<After, Fault> {
    if words.trim().is_empty() {
        return Err(Fault::titled("Nothing to Copy", format!("This work item has no {what}.")));
    }
    ui::copy_text(ctx, words, "").await?;
    Ok(After::Said(format!("Copied the {what}"), String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_follow_the_settings() {
        let usual = wiql("It's", &json!(null));
        assert!(usual.contains("[System.TeamProject] = 'It''s' AND [System.AssignedTo] = @Me AND [System.State] NOT IN ('Closed', 'Removed', 'Done') ORDER"), "{usual}");
        let own = wiql("P", &json!({"everyone": true, "states": ["New"], "types": ["Bug", "Task"]}));
        assert!(own.contains("[System.State] IN ('New') AND [System.WorkItemType] IN ('Bug', 'Task')") && !own.contains("@Me"), "{own}");
        // Never everybody's work items of every project.
        assert!(wiql("", &json!({"everyone": true})).contains("@Me"));
        assert!(search_wiql("#42").contains("[System.Id] = 42 OR [System.Title] CONTAINS '#42'"));
        let words = search_wiql("ошибка it's");
        assert!(words.contains("CONTAINS 'ошибка') AND ([System.Title] CONTAINS 'it''s'"), "{words}");
    }

    #[test]
    fn states_come_in_the_wanted_order() {
        let rows = vec![json!({"id": "1", "state": "New"}), json!({"id": "2", "state": "Active"}), json!({"id": "3", "state": "New"}), json!({"id": "4", "state": "Другое"})];
        let order = |wanted: &str| by_state(rows.clone(), wanted).iter().map(|row| text(row, "id").to_owned()).collect::<String>();
        assert_eq!((order(""), order(" active, x,"), order("другое")), ("1324".into(), "2134".into(), "4132".into()));
    }

    #[test]
    fn comments_are_readable() {
        let all = [json!({"text": "<div>Привет <b>x</b></div>", "createdBy": {"displayName": "Анна_1"}, "createdDate": "bad"}), json!({})];
        assert!(write_comments(&all, false).starts_with("**Анна\\_1** · \n\nПривет **x**"));
        assert!(write_comments(&all, true).starts_with("Анна_1, :\nПривет x"));
        assert_eq!(period(&json!({"start": "2026-01-05T00:00:00Z", "finish": "2026-01-16T00:00:00Z"})), "Jan 5 – Jan 16");
    }
}
